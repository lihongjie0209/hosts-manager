//! Global adapter selection and reversible DNS changes.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, SocketAddr},
    process::Command,
};

#[cfg(windows)]
mod adaptive;
#[cfg(windows)]
pub(crate) use adaptive::{Transition, replan};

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

/// A machine-local preference. Profiles never own network interface IDs.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    #[default]
    Smart,
    Manual(Vec<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub smart: bool,
    pub reason: Option<String>,
}

struct Candidate<L> {
    adapter: Adapter,
    link: Option<L>,
    ips: Vec<IpAddr>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Network {
    pub policy: Policy,
    pub adapters: Vec<Adapter>,
    pub targets: Vec<String>,
    pub summary: String,
    /// A verified Fake-IP endpoint, never a hardcoded DNS server.
    #[serde(default)]
    pub proxy: Option<SocketAddr>,
    /// Network default only. Profile and global overrides stay in Config.
    #[serde(default)]
    pub defaults: Vec<SocketAddr>,
    #[serde(default)]
    pub issue: Option<String>,
}

impl Network {
    pub fn validate_preference(&self) -> Result<()> {
        // A user can switch back to Smart while offline. Enabling still
        // requires at least one available target.
        if self.policy == Policy::Smart {
            return Ok(());
        }
        self.check()
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.targets.is_empty(), "{}", self.summary);
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    // Keep the original first-link field so recovery also reads v0.1 journals.
    link: os::Link,
    #[serde(default)]
    additional: Vec<os::Link>,
    pub upstreams: Vec<SocketAddr>,
    // Include the in-progress interface in case only one address family changed.
    #[serde(default = "one")]
    attempted: usize,
}
fn one() -> usize {
    1
}

impl Snapshot {
    fn links(&self) -> impl DoubleEndedIterator<Item = &os::Link> {
        std::iter::once(&self.link).chain(&self.additional)
    }
    pub fn description(&self) -> String {
        self.links()
            .map(|l| l.description())
            .collect::<Vec<_>>()
            .join("、")
    }
    pub fn len_total(&self) -> usize {
        self.additional.len() + 1
    }
    pub fn mark_attempt(&mut self, n: usize) {
        self.attempted = n;
    }
    pub fn apply_next(&self) -> Result<()> {
        let link = self
            .links()
            .nth(self.attempted.checked_sub(1).context("尚未记录接管进度")?)
            .context("恢复日志索引异常")?;
        link.change(true)
            .with_context(|| format!("无法接管 {}", link.description()))
    }
}

fn selected(policy: &Policy, adapters: &[Adapter]) -> Result<Vec<usize>> {
    let mut indexes = Vec::new();
    match policy {
        Policy::Smart => {
            indexes.extend(
                adapters
                    .iter()
                    .enumerate()
                    .filter_map(|(i, a)| a.smart.then_some(i)),
            );
            ensure!(
                !indexes.is_empty(),
                "未发现可自动接管的物理网卡，请检查网络或手动选择"
            );
        }
        Policy::Manual(ids) => {
            ensure!(!ids.is_empty(), "请至少选择一张网卡");
            for id in ids {
                let i = adapters
                    .iter()
                    .position(|a| &a.id == id)
                    .with_context(|| format!("已选网卡 {id} 不在线，请重新选择"))?;
                ensure!(!indexes.contains(&i), "网卡重复");
                if let Some(reason) = &adapters[i].reason {
                    anyhow::bail!("{} 无法接管，{reason}", adapters[i].name)
                }
                indexes.push(i);
            }
            indexes.sort_unstable();
        }
    }
    Ok(indexes)
}

fn demo() -> Vec<Candidate<os::Link>> {
    [
        ("ethernet", "以太网", true, None),
        ("wifi", "Wi-Fi", true, None),
        ("virtual", "虚拟以太网", false, None),
        ("vpn", "VPN", false, Some("保留分域 DNS")),
    ]
    .into_iter()
    .map(|(id, name, smart, reason)| Candidate {
        adapter: Adapter {
            id: id.into(),
            name: name.into(),
            smart,
            reason: reason.map(String::from),
        },
        link: None,
        ips: vec![],
    })
    .collect()
}

/// Privileged callers always enumerate again. The client never supplies a link
/// snapshot, a system command, or the DNS values used for recovery.
pub(crate) fn inspect(sandbox: bool, policy: Policy) -> (Network, Option<Snapshot>) {
    let candidates = if sandbox { Ok(demo()) } else { os::discover() };
    #[cfg(windows)]
    let promote = windows::promote;
    #[cfg(not(windows))]
    fn promote(_: &mut [Candidate<os::Link>]) -> Option<SocketAddr> {
        None
    }
    build_plan(sandbox, policy, candidates, promote)
}

fn build_plan(
    sandbox: bool,
    policy: Policy,
    candidates: Result<Vec<Candidate<os::Link>>>,
    promote: impl FnOnce(&mut [Candidate<os::Link>]) -> Option<SocketAddr>,
) -> (Network, Option<Snapshot>) {
    let mut net = Network {
        policy,
        ..Default::default()
    };
    let result = (|| -> Result<Option<Snapshot>> {
        let mut candidates = candidates?;
        let mut counts = std::collections::HashMap::new();
        for c in &candidates {
            *counts.entry(c.adapter.id.clone()).or_insert(0usize) += 1;
        }
        for c in &mut candidates {
            let a = &mut c.adapter;
            if a.id.is_empty() || counts[&a.id] != 1 {
                a.reason = Some("网卡标识缺失或重复，无法安全接管".into());
            }
            if !sandbox && a.reason.is_none() {
                if c.link.is_none() {
                    a.reason = Some("无法读取网卡配置".into())
                } else if let Err(e) = upstreams(c.ips.clone()) {
                    a.reason = Some(e.to_string())
                }
            }
            a.smart &= a.reason.is_none();
        }
        if !sandbox && net.policy == Policy::Smart {
            net.proxy = promote(&mut candidates);
        }
        net.adapters = candidates.iter().map(|c| c.adapter.clone()).collect();
        let ids = selected(&net.policy, &net.adapters)?;
        let names = ids
            .iter()
            .map(|&i| net.adapters[i].name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let mut links = Vec::new();
        let mut ips = Vec::new();
        for &i in &ids {
            let c = &mut candidates[i];
            if !sandbox {
                links.push(c.link.take().context("缺少网卡快照")?);
                ips.append(&mut c.ips);
            }
        }
        let (snapshot, dns) = if sandbox {
            (None, "沙箱 · 本机随机高端口 · 无默认上游".into())
        } else {
            // Mixing physical resolvers into the proxy pool would leak names
            // to a different DNS provider on a transient tunnel timeout.
            let pool = match net.proxy {
                Some(endpoint) => vec![endpoint],
                None => upstreams(ips)?,
            };
            net.defaults = pool.clone();
            let dns = pool
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let mut iter = links.into_iter();
            (
                Some(Snapshot {
                    link: iter.next().context("未选择网卡")?,
                    additional: iter.collect(),
                    upstreams: pool,
                    attempted: 0,
                }),
                dns,
            )
        };
        net.targets = ids.iter().map(|&i| net.adapters[i].id.clone()).collect();
        net.summary = format!(
            "{} · {names} · {dns}",
            match net.policy {
                Policy::Smart if net.proxy.is_some() => "智能接管 · Mihomo Fake-IP",
                Policy::Smart => "智能接管",
                Policy::Manual(_) => "手动选择",
            }
        );
        Ok(snapshot)
    })();
    match result {
        Ok(snapshot) => (net, snapshot),
        Err(e) => {
            net.summary = format!("暂不可接管 · {e:#}");
            (net, None)
        }
    }
}

fn restore_all<T>(
    links: impl Iterator<Item = T>,
    mut restore: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let errors = links
        .filter_map(|l| restore(l).err().map(|e| format!("{e:#}")))
        .collect::<Vec<_>>();
    ensure!(errors.is_empty(), "{}", errors.join("；"));
    Ok(())
}

impl Snapshot {
    fn restore_with(&self, restore: impl FnMut(&os::Link) -> Result<()>) -> Result<()> {
        let links = self.links().take(self.attempted).collect::<Vec<_>>();
        restore_all(links.into_iter().rev(), restore)
    }
}
pub fn restore(s: &Snapshot) -> Result<()> {
    s.restore_with(|l| {
        l.change(false)
            .with_context(|| format!("无法恢复 {}", l.description()))
    })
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

#[cfg(test)]
mod policy_tests {
    use super::*;

    #[test]
    fn recovery_continues_past_an_unavailable_link() {
        let mut attempted = Vec::new();
        let result = restore_all([3, 2, 1].into_iter(), |n| {
            attempted.push(n);
            ensure!(n != 2, "offline");
            Ok(())
        });
        assert_eq!(attempted, [3, 2, 1]);
        assert!(result.unwrap_err().to_string().contains("offline"));
    }

    #[test]
    fn smart_never_falls_back_to_virtual_and_manual_does_not_expand() {
        let adapters = demo().into_iter().map(|c| c.adapter).collect::<Vec<_>>();
        assert!(selected(&Policy::Smart, &adapters[2..]).is_err());
        let manual = Policy::Manual(vec!["virtual".into()]);
        assert_eq!(selected(&manual, &adapters).unwrap(), [2]);
        assert!(selected(&manual, &adapters[..2]).is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod journal_tests {
    use super::*;
    #[test]
    fn legacy_snapshot_and_partial_write_recovery() -> Result<()> {
        let first = serde_json::json!({"device":"eth0","uuid":"first","saved":[],"effective":["192.0.2.53"]});
        let second = serde_json::json!({"device":"eth1","uuid":"second","saved":[],"effective":["192.0.2.54"]});
        let old: Snapshot = serde_json::from_value(
            serde_json::json!({"link":first,"upstreams":["192.0.2.53:53"]}),
        )?;
        assert_eq!((old.len_total(), old.attempted), (1, 1));
        let mut multi = old;
        multi.additional.push(serde_json::from_value(second)?);
        multi.additional.push(multi.link.clone());
        multi.mark_attempt(2);
        let saved: Snapshot = serde_json::from_slice(&serde_json::to_vec(&multi)?)?;
        let mut restored = Vec::new();
        saved.restore_with(|link| {
            restored.push(link.description());
            Ok(())
        })?;
        assert_eq!(restored, ["eth1 (second)", "eth0 (first)"]);
        Ok(())
    }
}
