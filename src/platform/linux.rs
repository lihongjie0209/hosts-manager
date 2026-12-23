#![cfg_attr(not(target_os = "linux"), allow(dead_code))]
//! nmcli device modify edits only the active connection. A disconnect or
//! reboot automatically drops the override, leaving the saved profile intact.
use super::*;
use anyhow::bail;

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
    let mut links = Vec::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split(':').collect();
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

pub(super) fn capture() -> Result<(Link, Vec<IpAddr>)> {
    let links = active()?;
    ensure!(
        links.len() == 1,
        "请选择单一活动网络，暂不支持 VPN 或多个活动连接"
    );
    let (uuid, kind, device) = links.into_iter().next().unwrap();
    ensure!(
        matches!(
            kind.as_str(),
            "802-3-ethernet" | "802-11-wireless" | "ethernet" | "wifi"
        ),
        "仅支持 NetworkManager 管理的以太网或 Wi-Fi"
    );
    let saved = saved(&uuid)?;
    let effective = effective(&device)?;
    Ok((
        Link {
            device,
            uuid,
            saved,
            effective: effective.clone(),
        },
        effective,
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
            ensure!(!enable, "原活动连接已断开");
            return Ok(());
        }
        ensure!(!enable || links.len() == 1, "活动网卡已变更");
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
