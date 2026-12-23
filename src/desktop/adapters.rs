//! A manual draft keeps stable adapter IDs, including any temporarily missing
//! selections. Never silently change the scope when the network changes.
use super::{Adapter, Policy};

#[derive(Default)]
pub(super) struct Selection {
    pub manual: bool,
    pub ids: Vec<String>,
}

impl Selection {
    pub fn from_saved(policy: &Policy, adapters: &[Adapter]) -> Self {
        match policy {
            Policy::Smart => Self {
                manual: false,
                ids: adapters
                    .iter()
                    .filter(|a| a.smart && a.reason.is_none())
                    .map(|a| a.id.clone())
                    .collect(),
            },
            Policy::Manual(ids) => Self {
                manual: true,
                ids: ids.clone(),
            },
        }
    }

    pub fn selected(&self, adapter: &Adapter) -> bool {
        if self.manual {
            self.ids.contains(&adapter.id)
        } else {
            adapter.smart && adapter.reason.is_none()
        }
    }

    pub fn toggle(&mut self, id: &str, on: bool) {
        if !self.manual {
            return;
        }
        if on {
            if !self.ids.iter().any(|i| i == id) {
                self.ids.push(id.to_owned())
            }
        } else {
            self.ids.retain(|i| i != id);
        }
    }

    pub fn unavailable(&self, adapters: &[Adapter]) -> Vec<String> {
        self.ids
            .iter()
            .filter(|id| !adapters.iter().any(|a| a.id == **id && a.reason.is_none()))
            .cloned()
            .collect()
    }

    pub fn policy(&self, adapters: &[Adapter]) -> Option<Policy> {
        if !self.manual {
            return adapters
                .iter()
                .any(|a| self.selected(a))
                .then_some(Policy::Smart);
        }
        if self.ids.is_empty() || !self.unavailable(adapters).is_empty() {
            return None;
        }
        Some(Policy::Manual(self.ids.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn link(id: &str, smart: bool, unavailable: bool) -> Adapter {
        Adapter {
            id: id.into(),
            name: id.into(),
            smart,
            reason: unavailable.then(|| "已断开".into()),
        }
    }
    #[test]
    fn smart_uses_only_available_recommendations() {
        let links = [
            link("a", true, false),
            link("b", false, false),
            link("c", true, true),
        ];
        let mut draft = Selection::from_saved(&Policy::Smart, &links);
        assert!(draft.selected(&links[0]));
        assert!(!draft.selected(&links[1]));
        assert!(!draft.selected(&links[2]));
        draft.toggle("b", true);
        assert!(draft.policy(&links) == Some(Policy::Smart));
        assert!(draft.policy(&[]).is_none());
        draft.manual = true;
        assert_eq!(draft.ids, ["a"]);
        draft.toggle("b", true);
        draft.toggle("b", true);
        assert_eq!(draft.ids, ["a", "b"]);
    }
    #[test]
    fn refresh_preserves_even_invalid_manual_selection_until_explicit_removal() {
        let saved = Policy::Manual(vec!["a".into(), "b".into()]);
        let mut draft = Selection::from_saved(&saved, &[]);
        assert!(draft.policy(&[]).is_none());
        let links = [link("b", false, false), link("a", true, false)];
        assert!(draft.policy(&links) == Some(saved));
        assert!(draft.policy(&links[..1]).is_none());
        assert!(
            draft
                .policy(&[link("a", true, true), link("b", false, false)])
                .is_none()
        );
        draft.toggle("a", false);
        assert!(draft.policy(&links[..1]) == Some(Policy::Manual(vec!["b".into()])));
        draft.toggle("b", false);
        assert!(draft.policy(&links).is_none());
    }
}
