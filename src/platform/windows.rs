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
                "Expected one default interface",
                "未找到唯一默认网卡，请检查多条默认路由和 VPN。",
            ),
            (
                "NRPT policy detected",
                "检测到受管 DNS 策略，无法保留分域解析。",
            ),
            (
                "Other active DNS adapters detected",
                "其他活动网卡也配置了 DNS，暂不支持同时接管。",
            ),
            (
                "Not an active physical network adapter",
                "仅支持活动的物理网卡。",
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

pub(super) fn capture() -> Result<(Link, Vec<IpAddr>)> {
    let link: Link = serde_json::from_str(&ps(&format!("$snapshot=$null;{SCRIPT}"))?)?;
    let ips = link
        .families
        .iter()
        .flat_map(|f| f.servers.iter().copied())
        .collect();
    Ok((link, ips))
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
    fn mixed_modes() {
        let link:Link=serde_json::from_str(r#"{"name":"Wi-Fi","guid":"01234567-89ab-cdef-0123-456789abcdef","families":[{"version":4,"servers":["192.0.2.1"],"auto":true},{"version":6,"servers":["2001:db8::1"],"auto":false}]}"#).unwrap();
        assert!(link.families[0].auto);
        assert!(!link.families[1].auto);
    }
}
