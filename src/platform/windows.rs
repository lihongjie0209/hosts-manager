#![cfg_attr(not(target_os = "windows"), allow(dead_code))]
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Link {
    pub(super) guid: String,
    #[serde(default)]
    pub(super) tunnel: bool,
    #[serde(skip)]
    point: Option<std::net::Ipv4Addr>,
    name: String,
    families: Vec<Family>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Family {
    version: u8,
    auto: bool,
    servers: Vec<IpAddr>,
    // Read only from the new discovery. Never persist or inject registry text
    // into the PowerShell command used to apply/restore an adapter.
    #[serde(default, skip_serializing)]
    dhcp: String,
}

fn ps(script: &str) -> Result<String> {
    let root = std::env::var("SystemRoot")?;
    let exe = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    command(&exe, &["-NoProfile", "-NonInteractive", "-Command", script]).map_err(|error| {
        let text = error.to_string();
        for (pattern, message) in [
            (
                "NRPT policy detected",
                "检测到受管 DNS 策略，无法保留分域解析。",
            ),
            (
                "Original adapter unavailable",
                "原网卡不可用，请检查设备连接。",
            ),
            (
                "Selected adapter disconnected",
                "所选网卡已断开，请重新选择。",
            ),
        ] {
            if text.contains(pattern) {
                return anyhow::anyhow!(message);
            }
        }
        error
    })
}
const SCRIPT: &str = include_str!("windows.ps1");

#[derive(Deserialize)]
struct Discovered {
    guid: String,
    name: String,
    smart: bool,
    #[serde(default)]
    tunnel: bool,
    #[serde(default)]
    point: Option<std::net::Ipv4Addr>,
    // Decode separately so even an unparseable address (e.g. scoped IPv6)
    // only disables this adapter and leaves the rest of the list intact.
    families: serde_json::Value,
}

pub(super) fn candidates(json: &str) -> Result<Vec<Candidate<Link>>> {
    let discovered: Vec<Discovered> = serde_json::from_str(json)?;
    Ok(discovered
        .into_iter()
        .map(|item| {
            let mut adapter = Adapter {
                id: item.guid.clone(),
                name: item.name.clone(),
                smart: item.smart,
                reason: None,
            };
            let families = serde_json::from_value::<Vec<Family>>(item.families);
            let mut ips = Vec::new();
            let link = match families {
                Ok(families) if !families.is_empty() => {
                    ips.extend(families.iter().flat_map(|f| f.servers.iter().copied()));
                    Some(Link {
                        guid: item.guid,
                        tunnel: item.tunnel,
                        point: item.point,
                        name: item.name,
                        families,
                    })
                }
                Ok(_) => {
                    adapter.reason = Some("没有启用的 IP 协议".into());
                    None
                }
                Err(_) => {
                    adapter.reason = Some("无法确认 DNS 设置是否可完整还原".into());
                    None
                }
            };
            Candidate { adapter, link, ips }
        })
        .collect())
}

// Windows can drop a tunnel's transient DNS setting after a reset. Check
// only the opposite usable host on a verified /30 tunnel, never scan a subnet.
// Keep the real DNS family snapshots unchanged for rollback.
fn tunnel_peer(link: &Link) -> Option<IpAddr> {
    let ip = link.point?;
    let [198, 18 | 19, _, last] = ip.octets() else {
        return None;
    };
    (link.tunnel && matches!(last & 3, 1 | 2))
        .then(|| IpAddr::V4(std::net::Ipv4Addr::from(u32::from(ip) ^ 3)))
}

fn fill_peer(c: &mut Candidate<Link>, probe: impl FnOnce(SocketAddr) -> bool) {
    let Some(link) = &c.link else { return };
    if !link.tunnel || !c.ips.is_empty() || !link.families.iter().any(|f| f.version == 4 && f.auto)
    {
        return;
    }
    let Some(peer) = tunnel_peer(link) else {
        return;
    };
    if probe(SocketAddr::new(peer, 53)) {
        c.ips.push(peer)
    }
}
pub(super) fn discover() -> Result<Vec<Candidate<Link>>> {
    let mut items = candidates(&ps(&format!("$snapshot=$null;{SCRIPT}"))?)?;
    for item in &mut items {
        fill_peer(item, crate::dns::probe_fake_ip)
    }
    Ok(items)
}

pub(super) fn promote(candidates: &mut [Candidate<Link>]) -> Option<SocketAddr> {
    promote_if(candidates, crate::dns::probe_fake_ip)
}

fn promote_if(
    candidates: &mut [Candidate<Link>],
    probe: impl FnOnce(SocketAddr) -> bool,
) -> Option<SocketAddr> {
    let mut tunnels = candidates
        .iter_mut()
        .filter(|c| c.adapter.reason.is_none() && c.link.as_ref().is_some_and(|l| l.tunnel));
    let candidate = tunnels.next()?;
    if tunnels.next().is_some() {
        return None;
    }
    let [IpAddr::V4(ip)] = candidate.ips.as_slice() else {
        return None;
    };
    if !matches!(ip.octets(), [198, 18 | 19, _, _]) {
        return None;
    }
    let addr = SocketAddr::new(IpAddr::V4(*ip), 53);
    if !probe(addr) {
        return None;
    }
    candidate.adapter.smart = true;
    Some(addr)
}

fn dhcp_servers(text: &str) -> Option<Vec<IpAddr>> {
    let ips = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';'))
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<std::net::Ipv4Addr>().ok().map(IpAddr::V4))
        .collect::<Option<Vec<_>>>()?;
    upstreams(ips.clone()).ok()?;
    Some(ips)
}

/// Reconstruct the original upstream and rollback data without treating our
/// own loopback DNS as an upstream. An interface may have reverted just one
/// family after a DHCP refresh, so validate all families before changing any.
pub(super) fn reuse(current: &mut Candidate<Link>, old: &Link) -> Result<bool> {
    let now = current.link.as_ref().context("无法核对原网卡设置")?;
    ensure!(
        now.guid == old.guid && now.tunnel == old.tunnel,
        "网卡身份已变化"
    );
    ensure!(
        now.families.len() == old.families.len(),
        "{} 的 IP 协议已变化",
        now.name
    );
    let mut restored = now.clone();
    let mut owned = true;
    for family in &mut restored.families {
        let backup = old
            .families
            .iter()
            .find(|b| b.version == family.version)
            .context("原网卡地址族不匹配")?;
        let local = match family.version {
            4 => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            6 => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            _ => anyhow::bail!("无效地址族"),
        };
        if !family.auto && family.servers == [local] {
            let dhcp = (backup.auto && family.version == 4)
                .then(|| dhcp_servers(&family.dhcp))
                .flatten();
            *family = backup.clone();
            if let Some(ips) = dhcp {
                family.servers = ips;
            }
        } else if family.version == 4
            && !family.auto
            && matches!(family.servers.as_slice(), [ip] if Some(*ip) == tunnel_peer(now))
        {
            // Keep the newly advertised peer as rollback data. The smart plan
            // must still verify Fake-IP before it can write either family.
            owned = false;
        } else {
            ensure!(
                family.auto == backup.auto && (family.auto || family.servers == backup.servers),
                "{} 的 IPv{} DNS 已被外部修改，停止覆盖",
                now.name,
                family.version
            );
            owned = false;
        }
    }
    current.ips = restored
        .families
        .iter()
        .flat_map(|f| f.servers.iter().copied())
        .collect();
    current.link = Some(restored);
    fill_peer(current, crate::dns::probe_fake_ip);
    Ok(owned)
}

impl Link {
    pub(super) fn description(&self) -> String {
        format!("{} ({})", self.name, self.guid)
    }
    pub(super) fn change(&self, enable: bool) -> Result<()> {
        let mut data = self.clone();
        data.name.clear();
        ensure!(
            data.guid.len() == 36
                && data
                    .guid
                    .bytes()
                    .all(|b| b == b'-' || b.is_ascii_hexdigit()),
            "无效的网络 GUID"
        );
        let json = serde_json::to_string(&data)?;
        ps(&format!(
            "$snapshot=ConvertFrom-Json '{json}'; $enable=${enable};{SCRIPT}"
        ))?;
        Ok(())
    }
}
pub(super) fn flush() -> Result<()> {
    ps("$ErrorActionPreference='Stop'; Clear-DnsClientCache")?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transient_tunnel_dns_requires_verified_peer() {
        let mut item=candidates(r#"[{"name":"Mihomo","guid":"a","smart":false,"tunnel":true,"point":"198.18.12.5","families":[{"version":4,"servers":[],"auto":true}]}]"#).unwrap().remove(0);
        fill_peer(&mut item, |_| false);
        assert!(item.ips.is_empty());
        fill_peer(&mut item, |a| a.to_string() == "198.18.12.6:53");
        assert_eq!(item.ips[0].to_string(), "198.18.12.6");
        assert!(item.link.unwrap().families[0].servers.is_empty());
    }

    #[test]
    fn discovery_isolates_bad_adapters() {
        assert!(candidates("[]").unwrap().is_empty());
        let items = candidates(r#"[
          {"name":"Ethernet","guid":"a","smart":true,"families":[{"version":4,"servers":["192.0.2.1"],"auto":true}]},
          {"name":"Wi-Fi","guid":"b","smart":true,"families":[{"version":6,"servers":["2001:db8::1"],"auto":false}]},
          {"name":"Virtual","guid":"c","smart":false,"families":[{"version":4,"servers":["192.0.2.2"],"auto":true}]},
          {"name":"Unavailable","guid":"d","smart":false,"families":null},
          {"name":"Scoped DNS","guid":"e","smart":false,"families":[{"version":6,"servers":["fe80::1%5"],"auto":true}]},
          {"name":"Disabled","guid":"f","smart":false,"families":[]}
        ]"#).unwrap();
        assert_eq!(items.len(), 6);
        assert_eq!(items.iter().filter(|a| a.adapter.smart).count(), 2);
        assert_eq!(items[1].ips[0].to_string(), "2001:db8::1");
        assert_eq!(items[2].adapter.id, "c");
        assert_eq!(items[2].link.as_ref().unwrap().name, "Virtual");
        for invalid in &items[3..] {
            assert!(invalid.link.is_none() && invalid.adapter.reason.is_some());
        }
    }

    #[test]
    fn mixed_modes() {
        let link:Link=serde_json::from_str(r#"{"name":"Wi-Fi","guid":"01234567-89ab-cdef-0123-456789abcdef","families":[{"version":4,"servers":["192.0.2.1"],"auto":true},{"version":6,"servers":["2001:db8::1"],"auto":false}]}"#).unwrap();
        assert!(link.families[0].auto);
        assert!(!link.families[1].auto);
    }

    fn item(addr: &str, auto: bool, tunnel: bool) -> Candidate<Link> {
        let json = serde_json::json!([{
            "name":"Test","guid":"a","smart":false,"tunnel":tunnel,
            "families":[{"version":4,"servers":[addr],"auto":auto}]
        }]);
        candidates(&json.to_string()).unwrap().pop().unwrap()
    }

    #[test]
    fn tunnel_reasserting_its_peer_needs_reapply_with_current_rollback_data() -> Result<()> {
        let mut old = item("198.18.0.2", true, true).link.unwrap();
        old.families[0].servers.clear();
        let mut current = item("198.18.0.2", false, true);
        current.link.as_mut().unwrap().point = Some("198.18.0.1".parse()?);
        assert!(!reuse(&mut current, &old)?);
        assert!(!current.link.as_ref().unwrap().families[0].auto);
        assert!(promote_if(std::slice::from_mut(&mut current), |_| false).is_none());
        assert!(promote_if(std::slice::from_mut(&mut current), |_| true).is_some());
        for addr in ["198.18.0.6", "192.0.2.1"] {
            let mut wrong = item(addr, false, true);
            wrong.link.as_mut().unwrap().point = Some("198.18.0.1".parse()?);
            assert!(reuse(&mut wrong, &old).is_err());
        }
        Ok(())
    }

    #[test]
    fn requires_one_verified_tunnel() {
        let tunnel = || item("198.19.0.2", false, true);
        let mut links = [item("192.0.2.1", true, false), tunnel()];
        assert_eq!(promote_if(&mut links, |_| false), None);
        assert!(!links[1].adapter.smart);
        assert_eq!(
            promote_if(&mut links, |_| true),
            Some("198.19.0.2:53".parse().unwrap())
        );
        assert!(links[1].adapter.smart);
        let mut multiple = tunnel();
        multiple.ips.push("198.18.0.3".parse().unwrap());
        for mut bad in [
            vec![multiple],
            vec![tunnel(), tunnel()],
            vec![item("198.20.0.1", false, true)],
            vec![item("198.18.0.2", false, false)],
        ] {
            assert!(promote_if(&mut bad, |_| panic!("unexpected DNS probe")).is_none());
        }
    }

    #[test]
    fn reuses_dhcp_backup_with_new_lease_or_fallback() {
        let old = item("192.0.2.1", true, false).link.unwrap();
        for (lease, expected) in [
            ("192.0.2.2 192.0.2.3", "192.0.2.2"),
            ("127.0.0.1", "192.0.2.1"),
            ("invalid", "192.0.2.1"),
        ] {
            let mut current = item("127.0.0.1", false, false);
            current.link.as_mut().unwrap().families[0].dhcp = lease.into();
            assert!(reuse(&mut current, &old).unwrap());
            assert_eq!(current.ips[0].to_string(), expected);
            assert!(current.link.as_ref().unwrap().families[0].auto);
            assert!(
                !serde_json::to_string(&current.link)
                    .unwrap()
                    .contains("dhcp")
            );
        }
        let mut automatic = item("192.0.2.4", true, false);
        assert!(!reuse(&mut automatic, &old).unwrap());
        assert_eq!(automatic.ips[0].to_string(), "192.0.2.4");
    }

    #[test]
    fn protects_external_changes_and_partial_dual_stack() {
        let mut old = item("192.0.2.1", false, false).link.unwrap();
        assert!(!reuse(&mut item("192.0.2.1", false, false), &old).unwrap());
        assert!(reuse(&mut item("192.0.2.2", false, false), &old).is_err());
        assert!(reuse(&mut item("192.0.2.1", true, false), &old).is_err());
        let mut partial = item("127.0.0.1", false, false);
        let v6 = Family {
            version: 6,
            auto: true,
            servers: vec![],
            dhcp: String::new(),
        };
        old.families.push(v6.clone());
        partial.link.as_mut().unwrap().families.push(v6);
        assert!(!reuse(&mut partial, &old).unwrap());
        assert_eq!(partial.ips[0].to_string(), "192.0.2.1");
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requires an unmanaged Windows Mihomo TUN with Fake-IP"]
fn live_mihomo_discovery_read_only() {
    let (network, _) = super::inspect(false, Policy::Smart);
    assert!(network.proxy.is_some(), "{}", network.summary);
    assert_eq!(network.defaults, vec![network.proxy.unwrap()]);
    println!("{}", network.summary);
}
