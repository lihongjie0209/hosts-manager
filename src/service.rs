//! The journal is written before any system changes. A second process can
//! replay it without a running UI, IPC channel or DNS resolver.
use crate::{
    Config, Profile, SystemLog,
    dns::Server,
    files::{Paths, atomic_write},
    platform::{self, Network, Policy},
    rules,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    net::{SocketAddr, ToSocketAddrs, UdpSocket},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub enum Action {
    Status,
    Logs,
    ClearLogs,
    Logging(bool),
    Pulse,
    Takeover {
        original: String,
        baseline: String,
        network: Network,
        logging: bool,
    },
    Enable(bool),
    Save(Config),
    SetPolicy(Policy),
    ReloadAdapters,
    Undo,
    Shutdown,
}
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub revision: u64,
    pub action: Action,
}

// Older clients send just Request and must continue receiving a bare View.
#[derive(Serialize, Deserialize)]
pub struct ClientRequest {
    #[serde(default)]
    pub diagnostics: bool,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Serialize, Deserialize)]
pub struct Operation {
    pub events: Vec<SystemLog>,
    pub result: std::result::Result<View, String>,
}

#[derive(Serialize, Deserialize)]
pub struct View {
    pub revision: u64,
    pub config: Config,
    pub original: String,
    pub baseline: String,
    pub network: Network,
    pub enabled: bool,
    pub managed: bool,
    pub listeners: Vec<SocketAddr>,
    #[serde(default)]
    pub counters: (u64, u64, u64),
    #[serde(default)]
    pub logging: bool,
}

fn matches_baseline(current: &str, baseline: &str) -> bool {
    fn lines(text: &str) -> impl Iterator<Item = &str> {
        text.lines().filter(|line| !line.trim().is_empty())
    }
    lines(current).eq(lines(baseline))
}

pub fn import(original: &str, baseline: &str) -> rules::Report {
    let mut report = rules::parse_hosts(original);
    let base = rules::parse_hosts(baseline);
    for i in (0..report.rules.len()).rev() {
        let r = &report.rules[i];
        if base
            .rules
            .iter()
            .any(|b| b.target == r.target && b.domain == r.domain)
        {
            report.rules.remove(i);
            report.source_lines.remove(i);
            report.skipped += 1;
        }
    }
    report
}

pub fn preview(paths: &Paths, network: Network) -> Result<View> {
    let original = paths.read()?;
    let baseline = paths.baseline()?;
    let profile = Profile {
        name: "系统 Hosts".into(),
        rules: import(&original, &baseline).rules,
        upstreams: vec![],
    };
    Ok(View {
        revision: 0,
        config: Config {
            active: 0,
            profiles: vec![profile],
            upstreams: vec![],
        },
        original,
        baseline,
        network,
        enabled: false,
        managed: false,
        listeners: vec![],
        counters: (0, 0, 0),
        logging: false,
    })
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
enum Phase {
    Migrating,
    Active,
    Paused,
    Undoing,
}
#[derive(Clone, Serialize, Deserialize)]
struct Journal {
    revision: u64,
    original: String,
    baseline: String,
    config: Config,
    snapshot: Option<platform::Snapshot>,
    #[serde(default)]
    network: Network,
    #[serde(default)]
    logging: bool,
    phase: Phase,
}
impl Journal {
    fn routing(&self) -> (Profile, Vec<SocketAddr>) {
        let profile = self.config.profiles[self.config.active].clone();
        let pool = if !profile.upstreams.is_empty() {
            profile.upstreams.clone()
        } else if !self.config.upstreams.is_empty() {
            self.config.upstreams.clone()
        } else {
            self.snapshot
                .as_ref()
                .map(|s| s.upstreams.clone())
                .unwrap_or_default()
        };
        (profile, pool)
    }
}

pub struct Service {
    paths: Paths,
    state: Option<Journal>,
    server: Option<Server>,
    logs: crate::dns::QueryLogs,
    events: Vec<SystemLog>,
    _lock: fs::File,
}

impl Service {
    pub fn open(paths: Paths) -> Result<Self> {
        if !paths.sandbox {
            crate::files::ensure_admin()?;
        }
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let mut builder = builder;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if !paths.dir.try_exists()? {
            builder.create(&paths.dir)?;
        }
        ensure!(fs::symlink_metadata(&paths.dir)?.is_dir(), "状态路径异常");
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(paths.dir.join("lock"))?;
        fs2::FileExt::try_lock_exclusive(&lock).context("已有服务在运行，请使用原账号操作")?;
        let file = paths.dir.join("journal.json");
        let state = if file.try_exists()? {
            Some(serde_json::from_slice::<Journal>(&fs::read(file)?)?)
        } else {
            None
        };
        let mut service = Self {
            paths,
            state,
            server: None,
            logs: Default::default(),
            events: vec![],
            _lock: lock,
        };
        if let Some(s) = service.state.as_mut()
            && s.phase == Phase::Paused
        {
            s.network = platform::inspect(service.paths.sandbox, s.network.policy.clone()).0;
        }
        service.recover()?;
        service
            .logs
            .set_enabled(service.state.as_ref().is_some_and(|s| s.logging));
        Ok(service)
    }
    pub fn operation(&mut self, request: Request) -> Result<Vec<u8>> {
        self.events.clear();
        let result = self.dispatch(request).map_err(|e| format!("{e:#}"));
        Ok(serde_json::to_vec(&Operation {
            events: std::mem::take(&mut self.events),
            result,
        })?)
    }
    fn note(&mut self, source: &str, message: impl AsRef<str>) {
        self.events.push(SystemLog::new("信息", source, message));
    }
    fn commit(&mut self, mut state: Journal) -> Result<()> {
        ensure!(
            serde_json::to_vec(&state)?.len() < 7 * 1024 * 1024,
            "配置和备份合计超过 7 MiB"
        );
        state.revision = rand::random::<u64>().max(1);
        atomic_write(
            &self.paths.dir.join("journal.json"),
            &serde_json::to_vec_pretty(&state)?,
        )?;
        self.state = Some(state);
        Ok(())
    }
    fn view(&self) -> Result<View> {
        let Some(s) = &self.state else {
            return preview(
                &self.paths,
                platform::inspect(self.paths.sandbox, Policy::Smart).0,
            );
        };
        let mut network = s.network.clone();
        if !self
            .paths
            .read()
            .is_ok_and(|text| matches_baseline(&text, &s.baseline))
        {
            network.summary.push_str(" · hosts 已被外部修改")
        }
        Ok(View {
            revision: s.revision,
            logging: s.logging,
            counters: self.logs.counters(),
            config: s.config.clone(),
            original: s.original.clone(),
            baseline: s.baseline.clone(),
            network,
            enabled: self.server.is_some(),
            managed: true,
            listeners: self
                .server
                .as_ref()
                .map(|s| s.addrs().to_vec())
                .unwrap_or_default(),
        })
    }
    fn flush(&self) {
        if !self.paths.sandbox {
            let _ = platform::flush();
        }
    }
    pub fn recover(&mut self) -> Result<()> {
        let Some(mut s) = self.state.clone() else {
            return Ok(());
        };
        if let Some(snapshot) = &s.snapshot {
            ensure!(!self.paths.sandbox, "沙箱拒绝真实网卡配置");
            platform::restore(snapshot).context("网卡恢复失败，已保留恢复日志")?;
            self.note("网卡", "已恢复原 DNS 设置");
            s.snapshot = None;
        }
        self.server = None;
        match s.phase {
            Phase::Migrating | Phase::Undoing => {
                if self.paths.read()? != s.original {
                    self.paths.replace(&s.baseline, &s.original)?
                }
                // Retain the pre-migration file and the last edited profiles.
                let archived = self.paths.dir.join(format!("archive-{}.json", s.revision));
                fs::rename(self.paths.dir.join("journal.json"), archived)?;
                self.state = None;
                self.logs = Default::default();
                self.note("Hosts", "已恢复原文件并归档配置");
            }
            Phase::Active => {
                s.phase = Phase::Paused;
                s.network = platform::inspect(self.paths.sandbox, s.network.policy.clone()).0;
                self.commit(s)?;
            }
            Phase::Paused => return Ok(()),
        }
        self.flush();
        Ok(())
    }
    fn enable(&mut self, first: Option<View>) -> Result<()> {
        let mut state = if let Some(v) = &first {
            Journal {
                revision: 0,
                original: v.original.clone(),
                baseline: v.baseline.clone(),
                config: v.config.clone(),
                phase: Phase::Migrating,
                logging: v.logging,
                snapshot: None,
                network: v.network.clone(),
            }
        } else {
            let mut s = self.state.clone().context("请先接管系统 Hosts")?;
            ensure!(s.phase == Phase::Paused, "请先恢复上一次操作");
            s.phase = Phase::Active;
            s
        };
        let current = self.paths.read()?;
        if first.is_some() {
            ensure!(current == state.original, "hosts 内容已变化，请重新检查");
        } else {
            ensure!(
                matches_baseline(&current, &state.baseline),
                "hosts 已被外部修改，请先备份并处理新增记录后重新启用"
            );
        }
        rules::validate(&state.config)?;
        let (network, snapshot) =
            platform::inspect(self.paths.sandbox, state.network.policy.clone());
        network.check()?;
        if first.is_some() {
            ensure!(
                state.network.targets == network.targets
                    && state.network.summary == network.summary,
                "网卡或上游已变更，请刷新网卡列表后确认"
            );
        }
        self.note("网卡", &network.summary);
        state.network = network;
        state.snapshot = snapshot;
        let addresses = if self.paths.sandbox {
            vec!["127.0.0.1:0".parse()?]
        } else {
            vec!["127.0.0.1:53".parse()?, "[::1]:53".parse()?]
        };
        let (profile, pool) = state.routing();
        let (profile, probe) = with_probe(profile);
        self.logs.set_enabled(state.logging);
        let server = Server::start_with_logs(&addresses, profile, pool.clone(), self.logs.clone())
            .context("DNS 监听失败，请检查端口是否占用")?;
        for addr in server.addrs() {
            probe_dns(*addr, &probe)
                .with_context(|| format!("本地 DNS 自检失败，监听地址 {addr}"))?;
            self.note("监听", format!("{addr} 的 UDP 和 TCP 自检通过"));
        }
        if !self.paths.sandbox {
            crate::dns::check_upstream(&pool)?;
            self.note("上游", "根域 NS 查询通过");
        }
        self.commit(state.clone())?;
        self.server = Some(server);
        let change = (|| -> Result<()> {
            let total = state
                .snapshot
                .as_ref()
                .map_or(0, platform::Snapshot::len_total);
            for n in 1..=total {
                // Commit before each write. Recovery skips untouched interfaces
                // but includes the current one even if only IPv4 was changed.
                state.snapshot.as_mut().unwrap().mark_attempt(n);
                self.commit(state.clone())?;
                state.snapshot.as_ref().unwrap().apply_next()?;
                self.note("网卡", format!("已设置回环 DNS（{n}/{total}）"));
            }
            if first.is_some() {
                self.paths.replace(&state.original, &state.baseline)?;
                self.note("Hosts", "已备份原文件并写入基础模板");
            }
            self.flush();
            if !self.paths.sandbox {
                verify_system(&probe, &state.network)?;
                self.note("系统解析", "系统解析器验证通过");
            }
            self.server
                .as_ref()
                .unwrap()
                .update(state.routing().0, pool)?;
            state.phase = Phase::Active;
            self.commit(state)
        })();
        if let Err(e) = change {
            self.events.push(SystemLog::new(
                "警告",
                "回滚",
                "接管未通过，开始恢复此前设置",
            ));
            if let Err(r) = self.recover() {
                bail!("接管失败 {e:#}，恢复失败 {r:#}")
            }
            self.note("回滚", "已恢复此前设置");
            bail!("接管失败，已回滚。{e:#}")
        }
        Ok(())
    }
    fn save(&mut self, config: Config) -> Result<()> {
        rules::validate(&config)?;
        let mut state = self.state.clone().context("请先接管")?;
        ensure!(
            matches!(state.phase, Phase::Active | Phase::Paused),
            "存在未完成的恢复操作"
        );
        let old = state.routing();
        state.config = config;
        if let Some(server) = &self.server {
            let (profile, pool) = state.routing();
            if !self.paths.sandbox && old.1 != pool {
                crate::dns::check_upstream(&pool)?;
            }
            server.update(profile, pool)?;
        }
        if let Err(e) = self.commit(state) {
            if let Some(server) = &self.server {
                server.update(old.0, old.1)?;
            }
            return Err(e);
        }
        if self.server.is_some() {
            self.flush()
        }
        Ok(())
    }
    pub fn handle(&mut self, request: Request) -> Result<Vec<u8>> {
        self.events.clear();
        match request.action {
            Action::Logs => Ok(serde_json::to_vec(&self.logs.list())?),
            Action::ClearLogs => {
                self.logs.clear();
                Ok(Vec::new())
            }
            Action::Pulse => {
                let revision = self.state.as_ref().map_or(0, |s| s.revision);
                let external = self.state.as_ref().is_some_and(|s| {
                    !self
                        .paths
                        .read()
                        .is_ok_and(|text| matches_baseline(&text, &s.baseline))
                });
                Ok(serde_json::to_vec(&(
                    revision,
                    self.server.is_some(),
                    external,
                    self.logs.counters(),
                ))?)
            }
            _ => Ok(serde_json::to_vec(&self.dispatch(request)?)?),
        }
    }
    pub fn dispatch(&mut self, request: Request) -> Result<View> {
        if !matches!(request.action, Action::Status | Action::Shutdown) {
            ensure!(
                request.revision == self.state.as_ref().map_or(0, |s| s.revision),
                "配置已变更，请重新打开应用"
            );
        }
        match request.action {
            Action::Status => {}
            Action::Logs | Action::ClearLogs | Action::Pulse => bail!("无效的状态请求"),
            Action::Logging(on) => {
                let mut state = self.state.clone().context("尚未接管")?;
                state.logging = on;
                self.commit(state)?;
                self.logs.set_enabled(on);
            }
            Action::Takeover {
                original,
                baseline,
                network,
                logging,
            } => {
                ensure!(self.state.is_none(), "已接管");
                let mut view = preview(&self.paths, network)?;
                view.logging = logging;
                ensure!(
                    view.original == original && view.baseline == baseline,
                    "系统配置已变更，请重新打开后确认"
                );
                self.enable(Some(view))?;
            }
            Action::Enable(on) => {
                if on && self.server.is_none() {
                    self.enable(None)?
                }
                if !on {
                    self.recover()?
                }
            }
            Action::ReloadAdapters => {
                let s = self.state.as_mut().context("尚未接管")?;
                ensure!(s.phase == Phase::Paused, "请先暂停接管");
                s.network = platform::inspect(self.paths.sandbox, s.network.policy.clone()).0;
            }
            Action::SetPolicy(policy) => {
                let mut s = self.state.clone().context("尚未接管")?;
                ensure!(
                    s.phase == Phase::Paused && self.server.is_none(),
                    "请先暂停，再更改网卡接管策略"
                );
                let (network, _) = platform::inspect(self.paths.sandbox, policy);
                network.validate_preference()?;
                s.network = network;
                self.commit(s)?;
            }
            Action::Save(config) => self.save(config)?,
            Action::Undo => {
                let mut state = self.state.clone().context("尚未接管")?;
                let current = self.paths.read()?;
                ensure!(
                    matches_baseline(&current, &state.baseline),
                    "hosts 已被其他程序修改，已阻止覆盖。请先保留外部更改并还原基线"
                );
                // Preserve the exact compare-before-replace check in recover().
                state.baseline = current;
                state.phase = Phase::Undoing;
                self.commit(state)?;
                self.recover()?;
            }
            Action::Shutdown => self.recover()?,
        }
        self.view()
    }
}

#[cfg(windows)]
pub(crate) mod adaptive;

fn with_probe(mut profile: Profile) -> (Profile, String) {
    let probe = format!("hm-{:016x}.test", rand::random::<u64>());
    profile.rules.push(crate::Rule {
        enabled: true,
        domain: probe.clone(),
        target: crate::Target::Ip(std::net::Ipv4Addr::new(192, 0, 2, 41).into()),
        comment: String::new(),
    });
    (profile, probe)
}
fn verify_system(probe: &str, network: &Network) -> Result<()> {
    let mut last = String::new();
    for i in 0..3 {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(350));
        }
        match (format!("{probe}."), 0).to_socket_addrs() {
            Ok(answers) => {
                let ips = answers.map(|a| a.ip()).collect::<Vec<_>>();
                if ips.contains(&std::net::Ipv4Addr::new(192, 0, 2, 41).into()) {
                    return Ok(());
                }
                last = ips
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                if last.is_empty() {
                    last = "无地址".into()
                }
            }
            Err(e) => last = e.to_string(),
        }
    }
    let other = network
        .adapters
        .iter()
        .filter(|a| a.reason.is_none() && !network.targets.contains(&a.id))
        .map(|a| a.name.clone())
        .collect::<Vec<_>>();
    let hint = if other.is_empty() {
        "检查系统 DNS 策略及 TUN 的 DNS 转发设置。".to_owned()
    } else {
        format!(
            "未选网卡（{}）也提供 DNS。请在「网卡接管」核对手动选择，或检查代理软件的 DNS 设置。",
            other.join("、")
        )
    };
    bail!("本机监听正常，但系统查询应返回 192.0.2.41，实际为 {last}。{hint}")
}

fn probe_dns(addr: SocketAddr, domain: &str) -> Result<()> {
    use hickory_proto::{
        op::{Message, Query},
        rr::{Name, RecordType},
    };
    let mut q = Message::new();
    q.set_id(rand::random())
        .add_query(Query::query(Name::from_ascii(domain)?, RecordType::A));
    let socket = UdpSocket::bind(if addr.is_ipv4() {
        "127.0.0.1:0"
    } else {
        "[::1]:0"
    })?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.connect(addr)?;
    let check = |buf: &[u8]| -> Result<()> {
        let reply = Message::from_vec(buf)?;
        ensure!(
            reply.id() == q.id()
                && reply
                    .answers()
                    .iter()
                    .any(|a| a.data().to_string() == "192.0.2.41"),
            "DNS 自检返回异常"
        );
        Ok(())
    };
    let bytes = q.to_vec()?;
    (|| -> Result<()> {
        socket.send(&bytes)?;
        let mut buf = [0; 512];
        let n = socket.recv(&mut buf)?;
        check(&buf[..n])
    })()
    .context("UDP 查询失败")?;
    (|| -> Result<()> {
        use std::io::{Read, Write};
        let timeout = Duration::from_secs(2);
        let mut tcp = std::net::TcpStream::connect_timeout(&addr, timeout)?;
        tcp.set_read_timeout(Some(timeout))?;
        tcp.set_write_timeout(Some(timeout))?;
        tcp.write_all(&(bytes.len() as u16).to_be_bytes())?;
        tcp.write_all(&bytes)?;
        let mut length = [0; 2];
        tcp.read_exact(&mut length)?;
        let mut answer = vec![0; u16::from_be_bytes(length) as usize];
        tcp.read_exact(&mut answer)?;
        check(&answer)
    })()
    .context("TCP 查询失败")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hosts_line_endings_allow_resume_but_external_rules_are_preserved() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let paths = Paths::new(Some(tmp.path()))?;
        let mut service = Service::open(paths.clone())?;
        service.enable(Some(service.view()?))?;
        service.recover()?;
        let baseline = service.view()?.baseline;
        let formatted = format!("{}\r\n", baseline.lines().collect::<Vec<_>>().join("\r\n"));
        fs::write(&paths.hosts, &formatted)?;
        assert!(!service.view()?.network.summary.contains("外部修改"));
        service.enable(None)?;
        assert_eq!(paths.read()?, formatted);
        service.recover()?;
        let conflict = format!("{formatted}192.0.2.10 example.test\n");
        fs::write(&paths.hosts, &conflict)?;
        assert!(service.view()?.network.summary.contains("外部修改"));
        assert!(service.enable(None).is_err());
        assert_eq!(paths.read()?, conflict);
        Ok(())
    }

    #[test]
    fn stale_preview_does_not_overwrite_changes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = Paths::new(Some(tmp.path()))?;
        let mut s = Service::open(p.clone())?;
        let v = s.view()?;
        fs::write(&p.hosts, "# external")?;
        let action = Action::Takeover {
            original: v.original,
            baseline: v.baseline,
            network: v.network,
            logging: false,
        };
        assert!(
            s.dispatch(Request {
                revision: 0,
                action
            })
            .is_err()
        );
        assert_eq!(p.read()?, "# external");
        assert!(!p.dir.join("journal.json").exists());
        Ok(())
    }
    #[test]
    fn stale_selection_is_rejected_before_migration() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = Paths::new(Some(tmp.path()))?;
        let mut s = Service::open(p.clone())?;
        let mut v = s.view()?;
        v.network.targets.pop();
        let original = v.original.clone();
        assert!(s.enable(Some(v)).is_err());
        assert_eq!(p.read()?, original);
        assert!(!p.dir.join("journal.json").exists());
        Ok(())
    }

    #[test]
    fn service_enforces_paused_policy_edits_and_reloads_saved_ids() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = Paths::new(Some(tmp.path()))?;
        let mut s = Service::open(p.clone())?;
        s.enable(Some(s.view()?))?;
        let policy = Policy::Manual(vec!["virtual".into()]);
        let change = |revision| Request {
            revision,
            action: Action::SetPolicy(policy.clone()),
        };
        assert!(s.dispatch(change(s.view()?.revision)).is_err());
        s.recover()?;
        let paused = s.view()?;
        assert!(
            s.dispatch(Request {
                revision: paused.revision,
                action: Action::SetPolicy(Policy::Manual(vec!["vpn".into()]))
            })
            .is_err()
        );
        s.dispatch(change(paused.revision))?;
        drop(s);
        let v = Service::open(p)?.view()?;
        assert_eq!(v.network.policy, policy);
        assert_eq!(v.network.targets, ["virtual"]);
        assert!(!v.enabled);
        Ok(())
    }

    #[test]
    fn unfinished_journal_rolls_back_and_single_instance_lock_works() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let p = Paths::new(Some(tmp.path()))?;
        let mut s = Service::open(p.clone())?;
        assert!(Service::open(p.clone()).is_err());
        let v = s.view()?;
        s.commit(Journal {
            revision: 0,
            original: v.original.clone(),
            baseline: v.baseline.clone(),
            config: v.config,
            snapshot: None,
            network: v.network.clone(),
            phase: Phase::Migrating,
            logging: v.logging,
        })?;
        p.replace(&v.original, &v.baseline)?;
        drop(s);
        let recovered = Service::open(p.clone())?;
        assert!(!recovered.view()?.managed);
        assert_eq!(p.read()?, v.original);
        Ok(())
    }
    #[test]
    fn upstream_policy_does_not_merge_pools() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut s = Service::open(Paths::new(Some(tmp.path()))?)?;
        s.enable(Some(s.view()?))?;
        let mut v = s.view()?;
        v.config.upstreams.push("192.0.2.2:53".parse()?);
        s.save(v.config.clone())?;
        assert_eq!(s.state.as_ref().unwrap().routing().1, v.config.upstreams);
        v.config.profiles[0].upstreams.push("192.0.2.3:53".parse()?);
        s.save(v.config.clone())?;
        assert_eq!(
            s.state.as_ref().unwrap().routing().1,
            v.config.profiles[0].upstreams
        );
        assert!(
            s.dispatch(Request {
                revision: v.revision,
                action: Action::Enable(false)
            })
            .is_err()
        );
        s.recover()
    }
}
