use crate::{
    Config,
    files::Paths,
    ipc,
    platform::{self, Adapter, Network, Policy},
    rules,
    service::{self, Action, Request, Service, View},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone)]
pub struct Manager {
    pub config: Config,
    pub managed: bool,
    pub enabled: bool,
    pub sandbox: bool,
    pub report: rules::Report,
    pub baseline: String,
    pub original: String,
    pub network: String,
    pub policy: Policy,
    pub adapters: Vec<Adapter>,
    pub targets: Vec<String>,
    pub listeners: Vec<SocketAddr>,
    revision: u64,
    dir: PathBuf,
}

impl Manager {
    fn new(dir: PathBuf, sandbox: bool, v: View) -> Self {
        let report = service::import(&v.original, &v.baseline);
        Self {
            dir,
            sandbox,
            report,
            config: v.config,
            managed: v.managed,
            enabled: v.enabled,
            original: v.original,
            baseline: v.baseline,
            revision: v.revision,
            policy: v.network.policy,
            adapters: v.network.adapters,
            targets: v.network.targets,
            network: v.network.summary,
            listeners: v.listeners,
        }
    }
    fn preference(dir: &Path, sandbox: bool) -> PathBuf {
        dir.join(if sandbox {
            "sandbox-adapters.json"
        } else {
            "adapters.json"
        })
    }
    fn preferred(dir: &Path, sandbox: bool) -> Result<Policy> {
        let path = Self::preference(dir, sandbox);
        if !path.try_exists()? {
            return Ok(Policy::Smart);
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }
    fn set_network(&mut self, n: Network) {
        self.network = n.summary;
        self.targets = n.targets;
        self.policy = n.policy;
        self.adapters = n.adapters;
    }
    pub fn reload_adapters(&mut self) -> Result<()> {
        ensure!(!self.enabled, "请先暂停接管");
        if self.managed {
            return self.perform(Action::ReloadAdapters);
        }
        let net = platform::inspect(self.sandbox, self.policy.clone()).0;
        self.set_network(net);
        Ok(())
    }
    pub fn save_policy(&mut self, policy: Policy) -> Result<()> {
        ensure!(!self.enabled, "请先暂停接管");
        if self.managed {
            self.perform(Action::SetPolicy(policy))?;
        } else {
            let (net, _) = platform::inspect(self.sandbox, policy);
            net.validate_preference()?;
            crate::files::atomic_write(
                &Self::preference(&self.dir, self.sandbox),
                &serde_json::to_vec(&net.policy)?,
            )?;
            self.set_network(net);
        }
        Ok(())
    }
    pub fn open(sandbox: Option<&Path>) -> Result<Self> {
        let paths = Paths::new(sandbox)?;
        let dir = match sandbox {
            Some(path) => path.canonicalize()?,
            None => directories::ProjectDirs::from("org", "HostsManager", "HostsManager")
                .context("无法确定用户数据目录")?
                .data_local_dir()
                .to_owned(),
        };
        let req = serde_json::to_vec(&Request {
            revision: 0,
            action: Action::Status,
        })?;
        let saved = paths.dir.join("journal.json").try_exists().unwrap_or(true);
        let mut view: View = match ipc::request(&dir, paths.sandbox, saved, &req) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if !saved && e.to_string() == "后台服务未运行" => {
                service::preview(&paths, Network::default())?
            }
            Err(e) => return Err(e),
        };
        if !view.managed {
            let policy = Self::preferred(&dir, paths.sandbox)?;
            view.network = platform::inspect(paths.sandbox, policy).0;
        }
        Ok(Self::new(dir, paths.sandbox, view))
    }
    pub fn refresh(&mut self) -> Result<bool> {
        if !self.managed {
            return Ok(false);
        }
        let req = serde_json::to_vec(&Request {
            revision: self.revision,
            action: Action::Status,
        })?;
        let bytes = match ipc::request(&self.dir, self.sandbox, false, &req) {
            Ok(b) => b,
            Err(e) if e.to_string() == "后台服务未运行" => {
                let changed = self.enabled || !self.network.starts_with("后台已退出");
                self.enabled = false;
                self.listeners.clear();
                self.network = "后台已退出，请重新打开并检查恢复状态".into();
                return Ok(changed);
            }
            Err(e) => return Err(e),
        };
        let view: View = serde_json::from_slice(&bytes)?;
        if view.revision == self.revision
            && view.enabled == self.enabled
            && view.network.summary == self.network
            && view.network.adapters == self.adapters
        {
            return Ok(false);
        }
        *self = Self::new(self.dir.clone(), self.sandbox, view);
        Ok(true)
    }
    fn perform(&mut self, action: Action) -> Result<()> {
        let payload = serde_json::to_vec(&Request {
            revision: self.revision,
            action,
        })?;
        let bytes = ipc::request(&self.dir, self.sandbox, true, &payload)?;
        *self = Self::new(
            self.dir.clone(),
            self.sandbox,
            serde_json::from_slice(&bytes)?,
        );
        Ok(())
    }
    pub fn takeover(&mut self) -> Result<()> {
        ensure!(!self.network.starts_with("暂不可接管"), "{}", self.network);
        self.perform(Action::Takeover {
            original: self.original.clone(),
            baseline: self.baseline.clone(),
            network: Network {
                summary: self.network.clone(),
                policy: self.policy.clone(),
                targets: self.targets.clone(),
                adapters: vec![],
            },
        })
    }
    pub fn set_enabled(&mut self, enabled: bool) -> Result<()> {
        self.perform(Action::Enable(enabled))
    }
    pub fn save(&mut self, config: Config) -> Result<()> {
        rules::validate(&config)?;
        self.perform(Action::Save(config))
    }
    pub fn undo(&mut self) -> Result<()> {
        let policy = self.policy.clone();
        crate::files::atomic_write(
            &Self::preference(&self.dir, self.sandbox),
            &serde_json::to_vec(&policy)?,
        )?;
        self.perform(Action::Undo)?;
        self.set_network(platform::inspect(self.sandbox, policy).0);
        Ok(())
    }
    pub fn shutdown(&self) -> Result<()> {
        let req = serde_json::to_vec(&Request {
            revision: self.revision,
            action: Action::Shutdown,
        })?;
        ensure!(
            ipc::request(&self.dir, self.sandbox, false, &req)? == ipc::SHUTDOWN,
            "停止失败"
        );
        Ok(())
    }
}

fn daemon(port: u16, root: Option<&Path>) -> Result<()> {
    let paths = Paths::new(root)?;
    let mut service = Service::open(paths)?;
    // A pipe survives normal desktop closure. Its EOF also signals an
    // ungraceful service death, when destructors cannot restore the network.
    let mut command = Command::new(env::current_exe()?);
    command.arg("__guard");
    if let Some(dir) = root {
        command.arg(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut guard = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let result = ipc::serve(port, |payload| {
        let req: Request = serde_json::from_slice(payload)?;
        if matches!(req.action, Action::Shutdown) {
            service.recover()?;
            return Ok(ipc::SHUTDOWN.to_vec());
        }
        Ok(serde_json::to_vec(&service.dispatch(req)?)?)
    });
    let restored = service.recover();
    drop(service);
    if restored.is_ok() {
        use std::io::Write;
        let _ = guard.stdin.as_mut().unwrap().write_all(b"Q");
    }
    let _ = guard.wait();
    restored?;
    result
}

pub fn entry() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let mode = args
        .peek()
        .and_then(|a| a.to_str())
        .unwrap_or("")
        .to_string();
    if mode == "__serve" {
        args.next();
        let port = args.next().context("缺少端口")?.to_string_lossy().parse()?;
        return daemon(port, args.next().as_deref().map(Path::new));
    }
    if mode == "__guard" {
        args.next();
        let mut flag = [0u8];
        if std::io::stdin().read_exact(&mut flag).is_err() || flag[0] != b'Q' {
            let paths = Paths::new(args.next().as_deref().map(Path::new))?;
            for i in 0..8 {
                match Service::open(paths.clone()) {
                    Ok(_) => return Ok(()),
                    Err(e) if i == 7 => return Err(e),
                    _ => std::thread::sleep(std::time::Duration::from_millis(300)),
                }
            }
        }
        return Ok(());
    }
    let sandbox = if mode == "--sandbox" {
        args.next();
        Some(PathBuf::from(
            args.next().context("--sandbox 需要独立目录")?,
        ))
    } else {
        None
    };
    let action = args
        .next()
        .unwrap_or_default()
        .into_string()
        .map_err(|_| anyhow::anyhow!("无效参数"))?;
    if matches!(action.as_str(), "help" | "-h" | "--help") {
        println!(
            "hosts-manager [--sandbox DIR] [status | adapters smart | adapters manual ID... | takeover --confirm | enable | disable | undo --confirm | export | import FILE | shutdown | recover]"
        );
        return Ok(());
    }
    if action == "recover" {
        let _ = Service::open(Paths::new(sandbox.as_deref())?)?;
        println!("已检查并恢复未完成的接管操作");
        return Ok(());
    }
    let mut manager = Manager::open(sandbox.as_deref())?;
    match action.as_str() {
        "" => {
            #[cfg(feature = "desktop")]
            crate::desktop::run(manager);
            #[cfg(not(feature = "desktop"))]
            bail!("请使用 desktop 特性构建，或传入 status");
            #[cfg(feature = "desktop")]
            return Ok(());
        }
        "status" => {}
        "adapters" => {
            let mode = args.next().context("请指定 smart 或 manual")?;
            let ids = args
                .map(|v| v.into_string().map_err(|_| anyhow::anyhow!("无效网卡标识")))
                .collect::<Result<Vec<_>>>()?;
            let policy = match mode.to_str() {
                Some("smart") if ids.is_empty() => Policy::Smart,
                Some("manual") => Policy::Manual(ids),
                _ => bail!("用法 adapters smart 或 adapters manual ID..."),
            };
            manager.save_policy(policy)?;
        }
        "takeover" | "undo" => {
            ensure!(
                args.next().as_deref() == Some(std::ffi::OsStr::new("--confirm")),
                "请先核对 status，再附加 --confirm 确认"
            );
            if action == "undo" {
                manager.undo()?
            } else {
                manager.takeover()?
            }
        }
        "enable" | "disable" => manager.set_enabled(action == "enable")?,
        "shutdown" => return manager.shutdown(),
        "export" => {
            println!("{}", serde_json::to_string_pretty(&manager.config)?);
            return Ok(());
        }
        "import" => manager.save(serde_json::from_slice(&std::fs::read(
            args.next().context("缺少 JSON 路径")?,
        )?)?)?,
        _ => bail!("未知命令，使用 --help 查看用法"),
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "managed":manager.managed,"enabled":manager.enabled,"sandbox":manager.sandbox,"network":manager.network,
            "policy":manager.policy, "adapters":manager.adapters, "targets":manager.targets,
        "listeners":manager.listeners,"active":manager.config.profiles[manager.config.active].name,
            "rules":manager.config.profiles[manager.config.active].rules.len(),"errors":manager.report.errors,
            "baseline":manager.baseline
        }))?
    );
    Ok(())
}
