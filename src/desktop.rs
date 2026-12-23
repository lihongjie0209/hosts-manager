//! Desktop controller. The manager is moved into the executor while a system
//! operation is in flight, so there is only ever one writer.
mod adapters;
mod fields;
mod live;
mod navigation;
mod notices;
mod single;
mod updates;
mod views;
use crate::SystemLog;
use updates::{UpdateState, Updater};

use crate::{
    Config, Manager, Profile, QueryLog, Settings,
    platform::{Adapter, Policy},
};
use anyhow::{Result, ensure};
use gpui_kit::{
    component::{
        Theme, ThemeMode,
        input::{InputEvent, InputState, TextareaState},
    },
    *,
};

pub fn run(manager: Manager, background: bool, show_logs: bool, window_only: bool) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| {
                theme.primary = rgb(0x007c68).into();
                theme.ring = rgb(0x008771).into();
                theme.radius = px(7.);
                theme.primary_hover = rgb(0x006854).into();
                theme.primary_active = rgb(0x005748).into();
                theme.primary_foreground = rgb(0xffffff).into();
                theme.button_primary = theme.primary;
                theme.button_primary_hover = theme.primary_hover;
                theme.button_primary_active = theme.primary_active;
                theme.button_primary_foreground = theme.primary_foreground;
                theme.button_danger = rgb(0xb42318).into();
                theme.button_danger_hover = rgb(0x912018).into();
                theme.button_danger_active = rgb(0x7a271a).into();
                theme.button_danger_foreground = rgb(0xffffff).into();
            });
            cx.set_quit_mode(QuitMode::Explicit);
            cx.spawn(async move |cx| {
                use crate::tray::{Event, Tray};
                use std::time::{Duration, Instant};
                let updater = Updater::default();
                let mut previous_update = UpdateState::Idle;
                let mut hidden = Some(manager);
                let mut visible: Option<(AnyWindowHandle, Entity<Desktop>)> = None;
                let mut tray: Option<Tray> = None;
                let mut last = None;
                let mut network = notices::Watch::default();
                let mut show = !background;
                let mut error = None;
                let mut refresh = Instant::now();
                loop {
                    if visible.is_some() && cx.update(|cx| cx.windows().is_empty()) {
                        let (_, view) = visible.take().unwrap();
                        hidden = view.update(cx, |s, _| s.manager.take());
                        if tray.is_none() {
                            break;
                        }
                    }
                    let mut notice = None;
                    let current = updater.state();
                    let changed = current != previous_update;
                    let mut flags = |m: &Manager| {
                        if m.settings.auto_update && !m.sandbox && !window_only {
                            updater.start(true, None);
                        }
                        if changed {
                            match &current {
                                UpdateState::Available(v) => {
                                    m.event("信息", "更新", format!("发现 v{v}，请在设置中安装"))
                                }
                                UpdateState::Installed(v) => m.event(
                                    "信息",
                                    "更新",
                                    format!("已安装 v{v}，请完全退出后重新打开"),
                                ),
                                UpdateState::Failed(e) => m.event("警告", "更新", e),
                                _ => {}
                            }
                        }
                        if !window_only {
                            notice = network.poll(notices::NetworkState::read(m), Instant::now());
                        }
                        (m.settings.tray && !window_only, m.managed, m.enabled)
                    };
                    let state = match &visible {
                        Some((_, view)) => {
                            cx.update(|cx| view.read(cx).manager.as_ref().map(&mut flags))
                        }
                        None => hidden.as_ref().map(&mut flags),
                    };
                    if let Some((requested, managed, enabled)) = state {
                        if changed {
                            if let Some((_, view)) = &visible {
                                view.update(cx, |s, cx| {
                                    s.update = current.clone();
                                    cx.notify();
                                });
                            }
                            if let Some(t) = &tray
                                && let UpdateState::Available(v) = &current
                            {
                                t.notify(
                                    "Hosts Manager 有新版本",
                                    &format!("v{v} 已发布，请前往设置下载并安装。"),
                                );
                            }
                            previous_update = current.clone();
                        }
                        if last.map(|(t, _, _)| t) != Some(requested) {
                            tray = if requested {
                                Tray::start()
                                    .map_err(|e| {
                                        if background
                                            || last.is_some()
                                            || !cfg!(target_os = "linux")
                                        {
                                            error = Some(format!("无法启动托盘，{e:#}"));
                                        }
                                    })
                                    .ok()
                            } else {
                                None
                            };
                            if tray.is_none() {
                                show = true
                            }
                        }
                        if state != last
                            && let Some(t) = &tray
                        {
                            t.update(managed, enabled)
                        }
                        if !enabled
                            && last.is_some_and(|(_, _, was_enabled)| was_enabled)
                            && let Some((_, view)) = &visible
                        {
                            view.update(cx, |s, cx| {
                                if s.network_notice.take().is_some() {
                                    cx.notify()
                                }
                            });
                        }
                        if let Some((title, body)) = notice {
                            if let Some(t) = &tray {
                                t.notify(title, &body);
                            } else if let Some((_, view)) = &visible {
                                view.update(cx, |s, cx| {
                                    s.network_notice = s
                                        .manager
                                        .as_ref()
                                        .filter(|m| m.issue.is_none())
                                        .map(|_| format!("{title}。{body}"));
                                    cx.notify();
                                });
                            }
                        }
                        last = state;
                        let event = tray.as_ref().and_then(Tray::poll);
                        if matches!(event, Some(Event::Quit))
                            && matches!(current, UpdateState::Installing)
                        {
                            error = Some("正在安装更新，请稍后退出。".into());
                        } else if matches!(event, Some(Event::Quit | Event::Toggle))
                            && visible
                                .as_ref()
                                .is_some_and(|(_, view)| cx.update(|cx| view.read(cx).dirty(cx)))
                        {
                            error =
                                Some("有未保存的修改。请先保存或取消编辑，再执行托盘操作。".into());
                        } else {
                            match event {
                                Some(Event::Show) => show = true,
                                Some(Event::Toggle) if managed => {
                                    if let Some((_, view)) = &visible {
                                        view.update(cx, |s, cx| {
                                            s.apply(
                                                "正在切换解析",
                                                s.selected,
                                                cx,
                                                move |m| m.set_enabled(!enabled),
                                            )
                                        });
                                    } else if let Some(mut m) = hidden.take() {
                                        let (m, result) = cx
                                            .background_executor()
                                            .spawn(async move {
                                                let result = m
                                                    .refresh()
                                                    .and_then(|_| m.set_enabled(!m.enabled));
                                                (m, result)
                                            })
                                            .await;
                                        hidden = Some(m);
                                        if let Err(e) = result {
                                            error = Some(format!("切换失败，{e:#}"))
                                        }
                                    }
                                }
                                Some(Event::Quit) => {
                                    let m = match &visible {
                                        Some((_, view)) => {
                                            view.update(cx, |s, _| s.manager.take().unwrap())
                                        }
                                        None => hidden.take().unwrap(),
                                    };
                                    let (m, result) = cx
                                        .background_executor()
                                        .spawn(async move {
                                            let result = m.shutdown();
                                            (m, result)
                                        })
                                        .await;
                                    match result {
                                        Ok(()) => break,
                                        Err(e) if e.to_string() == "后台服务未运行" => break,
                                        Err(e) => error = Some(format!("退出失败，{e:#}")),
                                    }
                                    if let Some((_, v)) = &visible {
                                        v.update(cx, |s, _| s.manager = Some(m))
                                    } else {
                                        hidden = Some(m)
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    if show || error.is_some() {
                        if let Some((handle, _)) = &visible {
                            let _ = handle.update(cx, |_, w, cx| {
                                w.activate_window();
                                cx.activate(true)
                            });
                        } else if let Some(m) = hidden.take() {
                            match cx
                                .update(|cx| open_window(m, show_logs, updater.clone(), cx))
                                .await
                            {
                                Ok(pair) => visible = Some(pair),
                                Err(e) => {
                                    eprintln!("打开窗口失败，{e:#}");
                                    break;
                                }
                            }
                        }
                        if let Some(msg) = error.take()
                            && let Some((_, v)) = &visible
                        {
                            v.update(cx, |s, cx| s.report_error(msg, cx));
                        }
                        show = false;
                    } else if refresh.elapsed() >= Duration::from_secs(2)
                        && let Some(mut m) = hidden.take()
                    {
                        hidden = Some(
                            cx.background_executor()
                                .spawn(async move {
                                    let _ = m.refresh();
                                    m
                                })
                                .await,
                        );
                        refresh = Instant::now();
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(180))
                        .await;
                }
                drop(tray);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

pub(crate) fn open_window(
    manager: Manager,
    show_logs: bool,
    updater: Updater,
    cx: &mut App,
) -> Task<Result<(AnyWindowHandle, Entity<Desktop>)>> {
    let bounds = Bounds::centered(None, size(px(1220.), px(760.)), cx);
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            appears_transparent: cfg!(windows),
            title: Some("Hosts Manager".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(940.), px(620.))),
        app_id: Some("hosts-manager".to_owned()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        let view = cx.new(|cx| Desktop::new(manager, updater, window, cx));
        if show_logs {
            view.update(cx, |s, cx| s.open(Page::SystemLogs, window, cx));
        }
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |w, cx| {
            weak.upgrade()
                .is_none_or(|view| view.update(cx, |s, cx| s.can_close(w, cx)))
        });
        cx.activate(true);
        view
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Rules,
    Original,
    Takeover,
    Edit,
    Single,
    Create,
    Global,
    Adapters,
    Settings,
    Logs,
    SystemLogs,
    Undo,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleFilter {
    All,
    Ip,
    Dns,
    Wildcard,
    Disabled,
}

pub(crate) struct Desktop {
    update: UpdateState,
    updater: Updater,
    _shortcuts: Subscription,
    filter: RuleFilter,
    rule_scroll: UniformListScrollHandle,
    inspected: Option<QueryLog>,
    pub(crate) manager: Option<Manager>,
    settings: Settings,
    log_filter: Entity<InputState>,
    log_scroll: UniformListScrollHandle,
    system_filter: Entity<InputState>,
    system_scroll: UniformListScrollHandle,
    confirm_clear: bool,
    discard_open: bool,
    pending_status: Option<live::Status>,
    page: Page,
    selected: usize,
    selection: adapters::Selection,
    name: Entity<InputState>,
    dns: Entity<InputState>,
    editor: Entity<TextareaState>,
    single: Option<single::Form>,
    search: Entity<InputState>,
    error: Option<String>,
    network_notice: Option<String>,
    pending: &'static str,
    generation: u64,
    stale_form: bool,
    offline: bool,
}

impl Desktop {
    pub(crate) fn report_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.error = Some(msg);
        cx.notify();
    }

    fn new(manager: Manager, updater: Updater, w: &mut Window, cx: &mut Context<Self>) -> Self {
        // The workspace may have no focused child after saving or dismissing the inspector.
        let id = w.window_handle().window_id();
        let view = cx.weak_entity();
        let shortcuts = cx.intercept_keystrokes(move |event, w, cx| {
            if w.window_handle().window_id() != id {
                return;
            }
            let _ = view.update(cx, |s, cx| {
                if s.manager.is_none() || s.discard_open {
                    return;
                }
                let k = &event.keystroke;
                let command = k.modifiers.control || k.modifiers.platform;
                match (command, k.key.as_str(), s.page) {
                    (true, "f", Page::Rules | Page::Single) => {
                        w.focus(&s.search.read(cx).focus_handle(cx), cx)
                    }
                    (true, "f", Page::Logs) => w.focus(&s.log_filter.read(cx).focus_handle(cx), cx),
                    (true, "f", Page::SystemLogs) => {
                        w.focus(&s.system_filter.read(cx).focus_handle(cx), cx)
                    }
                    (true, "n", Page::Rules | Page::Single) => s.inspect_rule(None, w, cx),
                    (true, "s", Page::Single) => s.save_single_shortcut(cx),
                    (false, "escape", Page::Single) => s.navigate(Page::Rules, w, cx),
                    (false, "escape", Page::Logs) if s.inspected.is_some() => {
                        s.inspected = None;
                        cx.notify()
                    }
                    _ => return,
                }
                cx.stop_propagation()
            });
        });
        Self::watch_service(cx);
        Self::watch_system_logs(cx);
        let search =
            cx.new(|cx| InputState::new(w, cx).placeholder("搜索域名、目标、备注，或输入域名试算"));
        cx.subscribe(&search, |s, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                s.rule_scroll = Default::default();
                cx.notify()
            }
        })
        .detach();
        let log_filter =
            cx.new(|cx| InputState::new(w, cx).placeholder("搜索域名、类型、配置、来源或结果"));
        cx.subscribe(&log_filter, |s, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                s.log_scroll = Default::default();
                cx.notify()
            }
        })
        .detach();
        let system_filter = cx.new(|cx| InputState::new(w, cx).placeholder("搜索级别、来源或消息"));
        cx.subscribe(&system_filter, |s, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                s.system_scroll = Default::default();
                cx.notify()
            }
        })
        .detach();
        Self {
            page: Page::Rules,
            update: updater.state(),
            updater,
            _shortcuts: shortcuts,
            filter: RuleFilter::All,
            rule_scroll: Default::default(),
            inspected: None,
            selected: manager.config.active,
            selection: Default::default(),
            settings: manager.settings.clone(),
            log_filter,
            log_scroll: Default::default(),
            system_filter,
            system_scroll: Default::default(),
            confirm_clear: false,
            discard_open: false,
            pending_status: None,
            manager: Some(manager),
            name: cx.new(|cx| InputState::new(w, cx).placeholder("例如   本地开发")),
            dns: cx.new(|cx| InputState::new(w, cx).placeholder("留空使用默认上游")),
            single: None,
            editor: cx.new(|cx| TextareaState::new(w, cx)),
            search,
            error: None,
            network_notice: None,
            pending: "",
            generation: 0,
            stale_form: false,
            offline: false,
        }
    }

    fn open(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.manager.as_ref() else {
            return;
        };
        let profile = &m.config.profiles[self.selected];
        let mut name = String::new();
        let mut dns = String::new();
        let mut text = String::new();
        match page {
            Page::Edit => {
                name = profile.name.clone();
                dns = fields::display(&profile.upstreams);
                text = fields::format_rules(profile);
            }
            Page::Adapters => {
                self.selection = adapters::Selection::from_saved(&m.policy, &m.adapters)
            }
            Page::Settings => self.settings = m.settings.clone(),
            Page::Logs | Page::SystemLogs => self.confirm_clear = false,
            Page::Global => dns = fields::display(&m.config.upstreams),
            Page::Original => text = m.original.clone(),
            Page::Create => {}
            _ => {}
        }
        if matches!(
            page,
            Page::Edit | Page::Create | Page::Global | Page::Original
        ) {
            self.name = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("例如   本地开发")
                    .default_value(name)
            });
            self.dns = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(if page == Page::Global && m.sandbox {
                        "沙箱无默认上游"
                    } else if page == Page::Global {
                        "自动使用网络提供的 DNS"
                    } else {
                        "继承全局上游"
                    })
                    .default_value(dns)
            });
            self.editor = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(8)
                    .placeholder("127.0.0.1    *.dev.test    # 本地开发\ndns://10.0.0.1,dns://10.0.0.2    *.corp.test")
                    .default_value(text)
            });
        }
        self.stale_form = false;
        if page != Page::Logs {
            self.inspected = None;
        }
        self.page = page;
        self.error = None;
        if page == Page::SystemLogs || (page == Page::Logs && m.managed) {
            self.load_logs(cx);
        }
        cx.notify();
    }

    fn apply(
        &mut self,
        label: &'static str,
        selected: usize,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Manager) -> Result<()> + Send + 'static,
    ) {
        self.apply_then(label, selected, Page::Rules, cx, action);
    }

    fn apply_then(
        &mut self,
        label: &'static str,
        selected: usize,
        next: Page,
        cx: &mut Context<Self>,
        action: impl FnOnce(&mut Manager) -> Result<()> + Send + 'static,
    ) {
        if self.offline && next != Page::SystemLogs {
            return;
        }
        let Some(mut manager) = self.manager.take() else {
            return;
        };
        self.generation += 1;
        self.pending_status = Some(live::Status::new(&manager, self.offline));
        self.pending = label;
        self.error = None;
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            let result = action(&mut manager);
            (manager, result)
        });
        cx.spawn(async move |this, cx| {
            let (manager, result) = job.await;
            let _ = this.update(cx, move |view, cx| {
                match result {
                    Ok(()) => {
                        view.selected = selected.min(manager.config.profiles.len() - 1);
                        if next != Page::SystemLogs {
                            view.offline = false;
                        }
                        view.page = next;
                    }
                    Err(err) => view.error = Some(format!("{err:#}")),
                }
                view.pending_status = None;
                view.manager = Some(manager);
                cx.notify();
            });
        })
        .detach();
    }

    fn save(&mut self, config: Config, selected: usize, cx: &mut Context<Self>) {
        self.apply("正在保存配置", selected, cx, move |m| m.save(config))
    }

    fn form(&self, m: &Manager, cx: &App) -> Result<(Config, usize)> {
        let mut config = m.config.clone();
        let upstreams = fields::addresses(&self.dns.read(cx).value())?;
        if self.page == Page::Global {
            config.upstreams = upstreams;
            return Ok((config, self.selected));
        }
        let name = self.name.read(cx).value().trim().to_owned();
        let index = if self.page == Page::Create {
            config.profiles.len()
        } else {
            self.selected
        };
        ensure!(!name.is_empty(), "请输入配置名称。");
        ensure!(
            !config
                .profiles
                .iter()
                .enumerate()
                .any(|(i, p)| i != index && p.name == name),
            "配置名称已存在。"
        );
        let profile = Profile {
            name,
            rules: fields::edit_rules(&self.editor.read(cx).value())?,
            upstreams,
        };
        if index == config.profiles.len() {
            config.profiles.push(profile)
        } else {
            config.profiles[index] = profile
        }
        Ok((config, index))
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.manager.as_ref() else {
            return;
        };
        if self.stale_form || (self.page == Page::Takeover && m.network.starts_with("暂不可接管"))
        {
            return;
        }
        match self.page {
            Page::Settings => {
                let settings = self.settings.clone();
                self.apply("正在保存设置", self.selected, cx, move |m| {
                    m.save_settings(settings)
                });
            }
            Page::Adapters if !m.enabled => {
                if let Some(policy) = self.selection.policy(&m.adapters) {
                    self.apply("正在保存网卡选择", self.selected, cx, move |m| {
                        m.save_policy(policy)
                    });
                }
            }
            Page::Takeover => self.apply("正在备份并启用本地 DNS", 0, cx, Manager::takeover),
            Page::Undo => self.apply("正在恢复系统配置", 0, cx, Manager::undo),
            Page::Delete => {
                let mut config = m.config.clone();
                if self.selected == 0 || self.selected == config.active {
                    return;
                }
                config.profiles.remove(self.selected);
                if config.active > self.selected {
                    config.active -= 1
                }
                let index = config.active;
                self.save(config, index, cx)
            }
            Page::Single => self.confirm_single(cx),
            Page::Create | Page::Edit | Page::Global => match self.form(m, cx) {
                Ok((config, index)) => self.save(config, index, cx),
                Err(err) => {
                    self.error = Some(format!("{err:#}"));
                    cx.notify()
                }
            },
            _ => {}
        }
    }
}
