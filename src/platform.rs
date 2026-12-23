//! DNS changes for one unambiguous physical connection. Callers must persist a
//! Snapshot *before* apply and keep it until restore returns Ok.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    process::Command,
};

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(any(target_os = "windows", test))]
mod windows;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
use macos as os;
#[cfg(target_os = "windows")]
use windows as os;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    link: os::Link,
    pub upstreams: Vec<SocketAddr>,
}
impl Snapshot {
    pub fn description(&self) -> String {
        self.link.description()
    }
}

fn command(exe: &str, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("无法执行 {exe}"))?;
    ensure!(
        out.status.success(),
        "{exe} 操作失败 {} {} {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim(),
        String::from_utf8_lossy(&out.stdout).trim()
    );
    Ok(String::from_utf8(out.stdout)?.trim().into())
}

fn upstreams(ips: Vec<IpAddr>) -> Result<Vec<SocketAddr>> {
    let mut list = Vec::new();
    for ip in ips {
        let ip = ip.to_canonical();
        ensure!(
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !matches!(ip,IpAddr::V6(v) if v.is_unicast_link_local()),
            "无法安全转发到 {ip}，请检查网卡 DNS"
        );
        let server = SocketAddr::new(ip, 53);
        if !list.contains(&server) {
            list.push(server)
        }
    }
    ensure!(!list.is_empty(), "当前网络没有可用 DNS");
    Ok(list)
}
pub fn capture() -> Result<Snapshot> {
    let (link, ips) = os::capture()?;
    Ok(Snapshot {
        link,
        upstreams: upstreams(ips)?,
    })
}
pub fn apply(s: &Snapshot) -> Result<()> {
    s.link.change(true)
}
pub fn restore(s: &Snapshot) -> Result<()> {
    s.link.change(false)
}
pub fn flush() -> Result<()> {
    os::flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upstream_guard() {
        for bad in [
            "::1",
            "::ffff:127.0.0.1",
            "127.0.0.53",
            "0.0.0.0",
            "fe80::1",
        ] {
            assert!(upstreams(vec![bad.parse().unwrap()]).is_err());
        }
        assert_eq!(
            upstreams(vec!["192.0.2.3".parse().unwrap(); 2])
                .unwrap()
                .len(),
            1
        );
    }
}
