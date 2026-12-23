use crate::{Profile, Rule, Target, rules};
use anyhow::{Context as _, Result, ensure};
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};

pub(super) fn addresses(text: &str) -> Result<Vec<SocketAddr>> {
    text.split(|c: char| c.is_whitespace() || c == ',' || c == '，')
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<SocketAddr>()
                .or_else(|_| s.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 53)))
                .with_context(|| format!("无法识别上游地址 {s}"))
        })
        .collect()
}

pub(super) fn display(addresses: &[SocketAddr]) -> String {
    addresses
        .iter()
        .map(|a| {
            if a.port() == 53 {
                a.ip().to_string()
            } else {
                a.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The whole first column is one Hosts token. Unlike the upstream settings
/// field it cannot contain spaces between servers.
pub(super) fn format_target(target: &Target) -> String {
    match target {
        Target::Ip(ip) => ip.to_string(),
        Target::Dns(addresses) => addresses
            .iter()
            .map(|server| {
                if server.port() != 53 {
                    return format!("dns://{server}");
                }
                match server.ip() {
                    IpAddr::V4(ip) => format!("dns://{ip}"),
                    IpAddr::V6(ip) => format!("dns://[{ip}]"),
                }
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}

pub(super) fn preview(profile: &Profile, query: &str, default_upstream: &str) -> String {
    let index = rules::RuleIndex::new(profile);
    let ips = index.lookup(query);
    if !ips.is_empty() {
        return format!(
            "本地试算命中固定地址   {}",
            ips.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let servers = index.route(query);
    if !servers.is_empty() {
        return format!("本地试算命中 DNS 转发   {}", display(servers));
    }
    format!("本地试算未命中规则   ·   {default_upstream}")
}

pub(super) fn format_rules(profile: &Profile) -> String {
    profile
        .rules
        .iter()
        .map(|rule| {
            let mut line = format!(
                "{}{}    {}",
                if rule.enabled { "" } else { "! " },
                format_target(&rule.target),
                rule.domain
            );
            if !rule.comment.is_empty() {
                line.push_str("    # ");
                line.push_str(&rule.comment);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// An exclamation mark at the start preserves disabled mappings when editing.
pub(super) fn edit_rules(text: &str) -> Result<Vec<Rule>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let enabled = !line.starts_with('!');
        let report = rules::parse(line.strip_prefix('!').unwrap_or(line));
        let n = i + 1;
        ensure!(
            report.errors.is_empty(),
            "第 {n} 行格式错误，请检查 IP、dns:// 上游和域名。"
        );
        ensure!(
            !report.rules.is_empty(),
            "第 {n} 行未识别到自定义规则，请将备注写在规则后。"
        );
        ensure!(report.duplicates == 0, "第 {n} 行存在重复规则。");
        for mut rule in report.rules {
            ensure!(
                seen.insert((rule.domain.clone(), rule.target.clone())),
                "第 {n} 行存在重复规则。"
            );
            rule.enabled = enabled;
            out.push(rule);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dns_formats() {
        let input = addresses("1.1.1.1，2001:db8::1 [::1]:5053,192.0.2.10:1053").unwrap();
        assert_eq!(input.len(), 4);
        assert_eq!(addresses(&display(&input)).unwrap(), input);
        assert!(addresses("not-an-ip").is_err());
        assert!(addresses("").unwrap().is_empty());
    }
    #[test]
    fn mixed_rules_keep_targets_and_comments() {
        let text = "127.0.0.1 *.corp.test # 本地\ndns://10.0.0.1,dns://10.0.0.2 api.corp.test # 内网\n! dns://[2001:db8::1],dns://[2001:db8::2]:1053 *.dev.test # 备用";
        let profile = Profile {
            name: "混合".into(),
            rules: edit_rules(text).unwrap(),
            upstreams: vec![],
        };
        assert_eq!(profile.rules.len(), 3);
        assert!(!profile.rules[2].enabled);
        assert_eq!(profile.rules[1].comment, "内网");
        assert_eq!(edit_rules(&format_rules(&profile)).unwrap(), profile.rules);
        assert!(preview(&profile, "api.corp.test", "默认").contains("10.0.0.1, 10.0.0.2"));
        assert!(preview(&profile, "app.corp.test", "默认").contains("127.0.0.1"));
        assert!(preview(&profile, "app.dev.test", "默认").contains("默认"));
        assert!(edit_rules("dns://10.0.0.1 a.test\ndns://10.0.0.1 a.test").is_err());
    }

    #[test]
    fn edit_roundtrip() {
        let rules = edit_rules("! 127.0.0.1 *.dev.test # 备注\n::1 api.dev.test").unwrap();
        assert_eq!(rules.len(), 2);
        assert!(!rules[0].enabled);
        let p = Profile {
            name: "测试".into(),
            rules,
            upstreams: vec![],
        };
        assert_eq!(edit_rules(&format_rules(&p)).unwrap(), p.rules);
        assert!(edit_rules("127.0.0.1 app.test\n127.0.0.1 app.test").is_err());
        assert!(edit_rules("bad").is_err());
    }
}
