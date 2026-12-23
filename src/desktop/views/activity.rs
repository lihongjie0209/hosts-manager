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
        let system = self.page == Page::SystemLogs;
        let (filter, scroll, total) = if system {
            (
                &self.system_filter,
                &self.system_scroll,
                m.system_logs.len(),
            )
        } else {
            (&self.log_filter, &self.log_scroll, m.logs.len())
        };
        let blocked = !system && (!m.managed || self.offline);
        let query = filter.read(cx).value().trim().to_lowercase();
        let filtered: Vec<_> = (0..total)
            .filter(|&index| {
                if system {
                    matches_system_log(&m.system_logs[index], &query)
                } else {
                    matches_log(&m.logs[index], &query)
                }
            })
            .collect();
        let count = filtered.len();
        let note = if system {
            "本地保存最近 500 条，每 2 秒刷新。"
        } else if self.offline {
            "后台离线，查询日志暂时无法更新。"
        } else if !m.managed {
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
                    .child(heading(if system {
                        "系统日志"
                    } else {
                        "查询日志"
                    }))
                    .child(
                        if system {
                            nav(cx, "to-query", "切换至查询日志", Page::Logs)
                        } else {
                            nav(cx, "to-system", "切换至系统日志", Page::SystemLogs)
                        }
                        .ghost(),
                    )
                    .child(grow())
                    .child(
                        Button::new("refresh-logs")
                            .icon(IconName::RefreshCw)
                            .label("刷新")
                            .disabled(blocked)
                            .on_click(cx.listener(|s, _, _, cx| s.load_logs(cx))),
                    )
                    .child(
                        Button::new("clear-logs")
                            .label("清空")
                            .disabled(total == 0 || blocked || self.confirm_clear)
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
                        Input::new(filter)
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
                    .child(grow().child(if system {
                        "清空本地所有系统日志？包含未匹配筛选条件的记录。"
                    } else {
                        "清空所有查询记录？未匹配筛选条件的记录也会删除。"
                    }))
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
                            .disabled(blocked)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if !s.confirm_clear || (s.page == Page::SystemLogs) != system {
                                    return;
                                }
                                s.confirm_clear = false;
                                if system {
                                    s.apply_then(
                                        "正在清空系统日志",
                                        s.selected,
                                        Page::SystemLogs,
                                        cx,
                                        Manager::clear_system_logs,
                                    )
                                } else {
                                    s.apply_then(
                                        "正在清空查询日志",
                                        s.selected,
                                        Page::Logs,
                                        cx,
                                        Manager::clear_logs,
                                    )
                                }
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
                (if system {
                    system_columns(["本地时间", "级别", "来源", "消息"])
                } else {
                    log_columns(["本地时间", "域名", "类型", "配置", "来源", "结果", "耗时"])
                })
                .bg(rgb(SOFT))
                .h(px(38.))
                .text_color(rgb(MUTED)),
            );
        if count == 0 {
            let message = if total == 0 && system {
                "暂无系统日志"
            } else if total == 0 {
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
                    .when(!system && !m.settings.logging && !self.offline, |e| {
                        e.child(nav(cx, "open-settings", "前往设置", Page::Settings))
                    }),
            );
        } else {
            table = table.child(
                uniform_list(
                    if system {
                        "system-log-rows"
                    } else {
                        "query-log-rows"
                    },
                    count,
                    cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                        range
                            .filter_map(|i| {
                                let index = *filtered.get(i)?;
                                let manager = s.manager.as_ref()?;
                                if system {
                                    Some(system_row(index, manager.system_logs.get(index)?))
                                } else {
                                    Some(log_row(index, manager.logs.get(index)?))
                                }
                            })
                            .collect()
                    }),
                )
                .track_scroll(scroll)
                .min_h_0()
                .flex_1(),
            );
        }
        page.child(table).child(hint(format!(
            "显示 {count} / {total} 条   ·   悬停查看完整记录"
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
    columns(cells, [84., 0., 55., 84., 78., 0., 65.])
}

fn system_columns(cells: [&str; 4]) -> Div {
    columns(cells, [122., 60., 110., 0.])
}

fn columns<const N: usize>(cells: [&str; N], widths: [f32; N]) -> Div {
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

fn matches_system_log(log: &SystemLog, query: &str) -> bool {
    query.is_empty()
        || [&log.level, &log.source, &log.message]
            .into_iter()
            .any(|s| s.to_lowercase().contains(query))
}

fn system_row(i: usize, log: &SystemLog) -> Stateful<Div> {
    let (time, date) = local_time(log.timestamp_ms, "%m-%d %H:%M:%S");
    let details = format!(
        "{}   ·   {}   ·   {}\n{}",
        date, log.level, log.source, log.message
    );
    let tone = match log.level.as_str() {
        "错误" => RED,
        "警告" => 0x914000,
        _ => INK,
    };
    system_columns([&time, &log.level, &log.source, &log.message])
        .h(px(42.))
        .text_color(rgb(tone))
        .id(("system-log", i))
        .hover(|e| e.bg(rgb(SOFT)))
        .tooltip(move |w, cx| Tooltip::new(details.clone()).build(w, cx))
}

fn local_time(timestamp_ms: u64, format: &str) -> (String, String) {
    let timestamp = i64::try_from(timestamp_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|d| d.with_timezone(&chrono::Local));
    let time = timestamp
        .map(|d| d.format(format).to_string())
        .unwrap_or_else(|| "—".into());
    let date = timestamp
        .map(|d| d.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| "—".into());
    (time, date)
}

fn log_row(i: usize, log: &QueryLog) -> Stateful<Div> {
    let (time, date) = local_time(log.timestamp_ms, "%H:%M:%S");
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
    use super::{QueryLog, SystemLog, matches_log, matches_system_log};
    #[test]
    fn system_filter_matches_source_message_and_level() {
        let log = SystemLog {
            timestamp_ms: 0,
            level: "错误".into(),
            source: "DNS".into(),
            message: "Wi-Fi 不可用".into(),
        };
        for term in ["错误", "dns", "wi-fi", "不可用", ""] {
            assert!(matches_system_log(&log, term))
        }
        assert!(!matches_system_log(&log, "正常"));
    }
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
