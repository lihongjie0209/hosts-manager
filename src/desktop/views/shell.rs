//! The application bar keeps navigation independent from the selected profile.
//! Profile and smart filters share only the rules workspace.
use super::*;

const RAIL: u32 = 0xf6f8f7;
const DIVIDER: u32 = 0xdfe6e3;
const GRAPHITE: u32 = 0x21332f;
const SECONDARY: u32 = 0x526560;
const TEAL: u32 = 0x007c68;
const ACTIVE: u32 = 0x006451;
const SELECT: u32 = 0xdcefe9;
const RAIL_WIDTH: f32 = 184.;

fn item(cx: &App, id: impl Into<ElementId>, selected: bool) -> Button {
    let style = ButtonCustomVariant::new(cx)
        .foreground(rgb(if selected { ACTIVE } else { GRAPHITE }).into())
        .hover(rgb(0xeaf1ee).into())
        .hover_foreground(rgb(ACTIVE).into())
        .active(rgb(0xd6ebe5).into());
    Button::new(id)
        .custom(style)
        .cursor_pointer()
        .when(selected, |b| b.font_weight(FontWeight::SEMIBOLD))
}

fn rail_item(cx: &App, id: impl Into<ElementId>, selected: bool) -> Button {
    item(cx, id, selected)
        .w_full()
        .h(px(34.))
        .when(selected, |b| b.bg(rgb(SELECT)))
}

fn section(title: &'static str) -> Div {
    label(title)
        .text_size(px(12.))
        .text_color(rgb(SECONDARY))
        .pl_2()
}

// A narrow leading mark identifies the selected row independently of color.
fn rail_row(icon: IconName, text: impl Into<SharedString>, selected: bool) -> Div {
    row()
        .w(px(152.))
        .gap_2()
        .child(
            div()
                .w(px(3.))
                .h(px(16.))
                .flex_none()
                .rounded_full()
                .when(selected, |e| e.bg(rgb(TEAL))),
        )
        .child(Icon::new(icon).small())
        .child(grow().truncate().child(text.into()))
}

impl Desktop {
    pub(super) fn header(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let section = match self.page {
            Page::Global | Page::Undo | Page::Adapters => Page::Adapters,
            Page::Logs | Page::SystemLogs | Page::Settings => self.page,
            _ => Page::Rules,
        };
        let mut tabs = row().gap_1().flex_none().h_full();
        for (page, title, icon) in [
            (Page::Rules, "规则", IconName::GalleryVerticalEnd),
            (Page::Logs, "查询日志", IconName::Search),
            (Page::SystemLogs, "系统日志", IconName::SquareTerminal),
            (Page::Adapters, "网络", IconName::Network),
            (Page::Settings, "设置", IconName::Settings),
        ] {
            let selected = section == page;
            tabs = tabs.child(
                col()
                    .relative()
                    .h_full()
                    .justify_center()
                    .child(
                        item(cx, title, selected)
                            .icon(icon)
                            .label(title)
                            .when(
                                page == Page::Settings
                                    && matches!(self.update, UpdateState::Available(_)),
                                |b| b.child(badge("更新", ACTIVE, SELECT)),
                            )
                            .h(px(34.))
                            .disabled(
                                self.offline && matches!(page, Page::Adapters | Page::Settings),
                            )
                            .on_click(cx.listener(move |s, _, w, cx| s.navigate(page, w, cx))),
                    )
                    .when(selected, |e| {
                        e.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_2()
                                .right_2()
                                .h(px(3.))
                                .rounded_full()
                                .bg(rgb(TEAL)),
                        )
                    }),
            );
        }
        let running = m.enabled && !self.offline;
        let status = if self.offline {
            "后台离线"
        } else if !m.managed {
            "未接管"
        } else if running {
            "已开启"
        } else {
            "已暂停"
        };
        row()
            .w_full()
            .h(px(52.))
            .flex_none()
            .gap_2()
            .pr_4()
            .border_b_1()
            .border_color(rgb(DIVIDER))
            .bg(rgb(0xffffff))
            .text_color(rgb(GRAPHITE))
            .child(
                row()
                    .w(px(RAIL_WIDTH))
                    .pl_4()
                    .flex_none()
                    .child(
                        row()
                            .justify_center()
                            .flex_none()
                            .size(px(28.))
                            .rounded_lg()
                            .bg(rgb(TEAL))
                            .text_color(rgb(0xffffff))
                            .child(Icon::new(IconName::Network)),
                    )
                    .child(label("Hosts Manager").text_size(px(15.))),
            )
            .child(tabs)
            .child(grow())
            .when(m.sandbox, |e| e.child(badge("沙箱", 0x845315, 0xfff2d6)))
            .child(div().h(px(18.)).w(px(1.)).mx_1().bg(rgb(DIVIDER)))
            .child(label("全局开关").text_size(px(13.)))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if running { ACTIVE } else { SECONDARY }))
                    .child(status),
            )
            .child(
                Switch::new("enabled")
                    .checked(running)
                    .color(rgb(TEAL))
                    .accessibility_label("全局开关")
                    .disabled(
                        !m.managed
                            || self.offline
                            || !matches!(
                                self.page,
                                Page::Rules | Page::Logs | Page::SystemLogs | Page::Adapters
                            )
                            || (self.page == Page::Adapters && self.dirty(cx)),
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

    pub(super) fn sidebar(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let mut profiles = col()
            .gap_1()
            .id("profiles")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (index, profile) in m.config.profiles.iter().enumerate() {
            let selected = index == self.selected && self.page != Page::Create;
            let current = index == m.config.active && m.managed && !self.offline;
            let icon = if index == 0 {
                IconName::HardDrive
            } else if selected {
                IconName::FolderOpen
            } else {
                IconName::Folder
            };
            profiles = profiles.child(
                rail_item(cx, ("profile", index), selected)
                    .h(px(36.))
                    .accessibility_label(profile.name.clone())
                    .tooltip(format!("{} · {} 条规则", profile.name, profile.rules.len()))
                    .child(
                        rail_row(icon, profile.name.clone(), selected).when(current, |e| {
                            e.child(
                                label(if m.enabled { "生效" } else { "暂停" })
                                    .text_size(px(12.))
                                    .flex_none()
                                    .text_color(rgb(if m.enabled { ACTIVE } else { SECONDARY })),
                            )
                        }),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.select_profile(index, w, cx))),
            );
        }

        // Count across the whole profile, irrespective of the search text.
        // Wildcard and disabled rules can also belong to either target group.
        let rules = &m.config.profiles[self.selected].rules;
        let (mut ip, mut wildcard, mut disabled) = (0, 0, 0);
        for rule in rules {
            ip += usize::from(matches!(&rule.target, crate::Target::Ip(_)));
            wildcard += usize::from(rule.domain.starts_with("*."));
            disabled += usize::from(!rule.enabled);
        }
        let mut filters = col().gap_1().flex_none().child(section("智能筛选").mb_1());
        for (kind, name, count, icon) in [
            (
                RuleFilter::All,
                "全部",
                rules.len(),
                IconName::LayoutDashboard,
            ),
            (RuleFilter::Ip, "固定 IP", ip, IconName::HardDrive),
            (
                RuleFilter::Dns,
                "DNS 分流",
                rules.len() - ip,
                IconName::Globe,
            ),
            (RuleFilter::Wildcard, "通配符", wildcard, IconName::Asterisk),
            (RuleFilter::Disabled, "已停用", disabled, IconName::Pause),
        ] {
            let selected = kind == self.filter;
            filters = filters.child(
                rail_item(cx, name, selected)
                    .accessibility_label(format!("{name}，{count} 条规则"))
                    .child(
                        rail_row(icon, name, selected).child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(if selected { ACTIVE } else { SECONDARY }))
                                .child(count.to_string()),
                        ),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.filter_by(kind, w, cx))),
            );
        }
        col()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .bg(rgb(RAIL))
            .border_r_1()
            .border_color(rgb(DIVIDER))
            .px_2()
            .pt_3()
            .pb_4()
            .gap_2()
            .child(
                row()
                    .h(px(30.))
                    .flex_none()
                    .child(section("配置方案"))
                    .child(grow())
                    .when(m.managed, |e| {
                        e.child(
                            item(cx, "new-profile", self.page == Page::Create)
                                .h(px(30.))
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
            .child(div().h(px(1.)).flex_none().mx_2().my_2().bg(rgb(DIVIDER)))
            .child(filters)
    }
}
