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

fn service_for(list: &str, device: &str) -> Result<String> {
    let lines: Vec<_> = list.lines().collect();
    let mut services = vec![];
    for pair in lines.windows(2) {
        if pair[1].ends_with(&format!(", Device: {device})"))
            && let Some((prefix, name)) = pair[0].split_once(") ")
            && prefix.starts_with('(')
            && !prefix.contains('*')
        {
            ensure!(
                !name.is_empty() && !name.starts_with('-'),
                "无法识别网络服务名"
            );
            services.push(name.to_owned());
        }
    }
    ensure!(services.len() == 1, "无法唯一确定活动网络服务");
    Ok(services.remove(0))
}

fn servers(text: &str, device: &str) -> Result<Vec<IpAddr>> {
    let mut ips = Vec::new();
    for resolver in text.split("resolver #") {
        if !resolver.contains("nameserver[") {
            continue;
        }
        for line in resolver.lines().map(str::trim) {
            if line.starts_with("if_index") {
                ensure!(
                    line.ends_with(&format!("({device})")),
                    "检测到 VPN 或多个 DNS 接口"
                )
            }
            ensure!(
                !line.starts_with("domain ") && !line.contains("Supplemental"),
                "检测到分域 DNS"
            );
            if line.starts_with("nameserver[") {
                let ip: IpAddr = line
                    .split_once(" : ")
                    .context("DNS 服务器格式错误")?
                    .1
                    .parse()?;
                if !ips.contains(&ip) {
                    ips.push(ip)
                }
            }
        }
    }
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
pub(super) fn capture() -> Result<(Link, Vec<IpAddr>)> {
    let route = command("/sbin/route", &["-n", "get", "default"])?;
    let device = route
        .lines()
        .find_map(|line| line.trim().strip_prefix("interface: "))
        .context("未发现默认网卡")?
        .to_owned();
    ensure!(device.starts_with("en"), "仅支持以太网和 Wi-Fi");
    let service = service_for(&setup(&["-listnetworkserviceorder"])?, &device)?;
    let effective = servers(&command("/usr/sbin/scutil", &["--dns"])?, &device)?;
    let manual = manual(&service)?;
    Ok((
        Link {
            service,
            device,
            manual,
            effective: effective.clone(),
        },
        effective,
    ))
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
            ensure!(capture()?.0 == *self, "当前网络已发生变化")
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
    #[test]
    fn reject_tunnels_and_split_dns() {
        let text = "resolver #1\n  nameserver[0] : 192.0.2.53\n  if_index : 4 (en0)\n";
        assert_eq!(servers(&text.repeat(2), "en0").unwrap().len(), 1);
        assert!(servers(text, "en1").is_err());
        assert!(servers(&format!("{text}  domain   : corp.example"), "en0").is_err());
    }
}
