//! Windows smart-mode handoff. Planning reads metadata but never changes DNS.
//! The caller persists the union of old and new backups before applying a plan.
use super::*;
use std::{cell::Cell, collections::HashSet};
use windows::Link;

pub(crate) struct Transition {
    pub network: Network,
    pub snapshot: Snapshot,
    pub staged: Snapshot,
    pub changed: bool,
    writes: Vec<Link>,
    retirements: Vec<Link>,
    additions: HashSet<String>,
    attempted: Cell<usize>,
}

pub(crate) fn replan(old: &Snapshot) -> Result<Transition> {
    plan(old, windows::discover()?, windows::promote)
}

fn plan(
    old: &Snapshot,
    mut candidates: Vec<Candidate<Link>>,
    promote: impl FnOnce(&mut [Candidate<Link>]) -> Option<SocketAddr>,
) -> Result<Transition> {
    let mut owned = HashSet::new();
    let mut prior_tunnel_present = false;
    for candidate in &mut candidates {
        if let Some(saved) = old.links().find(|l| l.guid == candidate.adapter.id) {
            prior_tunnel_present |= saved.tunnel;
            if windows::reuse(candidate, saved)? {
                owned.insert(saved.guid.clone());
            }
        }
    }
    let (network, snapshot) = build_plan(false, Policy::Smart, Ok(candidates), promote);
    network.check()?;
    ensure!(
        !prior_tunnel_present || network.proxy.is_some(),
        "Mihomo 网卡仍在，但 Fake-IP 验证未通过，保留原 DNS 并重试"
    );
    let mut snapshot = snapshot.context("无法获取目标网卡备份")?;
    snapshot.mark_attempt(snapshot.len_total());
    let writes: Vec<_> = snapshot
        .links()
        .filter(|l| !owned.contains(&l.guid))
        .cloned()
        .collect();
    let additions = writes
        .iter()
        .filter(|l| !old.links().any(|o| o.guid == l.guid))
        .map(|l| l.guid.clone())
        .collect();
    let retirements: Vec<_> = old
        .links()
        .filter(|l| !network.targets.contains(&l.guid))
        .cloned()
        .collect();
    // A crash between writing the new DNS and releasing an old adapter
    // must restore both. Retain each GUID exactly once.
    let mut staged = snapshot.clone();
    staged.additional.extend(retirements.iter().cloned());
    staged.mark_attempt(staged.len_total());
    Ok(Transition {
        network,
        snapshot,
        staged,
        changed: !writes.is_empty() || !retirements.is_empty(),
        writes,
        retirements,
        additions,
        attempted: Cell::new(0),
    })
}

impl Transition {
    pub(crate) fn apply(&self) -> Result<()> {
        self.apply_with(|link| link.change(true))
    }
    fn apply_with(&self, mut apply: impl FnMut(&Link) -> Result<()>) -> Result<()> {
        for (i, link) in self.writes.iter().enumerate() {
            // A failing write may already have changed one IP family.
            self.attempted.set(i + 1);
            apply(link).with_context(|| format!("无法接管 {}", link.description()))?;
        }
        Ok(())
    }
    pub(crate) fn rollback(&self) -> Result<()> {
        self.rollback_with(restore_link)
    }
    fn rollback_with(&self, restore: impl FnMut(&Link) -> Result<()>) -> Result<()> {
        // Retained adapters already belonged to us; avoid releasing them
        // just because another adapter failed.
        restore_all(
            self.writes
                .iter()
                .take(self.attempted.get())
                .rev()
                .filter(|link| self.additions.contains(&link.guid)),
            restore,
        )
    }
    pub(crate) fn retire(&self) -> Result<()> {
        restore_all(self.retirements.iter().rev(), restore_link)
    }
}

fn restore_link(link: &Link) -> Result<()> {
    link.change(false)
        .with_context(|| format!("无法释放 {}", link.description()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, ip: &str, tunnel: bool) -> Candidate<Link> {
        let link: Link = serde_json::from_value(serde_json::json!({
            "guid": name,
            "name": name,
            "tunnel": tunnel,
            "families": [{"version":4,"auto":false,"servers":[ip]}]
        }))
        .unwrap();
        Candidate {
            adapter: Adapter {
                id: name.into(),
                name: name.into(),
                smart: !tunnel,
                reason: None,
            },
            link: Some(link),
            ips: vec![ip.parse().unwrap()],
        }
    }
    fn previous() -> Snapshot {
        Snapshot {
            link: candidate("lan", "10.0.0.1", false).link.unwrap(),
            additional: vec![],
            upstreams: vec!["10.0.0.1:53".parse().unwrap()],
            attempted: 1,
        }
    }
    fn promote(candidates: &mut [Candidate<Link>]) -> Option<SocketAddr> {
        let tunnel = candidates
            .iter_mut()
            .find(|c| c.link.as_ref().unwrap().tunnel)?;
        tunnel.adapter.smart = true;
        Some(SocketAddr::new(tunnel.ips[0], 53))
    }
    #[test]
    fn proxy_enters_and_exits_without_a_physical_fallback_during_ownership() -> Result<()> {
        let original = previous();
        let enter = plan(
            &original,
            vec![
                candidate("lan", "127.0.0.1", false),
                candidate("tun", "198.18.9.19", true),
            ],
            promote,
        )?;
        assert!(enter.changed);
        assert_eq!(enter.network.targets, ["lan", "tun"]);
        let proxy = "198.18.9.19:53".parse().unwrap();
        assert_eq!(enter.network.proxy, Some(proxy));
        assert_eq!(enter.network.defaults, [proxy]);
        assert_eq!(enter.snapshot.upstreams, [proxy]);
        assert_eq!(enter.writes.len(), 1);
        assert_eq!(enter.writes[0].guid, "tun");

        let live = || {
            vec![
                candidate("lan", "127.0.0.1", false),
                candidate("tun", "127.0.0.1", true),
            ]
        };
        assert!(!plan(&enter.snapshot, live(), promote)?.changed);
        assert!(plan(&enter.snapshot, live(), |_| None).is_err());
        let exit = plan(
            &enter.snapshot,
            vec![candidate("lan", "127.0.0.1", false)],
            promote,
        )?;
        assert!(exit.changed);
        assert!(exit.writes.is_empty());
        assert_eq!(exit.retirements[0].guid, "tun");
        assert_eq!(exit.snapshot.upstreams, original.upstreams);
        assert_eq!(exit.staged.attempted, 2);
        assert_eq!(exit.snapshot.attempted, 1);
        Ok(())
    }
    #[test]
    fn handoff_requires_fake_ip_before_reclaiming_a_restarted_tunnel() -> Result<()> {
        let mut old = previous();
        old.additional
            .push(serde_json::from_value(serde_json::json!({
                "guid":"tun", "name":"Mihomo", "tunnel":true,
                "families":[{"version":4,"auto":true,"servers":[]}]
            }))?);
        old.attempted = 2;
        let live = || {
            let restarted = windows::candidates(r#"[{"name":"Mihomo","guid":"tun","smart":false,"tunnel":true,"point":"198.18.0.1","families":[{"version":4,"auto":false,"servers":["198.18.0.2"]}]}]"#).unwrap().remove(0);
            vec![candidate("wifi", "192.0.2.1", false), restarted]
        };
        assert!(plan(&old, live(), |_| None).is_err());
        let change = plan(&old, live(), promote)?;
        assert_eq!(change.network.targets, ["wifi", "tun"]);
        assert_eq!(change.writes.len(), 2);
        assert_eq!(change.retirements[0].guid, "lan");
        assert_eq!(change.staged.len_total(), 3);
        assert_eq!(
            change.snapshot.upstreams,
            ["198.18.0.2:53".parse::<SocketAddr>()?]
        );
        Ok(())
    }

    #[test]
    fn rollback_only_attempted_additions_keeps_staged_union() -> Result<()> {
        let change = plan(
            &previous(),
            vec![
                candidate("wifi", "10.1.0.1", false),
                candidate("lan2", "10.2.0.1", false),
                candidate("other", "10.3.0.1", false),
            ],
            promote,
        )?;
        assert_eq!(change.staged.len_total(), 4);
        assert_eq!(change.staged.attempted, 4);
        assert!(
            change
                .apply_with(|link| {
                    ensure!(link.guid != "lan2", "partial write");
                    Ok(())
                })
                .is_err()
        );
        let mut restored = vec![];
        change.rollback_with(|link| {
            restored.push(link.guid.clone());
            Ok(())
        })?;
        assert_eq!(restored, ["lan2", "wifi"]);
        assert_eq!(change.retirements[0].guid, "lan");
        Ok(())
    }
    #[test]
    fn manual_targets_ignore_detection_and_external_changes_block_reuse() {
        let (net, _) = build_plan(
            false,
            Policy::Manual(vec!["lan".into()]),
            Ok(vec![
                candidate("lan", "10.0.0.1", false),
                candidate("tun", "198.18.9.19", true),
            ]),
            |_| panic!("unexpected probe"),
        );
        assert_eq!(net.targets, ["lan"]);
        assert_eq!(net.defaults, previous().upstreams);
        assert!(net.proxy.is_none());
        assert!(
            plan(
                &previous(),
                vec![candidate("lan", "10.4.0.2", false)],
                promote
            )
            .is_err()
        );
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires an active Windows smart session using Mihomo Fake-IP"]
fn live_active_mihomo_replan_read_only() -> Result<()> {
    let path = crate::files::Paths::new(None)?.dir.join("journal.json");
    let journal: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    assert_eq!(journal["phase"], "Active");
    assert_eq!(journal["network"]["policy"], "smart");
    let old: Snapshot = serde_json::from_value(journal["snapshot"].clone())?;
    let transition = replan(&old)?;
    assert!(transition.network.proxy.is_some());
    assert!(transition.snapshot.links().any(|link| !link.tunnel));
    println!(
        "{} active, {} pending writes, {} retiring",
        transition.snapshot.len_total(),
        transition.writes.len(),
        transition.retirements.len()
    );
    Ok(())
}
