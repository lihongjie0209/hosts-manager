//! Reconcile only smart, already active Windows sessions. Discovery is read-only
//! and runs outside the writer lock. DNS workers keep their immutable snapshot.
use super::*;
use std::sync::{Mutex, mpsc::Receiver};

pub(crate) fn monitor(service: &Mutex<Service>, stop: Receiver<()>) {
    use std::time::Instant;
    let mut seen = None;
    let mut candidate = None;
    let mut checked = Instant::now();
    while matches!(
        stop.recv_timeout(Duration::from_secs(2)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ) {
        let active = |s: &Service| {
            s.server.is_some()
                && s.state
                    .as_ref()
                    .is_some_and(|j| j.phase == Phase::Active && j.network.policy == Policy::Smart)
        };
        let Ok(s) = service.lock() else { break };
        if !active(&s) {
            seen = None;
            candidate = None;
            continue;
        }
        let j = s.state.as_ref().unwrap();
        let retry = j.network.issue.is_some();
        let revision = j.revision;
        let old = j.snapshot.clone();
        drop(s);
        let Some(old) = old else { continue };
        let Ok(now) = crate::network_watch::fingerprint() else {
            continue;
        };
        if candidate.replace(now) != Some(now) {
            continue;
        }
        let period = Duration::from_secs(if retry { 15 } else { 120 });
        if seen == Some(now) && checked.elapsed() < period {
            continue;
        }
        let plan = platform::replan(&old);
        // Do not act on a plan collected during another network transition.
        if crate::network_watch::fingerprint().ok() != Some(now) {
            continue;
        }
        let Ok(mut s) = service.lock() else { break };
        if !active(&s) || s.state.as_ref().map(|j| j.revision) != Some(revision) {
            continue;
        }
        if let Err(error) = plan.and_then(|plan| s.reconcile(plan)) {
            let msg = format!("自动切换未完成，{error:#}");
            if let Some(mut latest) = s.state.clone()
                && latest.network.issue.as_ref() != Some(&msg)
            {
                latest.network.issue = Some(msg);
                let _ = s.commit(latest);
            }
        }
        seen = Some(now);
        checked = Instant::now();
    }
}

impl Service {
    fn reconcile(&mut self, plan: platform::Transition) -> Result<()> {
        let old = self.state.clone().context("接管已停止")?;
        let mut next = old.clone();
        next.network = plan.network.clone();
        next.snapshot = Some(plan.snapshot.clone());
        if !plan.changed && next.network == old.network {
            return Ok(());
        }
        // Handoff only changes adapter DNS. External hosts entries still take
        // precedence and are reported by View/Pulse, but must not strand DNS
        // on a disconnected adapter. Never rewrite hosts here.
        let (profile, pool) = next.routing();
        let (previous, original_pool) = old.routing();
        if !plan.changed && pool == original_pool && next.network.targets == old.network.targets {
            return self.commit(next);
        }
        crate::dns::check_upstream(&pool)?;
        let mut pending = old.clone();
        pending.snapshot = Some(plan.staged.clone());
        self.commit(pending)?;
        let server = self.server.as_ref().context("服务已停止")?;
        let change = (|| -> Result<()> {
            plan.apply()?;
            let (test, domain) = with_probe(profile.clone());
            server.update(test, pool.clone())?;
            self.flush();
            verify_system(&domain, &next.network)?;
            server.update(profile, pool.clone())?;
            Ok(())
        })();
        if let Err(error) = change {
            server.update(previous, original_pool)?;
            let rollback = plan.rollback();
            self.flush();
            rollback.with_context(|| format!("{error:#}，新增网卡恢复失败，已保留恢复记录"))?;
            self.commit(old)?;
            return Err(error);
        }
        // All potentially modified links remain recoverable until retirement completes.
        if let Err(e) = plan.retire() {
            let mut staged = plan.staged;
            staged.upstreams = pool;
            next.snapshot = Some(staged);
            self.commit(next)?;
            bail!("已切换，旧网卡待恢复，{e:#}");
        }
        self.commit(next)
    }
}
