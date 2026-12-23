//! Compare accepted runtime configurations, never speculative adapter scans.
//! During UAC and writes the main loop has no Manager, so no event is emitted.
use super::{Manager, Policy, fields};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct NetworkState {
    running: bool,
    targets: Vec<String>,
    proxy: Option<SocketAddr>,
    upstream: String,
    issue: Option<String>,
}

impl NetworkState {
    pub(super) fn read(m: &Manager) -> Self {
        if !m.managed || m.sandbox || !m.enabled {
            return Self::default();
        }
        let profile = &m.config.profiles[m.config.active];
        let proxy = (m.policy == Policy::Smart).then_some(m.proxy).flatten();
        let upstream = if !profile.upstreams.is_empty() {
            format!("配置指定上游 {}", fields::display(&profile.upstreams))
        } else if !m.config.upstreams.is_empty() {
            format!("全局指定上游 {}", fields::display(&m.config.upstreams))
        } else if let Some(proxy) = proxy {
            format!("自动上游 Mihomo {proxy}")
        } else if !m.defaults.is_empty() {
            format!("网卡上游 {}", fields::display(&m.defaults))
        } else {
            "使用网卡提供的 DNS".into()
        };
        Self {
            running: true,
            targets: m.targets.clone(),
            proxy,
            upstream,
            issue: m.issue.clone(),
        }
    }

    fn notice(&self, old: &Self) -> Option<(&'static str, String)> {
        if !self.running {
            return None;
        }
        if let Some(problem) = &self.issue {
            return (old.issue.is_none()).then(|| ("网卡切换未完成", problem.clone()));
        }
        let title = match (old.running, old.proxy, self.proxy) {
            (false, _, Some(_)) => "本地 DNS 已启用，已接管 Mihomo 网卡",
            (false, _, None) => "本地 DNS 已启用",
            (true, None, Some(_)) => "已发现并接管 Mihomo",
            (true, Some(_), None) => "已释放 Mihomo 网卡接管",
            (true, Some(a), Some(b)) if a != b => "Mihomo DNS 已变更",
            _ if old.issue.is_some() => "网卡接管已恢复",
            _ if old.targets != self.targets => "已更新接管网卡",
            _ if old.upstream != self.upstream => "默认上游已更新",
            _ => return None,
        };
        Some((
            title,
            format!("已接管 {} 张网卡。{}", self.targets.len(), self.upstream),
        ))
    }
}

#[derive(Default)]
pub(super) struct Watch {
    last: Option<NetworkState>,
    pending: Option<(NetworkState, Instant)>,
}

impl Watch {
    pub(super) fn poll(
        &mut self,
        current: NetworkState,
        now: Instant,
    ) -> Option<(&'static str, String)> {
        let Some(previous) = &self.last else {
            // Opening another window on an existing daemon is not a takeover.
            self.last = Some(current);
            return None;
        };
        if current == *previous || !current.running {
            self.pending = None;
            self.last = Some(current);
            return None;
        }
        if !self
            .pending
            .as_ref()
            .is_some_and(|(state, _)| *state == current)
        {
            self.pending = Some((current, now));
            return None;
        }
        let (_, since) = self.pending.as_ref()?;
        if now.duration_since(*since) < Duration::from_millis(700) {
            return None;
        }
        let notice = current.notice(previous);
        self.last = Some(current);
        self.pending = None;
        notice
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> NetworkState {
        NetworkState {
            running: true,
            targets: vec!["eth".into()],
            upstream: "网卡上游 10.0.0.1".into(),
            ..Default::default()
        }
    }

    #[test]
    fn notifications_wait_for_stability_and_skip_startup() {
        let mut watch = Watch::default();
        let initial = running();
        let mut tunnel = initial.clone();
        tunnel.proxy = Some("198.18.0.2:53".parse().unwrap());
        tunnel.targets.push("tun".into());
        tunnel.upstream = "全局指定上游 10.0.0.1".into();
        let mut now = Instant::now();
        let mut poll = |snapshot: &NetworkState| {
            now += Duration::from_secs(1);
            watch.poll(snapshot.clone(), now)
        };
        assert!(poll(&initial).is_none());
        assert!(poll(&tunnel).is_none());
        assert!(poll(&initial).is_none());
        assert!(poll(&tunnel).is_none());
        let (title, body) = poll(&tunnel).unwrap();
        assert!(title.contains("Mihomo"));
        assert!(body.contains("全局指定上游"));
        assert!(!body.contains("198.18"));
        assert!(poll(&tunnel).is_none());
        assert!(poll(&initial).is_none());
        assert!(poll(&initial).unwrap().0.contains("释放"));
        assert!(poll(&NetworkState::default()).is_none());
        assert!(poll(&initial).is_none());
        assert!(poll(&initial).unwrap().0.contains("启用"));
    }

    #[test]
    fn failed_switch_cannot_announce_success() {
        let ok = running();
        let mut failure = ok.clone();
        failure.issue = Some("接管失败".into());
        assert_eq!(failure.notice(&ok).unwrap().0, "网卡切换未完成");
        assert!(failure.notice(&failure).is_none());
        assert!(ok.notice(&failure).unwrap().0.contains("恢复"));
    }
}
