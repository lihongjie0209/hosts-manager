//! Updates are independent of the DNS daemon. Never pass an update URL or
//! executable through privileged IPC, and never accept a mirror from settings.
mod archive;

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, header::LOCATION, redirect::Policy};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;

const RELEASES: &str = "https://github.com/lihongjie0209/hosts-manager/releases";
const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
pub(crate) const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn package() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok("hosts-manager-windows-x86_64.zip"),
        ("linux", "x86_64") => Ok("hosts-manager-linux-x86_64.tar.gz"),
        ("macos", "aarch64") => Ok("hosts-manager-macos-arm64.tar.gz"),
        _ => bail!("当前平台没有可用的官方安装包"),
    }
}

fn github(assets: bool) -> Result<Client> {
    let policy = if assets {
        Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 5
                || url.scheme() != "https"
                || url.port().is_some()
                || !matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )
            {
                attempt.error("更新包重定向异常")
            } else {
                attempt.follow()
            }
        })
    } else {
        Policy::none()
    };
    Ok(Client::builder()
        .user_agent(concat!("Hosts-Manager/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .redirect(policy)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(if assets { 180 } else { 20 }))
        .build()?)
}

fn parse_latest(location: &str) -> Result<Version> {
    let url = Url::parse(RELEASES)?.join(location)?;
    let version = url
        .as_str()
        .strip_prefix(&format!("{RELEASES}/tag/v"))
        .context("GitHub 返回了非本项目的版本链接")?;
    let v = Version::parse(version).context("发行版本号不正确")?;
    ensure!(v.pre.is_empty() && v.build.is_empty(), "仅支持正式版更新");
    Ok(v)
}

pub(crate) fn check() -> Result<Version> {
    package()?;
    // GitHub's latest stable release redirects to the canonical tag. Read the
    // first Location only, avoiding unauthenticated REST rate limits.
    let response = github(false)?
        .get(format!("{RELEASES}/latest"))
        .send()
        .context("无法连接 GitHub")?
        .error_for_status()?;
    ensure!(
        response.status().is_redirection(),
        "GitHub 没有返回最新发行版链接"
    );
    parse_latest(
        response
            .headers()
            .get(LOCATION)
            .context("缺少版本链接")?
            .to_str()?,
    )
}

pub(crate) fn newer(v: &Version) -> bool {
    v > &Version::parse(CURRENT).expect("Cargo version")
}

fn checksum(text: &str, name: &str) -> Result<String> {
    let mut lines = text
        .lines()
        .filter_map(|line| line.split_once("  "))
        .filter(|(_, n)| *n == name);
    let (digest, _) = lines.next().context("未找到当前平台的校验值")?;
    ensure!(
        lines.next().is_none()
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "校验清单格式异常"
    );
    Ok(digest.to_ascii_lowercase())
}

fn download(reader: impl Read, expected: &str, mut file: File) -> Result<File> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut reader = reader.take(MAX_PACKAGE + 1);
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        ensure!(reader.limit() > 0, "更新包超过 256 MiB");
        hash.update(&buffer[..n]);
        file.write_all(&buffer[..n])?;
    }
    let mut digest = String::with_capacity(64);
    for byte in hash.finalize() {
        use std::fmt::Write;
        write!(&mut digest, "{byte:02x}")?;
    }
    ensure!(digest == expected, "更新包 SHA-256 校验失败");
    file.rewind()?;
    Ok(file)
}

fn fetch(version: &Version) -> Result<File> {
    let client = github(true)?;
    let name = package()?;
    let get = |asset: &str| -> Result<_> {
        let url = format!("{RELEASES}/download/v{version}/{asset}");
        // Do not log signed CDN query strings.
        client
            .get(url)
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.without_url())
            .with_context(|| format!("无法下载 {asset}"))
    };
    let mut sums = String::new();
    get("SHA256SUMS.txt")?
        .take(65537)
        .read_to_string(&mut sums)?;
    ensure!(sums.len() <= 65536, "校验清单过大");
    let expected = checksum(&sums, name)?;
    download(get(name)?, &expected, tempfile::tempfile()?)
}

fn replace(target: &Path, mut staged: NamedTempFile) -> Result<PathBuf> {
    let mut backup_name = target.file_name().context("无效程序路径")?.to_owned();
    backup_name.push(format!(
        ".v{CURRENT}-{:016x}.previous{}",
        rand::random::<u64>(),
        std::env::consts::EXE_SUFFIX
    ));
    let backup = target.with_file_name(backup_name);
    ensure!(!backup.try_exists()?, "备份路径已占用");
    staged.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    staged.as_file().sync_all()?;
    #[cfg(unix)]
    fs::hard_link(target, &backup).context("无法备份旧程序")?;
    #[cfg(windows)]
    fs::rename(target, &backup).context("无法备份运行中的程序，请检查目录权限或文件占用")?;
    if let Err(e) = staged.persist(target) {
        #[cfg(windows)]
        fs::rename(&backup, target)
            .with_context(|| format!("安装失败，请从 {} 恢复旧程序", backup.display()))?;
        return Err(e.error).context("无法替换程序，原版本已保留");
    }
    Ok(backup)
}

pub(crate) fn install(expected: &Version) -> Result<PathBuf> {
    ensure!(newer(expected), "当前版本无需更新");
    let exe = std::env::current_exe()?;
    let parent = exe.parent().context("找不到程序目录")?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(".hosts-manager-update.lock"))
        .context("安装目录不可写")?;
    lock.try_lock().context("另一个实例正在更新")?;
    let mut staged = NamedTempFile::new_in(parent)?;
    let input = fetch(expected)?;
    archive::extract(input, staged.as_file_mut())?;
    replace(&exe, staged)
}

#[cfg(test)]
mod tests {
    use super::{CURRENT, checksum, download, newer, parse_latest, replace};
    use std::fs;
    #[test]
    fn only_stable_project_tags_advance() {
        let base = "/lihongjie0209/hosts-manager/releases/tag/v";
        for bad in [
            "https://example.org/tag/v8.0.0",
            "/other/releases/tag/v8.0.0",
            "/lihongjie0209/hosts-manager/releases/tag/v2.0.0-rc.1",
            "/lihongjie0209/hosts-manager/releases/tag/v2.0.0?x",
        ] {
            assert!(parse_latest(bad).is_err());
        }
        assert!(!newer(&parse_latest(&format!("{base}{CURRENT}")).unwrap()));
        assert!(!newer(&parse_latest(&format!("{base}0.0.1")).unwrap()));
        assert!(newer(&parse_latest(&format!("{base}9.10.0")).unwrap()));
    }
    #[test]
    fn rejects_duplicate_missing_and_corrupt_downloads() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let line = format!("{hash}  a.zip\n");
        assert!(checksum(&line, "b.zip").is_err());
        assert!(checksum(&line.repeat(2), "a.zip").is_err());
        assert_eq!(checksum(&line, "a.zip").unwrap(), hash);
        assert!(download(&b"abc"[..], hash, tempfile::tempfile().unwrap()).is_ok());
        assert!(download(&b"abd"[..], hash, tempfile::tempfile().unwrap()).is_err());
    }
    #[test]
    fn replace_keeps_previous_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("app");
        fs::write(&target, b"old").unwrap();
        let staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        fs::write(staged.path(), b"new").unwrap();
        let backup = replace(&target, staged).unwrap();
        assert_eq!(fs::read(backup).unwrap(), b"old");
        assert_eq!(fs::read(target).unwrap(), b"new");
    }
}
