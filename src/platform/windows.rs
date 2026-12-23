#![cfg_attr(not(target_os = "windows"), allow(dead_code))]
use super::*;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Link {
    guid: String,
    name: String,
    families: Vec<Family>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Family {
    version: u8,
    auto: bool,
    servers: Vec<IpAddr>,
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
    // Decode separately so even an unparseable address (e.g. scoped IPv6)
    // only disables this adapter and leaves the rest of the list intact.
    families: serde_json::Value,
}

fn candidates(json: &str) -> Result<Vec<Candidate<Link>>> {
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

pub(super) fn discover() -> Result<Vec<Candidate<Link>>> {
    candidates(&ps(&format!("$snapshot=$null;{SCRIPT}"))?)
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
}
