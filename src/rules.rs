//! Shared hosts import, configuration checks and DNS name matching.
use crate::{Config, Profile, Rule, Target};
use anyhow::{Context, Result, ensure};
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

pub(crate) fn pattern(input: &str) -> Option<String> {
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

fn parse_target(address: &str, allow_dns: bool) -> Result<Target> {
    if !allow_dns || !address.starts_with("dns://") {
        return Ok(Target::Ip(address.parse().context("IP 无效")?));
    }
    let pool = address
        .split(',')
        .map(|url| {
            let host = url
                .strip_prefix("dns://")
                .context("每个上游地址需以 dns:// 开头")?;
            if let Ok(server) = host.parse::<SocketAddr>() {
                return Ok(server);
            }
            let ip = if let Some(inner) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                IpAddr::V6(inner.parse().context("IPv6 地址无效")?)
            } else {
                host.parse().context("上游 IP 无效")?
            };
            Ok(SocketAddr::new(ip, 53))
        })
        .collect::<Result<Vec<_>>>()?;
    check_servers(&pool)?;
    Ok(Target::Dns(pool))
}

fn check_domain(domains: &mut HashMap<String, bool>, domain: &str, target: &Target) -> Result<()> {
    let dns = matches!(target, Target::Dns(_));
    if let Some(&previous) = domains.get(domain) {
        ensure!(previous == dns, "{domain} 不能混用固定 IP 和 DNS 分流");
        ensure!(!dns, "{domain} 只能指定一条 DNS 分流规则");
    } else {
        domains.insert(domain.to_owned(), dns);
    }
    Ok(())
}

/// System hosts are untrusted input and cannot introduce upstream DNS servers.
pub fn parse_hosts(text: &str) -> Report {
    parse_rules(text, false)
}

pub fn parse(text: &str) -> Report {
    parse_rules(text, true)
}

fn parse_rules(text: &str, allow_dns: bool) -> Report {
    let mut report = Report::default();
    let mut seen = HashSet::new();
    let mut first = HashMap::new();
    let mut domains = HashMap::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let number = index + 1;
        let (body, comment) = line.split_once('#').unwrap_or((line, ""));
        let mut fields = body.split_whitespace().peekable();
        let Some(address) = fields.next() else {
            continue;
        };
        let target = match parse_target(address, allow_dns) {
            Ok(target) => target,
            Err(err) => {
                report
                    .errors
                    .push(format!("第 {number} 行 {err}，{address}"));
                continue;
            }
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
            if let Target::Ip(ip) = target
                && baseline(&domain, ip)
            {
                report.skipped += 1;
                continue;
            }
            if let Err(err) = check_domain(&mut domains, &domain, &target) {
                report.errors.push(format!("第 {number} 行 {err}"));
                continue;
            }
            if let Target::Ip(ip) = target {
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
            }
            report.source_lines.push(number);
            report.rules.push(Rule {
                enabled: true,
                domain,
                target: target.clone(),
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
        let mut domains = HashMap::new();
        for rule in &profile.rules {
            let domain = pattern(&rule.domain)
                .with_context(|| format!("配置「{name}」中的域名无效，{}", rule.domain))?;
            check_domain(&mut domains, &domain, &rule.target)?;
            if let Target::Dns(pool) = &rule.target {
                ensure!(!pool.is_empty(), "请为 {domain} 指定分流上游");
                check_servers(pool)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
enum Records {
    Ip(Vec<IpAddr>),
    Dns(Vec<SocketAddr>),
}

#[derive(Clone, Debug, Default)]
pub struct RuleIndex {
    exact: HashMap<String, Records>,
    wildcard: HashMap<String, Records>,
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
            if let Target::Ip(ip) = rule.target
                && !seen.insert((name.clone(), ip))
            {
                continue;
            }
            let entry = match name.strip_prefix("*.") {
                Some(suffix) => index.wildcard.entry(suffix.to_owned()),
                None => index.exact.entry(name),
            };
            match &rule.target {
                Target::Dns(pool) => {
                    entry.or_insert_with(|| Records::Dns(pool.clone()));
                }
                Target::Ip(ip) => {
                    if let Records::Ip(ips) = entry.or_insert_with(|| Records::Ip(Vec::new())) {
                        ips.push(*ip);
                    }
                }
            }
        }
        index
    }

    fn find(&self, domain: &str) -> Option<&Records> {
        let name = hostname(domain)?;
        self.exact.get(&name).or_else(|| {
            // Match across both target kinds, longest suffix first. Never match the apex.
            name.match_indices('.')
                .find_map(|(dot, _)| self.wildcard.get(&name[dot + 1..]))
        })
    }

    pub fn lookup(&self, domain: &str) -> Vec<IpAddr> {
        match self.find(domain) {
            Some(Records::Ip(ips)) => ips.clone(),
            _ => Vec::new(),
        }
    }

    pub fn route(&self, name: &str) -> &[SocketAddr] {
        match self.find(name) {
            Some(Records::Dns(pool)) => pool,
            _ => &[],
        }
    }
}

pub fn lookup(profile: &Profile, domain: &str) -> Vec<IpAddr> {
    RuleIndex::new(profile).lookup(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(rule: &Rule) -> IpAddr {
        let Target::Ip(ip) = rule.target else {
            panic!()
        };
        ip
    }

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
        assert_eq!(index.lookup("API.DEV.test."), [ip(&p.rules[2])]);
        assert_eq!(index.lookup("a.b.dev.test"), [ip(&p.rules[0])]);
        assert_eq!(index.lookup("dev.test"), [ip(&p.rules[1])]);
        assert_eq!(index.lookup("notdev.test"), [ip(&p.rules[1])]);
        assert!(index.lookup("test").is_empty());
        assert!(index.lookup("x.test.invalid").is_empty());
        p.rules[2].enabled = false;
        assert_eq!(lookup(&p, "api.dev.test"), [ip(&p.rules[0])]);
    }

    #[test]
    fn idna_and_record_sets() {
        let mut p =
            profile("192.0.2.3 Bücher.test\n::1 xn--bcher-kva.test\n192.0.2.4 bücher.test.");
        let expected: Vec<_> = p.rules.iter().map(ip).collect();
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
    #[test]
    fn flat_json_preserves_old_ips_and_rejects_two_targets() {
        let mut old =
            serde_json::json!({"enabled":true,"domain":"a.test","comment":"","ip":"192.0.2.3"});
        let rule = serde_json::from_value::<Rule>(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(rule).unwrap(), old);
        old["dns"] = serde_json::json!(["192.0.2.1:53"]);
        assert!(serde_json::from_value::<Rule>(old.clone()).is_err());
        old.as_object_mut().unwrap().remove("ip");
        let rule = serde_json::from_value::<Rule>(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(rule).unwrap(), old);
    }

    #[test]
    fn hosts_never_import_dns_pools() {
        let text = "dns://192.0.2.1,dns://[2001:db8::1],dns://192.0.2.3:1053 *.corp.test # VPN";
        let hosts = parse_hosts(text);
        assert!(hosts.rules.is_empty());
        assert_eq!(hosts.errors.len(), 1);
        let p = profile(text);
        assert_eq!(p.rules[0].comment, "VPN");
        let index = RuleIndex::new(&p);
        assert_eq!(
            index.route("x.y.CORP.test."),
            ["192.0.2.1:53", "[2001:db8::1]:53", "192.0.2.3:1053"]
                .map(|s| s.parse::<SocketAddr>().unwrap())
        );
        assert!(index.route("corp.test").is_empty());
        assert!(index.route("x.notcorp.test").is_empty());
    }

    #[test]
    fn exact_and_wildcard_precedence_across_targets() {
        let p = profile(
            "192.0.2.1 *.test\ndns://192.0.2.2 *.dev.test\n192.0.2.3 a.dev.test\ndns://192.0.2.4 a.test",
        );
        let idx = RuleIndex::new(&p);
        assert!(idx.lookup("a.test").is_empty());
        assert_eq!(
            idx.route("a.test")[0].ip(),
            "192.0.2.4".parse::<IpAddr>().unwrap()
        );
        assert_eq!(idx.lookup("a.dev.test"), [ip(&p.rules[2])]);
        assert!(idx.route("a.dev.test").is_empty());
        assert!(idx.lookup("b.dev.test").is_empty());
        assert_eq!(
            idx.route("b.dev.test")[0].ip(),
            "192.0.2.2".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn reject_duplicate_mixed_empty_and_loopback_dns() {
        let mut cfg = Config {
            profiles: vec![profile("dns://192.0.2.1 *.bücher.test")],
            active: 0,
            upstreams: vec![],
        };
        assert!(validate(&cfg).is_ok());
        for target in ["dns://192.0.2.2", "192.0.2.3"] {
            let text = format!("{target} *.XN--BCHER-KVA.TEST.");
            assert_eq!(
                parse(&format!("dns://192.0.2.1 *.bücher.test\n{text}"))
                    .errors
                    .len(),
                1
            );
            cfg.profiles[0].rules.extend(profile(&text).rules);
            assert!(validate(&cfg).is_err());
            cfg.profiles[0].rules.pop();
        }
        for pool in [vec![], vec!["[::1]:53".parse().unwrap()]] {
            cfg.profiles[0].rules[0].target = Target::Dns(pool);
            assert!(validate(&cfg).is_err());
        }
        for bad in [
            "dns://",
            "dns://127.0.0.1",
            "dns://[::1]",
            "dns://invalid",
            "dns://192.0.2.1,",
        ] {
            assert_eq!(parse(&format!("{bad} name.test")).errors.len(), 1);
        }
    }
}
