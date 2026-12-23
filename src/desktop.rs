//! Desktop controller. The manager is moved into the executor while a system
//! operation is in flight, so there is only ever one writer.
mod adapters;
mod fields;
mod views;

use crate::{
    Config, Manager, Profile,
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

pub fn run(manager: Manager) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Light, None, cx);
            Theme::update(cx, |theme| {
                theme.primary = rgb(0x1d4ed8).into();
                theme.primary_hover = rgb(0x1e40af).into();
                theme.primary_active = rgb(0x1e3a8a).into();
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
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1100.), px(740.)), cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Hosts Manager".into()),
                    ..Default::default()
                }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(940.), px(620.))),
                app_id: Some("hosts-manager".to_owned()),
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, move |window, cx| {
                let view = cx.new(|cx| Desktop::new(manager, window, cx));
                let weak = view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    weak.upgrade()
                        .is_none_or(|view| view.read(cx).manager.is_some())
                });
                cx.activate(true);
                view
            });
            cx.spawn(async move |cx| {
                if let Err(error) = opening.await {
                    eprintln!("无法打开 Hosts Manager 窗口，{error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Rules,
    Original,
    Takeover,
    Edit,
    Create,
    Global,
    Adapters,
    Undo,
    Delete,
}

struct Desktop {
    manager: Option<Manager>,
    page: Page,
    selected: usize,
    selection: adapters::Selection,
    name: Entity<InputState>,
    dns: Entity<InputState>,
    editor: Entity<TextareaState>,
    search: Entity<InputState>,
    error: Option<String>,
    pending: &'static str,
    generation: u64,
    stale_form: bool,
    offline: bool,
}

impl Desktop {
    fn new(manager: Manager, w: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::watch_service(cx);
        let search = cx.new(|cx| InputState::new(w, cx).placeholder("搜索规则或试算域名"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify()
            }
        })
        .detach();
        Self {
            page: Page::Rules,
            selected: manager.config.active,
            selection: Default::default(),
            manager: Some(manager),
            name: cx.new(|cx| InputState::new(w, cx).placeholder("例如   本地开发")),
            dns: cx.new(|cx| InputState::new(w, cx).placeholder("留空使用默认上游")),
            editor: cx.new(|cx| TextareaState::new(w, cx)),
            search,
            error: None,
            pending: "",
            generation: 0,
            stale_form: false,
            offline: false,
        }
    }

    fn watch_service(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
                let Ok(snapshot) = this.update(cx, |s, _| {
                    s.manager
                        .as_ref()
                        .filter(|m| m.managed)
                        .map(|m| (s.generation, m.clone()))
                }) else {
                    break;
                };
                let Some((generation, mut manager)) = snapshot else {
                    continue;
                };
                let (refreshed, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = manager.refresh();
                        (manager, result)
                    })
                    .await;
                if this
                    .update(cx, move |s, cx| {
                        // A newer user operation owns the state if generations differ.
                        if s.generation != generation {
                            return;
                        }
                        let offline =
                            result.is_err() || refreshed.network.starts_with("后台已退出");
                        if offline != s.offline {
                            s.offline = offline;
                            cx.notify();
                        }
                        if !matches!(result, Ok(true)) {
                            return;
                        }
                        // A changed revision invalidates pending confirmations. Keep
                        // form text selectable so a user can copy it before reloading.
                        if matches!(s.page, Page::Edit | Page::Create | Page::Global) {
                            s.stale_form = true;
                        } else {
                            s.page = Page::Rules;
                        }
                        s.selected = refreshed.config.active;
                        s.manager = Some(refreshed);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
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
                    .placeholder("127.0.0.1    *.dev.test    # 本地开发")
                    .default_value(text)
            });
        }
        self.stale_form = false;
        self.page = page;
        self.error = None;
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
        if self.offline {
            return;
        }
        let Some(mut manager) = self.manager.take() else {
            return;
        };
        self.generation += 1;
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
                        view.offline = false;
                        view.page = next;
                    }
                    Err(err) => view.error = Some(format!("{err:#}")),
                }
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
