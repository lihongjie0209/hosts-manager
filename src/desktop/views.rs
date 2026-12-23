mod activity;
mod network;
use super::*;
use gpui_kit::{
    component::{
        Disableable, Icon, IconName, Sizable,
        button::*,
        input::{Input, Textarea},
        switch::Switch,
    },
    prelude::FluentBuilder,
};

const INK: u32 = 0x182230;
const MUTED: u32 = 0x475467;
const SOFT: u32 = 0xf8fafc;
const BORDER: u32 = 0xe4e9ef;
const BLUE: u32 = 0x1d4ed8;
const SELECTED: u32 = 0xe7efff;
const GREEN: u32 = 0x067647;
const RED: u32 = 0xb42318;

fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn col() -> Div {
    div().flex().flex_col()
}
fn grow() -> Div {
    div().flex_1().min_w_0()
}
fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(px(13.))
        .child(text.into())
}
fn label(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}
fn mono() -> Div {
    div().font_family(if cfg!(windows) {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "monospace"
    })
}
fn heading(text: impl Into<SharedString>) -> Div {
    label(text)
        .text_size(px(22.))
        .line_height(px(32.))
        .truncate()
}
fn badge(text: &'static str, fg: u32, bg: u32) -> Div {
    label(text)
        .text_size(px(12.))
        .rounded_md()
        .py_0p5()
        .px_2()
        .text_color(rgb(fg))
        .bg(rgb(bg))
        .flex_none()
}
fn nav(cx: &Context<Desktop>, id: &'static str, text: &'static str, page: Page) -> Button {
    Button::new(id)
        .label(text)
        .on_click(cx.listener(move |s, _, w, cx| s.open(page, w, cx)))
}

impl Desktop {
    fn sidebar(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let locked = self.page != Page::Rules || self.offline;
        let mut list = col()
            .gap_1()
            .id("profiles")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for (i, p) in m.config.profiles.iter().enumerate() {
            let selected = i == self.selected;
            let active = i == m.config.active && m.managed && !self.offline;
            list = list.child(
                row()
                    .id(("profile", i))
                    .h(px(40.))
                    .flex_none()
                    .rounded_lg()
                    .px_3()
                    .when(!locked, |item| {
                        item.cursor_pointer()
                            .hover(|e| e.bg(rgb(0xedf1f7)))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.selected = i;
                                s.error = None;
                                s.search.update(cx, |field, cx| field.set_value("", w, cx));
                                cx.notify();
                            }))
                    })
                    .when(selected, |e| {
                        e.bg(rgb(SELECTED))
                            .text_color(rgb(BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(
                        Icon::new(if i == 0 {
                            IconName::HardDrive
                        } else {
                            IconName::Folder
                        })
                        .small(),
                    )
                    .child(grow().truncate().child(p.name.clone()))
                    .when(active, |e| {
                        e.child(if m.enabled {
                            badge("生效", GREEN, 0xd1fadf)
                        } else {
                            badge("待启用", MUTED, 0xe4e7ec)
                        })
                    }),
            );
        }
        col()
            .w(px(224.))
            .flex_none()
            .h_full()
            .bg(rgb(SOFT))
            .border_r_1()
            .border_color(rgb(BORDER))
            .px_3()
            .pb_3()
            .gap_2()
            .child(
                row()
                    .h(px(64.))
                    .flex_none()
                    .px_2()
                    .child(
                        row()
                            .justify_center()
                            .bg(rgb(BLUE))
                            .rounded_lg()
                            .size(px(32.))
                            .text_color(rgb(0xffffff))
                            .child(Icon::new(IconName::Network)),
                    )
                    .child(label("Hosts Manager").text_size(px(17.))),
            )
            .child(
                row()
                    .px_2()
                    .child(hint("配置列表"))
                    .child(grow())
                    .child(hint(m.config.profiles.len().to_string())),
            )
            .child(list)
            .when(m.managed, |e| {
                e.child(
                    nav(cx, "add", "新建配置", Page::Create)
                        .icon(IconName::Plus)
                        .disabled(locked),
                )
                .child(div().h(px(1.)).bg(rgb(BORDER)))
                .child(
                    nav(cx, "global", "全局上游 DNS", Page::Global)
                        .icon(IconName::Globe)
                        .ghost()
                        .disabled(locked),
                )
            })
            .when(m.managed, |e| {
                e.child(
                    nav(cx, "undo", "撤销接管", Page::Undo)
                        .icon(IconName::Undo)
                        .ghost()
                        .disabled(locked),
                )
            })
            .when(!m.managed, |e| {
                e.child(
                    nav(cx, "original", "查看原始文件", Page::Original)
                        .icon(IconName::FileText)
                        .disabled(locked),
                )
            })
            .child(div().h(px(1.)).bg(rgb(BORDER)))
            .child(
                nav(cx, "adapters", "网卡接管", Page::Adapters)
                    .icon(IconName::Network)
                    .ghost()
                    .disabled(locked),
            )
            .child(
                nav(cx, "logs", "查询日志", Page::Logs)
                    .icon(IconName::FileText)
                    .ghost()
                    .disabled(!matches!(self.page, Page::Rules | Page::SystemLogs)),
            )
            .child(
                nav(cx, "system-logs", "系统日志", Page::SystemLogs)
                    .icon(IconName::SquareTerminal)
                    .ghost()
                    .disabled(!matches!(
                        self.page,
                        Page::Rules | Page::Logs | Page::Takeover | Page::Undo
                    )),
            )
            .child(
                nav(cx, "settings", "设置", Page::Settings)
                    .icon(IconName::Settings)
                    .ghost()
                    .disabled(locked),
            )
    }

    fn header(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let running = m.enabled && !self.offline;
        let status = if m.network.starts_with("后台已退出") {
            m.network.clone()
        } else if self.offline {
            "无法连接后台，运行状态未知".to_owned()
        } else if !m.managed {
            "未接管，使用系统 Hosts".to_owned()
        } else if running {
            format!(
                "正在运行    /    {}",
                m.config.profiles[m.config.active].name
            )
        } else if m.sandbox {
            "沙箱服务已暂停".into()
        } else {
            "已暂停，网卡 DNS 已恢复".to_owned()
        };
        row()
            .h(px(64.))
            .flex_none()
            .border_b_1()
            .border_color(rgb(BORDER))
            .px_6()
            .child(div().size(px(8.)).rounded_full().bg(rgb(if running {
                GREEN
            } else {
                0x98a2b3
            })))
            .child(
                grow()
                    .truncate()
                    .text_color(rgb(if running { GREEN } else { MUTED }))
                    .child(status),
            )
            .when(m.sandbox, |e| {
                e.child(badge("沙箱 · 不修改系统", 0x914000, 0xfef0c7))
            })
            .child(div().w(px(1.)).h(px(18.)).mx_2().bg(rgb(BORDER)))
            .child("全局开关")
            .child(
                Switch::new("enabled")
                    .checked(running)
                    .color(rgb(GREEN))
                    .accessibility_label("全局开关")
                    .disabled(!m.managed || self.offline || self.page != Page::Rules)
                    .on_change(cx.listener(|s, on: &bool, _, cx| {
                        let on = *on;
                        s.apply(
                            if on {
                                "正在启用本地 DNS"
                            } else {
                                "正在恢复网络 DNS"
                            },
                            s.selected,
                            cx,
                            move |m| m.set_enabled(on),
                        );
                    })),
            )
    }

    fn summary(&self, m: &Manager) -> String {
        format!(
            "{} 条有效映射    ·    {} 条重复    ·    {} 条异常    ·    {} 个多地址域名",
            m.config.profiles[0].rules.len(),
            m.report.duplicates,
            m.report.errors.len(),
            m.report.conflicts.len()
        )
    }

    fn rules(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let p = &m.config.profiles[self.selected];
        let active = m.config.active == self.selected;
        let upstream = if !p.upstreams.is_empty() {
            format!("独立上游   {}", fields::display(&p.upstreams))
        } else if !m.config.upstreams.is_empty() {
            format!("继承全局   {}", fields::display(&m.config.upstreams))
        } else if m.sandbox {
            "继承全局   ·   沙箱未配置上游".into()
        } else {
            "继承全局   ·   自动获取 DNS".into()
        };
        let title = row()
            .child(grow().child(heading(p.name.clone())))
            .when(!m.managed, |e| {
                e.child(nav(cx, "takeover", "接管并启用", Page::Takeover).primary())
            })
            .when(m.managed && !self.offline, |e| {
                e.when(self.selected != 0 && !active, |e| {
                    e.child(nav(cx, "delete", "删除", Page::Delete).ghost())
                })
                .child(nav(cx, "edit", "编辑配置", Page::Edit).icon(IconName::Settings))
                .when(!active, |e| {
                    e.child(
                        Button::new("activate")
                            .label(if m.enabled {
                                "切换到此配置"
                            } else {
                                "设为下次启用"
                            })
                            .primary()
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(m) = &s.manager {
                                    let mut c = m.config.clone();
                                    c.active = s.selected;
                                    s.save(c, s.selected, cx)
                                }
                            })),
                    )
                })
            });
        let query = self.search.read(cx).value().trim().to_lowercase();
        let filtered: Vec<_> = p
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                query.is_empty()
                    || r.domain.to_lowercase().contains(&query)
                    || fields::format_target(&r.target).contains(&query)
                    || r.comment.to_lowercase().contains(&query)
            })
            .map(|(i, _)| i)
            .collect();
        let count = filtered.len();
        let header = row()
            .px_4()
            .h(px(38.))
            .flex_none()
            .text_color(rgb(MUTED))
            .text_size(px(13.))
            .bg(rgb(SOFT))
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(grow().child("域名"))
            .child(div().w(px(226.)).child("固定 IP / DNS 上游"))
            .child(div().w(px(132.)).child("备注"))
            .child(div().w(px(56.)).text_center().child(if m.managed {
                "启用"
            } else {
                "来源行"
            }));
        let table = col()
            .flex_1()
            .min_h_0()
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_lg()
            .overflow_hidden()
            .child(header)
            .when(count == 0, |e| {
                e.child(
                    col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .text_color(rgb(MUTED))
                        .child(Icon::new(IconName::Inbox).large())
                        .child(if !query.is_empty() {
                            "没有包含该关键词的规则"
                        } else if m.managed {
                            "点击「编辑配置」添加第一条规则"
                        } else {
                            "没有可导入的自定义映射"
                        }),
                )
            })
            .when(count > 0, |e| {
                e.child(
                    uniform_list(
                        ("rules", self.selected),
                        count,
                        cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|i| s.rule_row(*filtered.get(i)?, cx))
                                .collect()
                        }),
                    )
                    .flex_1()
                    .min_h_0(),
                )
            });
        col()
            .flex_1()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(title)
            .when(!m.managed, |e| {
                e.child(
                    col()
                        .gap_1()
                        .p_3()
                        .bg(rgb(0xf0f6ff))
                        .rounded_lg()
                        .child(label(self.summary(m)).text_color(rgb(0x1849a9)))
                        .child(hint("只读预览。接管前可核对导入结果、网卡和重置后的文件。")),
                )
            })
            .when(m.managed, |e| {
                e.child(
                    row()
                        .text_color(rgb(MUTED))
                        .child(Icon::new(IconName::Globe).small())
                        .child(grow().truncate().child(upstream.clone())),
                )
            })
            .child(
                row()
                    .child(label(if query.is_empty() {
                        format!("解析规则   {count}")
                    } else {
                        format!("文本筛选   {count} / {}", p.rules.len())
                    }))
                    .child(grow())
                    .child(
                        div().w(px(248.)).child(
                            Input::new(&self.search)
                                .prefix(Icon::new(IconName::Search).small())
                                .cleanable(true),
                        ),
                    ),
            )
            .when(
                !query.is_empty()
                    && !query.contains(['*', '/', ',', ':'])
                    && !query.contains(char::is_whitespace)
                    && query.parse::<std::net::IpAddr>().is_err(),
                |e| {
                    let text = fields::preview(p, &query, &upstream);
                    e.child(
                        hint(text.clone())
                            .id("preview")
                            .text_color(rgb(BLUE))
                            .truncate()
                            .tooltip(move |w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(text.clone())
                                    .build(w, cx)
                            }),
                    )
                },
            )
            .child(table)
    }

    fn rule_row(&self, index: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let m = self.manager.as_ref()?;
        let r = m.config.profiles[self.selected].rules.get(index)?;
        let target = fields::format_target(&r.target);
        let details = format!("{}\n{}\n{}", r.domain, target, r.comment);
        let cell = if m.managed {
            row().justify_center().child(
                Switch::new(("rule", index))
                    .accessibility_label(r.domain.clone())
                    .small()
                    .checked(r.enabled)
                    .disabled(self.offline)
                    .on_change(cx.listener(move |s, on: &bool, _, cx| {
                        if let Some(m) = &s.manager {
                            let mut c = m.config.clone();
                            if let Some(r) = c.profiles[s.selected].rules.get_mut(index) {
                                r.enabled = *on;
                                s.save(c, s.selected, cx)
                            }
                        }
                    })),
            )
        } else {
            div().text_center().text_color(rgb(MUTED)).child(
                m.report
                    .source_lines
                    .get(index)
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
        };
        Some(
            row()
                .id(("rule-row", index))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(details.clone()).build(window, cx)
                })
                .w_full()
                .px_4()
                .h(px(44.))
                .border_b_1()
                .border_color(rgb(0xeff2f6))
                .hover(|e| e.bg(rgb(SOFT)))
                .when(!r.enabled, |e| e.text_color(rgb(MUTED)))
                .child(grow().truncate().child(r.domain.clone()))
                .child(
                    mono()
                        .w(px(226.))
                        .truncate()
                        .text_size(px(13.))
                        .when(matches!(&r.target, crate::Target::Dns(_)), |e| {
                            e.text_color(rgb(BLUE))
                        })
                        .child(target),
                )
                .child(hint(r.comment.clone()).w(px(132.)).truncate())
                .child(cell.w(px(56.))),
        )
    }

    fn form_page(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let (title, submit) = match self.page {
            Page::Original => ("原始 Hosts 文件", ""),
            Page::Settings => ("设置", "保存设置"),
            Page::Adapters => ("网卡接管", if m.enabled { "" } else { "保存选择" }),
            Page::Takeover => ("确认接管系统 Hosts", "确认接管并启用"),
            Page::Create => ("新建配置", "创建配置"),
            Page::Edit => ("编辑配置", "保存配置"),
            Page::Global => ("全局上游 DNS", "保存上游"),
            Page::Delete => ("删除配置", "确认删除"),
            Page::Undo => ("撤销接管", "确认撤销接管"),
            _ => unreachable!(),
        };
        let mut body = col()
            .id("details")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .gap_3();
        match self.page {
            Page::Settings=>body=body.child(self.settings_page(m,cx)),
            Page::Adapters => body=body.child(self.adapter_settings(m,cx)),
            Page::Takeover => {
                let summary = if m.sandbox {
                    "仅模拟备份、导入及重置，系统文件和网卡保持不变。"
                } else {
                    "接管影响本机所有用户。将备份原文件和网卡 DNS，导入有效规则，启用本地 DNS，并将系统 Hosts 重置为下方内容。"
                };
                body=body.child(label(self.summary(m))).child(summary)
                    .child(hint("重复项将合并，异常内容将跳过。同一域名可返回多个地址。"));
                if !m.sandbox {
                    let warning="Windows 和 macOS 重启前请先暂停服务。意外断电后请重新打开程序恢复 DNS。";
                    body=body.child(hint(warning).text_color(rgb(0x914000)));
                }
                body=body.child(self.takeover_targets(m,cx))
                    .child(label("重置后的 Hosts 文件"))
                    .child(mono().bg(rgb(SOFT)).p_3().rounded_lg().child(m.baseline.clone()));
                if !m.report.errors.is_empty(){
                    body=body.child(label("异常记录").text_color(rgb(RED))).child(m.report.errors.join("\n"));
                }
                if !m.report.conflicts.is_empty(){
                    body=body.child(label("多地址域名")).child(m.report.conflicts.join("\n"));
                }
            }
            Page::Original => {
                body = body.child(Textarea::new(&self.editor).readonly(true).h_full())
            }
            Page::Undo => {
                body = body
                    .child(if m.sandbox {
                        "将撤销沙箱内的接管，恢复原始映射。"
                    } else {
                        "将恢复备份的系统 Hosts 文件和网卡 DNS，原始映射将重新生效。"
                    })
                    .child("当前配置将归档。再次接管会重新读取系统 Hosts，不会自动导入已归档的配置。")
                    .child(hint(if m.sandbox {
                        "如需保留副本，撤销前请在命令行运行 hosts-manager --sandbox 目录 export > profiles.json"
                    } else {
                        "如需保留副本，撤销前请在命令行运行 hosts-manager export > profiles.json"
                    }))
                    .child(hint("如果只需暂停自定义解析，请取消并关闭全局开关。"))
            }
            Page::Delete => {
                body = body.child(format!(
                    "删除「{}」及其全部规则？此操作无法撤销。",
                    m.config.profiles[self.selected].name
                ))
            }
            Page::Edit | Page::Create | Page::Global => {
                let global = self.page == Page::Global;
                if !global {
                    let fixed=self.page==Page::Edit && self.selected==0;
                    body=body.child(label("配置名称")).child(Input::new(&self.name).readonly(fixed));
                }
                let dns_hint=if global && m.sandbox {
                    "沙箱没有默认上游。多个地址用逗号分隔，例如 192.0.2.1, 192.0.2.2:53"
                } else if global {
                    "留空自动获取。多个地址用逗号分隔，例如 192.0.2.1, [2001:db8::1]:53"
                } else {
                    "留空继承全局。多个地址用逗号分隔，例如 192.0.2.1, 192.0.2.2:53"
                };
                body=body.child(label(if global{"上游地址"}else{"独立上游 DNS"}))
                    .child(Input::new(&self.dns)).child(hint(dns_hint));
                if global {
                    body=body.child(label("当前网络")).child(hint(m.network.clone()));
                    if !m.listeners.is_empty()&&!self.offline {
                        let addresses=m.listeners.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                        body=body.child(label("本地 DNS 监听地址")).child(hint(addresses));
                    }
                }else{
                    let help="每行一条，行首加 ! 暂停，行尾用 # 写备注。精确域名优先，其次是最具体的通配符，最后使用默认上游。";
                    body=body.child(label("解析规则")).child(hint(help))
                        .child(col().px_3().py_2().rounded_lg().bg(rgb(SOFT)).text_size(px(13.)).flex_none()
                            .child(mono().child("127.0.0.1 app.dev.test # 固定地址"))
                            .child(mono().child("dns://10.0.0.1,dns://10.0.0.2 *.corp.test # DNS 转发")))
                        .child(Textarea::new(&self.editor).min_h(px(172.)).h_full());
                }
            }
            Page::Rules | Page::Logs | Page::SystemLogs => unreachable!(),
        }
        let danger = matches!(self.page, Page::Delete | Page::Undo);
        let blocked = match self.page {
            Page::Takeover => m.network.starts_with("暂不可接管"),
            Page::Adapters => m.enabled || self.selection.policy(&m.adapters).is_none(),
            _ => false,
        };
        col()
            .flex_1()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(heading(title))
            .when(self.stale_form, |e| {
                e.child(
                    hint("后台配置已变化。请复制需要保留的修改，取消后重新编辑。")
                        .text_color(rgb(RED)),
                )
            })
            .child(body)
            .child(
                row()
                    .flex_none()
                    .justify_end()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt_4()
                    .child(nav(
                        cx,
                        "cancel",
                        match self.page {
                            Page::Original => "返回",
                            Page::Adapters if m.enabled => "返回",
                            Page::Takeover => "暂不接管",
                            _ => "取消",
                        },
                        Page::Rules,
                    ))
                    .when(!submit.is_empty(), |e| {
                        e.child(
                            Button::new("confirm")
                                .label(submit)
                                .disabled(self.stale_form || self.offline || blocked)
                                .when(danger, |b| b.danger())
                                .when(!danger, |b| b.primary())
                                .on_click(cx.listener(|s, _, _, cx| s.confirm(cx))),
                        )
                    }),
            )
    }
}

impl Desktop {
    fn workspace(&self, cx: &Context<Self>) -> Div {
        let root = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .bg(rgb(0xffffff))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .line_height(px(21.));
        let Some(m) = self.manager.as_ref() else {
            return root
                .items_center()
                .justify_center()
                .child(label(format!("{}…", self.pending)));
        };
        root.child(self.sidebar(m, cx)).child(
            col()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.header(m, cx))
                .when_some(self.error.clone(), |e, err| {
                    e.child(
                        row()
                            .mx_6()
                            .mt_4()
                            .p_3()
                            .rounded_lg()
                            .bg(rgb(0xfff1f0))
                            .text_color(rgb(RED))
                            .child(
                                grow()
                                    .id("error")
                                    .max_h(px(100.))
                                    .overflow_y_scroll()
                                    .child(err),
                            )
                            .child(
                                Button::new("dismiss")
                                    .ghost()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.error = None;
                                        cx.notify()
                                    })),
                            ),
                    )
                })
                .child(match self.page {
                    Page::Rules => self.rules(m, cx),
                    Page::Logs | Page::SystemLogs => self.logs_page(m, cx),
                    _ => self.form_page(m, cx),
                }),
        )
    }
}

impl Render for Desktop {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self
            .manager
            .as_ref()
            .map(|manager| live::Status::new(manager, self.offline));
        let status = status.as_ref().or(self.pending_status.as_ref());
        let frame = col().size_full().bg(rgb(0xffffff)).text_color(rgb(INK));
        // GPUI dispatches native non-client hit tests for drag and caption
        // buttons. Keeping the resizable window style preserves edge resizing.
        let view = cx.weak_entity();
        let frame = frame.when(cfg!(windows), |frame| {
            frame.border_1().border_color(rgb(BORDER)).child(
                gpui_kit::component::TitleBar::new()
                    .on_close_window(move |_, window, cx| {
                        if view.upgrade().is_some_and(|v| v.read(cx).manager.is_some()) {
                            window.remove_window()
                        }
                    })
                    .bg(rgb(SOFT))
                    .child(hint("Hosts Manager")),
            )
        });
        frame
            .child(self.workspace(cx))
            .when_some(status, |frame, st| frame.child(st.footer()))
    }
}
