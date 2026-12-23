//! The journal is written before any system changes. A second process can
//! replay it without a running UI, IPC channel or DNS resolver.
use crate::{
    Config, Profile,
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
    Takeover {
        original: String,
        baseline: String,
        network: Network,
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
}

pub fn import(original: &str, baseline: &str) -> rules::Report {
    let mut report = rules::parse(original);
    let base = rules::parse(baseline);
    for i in (0..report.rules.len()).rev() {
        let r = &report.rules[i];
        if base
            .rules
            .iter()
            .any(|b| b.ip == r.ip && b.domain == r.domain)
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
            _lock: lock,
        };
        if let Some(s) = service.state.as_mut()
            && s.phase == Phase::Paused
        {
            s.network = platform::inspect(service.paths.sandbox, s.network.policy.clone()).0;
        }
        service.recover()?;
        Ok(service)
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
        if self.paths.read().ok().as_ref() != Some(&s.baseline) {
            network.summary.push_str(" · hosts 已被外部修改")
        }
        Ok(View {
            revision: s.revision,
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
                snapshot: None,
                network: v.network.clone(),
            }
        } else {
            let mut s = self.state.clone().context("请先接管系统 Hosts")?;
            ensure!(s.phase == Phase::Paused, "请先恢复上一次操作");
            s.phase = Phase::Active;
            s
        };
        let expected = if first.is_some() {
            &state.original
        } else {
            &state.baseline
        };
        ensure!(
            self.paths.read()? == *expected,
            "hosts 内容已变化，请重新检查"
        );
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
        state.network = network;
        state.snapshot = snapshot;
        let addresses = if self.paths.sandbox {
            vec!["127.0.0.1:0".parse()?]
        } else {
            vec!["127.0.0.1:53".parse()?, "[::1]:53".parse()?]
        };
        let (mut profile, pool) = state.routing();
        let probe = format!("hm-{:016x}.test", rand::random::<u64>());
        profile.rules.push(crate::Rule {
            enabled: true,
            domain: probe.clone(),
            ip: "192.0.2.41".parse()?,
            comment: String::new(),
        });
        let server = Server::start(&addresses, profile, pool.clone())
            .context("DNS 监听失败，请检查端口是否占用")?;
        for addr in server.addrs() {
            probe_dns(*addr, &probe)?;
        }
        if !self.paths.sandbox {
            crate::dns::check_upstream(&pool)?;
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
            }
            if first.is_some() {
                self.paths.replace(&state.original, &state.baseline)?;
            }
            self.flush();
            if !self.paths.sandbox {
                let resolved = (format!("{probe}."), 0).to_socket_addrs()?;
                ensure!(
                    resolved
                        .into_iter()
                        .any(|s| s.ip() == std::net::Ipv4Addr::new(192, 0, 2, 41)),
                    "系统解析验证未通过"
                );
            }
            self.server
                .as_ref()
                .unwrap()
                .update(state.routing().0, pool)?;
            state.phase = Phase::Active;
            self.commit(state)
        })();
        if let Err(e) = change {
            if let Err(r) = self.recover() {
                bail!("接管失败 {e:#}，恢复失败 {r:#}")
            }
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
    pub fn dispatch(&mut self, request: Request) -> Result<View> {
        if !matches!(request.action, Action::Status | Action::Shutdown) {
            ensure!(
                request.revision == self.state.as_ref().map_or(0, |s| s.revision),
                "配置已变更，请重新打开应用"
            );
        }
        match request.action {
            Action::Status => {}
            Action::Takeover {
                original,
                baseline,
                network,
            } => {
                ensure!(self.state.is_none(), "已接管");
                let view = preview(&self.paths, network)?;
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
                ensure!(
                    self.paths.read()? == state.baseline,
                    "hosts 已被其他程序修改，已阻止覆盖。请先保留外部更改并还原基线"
                );
                state.phase = Phase::Undoing;
                self.commit(state)?;
                self.recover()?;
            }
            Action::Shutdown => self.recover()?,
        }
        self.view()
    }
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
    socket.send(&q.to_vec()?)?;
    let mut buf = [0; 512];
    let n = socket.recv(&mut buf)?;
    let reply = Message::from_vec(&buf[..n])?;
    ensure!(
        reply.id() == q.id()
            && reply
                .answers()
                .iter()
                .any(|a| a.data().to_string() == "192.0.2.41"),
        "DNS 自检失败"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
