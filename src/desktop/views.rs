mod activity;
mod network;
mod shell;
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

pub(super) const INK: u32 = 0x1b302d;
pub(super) const MUTED: u32 = 0x526662;
pub(super) const SOFT: u32 = 0xf5f8f7;
pub(super) const BORDER: u32 = 0xdfe7e4;
pub(super) const BLUE: u32 = 0x007c68;
const SELECTED: u32 = 0xe1f4ef;
const GREEN: u32 = 0x08755e;
pub(super) const RED: u32 = 0xb42318;

pub(super) fn row() -> Div {
    div().flex().items_center().gap_2()
}
pub(super) fn col() -> Div {
    div().flex().flex_col()
}
pub(super) fn grow() -> Div {
    div().flex_1().min_w_0()
}
pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(px(13.))
        .child(text.into())
}
pub(super) fn label(text: impl Into<SharedString>) -> Div {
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
pub(super) fn heading(text: impl Into<SharedString>) -> Div {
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
        .on_click(cx.listener(move |s, _, w, cx| s.navigate(page, w, cx)))
}

impl Desktop {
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
            format!("继承全局   ·   {}", network::automatic(m))
        };
        let title = row()
            .flex_none()
            .child(
                grow()
                    .child(heading(p.name.clone()))
                    .when(m.managed, |e| e.child(hint(upstream.clone()).truncate())),
            )
            .when(!m.managed, |e| {
                e.child(
                    nav(cx, "view-original", "查看原文", Page::Original).icon(IconName::FileText),
                )
            })
            .when(!m.managed, |e| {
                e.child(
                    nav(cx, "takeover", "接管并启用", Page::Takeover)
                        .icon(IconName::Play)
                        .primary(),
                )
            })
            .when(
                m.managed && !self.offline && self.page == Page::Rules,
                |e| {
                    e.when(self.selected != 0 && !active, |e| {
                        e.child(nav(cx, "delete", "删除", Page::Delete).ghost())
                    })
                    .child(nav(cx, "edit", "批量编辑与上游", Page::Edit).icon(IconName::Settings2))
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
                },
            );
        let query = self.search.read(cx).value().trim().to_lowercase();
        let domain = crate::rules::pattern(&query);
        let filtered: Vec<_> = p
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let category = match self.filter {
                    RuleFilter::All => true,
                    RuleFilter::Ip => matches!(r.target, crate::Target::Ip(_)),
                    RuleFilter::Dns => matches!(r.target, crate::Target::Dns(_)),
                    RuleFilter::Wildcard => r.domain.starts_with("*."),
                    RuleFilter::Disabled => !r.enabled,
                };
                category
                    && (query.is_empty()
                        || domain
                            .as_ref()
                            .is_some_and(|d| navigation::matches_domain(&r.domain, d))
                        || r.domain.contains(&query)
                        || fields::format_target(&r.target).contains(&query)
                        || r.comment.to_lowercase().contains(&query))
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
            .child(grow().child("目标地址 / DNS"))
            .when(self.page != Page::Single, |e| {
                e.child(div().w(px(150.)).child("备注"))
            })
            .child(div().w(px(56.)).text_center().child(if m.managed {
                "启用"
            } else {
                "来源行"
            }));
        let table = col()
            .min_h_0()
            .flex_1()
            .border_t_1()
            .border_color(rgb(BORDER))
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
                        } else if self.filter != RuleFilter::All {
                            "这个分类暂时没有规则"
                        } else if m.managed {
                            "点击「新增规则」添加第一条规则"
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
                    .track_scroll(&self.rule_scroll)
                    .flex_1()
                    .min_h_0(),
                )
            });
        col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(0xffffff))
            .child(
                col()
                    .flex_none()
                    .gap_3()
                    .p_4()
                    .child(title)
                    .when(!m.managed, |e| e.child(hint(self.summary(m)).truncate()))
                    .child(
                        row()
                            .child(
                                grow().child(
                                    Input::new(&self.search)
                                        .prefix(Icon::new(IconName::Search).small())
                                        .cleanable(true),
                                ),
                            )
                            .child(hint(format!("{count} 条")).flex_none())
                            .when(
                                m.managed && !self.offline && self.page == Page::Rules,
                                |e| {
                                    e.child(
                                        Button::new("add-rule")
                                            .label("新增规则")
                                            .icon(IconName::Plus)
                                            .primary()
                                            .on_click(cx.listener(|s, _, w, cx| {
                                                s.inspect_rule(None, w, cx)
                                            })),
                                    )
                                },
                            ),
                    ),
            )
            .when(
                query.contains('.')
                    && domain.is_some()
                    && !query.contains(['*', '/', ',', ':'])
                    && !query.contains(char::is_whitespace)
                    && query.parse::<std::net::IpAddr>().is_err(),
                |e| {
                    let text = fields::preview(p, &query, &upstream);
                    e.child(
                        hint(text.clone())
                            .id("preview")
                            .mx_4()
                            .mb_2()
                            .flex_none()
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
        let target = match &r.target {
            crate::Target::Dns(pool) => {
                format!("DNS  {}", fields::display(pool).replace(", ", " → "))
            }
            crate::Target::Ip(ip) => ip.to_string(),
        };
        let details = format!("{}\n{}\n{}", r.domain, target, r.comment);
        let cell = if m.managed {
            row().justify_center().child(
                Switch::new(("rule", index))
                    .accessibility_label(r.domain.clone())
                    .small()
                    .checked(r.enabled)
                    .disabled(self.offline || self.page == Page::Single)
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
                .when(
                    r.domain.len() > 23 || target.len() > 32 || r.comment.chars().count() > 10,
                    |e| {
                        e.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(details.clone())
                                .build(window, cx)
                        })
                    },
                )
                .w_full()
                .px_4()
                .h(px(38.))
                .border_b_1()
                .border_color(rgb(0xeef2f0))
                .when(self.single_index() == Some(index), |e| e.bg(rgb(SELECTED)))
                .when(m.managed && !self.offline, |e| {
                    e.cursor_pointer().hover(|e| e.bg(rgb(0xedf6f3))).on_click(
                        cx.listener(move |s, _, w, cx| s.inspect_rule(Some(index), w, cx)),
                    )
                })
                .when(!r.enabled, |e| e.text_color(rgb(MUTED)))
                .child(
                    grow()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(r.domain.clone()),
                )
                .child(
                    mono()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .when(matches!(r.target, crate::Target::Dns(_)), |e| {
                            e.text_color(rgb(BLUE))
                        })
                        .child(target),
                )
                .when(self.page != Page::Single, |e| {
                    e.child(hint(r.comment.clone()).w(px(150.)).truncate())
                })
                .child(
                    cell.w(px(56.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                ),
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
            Page::Global => {
                let dns_hint = if m.sandbox {
                    "沙箱没有默认上游。多个地址用逗号分隔，例如 192.0.2.1, 192.0.2.2:53"
                } else {
                    "留空自动获取。多个地址用逗号分隔，例如 192.0.2.1, [2001:db8::1]:53"
                };
                body = body
                    .child(label("上游地址"))
                    .child(Input::new(&self.dns))
                    .child(hint(dns_hint))
                    .when(!m.sandbox,|e|e.child(hint(network::automatic(m))))
                    .child(label("当前网络"))
                    .child(hint(m.network.clone()));
                if !m.listeners.is_empty() && !self.offline {
                    let addresses = m.listeners.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                    body = body.child(label("本地 DNS 监听地址")).child(hint(addresses));
                }
            }
            Page::Edit | Page::Create => {
                let fixed = self.page == Page::Edit && self.selected == 0;
                body = body
                    .child(row().gap_4().flex_none()
                        .child(col().w(px(212.)).gap_2()
                            .child(label("配置名称"))
                            .child(Input::new(&self.name).readonly(fixed)))
                        .child(col().flex_1().min_w_0().gap_2()
                            .child(row().child(label("独立上游 DNS")).child(hint("留空继承全局，多个地址用逗号分隔")))
                            .child(Input::new(&self.dns))))
                    .child(row().flex_none().child(label("解析规则"))
                        .child(hint("每行一条，行首加 ! 暂停，行尾用 # 写备注。")))
                    .child(Textarea::new(&self.editor).flex_1().min_h(px(116.)))
                    .child(hint("精确域名优先，其次匹配最长通配后缀。用 dns:// 指定转发上游。"));
            }
            Page::Rules | Page::Logs | Page::SystemLogs | Page::Single => unreachable!(),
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
            .child(
                body.bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .rounded_lg()
                    .p_4(),
            )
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
            .bg(rgb(0xf6f8f7))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .line_height(px(21.));
        let Some(m) = self.manager.as_ref() else {
            return root
                .items_center()
                .justify_center()
                .child(label(format!("{}…", self.pending)));
        };
        root.flex_col().child(self.header(m, cx)).child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .when(
                    matches!(
                        self.page,
                        Page::Rules
                            | Page::Single
                            | Page::Original
                            | Page::Takeover
                            | Page::Create
                            | Page::Edit
                            | Page::Delete
                    ),
                    |e| e.child(self.sidebar(m, cx)),
                )
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .when(
                            matches!(self.page, Page::Adapters | Page::Global | Page::Undo),
                            |e| {
                                e.child(
                                    row()
                                        .h(px(48.))
                                        .flex_none()
                                        .px_6()
                                        .bg(rgb(0xffffff))
                                        .border_b_1()
                                        .border_color(rgb(BORDER))
                                        .child(
                                            nav(cx, "net-adapters", "网卡接管", Page::Adapters)
                                                .when(self.page == Page::Adapters, |b| b.primary()),
                                        )
                                        .child(
                                            nav(cx, "net-global", "全局上游", Page::Global)
                                                .when(self.page == Page::Global, |b| b.primary()),
                                        )
                                        .child(grow())
                                        .when(m.managed, |r| {
                                            r.child(
                                                nav(cx, "net-undo", "撤销接管", Page::Undo)
                                                    .ghost()
                                                    .text_color(rgb(RED)),
                                            )
                                        }),
                                )
                            },
                        )
                        .when_some(
                            m.issue.clone().or_else(|| self.network_notice.clone()),
                            |e, text| {
                                let problem = m.issue.is_some();
                                e.child(
                                    row()
                                        .mx_6()
                                        .mt_3()
                                        .py_2()
                                        .px_3()
                                        .rounded_lg()
                                        .flex_none()
                                        .bg(rgb(if problem { 0xfff2d9 } else { SELECTED }))
                                        .text_color(rgb(if problem { 0x914000 } else { GREEN }))
                                        .child(
                                            grow()
                                                .id("network-notice")
                                                .max_h(px(64.))
                                                .overflow_y_scroll()
                                                .child(text),
                                        )
                                        .when(!problem, |r| {
                                            r.child(
                                                Button::new("dismiss-notice")
                                                    .ghost()
                                                    .icon(IconName::Close)
                                                    .on_click(cx.listener(|s, _, _, cx| {
                                                        s.network_notice = None;
                                                        cx.notify();
                                                    })),
                                            )
                                        }),
                                )
                            },
                        )
                        .when_some(
                            self.error.clone().filter(|_| self.page != Page::Single),
                            |e, err| {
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
                            },
                        )
                        .child(match self.page {
                            Page::Rules => self.rules(m, cx),
                            Page::Single => div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(self.rules(m, cx))
                                .child(self.single_view(m, cx)),
                            Page::Logs | Page::SystemLogs => self.logs_page(m, cx),
                            _ => self.form_page(m, cx),
                        }),
                ),
        )
    }
}

impl Render for Desktop {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self
            .manager
            .as_ref()
            .map(|manager| live::Status::new(manager, self.offline));
        let status = status.as_ref().or(self.pending_status.as_ref());
        let frame = col().size_full().bg(rgb(0xffffff)).text_color(rgb(INK));
        #[cfg(windows)]
        let frame = frame
            .border_1()
            .border_color(rgb(BORDER))
            .child(caption(_window, self.manager.as_ref()));
        frame
            .child(self.workspace(cx))
            .when_some(status, |frame, st| frame.child(st.footer()))
    }
}

#[cfg(windows)]
fn caption(window: &Window, manager: Option<&Manager>) -> Div {
    let title = match manager {
        Some(m) if m.managed => format!(
            "{}   ·   {}",
            if m.enabled {
                "当前配置"
            } else {
                "待启用配置"
            },
            m.config.profiles[m.config.active].name
        ),
        Some(_) => "系统 Hosts 导入预览".to_owned(),
        None => "Hosts Manager".to_owned(),
    };
    // Keep Windows non-client hit testing, including snap layouts and native close.
    let button = |id: &'static str, area, icon: Div| {
        div()
            .id(id)
            .window_control_area(area)
            .w(px(46.))
            .h_full()
            .flex_none()
            .flex()
            .justify_center()
            .items_center()
            .hover(|e| e.bg(rgb(if id == "close" { 0xffd8d5 } else { 0xe0e8e6 })))
            .child(icon)
    };
    let square = || div().size(px(11.)).border_1().border_color(rgb(INK));
    let zoom = if window.is_maximized() {
        div()
            .relative()
            .size(px(13.))
            .child(square().absolute().right_0().top_0())
            .child(square().absolute().left_0().bottom_0().bg(rgb(SOFT)))
    } else {
        square()
    };
    row()
        .gap_0()
        .h(px(34.))
        .w_full()
        .flex_none()
        .bg(rgb(SOFT))
        .child(
            row()
                .id("drag-title")
                .window_control_area(WindowControlArea::Drag)
                .flex_1()
                .h_full()
                .pl_4()
                .min_w_0()
                .child(hint(title).truncate()),
        )
        .child(button(
            "minimize",
            WindowControlArea::Min,
            div().w(px(12.)).h(px(1.5)).bg(rgb(INK)),
        ))
        .child(button("maximize", WindowControlArea::Max, zoom))
        .child(button(
            "close",
            WindowControlArea::Close,
            div()
                .relative()
                .bottom(px(2.))
                .font_family("Segoe UI")
                .text_size(px(24.))
                .line_height(px(28.))
                .child("×"),
        ))
}
