use super::*;
use gpui_kit::component::checkbox::Checkbox;

const BYPASS: &str = "未选中的网卡将保留原 DNS，部分查询可能绕过本地规则。";

pub(super) fn automatic(m: &Manager) -> String {
    if let Some(proxy) = m.proxy
        && m.policy == Policy::Smart
    {
        format!("Mihomo 自动上游 {proxy}")
    } else if !m.defaults.is_empty() {
        format!("网卡 DNS {}", fields::display(&m.defaults))
    } else {
        "自动获取 DNS".into()
    }
}

fn tunnel(a: &Adapter) -> bool {
    a.reason.is_none()
        && !a.smart
        && matches!(
            a.name.to_ascii_lowercase().as_str(),
            "mihomo" | "clash" | "clash tun" | "meta"
        )
}

impl Desktop {
    pub(super) fn takeover_targets(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let mode = match &m.policy {
            Policy::Smart => "智能选择",
            Policy::Manual(_) => "手动选择",
        };
        let blocked = m.network.starts_with("暂不可接管");
        col()
            .gap_2()
            .flex_none()
            .child(
                row()
                    .child(label(format!("目标网卡与自动上游  ·  {mode}")))
                    .child(grow())
                    .child(
                        nav(cx, "edit-targets", "调整网卡", Page::Adapters).icon(IconName::Network),
                    ),
            )
            .child(
                div()
                    .bg(rgb(SOFT))
                    .p_3()
                    .rounded_lg()
                    .when(blocked, |e| e.text_color(rgb(RED)))
                    .child(m.network.clone()),
            )
            .when_some(m.proxy.filter(|_| m.policy==Policy::Smart && !blocked), |e,proxy| {
                e.child(col().gap_1().p_3().rounded_lg().bg(rgb(0xe1f4ef))
                    .child(label("发现 Mihomo Fake-IP，将同时接管它的网卡").text_color(rgb(BLUE)))
                    .child(hint(format!("全局和「系统 Hosts」默认使用 {proxy}，可手动更改。Mihomo 退出后，自动上游将切回物理网卡 DNS。"))))
            })
            .child(hint(if m.adapters.iter().any(|a| tunnel(a) && !m.targets.contains(&a.id)) {
                "存在未选中的代理网卡，部分查询可能绕过本地规则。可在「调整网卡」中核对范围。"
            } else { BYPASS }).text_color(rgb(0x914000)))
    }

    pub(super) fn adapter_settings(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let manual = self.selection.manual;
        let locked = m.enabled || self.offline;
        let mut mode = row();
        for (is_manual, id, title) in [(false, "smart", "智能选择"), (true, "manual", "手动选择")]
        {
            mode = mode.child(
                Button::new(id)
                    .w(px(110.))
                    .label(title)
                    .disabled(locked)
                    .when(manual == is_manual, |b| b.primary().icon(IconName::Check))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !locked {
                            s.selection.manual = is_manual;
                            cx.notify()
                        }
                    })),
            );
        }
        let pair: Vec<_> = m
            .adapters
            .iter()
            .filter(|a| a.reason.is_none() && (a.smart || tunnel(a)))
            .map(|a| a.id.clone())
            .collect();
        if m.adapters.iter().filter(|a| tunnel(a)).count() == 1 && pair.len() > 1 {
            mode = mode.child(
                Button::new("include-tun")
                    .label("选中物理网卡和代理网卡")
                    .disabled(locked)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !locked {
                            s.selection.manual = true;
                            s.selection.ids = pair.clone();
                            cx.notify();
                        }
                    })),
            );
        }
        mode = mode.child(grow()).child(
            Button::new("reload")
                .label("刷新列表")
                .icon(IconName::RefreshCw)
                .disabled(locked)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.apply_then(
                        "正在刷新网卡列表",
                        s.selected,
                        Page::Adapters,
                        cx,
                        Manager::reload_adapters,
                    )
                })),
        );

        let count = m
            .adapters
            .iter()
            .filter(|a| a.reason.is_none() && self.selection.selected(a))
            .count();
        let info = if m.enabled {
            "本地 DNS 正在运行。请先关闭右上角的全局开关，再修改网卡选择。"
        } else if m.managed {
            "此设置对所有配置生效。保存后将在下次开启时应用。"
        } else {
            "此设置对所有配置生效。仅保存选择，不修改系统，确认接管后生效。"
        };
        let mut page = col()
            .gap_3()
            .flex_none()
            .child(
                div()
                    .p_3()
                    .rounded_lg()
                    .bg(rgb(0xecf7f3))
                    .text_color(rgb(0x006451))
                    .child(info),
            )
            .child(mode)
            .child(hint(if manual {
                "仅接管勾选的网卡，不自动添加其他网卡。"
            } else if cfg!(windows) && !m.sandbox {
                "跟踪默认路由和活动物理网卡。发现并验证 Mihomo Fake-IP 后会同时接管，退出后释放代理网卡。手动指定的上游保持不变。"
            } else {
                "自动选择有默认路由且可安全恢复 DNS 的活动物理网卡。"
            }))
            .child(hint(BYPASS).text_color(rgb(0x914000)))
            .child(
                row()
                    .child(label("网络适配器"))
                    .child(grow())
                    .child(hint(format!("已选 {count} 张可用网卡"))),
            );
        if count == 0 {
            page = page.child(
                hint(if manual {
                    "请至少选择一张可用网卡。"
                } else {
                    "没有符合智能选择条件的网卡，请检查网络或改用手动选择。"
                })
                .text_color(rgb(RED)),
            );
        }
        let unavailable = self.selection.unavailable(&m.adapters);
        if manual && !unavailable.is_empty() {
            let detail = unavailable
                .iter()
                .map(|id| {
                    m.adapters
                        .iter()
                        .find(|a| &a.id == id)
                        .map(|a| a.name.as_str())
                        .unwrap_or(id)
                })
                .collect::<Vec<_>>()
                .join("、");
            page = page.child(
                row()
                    .child(
                        grow()
                            .text_color(rgb(RED))
                            .child(format!("以下已选网卡不可用，请刷新或移除后保存。{detail}")),
                    )
                    .child(
                        Button::new("remove-unavailable")
                            .label("移除不可用项")
                            .disabled(locked)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if !locked {
                                    s.selection.ids.retain(|id| !unavailable.contains(id));
                                    cx.notify()
                                }
                            })),
                    ),
            );
        }

        for (i, adapter) in m.adapters.iter().enumerate() {
            let selected = self.selection.selected(adapter);
            let disabled = locked || !manual || adapter.reason.is_some();
            let id = adapter.id.clone();
            let name = if adapter.name.is_empty() {
                id.clone()
            } else {
                adapter.name.clone()
            };
            let reason = adapter.reason.clone();
            let name_id = id.clone();
            let mut item = row()
                .px_3()
                .py_2()
                .min_h(px(44.))
                .gap_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(BORDER))
                .when(selected && reason.is_none(), |e| {
                    e.bg(rgb(0xf1faf7)).border_color(rgb(0xa9d9ca))
                })
                .child(
                    Checkbox::new(("adapter", i))
                        .accessibility_label(name.clone())
                        .checked(selected)
                        .disabled(disabled)
                        .on_change(cx.listener(move |s, on: &bool, _, cx| {
                            if !disabled {
                                s.selection.toggle(&id, *on);
                                cx.notify()
                            }
                        })),
                )
                .child(
                    grow()
                        .id(("adapter-name", i))
                        .when(!disabled, |e| {
                            e.cursor_pointer().on_click(cx.listener(move |s, _, _, cx| {
                                s.selection.toggle(&name_id, !selected);
                                cx.notify()
                            }))
                        })
                        .child(label(name))
                        .when_some(reason.clone(), |e, why| {
                            e.child(hint(why).text_color(rgb(RED)))
                        }),
                );
            item = item.child(if reason.is_some() {
                badge("不可选", RED, 0xffede9)
            } else if selected {
                badge("已选", BLUE, SELECTED)
            } else {
                badge("未选", MUTED, 0xf2f4f7)
            });
            page = page.child(item);
        }
        page.child(label(if m.enabled {
            "当前接管范围与自动上游"
        } else {
            "已保存的目标网卡与自动上游"
        }))
        .child(
            hint(m.network.clone()).when(m.network.starts_with("暂不可接管"), |e| {
                e.text_color(rgb(RED))
            }),
        )
    }
}
