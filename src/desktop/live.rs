use super::*;
use std::time::Duration;

impl Desktop {
    /// Serialize explicit operations through apply_then. Background updates
    /// read a snapshot and are discarded if a newer operation took ownership.
    fn poll_snapshot(&self) -> Option<(u64, Manager, bool)> {
        let manager = self.manager.as_ref()?;
        Some((self.generation, manager.clone(), self.page == Page::Logs))
    }

    /// File reads must not wait for a disconnected service or require takeover.
    /// A clear or explicit refresh increments generation before touching storage.
    pub(super) fn watch_system_logs(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(snapshot) = this.update(cx, |s, _| {
                    s.manager
                        .as_ref()
                        .filter(|_| s.page == Page::SystemLogs)
                        .map(|m| (s.generation, m.clone()))
                }) else {
                    break;
                };
                let Some((generation, mut manager)) = snapshot else {
                    continue;
                };
                let logs = cx
                    .background_executor()
                    .spawn(async move { manager.load_system_logs().map(|_| manager.system_logs) })
                    .await;
                if this
                    .update(cx, move |s, cx| {
                        if s.page != Page::SystemLogs || generation != s.generation {
                            return;
                        }
                        let Some(current) = s.manager.as_mut() else {
                            return;
                        };
                        match logs {
                            Ok(logs) => current.system_logs = logs,
                            Err(err) => s.report_error(format!("读取系统日志失败，{err:#}"), cx),
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn watch_service(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let Ok(snapshot) = this.update(cx, |s, _| s.poll_snapshot()) else {
                    break;
                };
                let Some((generation, mut manager, logs)) = snapshot else {
                    continue;
                };
                let (manager, result, log_error) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = manager.refresh();
                        let log_error = if logs
                            && result.is_ok()
                            && manager.managed
                            && !manager.network.starts_with("后台已退出")
                        {
                            manager.load_logs().err()
                        } else {
                            None
                        };
                        (manager, result, log_error)
                    })
                    .await;
                if this
                    .update(cx, move |s, cx| {
                        if s.generation != generation {
                            return;
                        }
                        s.offline = result.is_err() || manager.network.starts_with("后台已退出");
                        if logs
                            && s.page == Page::Logs
                            && let Some(err) = log_error
                        {
                            s.report_error(format!("读取查询日志失败，{err:#}"), cx);
                        }
                        if matches!(result, Ok(true)) {
                            s.sync_manager(manager, cx);
                        } else if result.is_ok()
                            && let Some(current) = s.manager.as_mut()
                        {
                            current.stats = manager.stats;
                            if logs && s.page == Page::Logs {
                                current.logs = manager.logs;
                            }
                        }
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

    /// A tray or daemon state change invalidates old confirmations. Preserve
    /// editable text unless the underlying data for that form actually changed.
    pub(crate) fn sync_manager(&mut self, mut manager: Manager, cx: &mut Context<Self>) {
        let Some(previous) = &mut self.manager else {
            return;
        };
        self.generation += 1;
        self.offline = manager.network.starts_with("后台已退出");
        if !manager.settings.logging {
            self.inspected = None;
        }
        let replaced = previous.managed != manager.managed;
        let changed = previous.config != manager.config;
        match self.page {
            Page::Settings => self.stale_form |= previous.settings != manager.settings,
            Page::Edit | Page::Single | Page::Create | Page::Global => {
                self.stale_form |= replaced || changed
            }
            Page::Adapters
                if previous.policy == manager.policy && !replaced && !manager.enabled => {}
            Page::Logs => {}
            Page::SystemLogs => manager.system_logs = std::mem::take(&mut previous.system_logs),
            _ => self.page = Page::Rules,
        }
        if replaced || changed {
            self.selected = manager.config.active
        }
        self.manager = Some(manager);
        cx.notify();
    }

    pub(super) fn load_logs(&mut self, cx: &mut Context<Self>) {
        self.confirm_clear = false;
        if self.page == Page::SystemLogs {
            self.apply_then(
                "正在读取系统日志",
                self.selected,
                Page::SystemLogs,
                cx,
                Manager::load_system_logs,
            );
            return;
        }
        self.apply_then(
            "正在读取查询日志",
            self.selected,
            Page::Logs,
            cx,
            Manager::load_logs,
        )
    }
}

pub(super) struct Status {
    pub scope: &'static str,
    pub server: String,
    pub detail: String,
    pub qps: String,
    pub rx: String,
    pub tx: String,
    pub running: bool,
}

impl Status {
    pub fn new(m: &Manager, offline: bool) -> Self {
        let running = m.enabled && !offline;
        let scope = if offline {
            "接管状态未知"
        } else if m.sandbox {
            "沙箱 · 未改系统 DNS"
        } else if !m.managed {
            "系统 DNS · 未接管"
        } else if running {
            "系统 DNS · 已接管"
        } else {
            "系统 DNS · 已暂停"
        };
        let server = if offline {
            "监听状态未知".into()
        } else if !running {
            "DNS 未监听".into()
        } else if let Some(first) = m.listeners.first() {
            if m.listeners.len() > 1 {
                format!("监听 {first} 等 {} 个地址", m.listeners.len())
            } else {
                format!("监听 {first}")
            }
        } else {
            "无监听地址".into()
        };
        let stats = &m.stats;
        let endpoints = m
            .listeners
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("、");
        let detail = if offline {
            "当前无法获取后台状态".into()
        } else {
            format!(
                "{}\n{}\n累计 {} 次查询，接收 {} B，发送 {} B",
                m.network, endpoints, stats.queries, stats.rx_bytes, stats.tx_bytes
            )
        };
        let qps = if offline {
            "— QPS".into()
        } else if running {
            format!("{:.1} QPS", stats.qps)
        } else {
            "0 QPS".into()
        };
        let rate = |v| {
            if offline {
                "—".to_owned()
            } else if running {
                bytes(v)
            } else {
                "0 B/s".to_owned()
            }
        };
        Self {
            scope,
            server,
            detail,
            qps,
            rx: rate(stats.rx_bps),
            tx: rate(stats.tx_bps),
            running,
        }
    }
}

fn bytes(n: f64) -> String {
    if n >= 1_048_576. {
        format!("{:.1} MiB/s", n / 1_048_576.)
    } else if n >= 1024. {
        format!("{:.1} KiB/s", n / 1024.)
    } else {
        format!("{n:.0} B/s")
    }
}

#[cfg(test)]
mod tests {
    use super::bytes;
    #[test]
    fn rates_are_bytes_per_second() {
        assert_eq!(bytes(0.), "0 B/s");
        assert_eq!(bytes(1536.), "1.5 KiB/s");
        assert_eq!(bytes(2_097_152.), "2.0 MiB/s");
    }
}
