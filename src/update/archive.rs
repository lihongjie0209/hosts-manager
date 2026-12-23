//! Release archives are data streams. No member name is used as an output path.
use anyhow::{Context, Result, ensure};
use std::fs::File;
use std::io::{self, Read, Seek};

const MIB: u64 = 1024 * 1024;
const MAX_FILE: u64 = 256 * MIB;
const MAX_EXPANDED: u64 = 384 * MIB;
const MAX_ENTRIES: usize = 4096;
const MAX_RATIO: u64 = 200;

pub(super) fn extract(mut input: File, output: &mut File) -> Result<()> {
    let size = input.metadata()?.len();
    ensure!((1..=MAX_FILE).contains(&size), "更新包大小不符合要求");
    input.rewind()?;
    output.set_len(0)?;
    output.rewind()?;
    // A late duplicate, invalid checksum or malformed trailer invalidates
    // everything already streamed to the caller's staging file.
    if let Err(error) = unpack(input, output, size) {
        output.set_len(0)?;
        return Err(error);
    }
    Ok(())
}

fn copy_binary(reader: impl Read, output: &mut File, size: u64) -> Result<()> {
    ensure!((1..=MAX_FILE).contains(&size), "更新程序大小不符合要求");
    let count = io::copy(&mut reader.take(size + 1), output)?;
    ensure!(count == size, "更新程序长度与包内声明不一致");
    Ok(())
}

#[cfg(windows)]
fn unpack(mut input: File, output: &mut File, size: u64) -> Result<()> {
    use std::io::SeekFrom;

    // Compress-Archive emits single-disk ZIP32 without comments. zip 2.x
    // collapses identical names into one index entry, so check the original
    // entry count independently before trusting the archive index.
    let mut end = [0u8; 22];
    input.seek(SeekFrom::End(-22))?;
    input.read_exact(&mut end)?;
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    let len = u32::from_le_bytes(end[12..16].try_into()?) as u64;
    let start = u32::from_le_bytes(end[16..20].try_into()?) as u64;
    ensure!(
        &end[..8] == b"PK\x05\x06\0\0\0\0"
            && end[8..10] == end[10..12]
            && end[20..] == [0, 0]
            && (1..=MAX_ENTRIES).contains(&count)
            && len <= 4 * MIB
            && start + len + 22 == size,
        "更新包 ZIP 目录异常"
    );
    let mut archive = zip::ZipArchive::new(input)?;
    ensure!(
        archive.len() == count
            && archive.offset() == 0
            && archive.central_directory_start() == start,
        "ZIP 目录重复或不一致"
    );
    let mut target = None;
    let mut total = 0u64;
    for index in 0..count {
        let file = archive.by_index_raw(index)?;
        ensure!(!file.is_symlink(), "更新包包含链接");
        total = total.checked_add(file.size()).context("ZIP 文件大小溢出")?;
        ensure!(total <= MAX_EXPANDED, "更新包解压后过大");
        if matches!(
            file.name_raw(),
            b"hosts-manager.exe" | b"./hosts-manager.exe"
        ) {
            ensure!(target.is_none(), "更新包包含多个主程序");
            let kind = file.unix_mode().unwrap_or_default() & 0o170000;
            ensure!(
                file.is_file() && matches!(kind, 0 | 0o100000),
                "主程序不是普通文件"
            );
            ensure!(
                file.compressed_size() <= size && file.size() <= file.compressed_size() * MAX_RATIO,
                "主程序压缩比异常"
            );
            target = Some(index);
        }
    }
    let file = archive.by_index(target.context("更新包根目录缺少 hosts-manager.exe")?)?;
    let size = file.size();
    copy_binary(file, output, size)
}

#[cfg(unix)]
fn unpack(input: File, output: &mut File, size: u64) -> Result<()> {
    use flate2::bufread::GzDecoder;
    use std::io::{BufRead, BufReader};

    // Bound the entire decompressed stream, including non-target data and
    // padding. Raw mode avoids allocating untrusted GNU long-name/PAX blocks.
    let limit = MAX_EXPANDED.min(size * MAX_RATIO);
    let reader = GzDecoder::new(BufReader::new(input)).take(limit + 1);
    let mut archive = tar::Archive::new(reader);
    archive.set_ignore_zeros(true);
    let mut found = false;
    for (index, item) in archive.entries()?.raw(true).enumerate() {
        ensure!(index < MAX_ENTRIES, "更新包条目过多");
        let mut entry = item?;
        let kind = entry.header().entry_type();
        let len = entry.size();
        ensure!(len <= limit, "更新包解压后过大");
        if kind.is_pax_local_extensions() || kind.is_pax_global_extensions() {
            // macOS bsdtar may emit timestamps and extended attributes.
            ensure!(len <= 65536, "更新包扩展头过大");
            for pair in entry.pax_extensions()?.context("无效 TAR 扩展")? {
                let key = pair?.key()?.to_owned();
                ensure!(
                    !matches!(key.as_str(), "path" | "linkpath" | "size")
                        && !key.starts_with("GNU.sparse."),
                    "不支持重定义 TAR 文件"
                );
            }
            continue;
        }
        ensure!(kind.is_dir() || kind.is_file(), "更新包包含链接或特殊文件");
        if matches!(
            entry.path_bytes().as_ref(),
            b"hosts-manager" | b"./hosts-manager"
        ) {
            ensure!(kind.is_file() && !found, "主程序不是唯一的普通文件");
            copy_binary(entry, output, len)?;
            found = true;
        }
    }
    let reader = archive.into_inner();
    ensure!(reader.limit() > 0, "更新包解压后过大或压缩比异常");
    ensure!(
        reader.into_inner().into_inner().fill_buf()?.is_empty(),
        "更新包含有额外压缩数据"
    );
    ensure!(found, "更新包根目录缺少 hosts-manager");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[cfg(windows)]
    const NAME: &str = "hosts-manager.exe";
    #[cfg(unix)]
    const NAME: &str = "hosts-manager";

    // None represents a symlink, Some contains a regular file's payload.
    #[cfg(windows)]
    fn package(files: &[(&str, Option<&[u8]>)]) -> Result<File> {
        use zip::write::SimpleFileOptions;
        let mut archive = zip::ZipWriter::new(tempfile::tempfile()?);
        for &(name, data) in files {
            let options =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            if let Some(data) = data {
                archive.start_file(name, options)?;
                archive.write_all(data)?;
            } else {
                archive.add_symlink(name, "README.md", options)?;
            }
        }
        Ok(archive.finish()?)
    }

    #[cfg(unix)]
    fn package(files: &[(&str, Option<&[u8]>)]) -> Result<File> {
        use flate2::{Compression, write::GzEncoder};
        let mut archive =
            tar::Builder::new(GzEncoder::new(tempfile::tempfile()?, Compression::fast()));
        for &(name, data) in files {
            let mut header = tar::Header::new_gnu();
            // Preserve literal './' and traversal components in negative fixtures.
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            if data.is_none() {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_link_name("README.md")?;
            }
            let data = data.unwrap_or_default();
            header.set_size(data.len() as u64);
            header.set_cksum();
            archive.append(&header, data)?;
        }
        Ok(archive.into_inner()?.finish()?)
    }

    #[test]
    fn extracts_only_the_root_binary() -> Result<()> {
        for name in [NAME.to_owned(), format!("./{NAME}")] {
            let archive = package(&[
                ("README.md", Some(b"text")),
                (&name, Some(b"binary")),
                ("docs/intro", Some(b"other")),
            ])?;
            let mut out = tempfile::tempfile()?;
            out.write_all(b"longer old contents")?;
            extract(archive, &mut out)?;
            out.rewind()?;
            let mut bytes = vec![];
            out.read_to_end(&mut bytes)?;
            assert_eq!(bytes, b"binary");
        }
        Ok(())
    }

    #[test]
    fn refuses_ambiguous_linked_missing_or_oversized_binaries() -> Result<()> {
        let mut out = tempfile::tempfile()?;
        for archive in [
            package(&[(&format!("docs/{NAME}"), Some(b"nested"))])?,
            package(&[(&format!("../{NAME}"), Some(b"wrong"))])?,
            package(&[(NAME, None)])?,
            package(&[(NAME, Some(b""))])?,
            package(&[(NAME, Some(b"one")), (&format!("./{NAME}"), Some(b"two"))])?,
            package(&[(NAME, Some(b"one")), ("other", None)])?,
            package(&[(NAME, Some(&vec![0; 2 * 1024 * 1024]))])?,
        ] {
            assert!(extract(archive, &mut out).is_err());
            assert_eq!(out.metadata()?.len(), 0);
        }
        assert!(copy_binary(io::empty(), &mut out, MAX_FILE + 1).is_err());
        assert!(copy_binary(&b"long"[..], &mut out, 2).is_err());
        assert!(copy_binary(&b"short"[..], &mut out, 20).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn zip_does_not_hide_an_identical_name_behind_its_index() -> Result<()> {
        let alias = "hosts-manager.exX";
        let mut zip = package(&[(NAME, Some(b"a")), (alias, Some(b"b"))])?;
        zip.rewind()?;
        let mut bytes = vec![];
        zip.read_to_end(&mut bytes)?;
        for i in 0..=bytes.len() - alias.len() {
            if &bytes[i..i + alias.len()] == alias.as_bytes() {
                bytes[i..i + alias.len()].copy_from_slice(NAME.as_bytes());
            }
        }
        zip.rewind()?;
        zip.write_all(&bytes)?;
        assert!(extract(zip, &mut tempfile::tempfile()?).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_second_gzip_member_after_the_tar_terminator() -> Result<()> {
        let mut file = package(&[(NAME, Some(b"a"))])?;
        let mut duplicate = file.try_clone()?;
        duplicate.rewind()?;
        let mut bytes = vec![];
        duplicate.read_to_end(&mut bytes)?;
        file.write_all(&bytes)?;
        assert!(extract(file, &mut tempfile::tempfile()?).is_err());
        Ok(())
    }
}
