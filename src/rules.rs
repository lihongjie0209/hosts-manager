//! Shared hosts import, configuration checks and DNS name matching.
use crate::{Config, Profile, Rule};
use anyhow::{Result, ensure};
use idna::uts46::{AsciiDenyList, DnsLength, Hyphens, Uts46};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub rules: Vec<Rule>,
    /// Original one-based line numbers in the same order as rules.
    pub source_lines: Vec<usize>,
    pub errors: Vec<String>,
    pub duplicates: usize,
    pub conflicts: Vec<String>,
    pub skipped: usize,
}

fn hostname(input: &str) -> Option<String> {
    let ascii = Uts46::new()
        .to_ascii(
            input.as_bytes(),
            AsciiDenyList::STD3,
            Hyphens::CheckFirstLast,
            DnsLength::VerifyAllowRootDot,
        )
        .ok()?;
    let name = ascii.strip_suffix('.').unwrap_or(&ascii);
    if name.is_empty() || name.parse::<IpAddr>().is_ok() {
        return None;
    }
    Some(name.to_owned())
}

fn pattern(input: &str) -> Option<String> {
    if let Some(rest) = input.strip_prefix("*.") {
        let suffix = hostname(rest)?;
        (suffix.len() <= 251).then(|| format!("*.{suffix}"))
    } else {
        hostname(input)
    }
}

fn baseline(name: &str, ip: IpAddr) -> bool {
    match name {
        "localhost"
        | "localhost.localdomain"
        | "ip6-localhost"
        | "ip6-loopback"
        | "localhost6"
        | "localhost6.localdomain6" => ip.is_loopback(),
        "broadcasthost" => ip == std::net::Ipv4Addr::BROADCAST,
        "ip6-allnodes" | "ip6-allrouters" | "ip6-allhosts" | "ip6-mcastprefix" => {
            ip.is_ipv6() && ip.is_multicast()
        }
        "ip6-localnet" => ip.to_string() == "fe00::",
        _ => false,
    }
}

pub fn parse(text: &str) -> Report {
    let mut report = Report::default();
    let mut seen = HashSet::new();
    let mut first = HashMap::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let number = index + 1;
        let (body, comment) = line.split_once('#').unwrap_or((line, ""));
        let mut fields = body.split_whitespace().peekable();
        let Some(address) = fields.next() else {
            continue;
        };
        let Ok(ip) = address.parse::<IpAddr>() else {
            report
                .errors
                .push(format!("第 {number} 行 IP 无效，{address}"));
            continue;
        };
        if fields.peek().is_none() {
            report.errors.push(format!("第 {number} 行缺少域名"));
        }
        for alias in fields {
            let Some(domain) = pattern(alias) else {
                report
                    .errors
                    .push(format!("第 {number} 行域名无效，{alias}"));
                continue;
            };
            if baseline(&domain, ip) {
                report.skipped += 1;
                continue;
            }
            if !seen.insert((domain.clone(), ip)) {
                report.duplicates += 1;
                continue;
            }
            if let Some(prev) = first.get(&(domain.clone(), ip.is_ipv4())) {
                report.conflicts.push(format!(
                    "第 {number} 行与第 {prev} 行为 {domain} 指定了不同地址，均保留"
                ));
            } else {
                first.insert((domain.clone(), ip.is_ipv4()), number);
            }
            report.source_lines.push(number);
            report.rules.push(Rule {
                enabled: true,
                domain,
                ip,
                comment: comment.trim().to_owned(),
            });
        }
    }
    report
}

fn check_servers(pool: &[SocketAddr]) -> Result<()> {
    for address in pool {
        let ip = address.ip().to_canonical();
        ensure!(
            address.port() != 0
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && ip != std::net::Ipv4Addr::BROADCAST,
            "上游 DNS 地址无效，{address}"
        );
        ensure!(
            !(address.port() == 53 && ip.is_loopback()),
            "上游 DNS 不能指向本机回环端口 53，{address}"
        );
    }
    Ok(())
}

pub fn validate(config: &Config) -> Result<()> {
    ensure!(config.active < config.profiles.len(), "未找到激活的配置");
    check_servers(&config.upstreams)?;
    let mut names = HashSet::new();
    for profile in &config.profiles {
        let name = profile.name.trim();
        ensure!(
            !name.is_empty() && !name.chars().any(char::is_control),
            "配置名称无效"
        );
        ensure!(names.insert(name.to_lowercase()), "配置名称重复，{name}");
        check_servers(&profile.upstreams)?;
        for rule in &profile.rules {
            ensure!(
                pattern(&rule.domain).is_some(),
                "配置「{name}」中的域名无效，{}",
                rule.domain
            );
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
pub struct RuleIndex {
    exact: HashMap<String, Vec<IpAddr>>,
    wildcard: HashMap<String, Vec<IpAddr>>,
}

impl RuleIndex {
    /// Compile once when a validated profile becomes active.
    pub fn new(profile: &Profile) -> Self {
        let mut index = Self::default();
        let mut seen = HashSet::new();
        for rule in profile.rules.iter().filter(|r| r.enabled) {
            let Some(name) = pattern(&rule.domain) else {
                continue;
            };
            if !seen.insert((name.clone(), rule.ip)) {
                continue;
            }
            let entry = match name.strip_prefix("*.") {
                Some(suffix) => index.wildcard.entry(suffix.to_owned()),
                None => index.exact.entry(name),
            };
            entry.or_default().push(rule.ip);
        }
        index
    }

    pub fn lookup(&self, domain: &str) -> Vec<IpAddr> {
        let Some(name) = hostname(domain) else {
            return Vec::new();
        };
        if let Some(ips) = self.exact.get(&name) {
            return ips.clone();
        }
        // Only remove complete labels, longest suffix first. Never match the apex.
        for (dot, _) in name.match_indices('.') {
            if let Some(ips) = self.wildcard.get(&name[dot + 1..]) {
                return ips.clone();
            }
        }
        Vec::new()
    }
}

pub fn lookup(profile: &Profile, domain: &str) -> Vec<IpAddr> {
    RuleIndex::new(profile).lookup(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(input: &str) -> Profile {
        let report = parse(input);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        Profile {
            name: "系统 Hosts".into(),
            rules: report.rules,
            upstreams: vec![],
        }
    }

    #[test]
    fn import_tracks_sources_and_preserves_valid_aliases() {
        let report = parse(
            "\u{feff}127.0.0.1 localhost APP.test bad..name b.test # dev #1 \r\n\
            127.0.0.1 app.test. # duplicate\r\n\
            999.0.0.0 bad.ip\r\n\
            192.0.2.1 # no host\r\n\
            # comment only\r\n\
            ::1  localhost ip6-loopback app.test\r\n\
            192.0.2.2 app.test",
        );
        assert_eq!(report.source_lines, [1, 1, 6, 7]);
        assert_eq!(report.rules[0].domain, "app.test");
        assert_eq!(report.rules[1].comment, "dev #1");
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.errors.len(), 3);
        assert_eq!(report.duplicates, 1);
        assert_eq!(report.skipped, 3);
    }

    #[test]
    fn invalid_patterns_cannot_match() {
        for name in [
            "*.x.*",
            "x*.test",
            "*",
            "*.",
            "foo.*.test",
            ".foo",
            ".",
            "example..",
            "bad_host",
            "-abc.test",
            "foo-.test",
            "192.0.2.1",
            "https://bad",
            "a/b",
            "x:80",
            &"a".repeat(64),
        ] {
            assert!(pattern(name).is_none(), "accepted {name}");
        }
    }

    #[test]
    fn wildcard_precedence_is_label_aware_and_ignores_disabled_rules() {
        let mut p = profile("192.0.2.1 *.dev.test\n192.0.2.2 *.test\n192.0.2.3 api.dev.test");
        let index = RuleIndex::new(&p);
        assert_eq!(index.lookup("API.DEV.test."), [p.rules[2].ip]);
        assert_eq!(index.lookup("a.b.dev.test"), [p.rules[0].ip]);
        assert_eq!(index.lookup("dev.test"), [p.rules[1].ip]);
        assert_eq!(index.lookup("notdev.test"), [p.rules[1].ip]);
        assert!(index.lookup("test").is_empty());
        assert!(index.lookup("x.test.invalid").is_empty());
        p.rules[2].enabled = false;
        assert_eq!(lookup(&p, "api.dev.test"), [p.rules[0].ip]);
    }

    #[test]
    fn idna_and_record_sets() {
        let mut p =
            profile("192.0.2.3 Bücher.test\n::1 xn--bcher-kva.test\n192.0.2.4 bücher.test.");
        let expected: Vec<_> = p.rules.iter().map(|r| r.ip).collect();
        assert_eq!(expected.len(), 3);
        p.rules.push(p.rules[1].clone());
        assert_eq!(lookup(&p, "BÜCHER.test."), expected);
        assert_eq!(lookup(&p, "xn--bcher-kva.TEST."), expected);
    }

    #[test]
    fn config_validation_includes_inactive_profiles() {
        let mut config = Config {
            profiles: vec![profile("127.0.0.1 *.test")],
            active: 0,
            upstreams: vec![],
        };
        assert!(validate(&config).is_ok());
        config.active = 1;
        assert!(validate(&config).is_err());
        config.profiles.push(config.profiles[0].clone());
        assert!(validate(&config).is_err());
        config.profiles[0].name = "Dev".into();
        assert!(validate(&config).is_ok());
        config.profiles[0].rules[0].domain = "*bad".into();
        assert!(validate(&config).is_err());
    }

    #[test]
    fn reject_dns_loops_in_both_upstream_scopes() {
        let mut config = Config {
            profiles: vec![profile("")],
            active: 0,
            upstreams: vec![],
        };
        for addr in [
            "127.0.0.1:53",
            "127.0.0.53:53",
            "[::1]:53",
            "[::ffff:127.0.0.1]:53",
            "0.0.0.0:53",
            "[::]:53",
            "192.0.2.1:0",
            "224.0.0.1:53",
        ] {
            let addr = addr.parse().unwrap();
            config.upstreams = vec![addr];
            assert!(validate(&config).is_err());
            config.upstreams.clear();
            config.profiles[0].upstreams = vec![addr];
            assert!(validate(&config).is_err());
            config.profiles[0].upstreams.clear();
        }
        config.upstreams = vec!["127.0.0.1:5533".parse().unwrap()];
        assert!(validate(&config).is_ok());
    }
}
