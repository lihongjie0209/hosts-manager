//! The desktop and the CLI share Manager, validation, IPC and revision checks.
use super::*;
use crate::{Profile, Rule};
use serde_json::{Value, json};
use std::ffi::OsString;

const SKILL: &str = include_str!("../../docs/cli.md");

#[derive(Default)]
struct Options {
    sandbox: Option<PathBuf>,
    json: bool,
    revision: Option<u64>,
}

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut options = Options::default();
    let response = dispatch(&mut options, args);
    match (options.json, response) {
        (true, Ok(value)) => println!("{}", json!({"ok":true,"result":value})),
        (true, Err(e)) => {
            println!("{}", json!({"ok":false,"error":format!("{e:#}")}));
            std::process::exit(1);
        }
        (false, Ok(Value::Null)) => {}
        (false, Ok(Value::String(s))) => println!("{s}"),
        (false, Ok(value)) => println!("{}", serde_json::to_string_pretty(&value)?),
        (false, Err(e)) => return Err(e),
    }
    Ok(())
}

fn dispatch(opts: &mut Options, args: impl Iterator<Item = OsString>) -> Result<Value> {
    let mut args = args.peekable();
    while let Some(flag) = args.peek().and_then(|s| s.to_str()) {
        match flag {
            "--json" => {
                opts.json = true;
                args.next();
            }
            "--sandbox" => {
                ensure!(opts.sandbox.is_none(), "--sandbox 重复");
                args.next();
                opts.sandbox = Some(PathBuf::from(
                    args.next().context("--sandbox 需要独立目录")?,
                ));
            }
            "--if-revision" => {
                ensure!(opts.revision.is_none(), "--if-revision 重复");
                args.next();
                opts.revision = Some(
                    args.next()
                        .and_then(|s| s.into_string().ok())
                        .context("--if-revision 缺少版本号")?
                        .parse()
                        .context("无效的版本号")?,
                );
            }
            _ => break,
        }
    }
    let sandbox = opts.sandbox.as_deref();
    let raw: Vec<_> = args.collect();
    // Preserve non-UTF-8 filesystem paths in the legacy import command.
    let path = match raw.as_slice() {
        [cmd, path] if cmd == "import" => Some(path),
        _ => None,
    };
    let words = raw
        .iter()
        .take(if path.is_some() { 1 } else { raw.len() })
        .map(|s| s.to_str().context("参数不是有效 Unicode"))
        .collect::<Result<Vec<_>>>()?;
    let cmd = words.as_slice();
    match cmd {
        ["--version" | "-V"] => return Ok(json!(crate::update::CURRENT)),
        ["update", "check"] | ["update", "install", "--confirm"] => {
            ensure!(opts.revision.is_none(), "更新不使用配置版本号");
            let install = cmd[1] == "install";
            ensure!(!install || sandbox.is_none(), "沙箱无法安装更新");
            let latest = crate::update::check()?;
            let available = crate::update::newer(&latest);
            let backup = if install && available {
                Some(crate::update::install(&latest)?)
            } else {
                None
            };
            return Ok(
                json!({"current":crate::update::CURRENT,"latest":latest.to_string(),"available":available,
                "installed":backup.is_some(),"restart_required":backup.is_some(),"backup":backup}),
            );
        }
        ["update", ..] => bail!("请使用 update check 或 update install --confirm"),
        ["--skill"] => return Ok(json!(SKILL)),
        ["help" | "-h" | "--help", ..] | [_, "--help" | "-h"] => {
            return Ok(json!(SKILL.split("## 操作示例").next().unwrap_or(SKILL)));
        }
        [] | ["--show-logs" | "--background" | "--window"] => {
            ensure!(
                !opts.json && opts.revision.is_none(),
                "请指定命令，例如 status"
            );
            #[cfg(feature = "desktop")]
            {
                super::launch_desktop(sandbox, cmd.first().copied().unwrap_or(""))?;
                return Ok(Value::Null);
            }
            #[cfg(not(feature = "desktop"))]
            bail!("请使用 desktop 特性构建，或传入 status")
        }
        ["system-logs" | "clear-system-logs"] => {
            ensure!(opts.revision.is_none(), "系统日志不使用配置版本号");
            let dir = Manager::data_dir(sandbox)?;
            let history = History::new(&dir, sandbox.is_some());
            if cmd[0] == "system-logs" {
                return Ok(json!(history.read()?));
            }
            if dir.exists() {
                history.clear()?
            }
            return Ok(Value::Null);
        }
        ["recover"] => {
            ensure!(opts.revision.is_none(), "离线恢复不使用配置版本号");
            let _ = Service::open(Paths::new(sandbox)?)?;
            return Ok(json!("已检查并恢复未完成的接管操作"));
        }
        ["takeover" | "undo"] => bail!("请先核对 status，再附加 --confirm 确认"),
        ["import"] if path.is_none() => bail!("缺少 JSON 路径"),
        _ => {}
    }
    let mut m = Manager::open(sandbox)?;
    if let Some(revision) = opts.revision {
        ensure!(
            revision == m.revision,
            "配置已变更，请重新读取 status 并核对规则"
        );
    }
    match cmd {
        ["status"] => {}
        ["hosts", "original"] => {
            return Ok(json!({"original":m.original,"baseline":m.baseline,
            "errors":m.report.errors,"duplicates":m.report.duplicates,"conflicts":m.report.conflicts,"skipped":m.report.skipped}));
        }
        ["logs"] => {
            m.load_logs()?;
            return Ok(json!(m.logs));
        }
        ["clear-logs"] => m.clear_logs()?,
        ["logging", value] => settings(&mut m, "logging", value)?,
        ["settings", "get"] => return Ok(json!(m.settings)),
        ["settings", "set", key, value] => settings(&mut m, key, value)?,
        ["adapters", "list" | "refresh"] => {
            if cmd[1] == "refresh" {
                m.reload_adapters()?;
            }
            return Ok(
                json!({"adapters":m.adapters,"targets":m.targets,"policy":m.policy,"network":m.network}),
            );
        }
        ["adapters", "smart"] => m.save_policy(Policy::Smart)?,
        ["adapters", "manual", ids @ ..] if !ids.is_empty() => {
            m.save_policy(Policy::Manual(ids.iter().map(|s| s.to_string()).collect()))?
        }
        ["takeover", "--confirm"] => m.takeover()?,
        ["undo", "--confirm"] => m.undo()?,
        ["enable" | "disable"] => m.set_enabled(cmd[0] == "enable")?,
        ["shutdown"] => {
            m.shutdown()?;
            return Ok(Value::Null);
        }
        ["export"] => return Ok(json!(m.config)),
        ["import"] => m.save(serde_json::from_slice(&std::fs::read(
            path.context("缺少 JSON 路径")?,
        )?)?)?,
        ["profile", "list"] => {
            return Ok(
                json!({"revision":m.revision.to_string(),"profiles":m.config.profiles.iter().enumerate().map(|(i,p)|json!({
            "name":p.name,"active":i==m.config.active,"system":i==0,"rules":p.rules.len(),"upstreams":p.upstreams
        })).collect::<Vec<_>>() }),
            );
        }
        ["profile", "show", name] => return Ok(json!(profile(&m.config, name)?)),
        ["rule", "list", name, ..] if cmd.len() <= 4 => {
            let query = cmd.get(3).copied().unwrap_or("").to_lowercase();
            let rules = profile(&m.config, name)?
                .rules
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    query.is_empty()
                        || r.domain.to_lowercase().contains(&query)
                        || r.comment.to_lowercase().contains(&query)
                        || json!(r.target).to_string().to_lowercase().contains(&query)
                })
                .map(|(i, r)| json!({"index":i+1,"rule":r}))
                .collect::<Vec<_>>();
            return Ok(json!({"revision":m.revision.to_string(),"rules":rules}));
        }
        ["lookup", name, domain] => return lookup(&m, name, domain),
        ["upstream", "get"] => {
            return Ok(
                json!({"global":m.config.upstreams,"network":m.network,"automatic":m.defaults,"mihomo":m.proxy,
            "profiles":m.config.profiles.iter().map(|p|json!({"name":p.name,"upstreams":p.upstreams})).collect::<Vec<_>>() }),
            );
        }
        ["profile" | "rule" | "upstream", ..] => {
            let mut config = m.config.clone();
            edit(&mut config, cmd)?;
            ensure!(m.managed, "请先接管 Hosts");
            m.save(config)?;
        }
        _ => bail!("未知命令或参数不正确，请使用 --help 查看用法"),
    }
    let active = &m.config.profiles[m.config.active];
    let (source, pool) = defaults(&m, active);
    Ok(json!({
        "proxy":m.proxy,"issue":m.issue,"defaults":{"source":source,"upstreams":pool,"network":m.network},
        "revision":m.revision.to_string(),"settings":m.settings,"stats":m.stats,
        "managed":m.managed,"enabled":m.enabled,"sandbox":m.sandbox,"network":m.network,
        "policy":m.policy, "adapters":m.adapters, "targets":m.targets,
        "listeners":m.listeners,"active":m.config.profiles[m.config.active].name,
        "rules":m.config.profiles[m.config.active].rules.len(),"errors":m.report.errors,
        "baseline":m.baseline
    }))
}

fn settings(m: &mut Manager, key: &str, value: &str) -> Result<()> {
    let value = match value {
        "on" => true,
        "off" => false,
        _ => bail!("设置值必须为 on 或 off"),
    };
    let mut next = m.settings.clone();
    match key {
        "tray" => next.tray = value,
        "auto-update" => next.auto_update = value,
        "logging" => next.logging = value,
        "autostart" => {
            ensure!(
                !value || cfg!(feature = "desktop"),
                "命令行专用构建无法设置桌面自启"
            );
            next.autostart = value;
        }
        _ => bail!("未知设置 {key}"),
    }
    m.save_settings(next)
}

fn index(c: &Config, name: &str) -> Result<usize> {
    c.profiles
        .iter()
        .position(|p| p.name == name)
        .with_context(|| format!("未找到配置 {name}"))
}
fn profile<'a>(c: &'a Config, name: &str) -> Result<&'a Profile> {
    Ok(&c.profiles[index(c, name)?])
}

fn defaults<'a>(m: &'a Manager, p: &'a Profile) -> (&'static str, &'a [SocketAddr]) {
    if !p.upstreams.is_empty() {
        ("profile", p.upstreams.as_slice())
    } else if !m.config.upstreams.is_empty() {
        ("global", m.config.upstreams.as_slice())
    } else {
        ("automatic", &m.defaults)
    }
}

fn lookup(m: &Manager, name: &str, domain: &str) -> Result<Value> {
    let p = profile(&m.config, name)?;
    let index = rules::RuleIndex::new(p);
    let ips = index.lookup(domain);
    let dns = index.route(domain);
    let (source, upstreams) = if !ips.is_empty() {
        ("ip", &[][..])
    } else if !dns.is_empty() {
        ("dns", dns)
    } else {
        defaults(m, p)
    };
    Ok(
        json!({"profile":p.name,"domain":domain,"source":source,"ips":ips,"upstreams":upstreams,"network":m.network}),
    )
}

fn addresses(values: &[&str]) -> Result<Vec<SocketAddr>> {
    let addresses = values
        .iter()
        .flat_map(|v| v.split([',', '，']))
        .map(|value| {
            let s = value.trim();
            s.parse::<SocketAddr>()
                .or_else(|_| s.parse().map(|ip| SocketAddr::new(ip, 53)))
                .with_context(|| format!("无法识别 DNS 地址 {s}"))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        !addresses.is_empty(),
        "请指定一个或多个 DNS 地址，清空请用 upstream clear"
    );
    Ok(addresses)
}

fn rule(domain: &str, target: &str, comment: &str) -> Result<Rule> {
    ensure!(
        [domain, target]
            .iter()
            .all(|v| !v.is_empty() && !v.contains('#') && !v.contains(char::is_whitespace)),
        "请指定单个域名和目标"
    );
    ensure!(!comment.contains(['\n', '\r']), "备注不能包含换行");
    let mut report = rules::parse(&format!("{target} {domain}"));
    ensure!(report.errors.is_empty(), "{}", report.errors.join("；"));
    let mut rule = report.rules.pop().context("无法添加系统保留映射")?;
    rule.comment = comment.to_owned();
    Ok(rule)
}

fn edit(c: &mut Config, cmd: &[&str]) -> Result<()> {
    match cmd {
        ["profile", "create", name] => c.profiles.push(Profile {
            name: name.trim().into(),
            rules: vec![],
            upstreams: vec![],
        }),
        ["profile", "rename", name, next] => {
            let i = index(c, name)?;
            c.profiles[i].name = next.trim().into();
        }
        ["profile", "use", name] => c.active = index(c, name)?,
        ["profile", "delete", name, "--confirm"] => {
            let i = index(c, name)?;
            ensure!(i != 0 && i != c.active, "无法删除系统配置或当前激活配置");
            c.profiles.remove(i);
            if i < c.active {
                c.active -= 1
            }
        }
        ["upstream", "set", "global", values @ ..] => c.upstreams = addresses(values)?,
        ["upstream", "clear", "global"] => c.upstreams.clear(),
        ["upstream", "set", "profile", name, values @ ..] => {
            let i = index(c, name)?;
            c.profiles[i].upstreams = addresses(values)?;
        }
        ["upstream", "clear", "profile", name] => {
            let i = index(c, name)?;
            c.profiles[i].upstreams.clear();
        }
        ["rule", op, name, rest @ ..] => {
            let i = index(c, name)?;
            let rules = &mut c.profiles[i].rules;
            let (slot, next) = if *op == "add" {
                ensure!(
                    matches!(rest.len(), 2 | 3),
                    "用法 rule add NAME DOMAIN TARGET [COMMENT]"
                );
                (
                    rules.len(),
                    rule(rest[0], rest[1], rest.get(2).copied().unwrap_or(""))?,
                )
            } else {
                let slot = rest
                    .first()
                    .and_then(|v| v.parse::<usize>().ok())
                    .and_then(|n| n.checked_sub(1))
                    .context("规则编号从 1 开始")?;
                let current = rules.get(slot).context("找不到该规则编号")?;
                match (*op, &rest[1..]) {
                    ("delete", ["--confirm"]) => {
                        rules.remove(slot);
                        return Ok(());
                    }
                    ("enable" | "disable", []) => {
                        rules[slot].enabled = *op == "enable";
                        return Ok(());
                    }
                    ("set", [domain, target, comment @ ..]) if comment.len() <= 1 => {
                        let mut replacement = rule(
                            domain,
                            target,
                            comment.first().copied().unwrap_or(&current.comment),
                        )?;
                        replacement.enabled = current.enabled;
                        (slot, replacement)
                    }
                    _ => bail!("规则操作参数无效，删除时须附加 --confirm"),
                }
            };
            ensure!(
                !rules
                    .iter()
                    .enumerate()
                    .any(|(i, r)| i != slot && r.domain == next.domain && r.target == next.target),
                "重复规则"
            );
            if slot == rules.len() {
                rules.push(next)
            } else {
                rules[slot] = next
            }
        }
        _ => bail!("命令参数无效，删除配置时须附加 --confirm，请查看 --help"),
    }
    Ok(())
}
