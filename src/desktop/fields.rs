use crate::{Profile, Rule, rules};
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

pub(super) fn format_rules(profile: &Profile) -> String {
    profile
        .rules
        .iter()
        .map(|rule| {
            let mut line = format!(
                "{}{}    {}",
                if rule.enabled { "" } else { "! " },
                rule.ip,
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
            "第 {n} 行格式错误，请检查 IP 和域名。"
        );
        ensure!(
            !report.rules.is_empty(),
            "第 {n} 行未识别到自定义映射，请将备注写在规则后。"
        );
        ensure!(report.duplicates == 0, "第 {n} 行存在重复映射。");
        for mut rule in report.rules {
            ensure!(
                seen.insert((rule.domain.clone(), rule.ip)),
                "第 {n} 行存在重复映射。"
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
