#![cfg_attr(not(target_os = "linux"), allow(dead_code))]
//! nmcli device modify edits only the active connection. A disconnect or
//! reboot automatically drops the override, leaving the saved profile intact.
use super::*;
use anyhow::bail;
use std::{collections::HashSet, fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Link {
    device: String,
    uuid: String,
    saved: Vec<Family>,
    effective: Vec<IpAddr>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Family {
    version: u8,
    servers: Vec<IpAddr>,
    ignore_auto: bool,
}

fn nm(args: &[&str]) -> Result<String> {
    command("/usr/bin/nmcli", args)
}

fn active() -> Result<Vec<(String, String, String)>> {
    let text = nm(&[
        "-t",
        "-f",
        "UUID,TYPE,DEVICE",
        "connection",
        "show",
        "--active",
    ])?;
    parse_active(&text)
}

fn parse_active(text: &str) -> Result<Vec<(String, String, String)>> {
    let mut links = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.splitn(3, ':').collect();
        ensure!(fields.len() == 3, "无法识别活动网卡");
        if fields[1] != "loopback" {
            links.push((
                fields[0].to_owned(),
                fields[1].to_owned(),
                fields[2].to_owned(),
            ));
        }
    }
    Ok(links)
}

fn ips(text: &str) -> Result<Vec<IpAddr>> {
    text.split([',', ' ', '\n'])
        .filter(|s| !s.is_empty())
        .map(|s| Ok(s.parse()?))
        .collect()
}
fn effective(device: &str) -> Result<Vec<IpAddr>> {
    ips(&nm(&[
        "-e",
        "no",
        "-g",
        "IP4.DNS,IP6.DNS",
        "device",
        "show",
        device,
    ])?)
}

fn saved(uuid: &str) -> Result<Vec<Family>> {
    let mut settings = vec![];
    for version in [4, 6] {
        let get = |key: &str| {
            nm(&[
                "-e",
                "no",
                "-g",
                &format!("ipv{version}.{key}"),
                "connection",
                "show",
                "uuid",
                uuid,
            ])
        };
        if matches!(
            get("method")?.as_str(),
            "disabled" | "ignore" | "link-local"
        ) {
            continue;
        }
        ensure!(!get("dns-search")?.contains('~'), "不支持分域 DNS");
        let servers = ips(&get("dns")?)?;
        let ignore_auto = match get("ignore-auto-dns")?.as_str() {
            "yes" => true,
            "no" => false,
            _ => bail!("无法确定自动 DNS 状态"),
        };
        settings.push(Family {
            version,
            servers,
            ignore_auto,
        });
    }
    ensure!(!settings.is_empty(), "没有受支持的地址族");
    Ok(settings)
}

// NetworkManager's GENERAL.DEFAULT may report only the preferred connection.
// Include other live default routes too (for example Wi-Fi with a higher metric).
fn default_devices(v4: &str, v6: &str) -> HashSet<String> {
    let mut devices = HashSet::new();
    for (table, ipv6) in [(v4, false), (v6, true)] {
        for line in table.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            let (device, flags) = match fields.as_slice() {
                [dev, "00000000", _, flags, _, _, _, "00000000", ..] if !ipv6 => (*dev, *flags),
                [
                    "00000000000000000000000000000000",
                    "00",
                    _,
                    "00",
                    _,
                    _,
                    _,
                    _,
                    flags,
                    dev,
                ] if ipv6 => (*dev, *flags),
                _ => continue,
            };
            // RTF_UP and not RTF_REJECT (including the kernel's IPv6 null route).
            if u32::from_str_radix(flags, 16).is_ok_and(|v| v & 0x201 == 1) {
                devices.insert(device.to_owned());
            }
        }
    }
    devices
}

fn snapshot(uuid: &str, device: &str) -> Result<Link> {
    let state = nm(&["-g", "GENERAL.STATE", "device", "show", device])?;
    ensure!(state.split_whitespace().next() == Some("100"), "网络未连接");
    let saved = saved(uuid)?;
    let effective = effective(device)?;
    for family in &saved {
        let runtime: Vec<_> = effective
            .iter()
            .copied()
            .filter(|ip| ip.is_ipv4() == (family.version == 4))
            .collect();
        if family.ignore_auto {
            ensure!(runtime == family.servers, "当前 DNS 与保存的手动设置不一致");
        }
    }
    Ok(Link {
        device: device.into(),
        uuid: uuid.into(),
        saved,
        effective,
    })
}

fn candidates(
    links: Vec<(String, String, String)>,
    defaults: &HashSet<String>,
    physical: impl Fn(&str) -> bool,
    inspect: impl Fn(&str, &str) -> Result<Link>,
) -> Vec<Candidate<Link>> {
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    for (uuid, _, _) in &links {
        if !seen.insert(uuid.as_str()) {
            duplicates.insert(uuid.clone());
        }
    }
    links
        .into_iter()
        .map(|(uuid, kind, device)| {
            let result = (|| {
                ensure!(
                    !duplicates.contains(&uuid),
                    "同一连接配置用于多张网卡，无法唯一识别"
                );
                ensure!(
                    matches!(
                        kind.as_str(),
                        "802-3-ethernet" | "802-11-wireless" | "ethernet" | "wifi"
                    ),
                    "不支持此类虚拟网卡或网络连接（{kind}）"
                );
                ensure!(
                    !device.is_empty()
                        && !device.contains('/')
                        && !matches!(device.as_str(), "." | "..")
                        && physical(&device),
                    "虚拟网卡或无法确认物理设备"
                );
                inspect(&uuid, &device)
            })();
            let smart = defaults.contains(&device) && result.is_ok();
            let reason = result.as_ref().err().map(ToString::to_string);
            let name = if device.is_empty() { kind } else { device };
            let link = result.ok();
            let ips = link
                .as_ref()
                .map(|l| l.effective.clone())
                .unwrap_or_default();
            Candidate {
                adapter: Adapter {
                    id: uuid,
                    name,
                    smart,
                    reason,
                },
                link,
                ips,
            }
        })
        .collect()
}

pub(super) fn discover() -> Result<Vec<Candidate<Link>>> {
    let defaults = default_devices(
        &fs::read_to_string("/proc/net/route").unwrap_or_default(),
        &fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default(),
    );
    Ok(candidates(
        active()?,
        &defaults,
        |dev| {
            Path::new("/sys/class/net")
                .join(dev)
                .join("device")
                .exists()
        },
        snapshot,
    ))
}

impl Link {
    pub(super) fn description(&self) -> String {
        format!("{} ({})", self.device, self.uuid)
    }

    fn desired(&self) -> Vec<IpAddr> {
        self.saved
            .iter()
            .map(|family| {
                if family.version == 4 {
                    IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
                } else {
                    IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                }
            })
            .collect()
    }

    // A configured family without an address (typically IPv6 on an IPv4-only
    // network) can be omitted from the runtime IP configuration by nmcli.
    fn owned(&self, actual: &[IpAddr]) -> bool {
        let desired = self.desired();
        !actual.is_empty()
            && actual.iter().all(|ip| desired.contains(ip))
            && self
                .effective
                .iter()
                .all(|old| actual.iter().any(|ip| ip.is_ipv4() == old.is_ipv4()))
    }

    fn args(&self, enable: bool) -> Vec<String> {
        let mut args = vec!["device".into(), "modify".into(), self.device.clone()];
        for (family, ip) in self.saved.iter().zip(self.desired()) {
            let version = family.version;
            let addresses = if enable {
                ip.to_string()
            } else {
                family
                    .servers
                    .iter()
                    .map(IpAddr::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            };
            args.extend([
                format!("ipv{version}.dns"),
                addresses,
                format!("ipv{version}.ignore-auto-dns"),
                if enable || family.ignore_auto {
                    "yes"
                } else {
                    "no"
                }
                .into(),
            ]);
        }
        args
    }
    pub(super) fn change(&self, enable: bool) -> Result<()> {
        let links = active()?;
        if !links
            .iter()
            .any(|(id, _, name)| id == &self.uuid && name == &self.device)
        {
            ensure!(
                !links.iter().any(|(id, _, _)| id == &self.uuid),
                "原活动连接的设备名称已改变"
            );
            ensure!(!enable, "原活动连接已断开");
            return Ok(());
        }
        ensure!(
            !enable || links.iter().filter(|(id, _, _)| id == &self.uuid).count() == 1,
            "原活动连接已无法唯一识别"
        );
        let current = effective(&self.device)?;
        let desired = self.desired();
        if !enable && !current.iter().any(|ip| desired.contains(ip)) {
            return Ok(());
        }
        ensure!(saved(&self.uuid)? == self.saved, "网络配置已被外部修改");
        if enable && self.owned(&current) {
            return Ok(());
        }
        ensure!(
            if enable {
                current == self.effective
            } else {
                current.iter().all(|ip| desired.contains(ip))
            },
            "网卡 DNS 已被外部修改，请手动检查 {}",
            self.device
        );
        let args = self.args(enable);
        nm(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        let after = effective(&self.device)?;
        ensure!(
            if enable {
                self.owned(&after)
            } else {
                !after.iter().any(|ip| desired.contains(ip))
            },
            "网卡 DNS 写入后验证失败"
        );
        Ok(())
    }
}
pub(super) fn flush() -> Result<()> {
    if std::path::Path::new("/run/systemd/resolve/io.systemd.Resolve").exists() {
        command("/usr/bin/resolvectl", &["flush-caches"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_defaults_and_manual_candidates_are_independent() {
        let defaults = default_devices(
            "eth0 00000000 01020304 0003 0 0 100 00000000
eth1 00000000 00000000 0001 0 0 0 FFFFFF00
veth0 00000000 01020304 0003 0 0 101 00000000",
            "00000000000000000000000000000000 00 00 00 00 00 00 00 00000003 wlan0
00000000000000000000000000000000 00 00 00 00 00 00 00 00200200 lo",
        );
        assert!(!defaults.contains("lo"));
        let links = parse_active(
            "a:ethernet:eth0
b:802-11-wireless:wlan0
c:802-3-ethernet:eth1
d:ethernet:veth0
e:vpn:tun0
f:loopback:lo
g:ethernet:eth2",
        )
        .unwrap();
        let list = candidates(
            links,
            &defaults,
            |dev| dev != "veth0",
            |uuid, dev| {
                ensure!(dev != "eth2", "不支持分域 DNS");
                Ok(Link {
                    device: dev.into(),
                    uuid: uuid.into(),
                    saved: vec![],
                    effective: ips("192.0.2.1")?,
                })
            },
        );
        assert_eq!(list.len(), 6);
        assert!(list[0].adapter.smart && list[1].adapter.smart);
        assert_eq!(list[0].adapter.id, "a");
        assert_eq!(list[0].ips, ips("192.0.2.1").unwrap());
        assert!(!list[2].adapter.smart && list[2].adapter.reason.is_none());
        assert_eq!(list[2].adapter.name, "eth1");
        assert_eq!(list[2].link.as_ref().unwrap().args(true)[2], "eth1");
        for candidate in &list[3..] {
            assert!(!candidate.adapter.smart);
            assert!(candidate.adapter.reason.is_some() && candidate.link.is_none());
        }
    }

    #[test]
    fn rejects_shared_active_profile_ids() {
        let links = parse_active("a:ethernet:eth0\na:ethernet:eth1").unwrap();
        let list = candidates(links, &HashSet::new(), |_| true, |_, _| unreachable!());
        assert!(list.iter().all(|c| c.adapter.reason.is_some()));
    }

    #[test]
    fn dual_stack_device_only() {
        let link = Link {
            device: "eth0".into(),
            uuid: "id".into(),
            effective: vec![],
            saved: vec![
                Family {
                    version: 4,
                    servers: vec![],
                    ignore_auto: false,
                },
                Family {
                    version: 6,
                    servers: ips("2001:db8::1, 2001:db8::2").unwrap(),
                    ignore_auto: true,
                },
            ],
        };
        assert!(link.owned(&ips("127.0.0.1").unwrap()));
        assert!(!link.owned(&ips("127.0.0.1,192.0.2.5").unwrap()));
        assert_eq!(
            link.args(true),
            [
                "device",
                "modify",
                "eth0",
                "ipv4.dns",
                "127.0.0.1",
                "ipv4.ignore-auto-dns",
                "yes",
                "ipv6.dns",
                "::1",
                "ipv6.ignore-auto-dns",
                "yes"
            ]
        );
        assert_eq!(
            link.args(false),
            [
                "device",
                "modify",
                "eth0",
                "ipv4.dns",
                "",
                "ipv4.ignore-auto-dns",
                "no",
                "ipv6.dns",
                "2001:db8::1,2001:db8::2",
                "ipv6.ignore-auto-dns",
                "yes"
            ]
        );
    }
}
