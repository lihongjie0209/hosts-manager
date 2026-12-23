use super::*;
use gpui_kit::component::{WindowExt, tooltip::Tooltip};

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
            .bg(rgb(0xffffff))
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
        .py_2()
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

const INSTALL_NOTE: &str =
    "仅替换可执行文件，配置保持不变。安装后请完全退出应用（包括托盘和后台服务），重新打开后生效。";

impl Desktop {
    fn confirm_update(&self, window: &mut Window, cx: &mut Context<Self>) {
        let UpdateState::Available(version) = &self.update else {
            return;
        };
        let version = version.clone();
        let target = cx.weak_entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let target = target.clone();
            let expected = version.clone();
            let confirm = Button::new("install-update")
                .primary()
                .label("确认下载并安装")
                .on_click(move |_, w, cx| {
                    w.close_dialog(cx);
                    let _ = target.update(cx, |s, cx| {
                        if matches!(&s.update, UpdateState::Available(v) if *v == expected)
                            && s.manager.as_ref().is_some_and(|m| !m.sandbox)
                        {
                            s.install_update(cx);
                        }
                    });
                });
            dialog
                .title(format!("下载并安装 v{version}？"))
                .centered()
                .width(px(430.))
                .child(INSTALL_NOTE)
                .footer(
                    row()
                        .justify_end()
                        .child(
                            Button::new("cancel-update")
                                .label("取消")
                                .on_click(|_, w, cx| w.close_dialog(cx)),
                        )
                        .child(confirm),
                )
        });
    }

    fn update_section(&self, sandbox: bool, cx: &Context<Self>) -> Div {
        let (status, color) = match &self.update {
            UpdateState::Idle => ("尚未检查更新".into(), MUTED),
            UpdateState::Checking => ("正在检查更新…".into(), MUTED),
            UpdateState::Current => ("已是最新版本".into(), GREEN),
            UpdateState::Available(v) => (format!("有新版本 v{v}"), GREEN),
            UpdateState::Installing => ("正在下载并安装，请勿退出…".into(), MUTED),
            UpdateState::Installed(v) => {
                (format!("已安装 v{v}，完全退出后重新打开即可生效"), GREEN)
            }
            UpdateState::Failed(error) => (format!("更新失败 · {error}"), RED),
        };
        let blocked = matches!(
            self.update,
            UpdateState::Checking | UpdateState::Installing | UpdateState::Installed(_)
        );
        col()
            .gap_1()
            .child(
                row()
                    .gap_3()
                    .child(label(concat!(
                        "Hosts Manager  v",
                        env!("CARGO_PKG_VERSION")
                    )))
                    .child(grow())
                    .child(
                        Button::new("check-update")
                            .label("检查更新")
                            .disabled(blocked)
                            .on_click(cx.listener(|s, _, _, cx| s.check_update(cx))),
                    )
                    .when(
                        !sandbox && matches!(self.update, UpdateState::Available(_)),
                        |r| {
                            r.child(
                                Button::new("request-update")
                                    .primary()
                                    .label("下载并安装")
                                    .on_click(cx.listener(|s, _, w, cx| s.confirm_update(w, cx))),
                            )
                        },
                    ),
            )
            .child(hint(status).text_color(rgb(color)))
            .child(setting(
                "自动检查更新",
                if sandbox {
                    "沙箱仅支持手动检查，无法安装更新。"
                } else {
                    "启动时及每 24 小时检查一次，确认后才会下载并安装。"
                },
                Switch::new("auto-update")
                    .checked(!sandbox && self.settings.auto_update)
                    .disabled(sandbox)
                    .on_change(cx.listener(|s, val: &bool, _, cx| {
                        s.settings.auto_update = *val;
                        cx.notify()
                    })),
            ))
    }

    pub(super) fn settings_page(&self, m: &Manager, cx: &Context<Self>) -> Div {
        col()
            .flex_none()
            .child(self.update_section(m.sandbox, cx))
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
                        if !*val {
                            s.inspected = None;
                        }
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
        let inspected = self
            .inspected
            .as_ref()
            .filter(|_| !system && m.settings.logging);
        let compact = inspected.is_some();
        let mut page = col().p_4().flex_1().min_w_0().min_h_0().gap_3().child(
            row()
                .flex_none()
                .child(heading(if system {
                    "系统日志"
                } else {
                    "查询日志"
                }))
                .child(hint(format!("{count} / {total} 条")))
                .child(grow())
                .child(
                    div().w(px(306.)).child(
                        Input::new(filter)
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    ),
                )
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
                                    s.inspected = None;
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
            .bg(rgb(0xffffff))
            .min_w_0()
            .flex_1()
            .min_h_0()
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .overflow_hidden()
            .child(
                (if system {
                    system_columns(["本地时间", "级别", "来源", "消息"])
                } else if compact {
                    columns(
                        ["时间", "域名 / 配置", "解析来源", "结果", "总计 / 上游"],
                        COMPACT_WIDTHS,
                    )
                } else {
                    columns(
                        [
                            "本地时间",
                            "域名 / 配置",
                            "解析来源",
                            "结果",
                            "上游耗时",
                            "总耗时",
                        ],
                        QUERY_WIDTHS,
                    )
                })
                .bg(rgb(0xf6f8f7))
                .h(px(34.))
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
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|i| {
                                let index = *filtered.get(i)?;
                                let manager = s.manager.as_ref()?;
                                if system {
                                    Some(system_row(index, manager.system_logs.get(index)?))
                                } else {
                                    let log = manager.logs.get(index)?;
                                    Some(log_row(
                                        index,
                                        log,
                                        compact,
                                        s.inspected.as_ref() == Some(log),
                                        cx,
                                    ))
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
        let help = if system {
            "悬停查看完整记录"
        } else if compact {
            "详情已冻结，点击其他记录可切换"
        } else {
            "点击记录查看上游请求和响应详情"
        };
        page.child(
            row()
                .items_stretch()
                .min_h_0()
                .flex_1()
                .gap_3()
                .child(table)
                .when_some(inspected, |r, log| r.child(query_detail(log, cx))),
        )
        .child(
            row()
                .flex_none()
                .child(hint(note))
                .child(grow())
                .child(hint(help)),
        )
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
            &log.transport,
            origin(log).0,
        ]
        .into_iter()
        .any(|s| s.to_lowercase().contains(query))
        || log.attempts.iter().any(|a| {
            a.address.to_string().contains(query)
                || a.transport.to_lowercase().contains(query)
                || a.outcome.to_lowercase().contains(query)
        })
}

const COMPACT_WIDTHS: [f32; 5] = [66., 0., 136., 94., 74.];
const QUERY_WIDTHS: [f32; 6] = [68., 0., 142., 0., 78., 78.];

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

fn duration(us: u64) -> String {
    if us < 1_000 {
        format!("{us} µs")
    } else {
        format!("{:.2} ms", us as f64 / 1000.)
    }
}

fn total_time(log: &QueryLog) -> String {
    // Older records only carry whole milliseconds.
    if log.elapsed_us == 0 && log.transport.is_empty() {
        format!("{} ms", log.elapsed_ms)
    } else {
        duration(log.elapsed_us)
    }
}

fn upstream_time(log: &QueryLog) -> String {
    if log.attempts.is_empty() {
        return "—".into();
    }
    let measured = duration(
        log.attempts
            .iter()
            .fold(0u64, |sum, a| sum.saturating_add(a.elapsed_us)),
    );
    if log.result.contains("条中间尝试") {
        format!("≥{measured}")
    } else {
        measured
    }
}

fn origin(log: &QueryLog) -> (&str, &str) {
    if log.source == "本地规则" {
        ("固定 Hosts", "本地规则")
    } else if let Some(address) = log.source.strip_prefix("分流 · ") {
        ("域名 DNS 规则", address)
    } else if log.source.parse::<std::net::SocketAddr>().is_ok() {
        ("默认上游", &log.source)
    } else {
        (&log.source, "")
    }
}

fn outcome_color(status: &str) -> u32 {
    match status.split_whitespace().next().unwrap_or("") {
        "NOERROR" => GREEN,
        "NXDOMAIN" | "UDP" => 0x914000,
        _ => RED,
    }
}

fn log_row(
    i: usize,
    log: &QueryLog,
    compact: bool,
    selected: bool,
    cx: &Context<Desktop>,
) -> Stateful<Div> {
    let (time, _) = local_time(log.timestamp_ms, "%H:%M:%S");
    let (source, address) = origin(log);
    let (status, detail) = log.result.split_once(" · ").unwrap_or((&log.result, ""));
    let attempts = match log.attempts.len() {
        0 => String::new(),
        n => format!("{n} 次请求"),
    };
    let transport = format!("{}  {}", log.qtype, log.transport);
    let mut cells = [
        (time.as_str(), transport.as_str(), MUTED),
        (&log.domain, &log.profile, INK),
        (
            source,
            address,
            if source == "域名 DNS 规则" {
                0x007c68
            } else {
                INK
            },
        ),
        (status, detail, outcome_color(status)),
        (&upstream_time(log), attempts.as_str(), INK),
        (&total_time(log), "", INK),
    ];
    let widths = if compact {
        cells[4] = (cells[5].0, cells[4].0, INK);
        COMPACT_WIDTHS.as_slice()
    } else {
        QUERY_WIDTHS.as_slice()
    };
    let mut item = row()
        .w_full()
        .gap_2()
        .h(px(50.))
        .px_3()
        .border_b_1()
        .border_color(rgb(BORDER))
        .text_size(px(13.));
    for ((first, second, color), width) in cells.into_iter().zip(widths.iter().copied()) {
        let column = if width == 0. {
            col().flex_1().min_w_0()
        } else {
            col().w(px(width)).flex_none()
        };
        item = item.child(
            column
                .child(
                    div()
                        .truncate()
                        .text_color(rgb(color))
                        .child(first.to_owned()),
                )
                .when(!second.is_empty(), |e| {
                    e.child(hint(second.to_owned()).text_size(px(12.)).truncate())
                }),
        );
    }
    // Snapshot the displayed record. Incoming queries prepend rows while
    // the inspector is open, so a list index would show unrelated attempts.
    let record = log.clone();
    item.id(("query-log", i))
        .cursor_pointer()
        .when(selected, |e| e.bg(rgb(0xdef3ed)))
        .when(!selected, |e| e.hover(|e| e.bg(rgb(0xf6f8f7))))
        .on_click(cx.listener(move |s, _, _, cx| {
            s.inspected = Some(record.clone());
            cx.notify();
        }))
}

fn query_detail(log: &QueryLog, cx: &Context<Desktop>) -> Div {
    let (_, date) = local_time(log.timestamp_ms, "%H:%M:%S");
    let (source, address) = origin(log);
    let transport = if log.transport.is_empty() {
        "未记录"
    } else {
        &log.transport
    };
    let mut body = col()
        .gap_2()
        .p_3()
        .flex_none()
        .text_size(px(13.))
        .line_height(px(19.))
        .child(label(format!("{}   {}", log.qtype, log.domain)))
        .child(hint(format!(
            "{date}   ·   {}   ·   客户端 {transport}",
            log.profile
        )))
        .child(format!("{source}   {address}"))
        .child(format!(
            "{}   ·   总耗时 {}",
            if log.attempts.is_empty() {
                "上游耗时 —".into()
            } else {
                format!("上游累计 {}", upstream_time(log))
            },
            total_time(log)
        ))
        .child(
            div()
                .text_color(rgb(outcome_color(
                    log.result.split_whitespace().next().unwrap_or(""),
                )))
                .child(log.result.clone()),
        );
    if log.attempts.is_empty() {
        body = body.child(hint(if log.source == "本地规则" {
            "由本地规则直接响应，未请求上游。"
        } else {
            "无上游尝试记录。"
        }));
    } else {
        body = body.child(label(format!("上游请求   {}", log.attempts.len())));
    }
    for (i, attempt) in log.attempts.iter().enumerate() {
        body = body.child(
            col()
                .flex_none()
                .bg(rgb(SOFT))
                .rounded_md()
                .p_3()
                .gap_1()
                .child(
                    row()
                        .child(hint(format!("#{}", i + 1)))
                        .child(label(attempt.transport.clone()))
                        .child(grow())
                        .child(duration(attempt.elapsed_us)),
                )
                .child(attempt.address.to_string())
                .child(
                    div()
                        .text_color(rgb(outcome_color(&attempt.outcome)))
                        .child(attempt.outcome.clone()),
                ),
        );
    }
    let action = if log.source == "本地规则" || log.source.starts_with("分流 · ") {
        "定位规则"
    } else {
        "创建规则"
    };
    let record = log.clone();
    col()
        .w(px(308.))
        .min_h_0()
        .flex_none()
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgb(BORDER))
        .rounded_lg()
        .overflow_hidden()
        .child(
            row()
                .flex_none()
                .h(px(34.))
                .px_3()
                .bg(rgb(0xf6f8f7))
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(label("查询详情").text_size(px(14.)))
                .child(grow())
                .child(
                    Button::new("close-inspector")
                        .small()
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("关闭详情")
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.inspected = None;
                            cx.notify()
                        })),
                ),
        )
        .child(
            col()
                .flex_1()
                .min_h_0()
                .id(("attempts", log.timestamp_ms as usize))
                .overflow_y_scroll()
                .child(body),
        )
        .child(
            row()
                .flex_none()
                .p_2()
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    Button::new("rule-from-query")
                        .primary()
                        .w_full()
                        .label(action)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.open_query_rule(&record, w, cx)),
                        ),
                ),
        )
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
            transport: "UDP".into(),
            elapsed_us: 5150,
            attempts: vec![],
        };
        for term in ["dev", "aaaa", "开发", "local", "::1", "udp", ""] {
            assert!(matches_log(&log, term));
        }
        assert!(!matches_log(&log, "other.test"));
        assert_eq!(super::total_time(&log), "5.15 ms");
        assert_eq!(super::upstream_time(&log), "—");
        let mut legacy = log;
        legacy.transport.clear();
        legacy.elapsed_us = 0;
        assert_eq!(super::total_time(&legacy), "5 ms");
        legacy.source = "分流 · 10.0.0.1:53".into();
        assert_eq!(super::origin(&legacy), ("域名 DNS 规则", "10.0.0.1:53"));
        legacy.attempts = vec![
            crate::dns::UpstreamAttempt {
                address: "10.0.0.2:53".parse().unwrap(),
                transport: "UDP".into(),
                elapsed_us: 730,
                outcome: "超时".into(),
            },
            crate::dns::UpstreamAttempt {
                address: "10.0.0.1:53".parse().unwrap(),
                transport: "TCP".into(),
                elapsed_us: 1730,
                outcome: "NOERROR".into(),
            },
        ];
        assert_eq!(super::upstream_time(&legacy), "2.46 ms");
        for term in ["tcp", "10.0.0.2", "超时", "域名 dns 规则"] {
            assert!(matches_log(&legacy, term))
        }
        legacy.source = "[2001:db8::1]:53".into();
        assert_eq!(super::origin(&legacy), ("默认上游", "[2001:db8::1]:53"));
    }
}
