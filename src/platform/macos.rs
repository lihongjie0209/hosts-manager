#![cfg_attr(not(target_os = "macos"), allow(dead_code))]
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(super) struct Link {
    service: String,
    device: String,
    manual: Vec<IpAddr>,
    effective: Vec<IpAddr>,
}

fn setup(args: &[&str]) -> Result<String> {
    command("/usr/sbin/networksetup", args)
}

fn supported(device: &str) -> bool {
    ["en", "bridge", "vlan", "bond"].iter().any(|prefix| {
        device
            .strip_prefix(prefix)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

// Service order can change at any time. Use BSD device names for selection,
// and verify the saved service/device pairing again before changing settings.
fn services(list: &str) -> Vec<(&str, &str)> {
    let lines: Vec<_> = list.lines().map(str::trim).collect();
    lines
        .windows(2)
        .filter_map(|p| {
            let (prefix, name) = p[0].split_once(") ")?;
            prefix.strip_prefix('(')?.parse::<u32>().ok()?; // disabled services use (*)
            let (_, device) = p[1].strip_suffix(')')?.rsplit_once(", Device: ")?;
            supported(device).then_some((device, name))
        })
        .collect()
}

fn service_for(list: &str, device: &str) -> Result<String> {
    let all = services(list);
    let mut matches = all.iter().filter(|(dev, _)| *dev == device);
    let &(_, name) = matches.next().context("网络服务不存在或已停用")?;
    ensure!(
        matches.next().is_none() && all.iter().filter(|(_, n)| *n == name).count() == 1,
        "无法唯一确定此网卡的网络服务"
    );
    ensure!(
        !name.is_empty() && !name.starts_with('-'),
        "无法识别网络服务名"
    );
    Ok(name.to_owned())
}

// netstat -rn includes both IPv4 and IPv6 tables, including scoped defaults.
fn default_route(routes: &str, device: &str) -> bool {
    routes.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next() == Some("default")
            && fields.next().is_some()
            && fields
                .next()
                .is_some_and(|flags| flags.contains('U') && !flags.contains(['R', 'B']))
            && fields.next() == Some(device)
    })
}

// Per-interface resolvers are repeated in the scoped section of scutil.
// A resolver with no interface must never be silently assigned to every NIC.
fn servers(text: &str, device: &str, unique: bool) -> Result<Vec<IpAddr>> {
    let mut ips = Vec::new();
    for resolver in text.split("resolver #") {
        if !resolver.contains("nameserver[") {
            continue;
        }
        let mut scope = None;
        for line in resolver.lines().map(str::trim) {
            if line.starts_with("if_index") {
                let owner = line
                    .rsplit_once('(')
                    .and_then(|(_, s)| s.strip_suffix(')'))
                    .context("无法确定 DNS 所属网卡")?;
                ensure!(supported(owner), "检测到 VPN 或未知 DNS 接口 {owner}");
                scope = Some(owner);
            }
            ensure!(
                !line
                    .split_once(':')
                    .is_some_and(|(k, _)| k.trim() == "domain")
                    && !line.contains("Supplemental"),
                "检测到分域 DNS"
            );
        }
        if scope.map_or(!unique, |owner| owner != device) {
            continue;
        }
        for line in resolver
            .lines()
            .map(str::trim)
            .filter(|s| s.starts_with("nameserver["))
        {
            let ip = line
                .split_once(':')
                .context("DNS 服务器格式错误")?
                .1
                .trim()
                .parse()?;
            if !ips.contains(&ip) {
                ips.push(ip)
            }
        }
    }
    ensure!(!ips.is_empty(), "未找到属于此网卡的 DNS");
    Ok(ips)
}

fn manual(name: &str) -> Result<Vec<IpAddr>> {
    let value = setup(&["-getdnsservers", name])?;
    if value.starts_with("There aren't any DNS Servers set on ") {
        return Ok(vec![]);
    }
    ensure!(!value.is_empty(), "无法确定 DNS 设置");
    value.lines().map(|v| Ok(v.trim().parse()?)).collect()
}
fn candidates(
    list: &str,
    routes: &str,
    dns: &str,
    inspect: impl Fn(&str, &str) -> Result<Vec<IpAddr>>,
) -> Vec<Candidate<Link>> {
    let all = services(list);
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for &(device, service) in &all {
        if !seen.insert(device) {
            continue;
        }
        let checked = (|| -> Result<Link> {
            let service = service_for(list, device)?;
            let manual = inspect(device, &service)?;
            let effective = servers(dns, device, all.len() == 1)?;
            ensure!(
                manual.is_empty() || manual == effective,
                "手动与当前 DNS 不一致"
            );
            Ok(Link {
                service,
                device: device.into(),
                manual,
                effective,
            })
        })();
        let adapter = Adapter {
            id: device.into(),
            name: format!("{service} ({device})"),
            smart: checked.is_ok() && device.starts_with("en") && default_route(routes, device),
            reason: checked.as_ref().err().map(ToString::to_string),
        };
        let ips = checked
            .as_ref()
            .map(|link| link.effective.clone())
            .unwrap_or_default();
        result.push(Candidate {
            adapter,
            link: checked.ok(),
            ips,
        });
    }
    result
}

pub(super) fn discover() -> Result<Vec<Candidate<Link>>> {
    let list = setup(&["-listnetworkserviceorder"])?;
    let routes = command("/usr/sbin/netstat", &["-rn"])?;
    let dns = command("/usr/sbin/scutil", &["--dns"])?;
    Ok(candidates(&list, &routes, &dns, |device, service| {
        let info = command("/sbin/ifconfig", &[device])?;
        ensure!(
            info.lines().any(|s| s.trim() == "status: active"),
            "网卡未连接"
        );
        manual(service)
    }))
}

impl Link {
    pub(super) fn description(&self) -> String {
        format!("{} ({})", self.service, self.device)
    }
    pub(super) fn change(&self, enable: bool) -> Result<()> {
        let name = service_for(&setup(&["-listnetworkserviceorder"])?, &self.device)?;
        ensure!(name == self.service, "网络服务名称已变更");
        let current = manual(&name)?;
        let local = vec![
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        ];
        let (before, after) = if enable {
            (&self.manual, &local)
        } else {
            (&local, &self.manual)
        };
        if &current == after {
            return Ok(());
        }
        ensure!(&current == before, "DNS 已被外部修改，请手动检查 {name}");
        if enable {
            ensure!(
                discover()?.iter().any(|c| c.link.as_ref() == Some(self)),
                "当前网络已发生变化"
            )
        }
        let mut values: Vec<String> = after.iter().map(IpAddr::to_string).collect();
        if values.is_empty() {
            values.push("Empty".into());
        }
        let mut args = vec!["-setdnsservers", name.as_str()];
        args.extend(values.iter().map(String::as_str));
        setup(&args)?;
        ensure!(&manual(&name)? == after, "网卡 DNS 写入后验证失败");
        Ok(())
    }
}
pub(super) fn flush() -> Result<()> {
    command("/usr/bin/dscacheutil", &["-flushcache"])?;
    command("/usr/bin/killall", &["-HUP", "mDNSResponder"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unique_service_only() {
        let list = "(1) My Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n";
        assert_eq!(service_for(list, "en0").unwrap(), "My Wi-Fi");
        assert!(service_for(&list.repeat(2), "en0").is_err());
        assert!(service_for(list, "en1").is_err());
    }
    const LIST: &str = "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n(2) Office LAN\n(Hardware Port: USB LAN, Device: en5)\n(3) Thunderbolt Bridge\n(Hardware Port: Bridge, Device: bridge0)\n(*) Disabled\n(Hardware Port: Ethernet, Device: en6)";
    const DNS: &str = "resolver #1\n nameserver[0] : 192.0.2.53\n if_index : 4 (en0)\nresolver #2\n nameserver[0] : 2001:db8::53\n if_index : 9 (en5)\n";
    const ROUTES: &str = "default 192.0.2.1 UGScg en0\ndefault fe80::1%utun0 UGcIg utun0\n";

    #[test]
    fn independent_links_and_scoped_defaults() {
        let cards = candidates(LIST, ROUTES, &DNS.repeat(2), |_, _| Ok(vec![]));
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].adapter.id, "en0");
        assert!(cards[0].adapter.smart);
        assert_eq!(cards[0].ips, vec!["192.0.2.53".parse::<IpAddr>().unwrap()]);
        assert!(!cards[1].adapter.smart);
        assert_eq!(
            cards[1].link.as_ref().unwrap().description(),
            "Office LAN (en5)"
        );
        assert_eq!(
            cards[1].ips,
            vec!["2001:db8::53".parse::<IpAddr>().unwrap()]
        );
        let dual = format!("{ROUTES}default fe80::1%en5 UGcIg en5\n");
        assert!(
            candidates(LIST, &dual, DNS, |_, _| Ok(vec![]))[..2]
                .iter()
                .all(|c| c.adapter.smart)
        );
    }

    #[test]
    fn virtual_with_a_default_route_is_manual_only() {
        let routes = format!("{ROUTES}default 192.0.2.10 UGScg bridge0\n");
        let dns =
            format!("{DNS}resolver #3\n nameserver[0] : 192.0.2.10\n if_index : 10 (bridge0)\n");
        let cards = candidates(LIST, &routes, &dns, |_, _| Ok(vec![]));
        assert!(cards[0].adapter.smart);
        assert!(!cards[2].adapter.smart);
        assert!(cards[2].link.is_some());
    }

    #[test]
    fn disconnected_and_already_applied_links_do_not_block_others() {
        let cards = candidates(LIST, ROUTES, DNS, |device, _| {
            ensure!(device != "en0", "离线");
            Ok(vec![])
        });
        assert_eq!(cards[0].adapter.reason.as_deref(), Some("离线"));
        assert!(!cards[0].adapter.smart);
        assert!(cards[1].link.is_some());
        let changed = DNS.replace("192.0.2.53", "127.0.0.1");
        assert_eq!(
            cards[1].link,
            candidates(LIST, ROUTES, &changed, |_, _| Ok(vec![]))[1].link
        );
    }

    #[test]
    fn reject_tunnels_split_and_ambiguous_dns() {
        for suffix in [
            "  domain   : corp.example",
            "  flags : Supplemental",
            "resolver #3\n nameserver[0] : 192.0.2.53\n if_index : 6 (utun3)",
        ] {
            let text = format!("{DNS}{suffix}");
            assert!(
                candidates(LIST, ROUTES, &text, |_, _| Ok(vec![]))
                    .iter()
                    .all(|c| c.link.is_none() && c.adapter.reason.is_some())
            );
        }
        let unscoped = "resolver #1\n nameserver[0] : 192.0.2.53\n";
        assert!(servers(unscoped, "en0", false).is_err());
        assert!(servers(unscoped, "en0", true).is_ok());
    }
}
