use super::*;
use gpui_kit::component::tooltip::Tooltip;

impl live::Status {
    pub(super) fn footer(&self) -> impl IntoElement {
        let detail = self.detail.clone();
        row()
            .id("activity")
            .flex_none()
            .w_full()
            .h(px(32.))
            .px_4()
            .gap_3()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(SOFT))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .tooltip(move |w, cx| Tooltip::new(detail.clone()).build(w, cx))
            .child(div().size(px(7.)).rounded_full().bg(rgb(if self.running {
                GREEN
            } else {
                0x98a2b3
            })))
            .child(self.scope)
            .child(div().h(px(14.)).w(px(1.)).bg(rgb(BORDER)))
            .child(grow().truncate().child(self.server.clone()))
            .child(label(self.qps.clone()))
            .child(
                row()
                    .gap_1()
                    .child(Icon::new(IconName::ArrowDown).xsmall())
                    .child(format!("收 {}", self.rx)),
            )
            .child(
                row()
                    .gap_1()
                    .child(Icon::new(IconName::ArrowUp).xsmall())
                    .child(format!("发 {}", self.tx)),
            )
    }
}

fn setting(title: &'static str, detail: &'static str, control: Switch) -> Div {
    row()
        .py_4()
        .border_b_1()
        .border_color(rgb(BORDER))
        .gap_4()
        .child(
            col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(label(title))
                .child(hint(detail)),
        )
        .child(control.accessibility_label(title))
}

impl Desktop {
    pub(super) fn settings_page(&self, m: &Manager, cx: &Context<Self>) -> Div {
        col()
            .flex_none()
            .child(setting(
                "系统托盘",
                "关闭主窗口后可从托盘重新打开。完全退出程序会停止服务并恢复网卡 DNS。",
                Switch::new("tray")
                    .checked(self.settings.tray)
                    .on_change(cx.listener(|s, val: &bool, _, cx| {
                        s.settings.tray = *val;
                        cx.notify()
                    })),
            ))
            .child(setting(
                "开机自启",
                if m.sandbox {
                    "沙箱内不修改系统启动项。"
                } else {
                    "登录系统后自动启动 Hosts Manager。"
                },
                Switch::new("autostart")
                    .checked(self.settings.autostart)
                    .disabled(m.sandbox)
                    .on_change(cx.listener(|s, val: &bool, _, cx| {
                        s.settings.autostart = *val;
                        cx.notify()
                    })),
            ))
            .child(setting(
                "记录 DNS 查询",
                "仅在内存中保留最近 500 条查询，包含域名和解析结果。关闭并保存后将清空记录。",
                Switch::new("logging")
                    .checked(self.settings.logging)
                    .on_change(cx.listener(|s, val: &bool, _, cx| {
                        s.settings.logging = *val;
                        cx.notify()
                    })),
            ))
            .child(hint("关闭日志后仍会统计查询速率和 DNS 收发流量。").mt_3())
    }

    pub(super) fn logs_page(&self, m: &Manager, cx: &Context<Self>) -> Div {
        let query = self.log_filter.read(cx).value().trim().to_lowercase();
        let filtered: Vec<_> = m
            .logs
            .iter()
            .enumerate()
            .filter_map(|(i, log)| matches_log(log, &query).then_some(i))
            .collect();
        let count = filtered.len();
        let note = if !m.managed {
            "尚未接管，暂无本地 DNS 查询。"
        } else if !m.settings.logging {
            "记录已关闭，可在设置中开启。"
        } else if !m.enabled {
            "已暂停，仅显示现有记录。"
        } else {
            "最近 500 条内存记录，每 2 秒刷新。"
        };
        let mut page = col()
            .p_6()
            .flex_1()
            .min_h_0()
            .gap_4()
            .child(
                row()
                    .child(heading("查询日志"))
                    .child(grow())
                    .child(
                        Button::new("refresh-logs")
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .disabled(!m.managed || self.offline)
                            .on_click(cx.listener(|s, _, _, cx| s.load_logs(cx))),
                    )
                    .child(
                        Button::new("clear-logs")
                            .label("清空")
                            .disabled(m.logs.is_empty() || self.offline || self.confirm_clear)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.confirm_clear = true;
                                cx.notify()
                            })),
                    )
                    .child(nav(cx, "back", "返回", Page::Rules)),
            )
            .child(
                row().child(grow().child(hint(note))).child(
                    div().w(px(306.)).child(
                        Input::new(&self.log_filter)
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    ),
                ),
            );
        if self.confirm_clear {
            page = page.child(
                row()
                    .p_2()
                    .bg(rgb(0xfff1f0))
                    .rounded_lg()
                    .child(grow().child("清空所有查询记录？未匹配筛选条件的记录也会删除。"))
                    .child(
                        Button::new("cancel-clear")
                            .label("取消")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.confirm_clear = false;
                                cx.notify()
                            })),
                    )
                    .child(
                        Button::new("confirm-clear")
                            .label("确认清空")
                            .danger()
                            .disabled(self.offline)
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.confirm_clear = false;
                                s.apply_then(
                                    "正在清空查询日志",
                                    s.selected,
                                    Page::Logs,
                                    cx,
                                    Manager::clear_logs,
                                )
                            })),
                    ),
            );
        }

        let mut table = col()
            .flex_1()
            .min_h_0()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .overflow_hidden()
            .child(
                log_columns(["本地时间", "域名", "类型", "配置", "来源", "结果", "耗时"])
                    .bg(rgb(SOFT))
                    .h(px(38.))
                    .text_color(rgb(MUTED)),
            );
        if count == 0 {
            let message = if m.logs.is_empty() {
                if !m.settings.logging {
                    "查询日志未开启"
                } else {
                    "暂无查询记录"
                }
            } else {
                "没有符合筛选条件的记录"
            };
            table = table.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .gap_3()
                    .child(Icon::new(IconName::Inbox).large())
                    .child(message)
                    .when(!m.settings.logging, |e| {
                        e.child(nav(cx, "open-settings", "前往设置", Page::Settings))
                    }),
            );
        } else {
            table = table.child(
                uniform_list(
                    "query-log-rows",
                    count,
                    cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                        range
                            .filter_map(|i| {
                                let index = *filtered.get(i)?;
                                let log = s.manager.as_ref()?.logs.get(index)?;
                                Some(log_row(index, log))
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.log_scroll)
                .min_h_0()
                .flex_1(),
            );
        }
        page.child(table).child(hint(format!(
            "显示 {count} / {} 条   ·   悬停查看完整记录",
            m.logs.len()
        )))
    }
}

fn matches_log(log: &QueryLog, query: &str) -> bool {
    query.is_empty()
        || [
            &log.domain,
            &log.qtype,
            &log.profile,
            &log.source,
            &log.result,
        ]
        .into_iter()
        .any(|s| s.to_lowercase().contains(query))
}

fn log_columns(cells: [&str; 7]) -> Div {
    let widths = [84., 0., 55., 84., 78., 0., 65.];
    let mut r = row()
        .w_full()
        .flex_none()
        .gap_2()
        .px_3()
        .text_size(px(13.))
        .border_b_1()
        .border_color(rgb(BORDER));
    for (text, width) in cells.into_iter().zip(widths) {
        let cell = if width == 0. {
            grow()
        } else {
            div().w(px(width)).flex_none()
        };
        r = r.child(cell.truncate().child(text.to_owned()));
    }
    r
}

fn log_row(i: usize, log: &QueryLog) -> Stateful<Div> {
    let timestamp = i64::try_from(log.timestamp_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.with_timezone(&chrono::Local));
    let time = timestamp
        .map(|d| d.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into());
    let date = timestamp
        .map(|d| d.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| "—".into());
    let latency = format!("{} ms", log.elapsed_ms);
    let detail = format!(
        "{}   ·   {}\n{}   {}\n{}   ·   {}\n{}",
        date, latency, log.qtype, log.domain, log.profile, log.source, log.result
    );
    log_columns([
        &time,
        &log.domain,
        &log.qtype,
        &log.profile,
        &log.source,
        &log.result,
        &latency,
    ])
    .h(px(42.))
    .id(("query-log", i))
    .hover(|e| e.bg(rgb(SOFT)))
    .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
}

#[cfg(test)]
mod tests {
    use super::{QueryLog, matches_log};
    #[test]
    fn search_is_case_insensitive_and_includes_context() {
        let log = QueryLog {
            timestamp_ms: 0,
            domain: "api.dev.test".into(),
            qtype: "AAAA".into(),
            profile: "开发".into(),
            source: "Local".into(),
            result: "::1".into(),
            elapsed_ms: 5,
        };
        for term in ["dev", "aaaa", "开发", "local", "::1", ""] {
            assert!(matches_log(&log, term));
        }
        assert!(!matches_log(&log, "other.test"));
    }
}
