use crate::{
    Config, QueryLog, Settings, Stats, SystemLog,
    files::Paths,
    ipc,
    platform::{self, Adapter, Network, Policy},
    rules,
    service::{self, Action, Request, Service, View},
    system_log::History,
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
    pub settings: Settings,
    pub stats: Stats,
    pub logs: Vec<QueryLog>,
    pub system_logs: Vec<SystemLog>,
    pub managed: bool,
    pub enabled: bool,
    pub sandbox: bool,
    pub report: rules::Report,
    pub baseline: String,
    pub original: String,
    pub network: String,
    pub proxy: Option<SocketAddr>,
    pub defaults: Vec<SocketAddr>,
    pub issue: Option<String>,
    pub policy: Policy,
    pub adapters: Vec<Adapter>,
    pub targets: Vec<String>,
    pub listeners: Vec<SocketAddr>,
    revision: u64,
    dir: PathBuf,
}

fn on_off(value: bool) -> &'static str {
    if value { "开启" } else { "关闭" }
}

impl Manager {
    fn new(dir: PathBuf, sandbox: bool, v: View) -> Self {
        let report = service::import(&v.original, &v.baseline);
        let mut stats = Stats::default();
        stats.sample(v.counters);
        Self {
            settings: Settings {
                logging: v.logging,
                ..Settings::default()
            },
            stats,
            logs: vec![],
            system_logs: vec![],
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
            proxy: v.network.proxy,
            defaults: v.network.defaults,
            issue: v.network.issue,
            listeners: v.listeners,
        }
    }
    fn history(&self) -> History {
        History::new(&self.dir, self.sandbox)
    }
    pub fn load_system_logs(&mut self) -> Result<()> {
        self.system_logs = self.history().read()?;
        Ok(())
    }
    pub fn clear_system_logs(&mut self) -> Result<()> {
        self.history().clear()?;
        self.system_logs.clear();
        Ok(())
    }
    pub(crate) fn event(&self, level: &str, source: &str, message: impl AsRef<str>) {
        self.history()
            .append(&[SystemLog::new(level, source, message)]);
    }
    fn upstream_summary(&self) -> String {
        let profile = &self.config.profiles[self.config.active];
        let (mode, pool) = if !profile.upstreams.is_empty() {
            ("当前配置", &profile.upstreams)
        } else if !self.config.upstreams.is_empty() {
            ("全局", &self.config.upstreams)
        } else {
            return format!("自动读取网卡 DNS · {}", self.network);
        };
        format!(
            "{mode}上游 · {}",
            pool.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" → ")
        )
    }
    fn settings_path(&self) -> PathBuf {
        self.dir.join(if self.sandbox {
            "sandbox-settings.json"
        } else {
            "settings.json"
        })
    }
    fn restore_settings(&mut self) -> Result<()> {
        let file = self.settings_path();
        if file.try_exists()? {
            let saved: Settings = serde_json::from_slice(&std::fs::read(file)?)?;
            self.settings.tray = saved.tray;
            self.settings.auto_update = saved.auto_update;
            if !self.managed {
                self.settings.logging = saved.logging;
            }
        }
        self.settings.autostart = !self.sandbox && crate::autostart::enabled().unwrap_or(false);
        Ok(())
    }
    pub fn save_settings(&mut self, next: Settings) -> Result<()> {
        ensure!(!self.sandbox || !next.autostart, "沙箱无法启用登录自启");
        let old = self.settings.clone();
        let update_startup = next.autostart != old.autostart;
        if update_startup {
            crate::autostart::set(next.autostart)?
        }
        let file = self.settings_path();
        let save = (|| -> Result<()> {
            crate::files::atomic_write(&file, &serde_json::to_vec(&next)?)?;
            if self.managed && next.logging != old.logging {
                self.perform(Action::Logging(next.logging))?;
            }
            Ok(())
        })();
        if let Err(e) = save {
            if update_startup {
                crate::autostart::set(old.autostart)?;
            }
            crate::files::atomic_write(&file, &serde_json::to_vec(&old)?)?;
            return Err(e);
        }
        self.settings = next;
        self.event(
            "信息",
            "设置",
            format!(
                "已保存设置 · 托盘{}，登录自启{}，查询日志{}",
                on_off(self.settings.tray),
                on_off(self.settings.autostart),
                on_off(self.settings.logging)
            ),
        );
        if !self.settings.logging {
            self.logs.clear();
        }
        Ok(())
    }
    fn read_service(&self, action: Action) -> Result<Vec<u8>> {
        let payload = serde_json::to_vec(&Request {
            revision: self.revision,
            action,
        })?;
        ipc::request(&self.dir, self.sandbox, false, &payload)
    }
    pub fn load_logs(&mut self) -> Result<()> {
        self.logs = if self.managed && self.settings.logging {
            serde_json::from_slice(&self.read_service(Action::Logs)?)?
        } else {
            vec![]
        };
        Ok(())
    }
    pub fn clear_logs(&mut self) -> Result<()> {
        if self.managed {
            self.read_service(Action::ClearLogs)?;
        }
        self.logs.clear();
        Ok(())
    }
    fn replace_view(&mut self, view: View) {
        let mut next = Self::new(self.dir.clone(), self.sandbox, view);
        next.settings.tray = self.settings.tray;
        next.settings.autostart = self.settings.autostart;
        if !next.managed {
            next.settings.logging = self.settings.logging;
        }
        if next.managed && next.settings.logging {
            next.logs = std::mem::take(&mut self.logs);
        }
        next.system_logs = std::mem::take(&mut self.system_logs);
        *self = next;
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
        self.proxy = n.proxy;
        self.defaults = n.defaults;
        self.issue = n.issue;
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
            self.event("信息", "网卡", format!("已保存选择 · {}", self.network));
        }
        Ok(())
    }
    fn data_dir(sandbox: Option<&Path>) -> Result<PathBuf> {
        Ok(match sandbox {
            Some(path) => path.canonicalize()?,
            None => directories::ProjectDirs::from("org", "HostsManager", "HostsManager")
                .context("无法确定用户数据目录")?
                .data_local_dir()
                .to_owned(),
        })
    }
    pub fn open(sandbox: Option<&Path>) -> Result<Self> {
        let paths = Paths::new(sandbox)?;
        let dir = Self::data_dir(sandbox)?;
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
        let mut manager = Self::new(dir, paths.sandbox, view);
        manager.restore_settings()?;
        Ok(manager)
    }
    pub fn refresh(&mut self) -> Result<bool> {
        let previous_settings = self.settings.clone();
        self.restore_settings()?;
        let settings_changed = self.settings != previous_settings;
        let bytes = match self.read_service(Action::Pulse) {
            Ok(b) => b,
            Err(e) if e.to_string() == "后台服务未运行" => {
                if !self.managed {
                    let policy = Self::preferred(&self.dir, self.sandbox)?;
                    if policy != self.policy {
                        self.set_network(platform::inspect(self.sandbox, policy).0);
                        return Ok(true);
                    }
                    return Ok(settings_changed);
                }
                let changed = self.enabled || !self.network.starts_with("后台已退出");
                if changed {
                    self.event("警告", "服务", "后台已退出，请检查 DNS 恢复状态");
                }
                self.enabled = false;
                self.listeners.clear();
                self.network = "后台已退出，请重新打开并检查恢复状态".into();
                return Ok(changed);
            }
            Err(e) => return Err(e),
        };
        let (revision, enabled, external, counters): (u64, bool, bool, (u64, u64, u64)) =
            serde_json::from_slice(&bytes)?;
        self.stats.sample(counters);
        if revision == self.revision
            && enabled == self.enabled
            && external == self.network.ends_with("hosts 已被外部修改")
        {
            return Ok(settings_changed);
        }
        if external && !self.network.ends_with("hosts 已被外部修改") {
            self.event("警告", "Hosts", "检测到 hosts 文件被外部修改");
        }
        let view: View = serde_json::from_slice(&self.read_service(Action::Status)?)?;
        if self.issue != view.network.issue {
            if let Some(message) = &view.network.issue {
                self.event("警告", "网络切换", message)
            } else {
                self.event("信息", "网络切换", "网卡状态已恢复")
            }
        }
        if self.enabled && view.enabled && self.network != view.network.summary {
            self.event("信息", "网络切换", &view.network.summary);
        }
        self.replace_view(view);
        Ok(true)
    }
    fn perform(&mut self, action: Action) -> Result<()> {
        let (source, op) = match &action {
            Action::Takeover { .. } => ("接管", "接管系统 Hosts"),
            Action::Enable(true) => ("服务", "启用本地 DNS"),
            Action::Enable(false) => ("服务", "暂停本地 DNS"),
            Action::Save(config) if self.config.active != config.active => ("配置", "切换激活配置"),
            Action::Save(_) => ("配置", "保存配置"),
            Action::SetPolicy(_) => ("网卡", "保存网卡选择"),
            Action::ReloadAdapters => ("网卡", "刷新网卡列表"),
            Action::Undo => ("接管", "撤销接管"),
            Action::Logging(_) => ("设置", "更新查询日志开关"),
            _ => bail!("无效的修改请求"),
        };
        let routing = matches!(
            action,
            Action::Takeover { .. } | Action::Enable(true) | Action::Save(_)
        );
        let mut events = vec![SystemLog::new("信息", source, format!("开始{op}"))];
        let result = (|| -> Result<()> {
            let payload = serde_json::to_vec(&service::ClientRequest {
                diagnostics: true,
                request: Request {
                    revision: self.revision,
                    action,
                },
            })?;
            let bytes = ipc::request(&self.dir, self.sandbox, true, &payload)?;
            // An already running older daemon ignores the optional diagnostics flag.
            // Decode its original reply without retrying the system change.
            let view = match serde_json::from_slice::<service::Operation>(&bytes) {
                Ok(reply) => {
                    events.extend(reply.events);
                    reply.result.map_err(anyhow::Error::msg)?
                }
                Err(_) => serde_json::from_slice::<View>(&bytes)?,
            };
            self.replace_view(view);
            if routing && self.enabled {
                events.push(SystemLog::new("信息", "上游", self.upstream_summary()));
            }
            Ok(())
        })();
        events.push(match &result {
            Ok(()) => SystemLog::new("信息", source, format!("{op}完成")),
            Err(e) => SystemLog::new("错误", source, format!("{op}失败，{e:#}")),
        });
        self.history().append(&events);
        result
    }
    pub fn takeover(&mut self) -> Result<()> {
        ensure!(!self.network.starts_with("暂不可接管"), "{}", self.network);
        self.perform(Action::Takeover {
            logging: self.settings.logging,
            original: self.original.clone(),
            baseline: self.baseline.clone(),
            network: Network {
                summary: self.network.clone(),
                policy: self.policy.clone(),
                targets: self.targets.clone(),
                adapters: vec![],
                ..Network::default()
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
        self.event("信息", "服务", "后台服务已确认停止请求");
        Ok(())
    }
}

fn daemon(port: u16, root: Option<&Path>) -> Result<()> {
    let paths = Paths::new(root)?;
    let service = std::sync::Mutex::new(Service::open(paths)?);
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
    let result = std::thread::scope(|scope| {
        #[cfg(windows)]
        let (stop, wait) = std::sync::mpsc::channel();
        #[cfg(windows)]
        if root.is_none() {
            let shared = &service;
            scope.spawn(move || service::adaptive::monitor(shared, wait));
        }
        #[cfg(not(windows))]
        let _ = scope;
        let result = ipc::serve(port, |payload| {
            let mut service = service
                .lock()
                .map_err(|_| anyhow::anyhow!("后台运行异常"))?;
            let client: service::ClientRequest = serde_json::from_slice(payload)?;
            let req = client.request;
            if matches!(req.action, Action::Shutdown) {
                service.recover()?;
                return Ok(ipc::SHUTDOWN.to_vec());
            }
            if client.diagnostics {
                service.operation(req)
            } else {
                service.handle(req)
            }
        });
        #[cfg(windows)]
        drop(stop);
        result
    });
    let mut service = service.into_inner().unwrap_or_else(|e| e.into_inner());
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

mod cli;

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
    cli::run(args)
}

#[cfg(feature = "desktop")]
fn launch_desktop(sandbox: Option<&Path>, action: &str) -> Result<()> {
    #[cfg(all(windows, feature = "desktop"))]
    {
        use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        // Only detach a private console created by Explorer.
        let mut ids = [0; 2];
        unsafe {
            if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
                FreeConsole();
            }
        }
    }
    let manager = Manager::open(sandbox)?;
    manager.event(
        "信息",
        "桌面",
        if action == "--show-logs" {
            "已打开日志窗口"
        } else if manager.sandbox {
            "已打开沙箱"
        } else {
            "已启动 Hosts Manager"
        },
    );
    if manager.enabled {
        manager.event(
            "信息",
            "服务",
            format!(
                "已连接本地 DNS · {}",
                manager
                    .listeners
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        );
        manager.event("信息", "上游", manager.upstream_summary());
    } else if manager.network.starts_with("暂不可接管") {
        manager.event("警告", "网卡", &manager.network);
    }
    crate::desktop::run(
        manager,
        action == "--background",
        action == "--show-logs",
        matches!(action, "--show-logs" | "--window"),
    );
    Ok(())
}
