//! A single leave guard covers sidebar, cancel and native window close.
use super::*;
use gpui_kit::component::{
    WindowExt,
    button::{Button, ButtonVariants},
};

#[derive(Clone, Copy)]
enum Destination {
    Page(Page),
    Profile(usize),
    Filter(RuleFilter),
    Single(Option<usize>),
    Close,
}

impl Desktop {
    pub(super) fn filter_by(&mut self, kind: RuleFilter, w: &mut Window, cx: &mut Context<Self>) {
        self.leave(Destination::Filter(kind), w, cx)
    }
    pub(super) fn inspect_rule(
        &mut self,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index.is_some() && self.single_index() == index {
            return;
        }
        self.leave(Destination::Single(index), w, cx)
    }
    pub(super) fn open_query_rule(
        &mut self,
        log: &QueryLog,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.manager.as_ref().filter(|m| m.managed && !self.offline) else {
            return;
        };
        let Some(index) = m.config.profiles.iter().position(|p| p.name == log.profile) else {
            return self.report_error("日志对应的配置已删除或更名。".into(), cx);
        };
        let Some(domain) = crate::rules::pattern(&log.domain) else {
            return self.report_error("该查询名称无法用作 Hosts 规则。".into(), cx);
        };
        let p = &m.config.profiles[index];
        let found = matching_rule(p, &domain);
        let query = found.map_or_else(|| domain.clone(), |i| p.rules[i].domain.clone());
        self.selected = index;
        self.filter = RuleFilter::All;
        self.rule_scroll = Default::default();
        self.search.update(cx, |f, cx| f.set_value(query, w, cx));
        self.open_single(found, w, cx);
        if found.is_none() {
            self.prefill_domain(domain, w, cx)
        }
    }
    pub(super) fn dirty(&self, cx: &App) -> bool {
        let Some(m) = self.manager.as_ref() else {
            return false;
        };
        if self.stale_form {
            return true;
        }
        match self.page {
            Page::Create => {
                !self.name.read(cx).value().is_empty()
                    || !self.dns.read(cx).value().is_empty()
                    || !self.editor.read(cx).value().is_empty()
            }
            Page::Edit => {
                let p = &m.config.profiles[self.selected];
                self.name.read(cx).value().as_ref() != p.name.as_str()
                    || self.dns.read(cx).value().as_ref() != fields::display(&p.upstreams)
                    || self.editor.read(cx).value().as_ref() != fields::format_rules(p)
            }
            Page::Global => {
                self.dns.read(cx).value().as_ref() != fields::display(&m.config.upstreams)
            }
            Page::Settings => self.settings != m.settings,
            Page::Adapters if !m.enabled => match &m.policy {
                Policy::Smart => self.selection.manual,
                Policy::Manual(ids) => !self.selection.manual || self.selection.ids != *ids,
            },
            Page::Single => self.single_dirty(cx),
            _ => false,
        }
    }

    pub(super) fn navigate(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != page {
            self.leave(Destination::Page(page), w, cx)
        }
    }

    pub(super) fn select_profile(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.leave(Destination::Profile(index), w, cx);
    }

    pub(super) fn can_close(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.update, UpdateState::Installing) {
            self.report_error("正在安装更新，请稍后关闭窗口。".into(), cx);
            return false;
        }
        if self.manager.is_none() {
            return false;
        }
        if !self.dirty(cx) {
            return true;
        }
        self.leave(Destination::Close, w, cx);
        false
    }

    fn leave(&mut self, to: Destination, w: &mut Window, cx: &mut Context<Self>) {
        if !self.dirty(cx) {
            self.go(to, w, cx);
            return;
        }
        if self.discard_open {
            return;
        }
        self.discard_open = true;
        let weak = cx.weak_entity();
        w.open_dialog(cx, move |dialog, _, _| {
            let target = weak.clone();
            let reset = weak.clone();
            let cancel = weak.clone();
            dialog
                .title("放弃未保存的修改？")
                .centered()
                .width(px(394.))
                .child("离开后，本次编辑的内容将丢失。")
                .on_close(move |_, _, cx| {
                    let _ = reset.update(cx, |s, _| s.discard_open = false);
                })
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(Button::new("keep-editing").label("继续编辑").on_click(
                            move |_, w, cx| {
                                let _ = cancel.update(cx, |s, _| s.discard_open = false);
                                w.close_dialog(cx)
                            },
                        ))
                        .child(
                            Button::new("discard-draft")
                                .label("放弃修改")
                                .danger()
                                .on_click(move |_, w, cx| {
                                    w.close_dialog(cx);
                                    let _ = target.update(cx, |s, cx| {
                                        s.discard_open = false;
                                        s.go(to, w, cx)
                                    });
                                }),
                        ),
                )
        });
    }

    fn go(&mut self, to: Destination, w: &mut Window, cx: &mut Context<Self>) {
        let page = match to {
            Destination::Close => return w.remove_window(),
            Destination::Page(p) => p,
            Destination::Single(index) => return self.open_single(index, w, cx),
            Destination::Filter(kind) => {
                self.filter = kind;
                self.rule_scroll = Default::default();
                Page::Rules
            }
            Destination::Profile(index) => {
                self.filter = RuleFilter::All;
                self.rule_scroll = Default::default();
                if self
                    .manager
                    .as_ref()
                    .is_none_or(|m| index >= m.config.profiles.len())
                {
                    return;
                }
                self.selected = index;
                self.search.update(cx, |f, cx| f.set_value("", w, cx));
                Page::Rules
            }
        };
        self.open(page, w, cx)
    }
}

pub(super) fn matches_domain(pattern: &str, domain: &str) -> bool {
    pattern == domain
        || pattern
            .strip_prefix('*')
            .is_some_and(|suffix| domain.len() > suffix.len() && domain.ends_with(suffix))
}

fn matching_rule(profile: &Profile, domain: &str) -> Option<usize> {
    profile
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.enabled && matches_domain(&r.domain, domain))
        .max_by_key(|(i, r)| (r.domain == domain, r.domain.len(), std::cmp::Reverse(*i)))
        .map(|(i, _)| i)
        .or_else(|| profile.rules.iter().position(|r| r.domain == domain))
}

#[cfg(test)]
mod tests {
    use super::{Profile, fields, matching_rule};

    #[test]
    fn query_opens_current_exact_then_longest_suffix_without_matching_apex() {
        let mut p=Profile { name:"dev".into(),upstreams:vec![],rules:fields::edit_rules(
            "192.0.2.1 *.example.test\ndns://192.0.2.53 *.dev.example.test\n192.0.2.2 api.dev.example.test"
        ).unwrap()};
        assert_eq!(matching_rule(&p, "example.test"), None);
        assert_eq!(matching_rule(&p, "dev.example.test"), Some(0));
        assert_eq!(matching_rule(&p, "api.dev.example.test"), Some(2));
        p.rules[2].enabled = false;
        assert_eq!(matching_rule(&p, "api.dev.example.test"), Some(1));
        p.rules[1].enabled = false;
        p.rules[0].enabled = false;
        assert_eq!(matching_rule(&p, "api.dev.example.test"), Some(2));
        assert_eq!(matching_rule(&p, "other.dev.example.test"), None);
    }
}
