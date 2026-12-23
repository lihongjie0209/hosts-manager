use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Clone)]
pub struct Paths {
    pub hosts: PathBuf,
    pub dir: PathBuf,
    pub sandbox: bool,
}

#[cfg(windows)]
fn native_hosts() -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = [0u16; 512];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), 512)
    };
    assert!((1..512).contains(&n));
    PathBuf::from(std::ffi::OsString::from_wide(&buf[..n as usize])).join("drivers/etc/hosts")
}

#[cfg(unix)]
fn native_hosts() -> PathBuf {
    if cfg!(target_os = "macos") {
        "/private/etc/hosts".into()
    } else {
        "/etc/hosts".into()
    }
}

pub fn ensure_admin() -> Result<()> {
    #[cfg(unix)]
    let admin = unsafe { libc::geteuid() == 0 };
    #[cfg(windows)]
    let admin = unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 };
    ensure!(admin, "需要管理员权限");
    Ok(())
}

impl Paths {
    pub fn new(sandbox: Option<&Path>) -> Result<Self> {
        if let Some(root) = sandbox {
            fs::create_dir_all(root)?;
            let hosts = root.join("hosts");
            let parent = native_hosts();
            let system = parent.parent().unwrap().canonicalize()?;
            ensure!(
                !root
                    .canonicalize()?
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&system.to_string_lossy()),
                "沙箱不能设为系统 hosts 所在目录"
            );
            if !hosts.try_exists()? {
                let mut f = fs::File::create_new(&hosts)?;
                f.write_all(b"127.0.0.1 localhost\n::1 localhost\n192.0.2.10 api.dev.test git.dev.test # Dev\n192.0.2.20 *.lab.test\n192.0.2.10 api.dev.test\ninvalid demo.test\n")?;
            }
            Ok(Self {
                hosts,
                dir: root.join("state"),
                sandbox: true,
            })
        } else {
            let hosts = native_hosts();
            let dir = if cfg!(windows) {
                hosts.with_file_name("hosts-manager")
            } else if cfg!(target_os = "macos") {
                "/private/var/db/hosts-manager".into()
            } else {
                "/var/lib/hosts-manager".into()
            };
            Ok(Self {
                hosts,
                dir,
                sandbox: false,
            })
        }
    }
    pub fn read(&self) -> Result<String> {
        let meta = fs::symlink_metadata(&self.hosts)?;
        ensure!(
            meta.is_file() && meta.len() <= 2 * 1024 * 1024,
            "只支持 2 MiB 以内的常规 hosts 文件"
        );
        fs::read_to_string(&self.hosts).context("读取 hosts 失败，请确认文件为 UTF-8")
    }
    pub fn replace(&self, expected: &str, next: &str) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(self.hosts.parent().unwrap())?;
        tmp.write_all(next.as_bytes())?;
        let meta = fs::symlink_metadata(&self.hosts)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.nlink() == 1, "不支持多重硬链接的 hosts");
            std::os::unix::fs::fchown(tmp.as_file(), Some(meta.uid()), Some(meta.gid()))?;
        }
        tmp.as_file().set_permissions(meta.permissions())?;
        tmp.as_file().sync_all()?;
        ensure!(self.read()? == expected, "hosts 已被外部修改，已停止覆盖");
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
            let wide = |path: &Path| {
                path.as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>()
            };
            let closed = tmp.into_temp_path();
            let ok = unsafe {
                ReplaceFileW(
                    wide(&self.hosts).as_ptr(),
                    wide(&closed).as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        #[cfg(unix)]
        {
            tmp.persist(&self.hosts)?;
            fs::File::open(self.hosts.parent().unwrap())?.sync_all()?;
        }
        Ok(())
    }
    pub fn baseline(&self) -> Result<String> {
        if self.sandbox {
            return Ok("127.0.0.1 localhost\n::1 localhost\n".into());
        }
        if cfg!(windows) {
            return Ok("# localhost name resolution is handled within DNS itself.\r\n# 127.0.0.1 localhost\r\n# ::1 localhost\r\n".into());
        }
        if cfg!(target_os = "macos") {
            return Ok(
                "127.0.0.1 localhost\n255.255.255.255 broadcasthost\n::1 localhost\n".into(),
            );
        }
        let name = fs::read_to_string("/proc/sys/kernel/hostname")?;
        let name = name.trim();
        ensure!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c)),
            "无法生成本机名基线"
        );
        Ok(format!(
            "127.0.0.1 localhost\n127.0.1.1 {name}\n::1 localhost ip6-localhost ip6-loopback\nff02::1 ip6-allnodes\nff02::2 ip6-allrouters\n"
        ))
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap();
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}
