use super::*;

const RAIL: u32 = 0x142239;
const DIM: u32 = 0x99afca;
const LIGHT: u32 = 0xd5e1f2;

fn entry(cx: &App, id: impl Into<ElementId>, selected: bool) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .foreground(rgb(if selected { 0xffffff } else { LIGHT }).into())
        .hover(rgb(0x253d5e).into())
        .hover_foreground(rgb(0xffffff).into())
        .active(rgb(0x305081).into());
    Button::new(id)
        .custom(style)
        .w_full()
        .h(px(35.))
        .cursor_pointer()
        .when(selected, |b| {
            b.bg(rgb(0x294571)).font_weight(FontWeight::SEMIBOLD)
        })
}

fn section(title: &'static str) -> Div {
    label(title).text_size(px(12.)).text_color(rgb(DIM)).px_3()
}

impl Desktop {
    fn shortcut(
        &self,
        cx: &Context<Self>,
        page: Page,
        text: &'static str,
        icon: IconName,
    ) -> Button {
        let selected = page == self.page;
        let blocked =
            self.offline && !matches!(page, Page::Logs | Page::SystemLogs | Page::Original);
        entry(cx, text, selected)
            .accessibility_label(text)
            .disabled(blocked)
            .child(
                row()
                    .w(px(172.))
                    .gap_3()
                    .child(Icon::new(icon).small())
                    .child(grow().child(text))
                    .when(selected, |e| {
                        e.child(Icon::new(IconName::ChevronRight).small())
                    }),
            )
            .on_click(cx.listener(move |s, _, w, cx| s.navigate(page, w, cx)))
    }

    pub(super) fn sidebar(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let mut profiles = col()
            .gap_1()
            .id("profiles")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let selected_profile = matches!(
            self.page,
            Page::Rules | Page::Edit | Page::Single | Page::Delete | Page::Takeover
        );
        for (i, p) in m.config.profiles.iter().enumerate() {
            let selected = selected_profile && i == self.selected;
            let active = m.managed && !self.offline && i == m.config.active;
            profiles = profiles.child(
                entry(cx, ("profile", i), selected)
                    .h(px(40.))
                    .accessibility_label(p.name.clone())
                    .tooltip(format!("{} · {} 条规则", p.name, p.rules.len()))
                    .child(
                        row()
                            .w(px(172.))
                            .child(
                                Icon::new(if i == 0 {
                                    IconName::HardDrive
                                } else if selected {
                                    IconName::FolderOpen
                                } else {
                                    IconName::Folder
                                })
                                .small(),
                            )
                            .child(grow().truncate().child(p.name.clone()))
                            .when(active, |e| {
                                e.child(if m.enabled {
                                    badge("生效", 0x8ef3d2, 0x134e50)
                                } else {
                                    badge("待启用", 0xe1e9fa, 0x40546f)
                                })
                            })
                            .when(!active, |e| {
                                e.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(0xc2d0e6))
                                        .child(p.rules.len().to_string()),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.select_profile(i, w, cx))),
            );
        }
        col()
            .w(px(224.))
            .flex_none()
            .h_full()
            .bg(rgb(RAIL))
            .px_3()
            .pb_3()
            .gap_1()
            .child(
                row()
                    .h(px(68.))
                    .flex_none()
                    .px_2()
                    .gap_3()
                    .text_color(rgb(0xffffff))
                    .child(
                        row()
                            .justify_center()
                            .bg(rgb(0x466fe9))
                            .rounded_lg()
                            .size(px(32.))
                            .child(Icon::new(IconName::Network)),
                    )
                    .child(label("Hosts Manager").text_size(px(16.))),
            )
            .child(
                row()
                    .h(px(34.))
                    .flex_none()
                    .child(section("配置方案"))
                    .child(grow())
                    .when(m.managed, |e| {
                        e.child(
                            Button::new("new-profile")
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .foreground(rgb(LIGHT).into())
                                        .hover(rgb(0x263f62).into()),
                                )
                                .icon(IconName::Plus)
                                .label("新建")
                                .disabled(self.offline)
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.navigate(Page::Create, w, cx)),
                                ),
                        )
                    }),
            )
            .child(profiles)
            .child(div().h(px(1.)).mx_2().my_2().bg(rgb(0x30445f)))
            .child(section("系统管理").mb_1())
            .when(m.managed, |e| {
                e.child(self.shortcut(cx, Page::Global, "全局上游 DNS", IconName::Globe))
                    .child(self.shortcut(cx, Page::Undo, "撤销接管", IconName::Undo))
            })
            .when(!m.managed, |e| {
                e.child(self.shortcut(cx, Page::Original, "原始 Hosts 文件", IconName::FileText))
            })
            .child(self.shortcut(cx, Page::Adapters, "网卡接管", IconName::Network))
            .child(self.shortcut(cx, Page::Logs, "查询日志", IconName::Search))
            .child(self.shortcut(cx, Page::SystemLogs, "系统日志", IconName::SquareTerminal))
            .child(self.shortcut(cx, Page::Settings, "设置", IconName::Settings))
    }

    pub(super) fn header(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let running = m.enabled && !self.offline;
        let (state, detail) = if self.offline {
            ("后台离线", "请重新打开并检查恢复状态")
        } else if !m.managed {
            ("未接管", "正在使用系统 Hosts")
        } else if running {
            ("运行中", m.config.profiles[m.config.active].name.as_str())
        } else if m.sandbox {
            ("已暂停", "本地 DNS 未启用")
        } else {
            ("已暂停", "网卡 DNS 已恢复")
        };
        let color = if self.offline {
            RED
        } else if running {
            GREEN
        } else {
            MUTED
        };
        row()
            .h(px(60.))
            .flex_none()
            .px_6()
            .gap_3()
            .border_b_1()
            .border_color(rgb(BORDER))
            .bg(rgb(0xffffff))
            .child(
                row()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(if running { 0xe4f8ef } else { 0xeff3f8 }))
                    .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                    .child(label(state).text_size(px(13.)).text_color(rgb(color))),
            )
            .child(grow().truncate().child(detail.to_owned()))
            .when(m.sandbox, |e| {
                e.child(badge("沙箱 · 不修改系统", 0x94500c, 0xfff2d9))
            })
            .child(div().w(px(1.)).h(px(18.)).bg(rgb(BORDER)))
            .child(label("全局开关").text_size(px(13.)))
            .child(
                Switch::new("enabled")
                    .checked(running)
                    .color(rgb(GREEN))
                    .accessibility_label("全局开关")
                    .disabled(
                        !m.managed
                            || self.offline
                            || !matches!(self.page, Page::Rules | Page::Logs | Page::SystemLogs),
                    )
                    .on_change(cx.listener(|s, on: &bool, _, cx| {
                        let on = *on;
                        s.apply_then(
                            if on {
                                "正在启用本地 DNS"
                            } else {
                                "正在恢复网络 DNS"
                            },
                            s.selected,
                            s.page,
                            cx,
                            move |m| m.set_enabled(on),
                        )
                    })),
            )
    }
}
