//! Current-user login registration. OS approval and DNS privileges are separate.
use anyhow::{Context, Result, ensure};

fn entry() -> Result<String> {
    let path = std::env::current_exe()?;
    let exe = path
        .to_str()
        .context("登录启动需要有效的 Unicode 程序路径")?;
    ensure!(!exe.chars().any(char::is_control), "启动路径含控制字符");
    #[cfg(target_os = "linux")]
    return desktop_entry(exe);
    #[cfg(target_os = "macos")]
    return Ok(launch_agent(exe));
    #[cfg(windows)]
    return run_command(exe);
}

pub fn enabled() -> Result<bool> {
    Ok(match os::read()? {
        Some(current) => current == entry()?,
        None => false,
    })
}

pub fn set(enabled: bool) -> Result<()> {
    let desired = enabled.then(entry).transpose()?;
    if os::read()? != desired {
        os::write(desired.as_deref()).context("更新登录启动项失败")?;
        ensure!(os::read()? == desired, "登录启动项写入后验证失败");
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(exe: &str) -> Result<String> {
    ensure!(!exe.contains('='), "XDG 不支持程序路径中含等号");
    // XDG decodes string escapes before it unquotes the Exec arguments.
    let mut path = String::new();
    for c in exe.chars() {
        match c {
            '\\' => path.push_str(r"\\\\"),
            '$' | '"' | '\x60' => {
                path.push_str(r"\\");
                path.push(c);
            }
            '%' => path.push_str("%%"),
            _ => path.push(c),
        }
    }
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Hosts Manager\nTerminal=false\nExec=\"{path}\" --background\n"
    ))
}

#[cfg(any(target_os = "macos", test))]
fn launch_agent(exe: &str) -> String {
    let path = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>io.hosts-manager.desktop</string>
<key>ProgramArguments</key><array><string>{path}</string><string>--background</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    )
}

#[cfg(any(windows, test))]
fn run_command(exe: &str) -> Result<String> {
    ensure!(!exe.contains('"'), "启动路径含双引号");
    let cmd = format!("\"{exe}\" --background");
    ensure!(
        cmd.encode_utf16().count() <= 260,
        "登录启动命令超出 Windows 的 260 字符限制"
    );
    Ok(cmd)
}

#[cfg(unix)]
mod os {
    use super::*;
    use std::{fs, io::Write, path::PathBuf};
    use tempfile::NamedTempFile;

    fn path() -> Result<PathBuf> {
        let base = directories::BaseDirs::new().context("无法查找当前用户目录")?;
        #[cfg(target_os = "linux")]
        return Ok(base.config_dir().join("autostart/io.hosts-manager.desktop"));
        #[cfg(target_os = "macos")]
        return Ok(base
            .home_dir()
            .join("Library/LaunchAgents/io.hosts-manager.desktop.plist"));
    }

    pub(super) fn read() -> Result<Option<String>> {
        let file = path()?;
        match file.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_file() && meta.len() < 65536,
                "登录启动项不是常规配置文件"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        Ok(Some(fs::read_to_string(file)?))
    }

    pub(super) fn write(value: Option<&str>) -> Result<()> {
        let file = path()?;
        if let Some(text) = value {
            let dir = file.parent().context("登录启动目录无效")?;
            fs::create_dir_all(dir)?;
            let mut tmp = NamedTempFile::new_in(dir)?;
            tmp.write_all(text.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist(file)?;
        } else {
            fs::remove_file(file)?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use windows_sys::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{
                HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
                RegSetKeyValueW,
            },
        },
        core::{PCWSTR, w},
    };

    const KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const NAME: PCWSTR = w!("HostsManager.Desktop");

    fn check(code: u32) -> Result<()> {
        if code != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }

    pub(super) fn read() -> Result<Option<String>> {
        let mut buf = [0u16; 261];
        let mut bytes = std::mem::size_of_val(&buf) as u32;
        // SAFETY: KEY and NAME are terminated, the byte count matches the writable buffer.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(code)?;
        let len = buf
            .iter()
            .position(|c| *c == 0)
            .context("登录启动项格式无效")?;
        Ok(Some(String::from_utf16(&buf[..len])?))
    }

    pub(super) fn write(value: Option<&str>) -> Result<()> {
        let code = if let Some(cmd) = value {
            let data: Vec<_> = cmd.encode_utf16().chain([0]).collect();
            // SAFETY: the bounded, NUL-terminated UTF-16 buffer lives through the call.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    KEY,
                    NAME,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            }
        } else {
            // SAFETY: both strings are static and NUL-terminated.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }
        };
        check(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_quotes_paths_and_escapes_field_codes() {
        let entry = desktop_entry("/opt/客户端 50%/a$b\"c\\d").unwrap();
        assert!(entry.contains(r#"Exec="/opt/客户端 50%%/a\\$b\\"c\\\\d" --background"#));
        assert!(desktop_entry("/opt/a=b").is_err());
    }

    #[test]
    fn plist_uses_separate_arguments() {
        let entry = launch_agent("/Applications/Hosts & <DNS>");
        assert!(entry.contains(
            "<string>/Applications/Hosts &amp; &lt;DNS&gt;</string><string>--background</string>"
        ));
        assert!(entry.contains("<key>RunAtLoad</key><true/>"));
    }

    #[test]
    fn run_quotes_unicode_path_and_rejects_excess_length() {
        assert_eq!(
            run_command(r"C:\Program Files\应用.exe").unwrap(),
            r#""C:\Program Files\应用.exe" --background"#
        );
        assert!(run_command(&"x".repeat(261)).is_err());
        assert!(run_command("a\"b").is_err());
    }
}
