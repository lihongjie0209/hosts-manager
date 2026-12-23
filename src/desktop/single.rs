use super::views::{BORDER, RED, col, grow, hint, label, row};
use super::*;
use crate::{Rule, Target, rules};
use anyhow::Context as _;
use gpui_kit::{
    component::{Disableable, Sizable, button::*, input::Input, switch::Switch},
    prelude::FluentBuilder,
};

const ACCENT: u32 = 0x007c68;
const GRAPHITE: u32 = 0x212b2a;
const SECONDARY: u32 = 0x596865;

pub(super) struct Form {
    profile: String,
    index: Option<usize>,
    original: Option<Rule>,
    domain: Entity<InputState>,
    ip: Entity<InputState>,
    servers: Entity<InputState>,
    comment: Entity<InputState>,
    forward: bool,
    enabled: bool,
    deleting: bool,
}

fn make_rule(
    domain: &str,
    forward: bool,
    address: &str,
    comment: &str,
    enabled: bool,
) -> Result<Rule> {
    let domain = rules::pattern(domain.trim())
        .context("请输入一个有效域名，例如 api.example.com 或 *.example.com。")?;
    let target = if forward {
        let servers = fields::addresses(address)?;
        ensure!(!servers.is_empty(), "请填写至少一个上游 DNS 地址。");
        let mut seen = std::collections::HashSet::new();
        ensure!(
            servers.iter().all(|a| seen.insert(a)),
            "上游 DNS 地址重复。"
        );
        Target::Dns(servers)
    } else {
        Target::Ip(
            address
                .trim()
                .parse()
                .context("请输入一个有效的 IPv4 或 IPv6 地址。")?,
        )
    };
    ensure!(!comment.contains(['\n', '\r']), "备注不能换行。");
    Ok(Rule {
        domain,
        target,
        comment: comment.trim().to_owned(),
        enabled,
    })
}

fn put(rules: &mut Vec<Rule>, index: Option<usize>, rule: Rule) -> Result<()> {
    for (i, other) in rules.iter().enumerate() {
        if Some(i) == index
            || rules::pattern(&other.domain).as_deref() != Some(rule.domain.as_str())
        {
            continue;
        }
        ensure!(
            rule.target != other.target,
            "此域名和目标地址已存在，请直接编辑原规则。"
        );
        ensure!(
            matches!(
                (&rule.target, &other.target),
                (Target::Ip(_), Target::Ip(_))
            ),
            "同一域名只能使用一条 DNS 分流规则，不能同时指定固定 IP。"
        );
    }
    if let Some(i) = index {
        *rules.get_mut(i).context("规则已不存在，请重新打开。")? = rule;
    } else {
        rules.push(rule);
    }
    Ok(())
}

impl Form {
    fn value(&self, cx: &App) -> Result<Rule> {
        let address = if self.forward {
            &self.servers
        } else {
            &self.ip
        };
        make_rule(
            &self.domain.read(cx).value(),
            self.forward,
            &address.read(cx).value(),
            &self.comment.read(cx).value(),
            self.enabled,
        )
    }
}

impl Desktop {
    pub(super) fn open_single(
        &mut self,
        index: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.manager.as_ref().filter(|m| m.managed && !self.offline) else {
            return;
        };
        let profile = &m.config.profiles[self.selected];
        let original = index.and_then(|i| profile.rules.get(i)).cloned();
        if index.is_some() && original.is_none() {
            return;
        }
        let (forward, ip, servers) = match original.as_ref().map(|r| &r.target) {
            Some(Target::Ip(ip)) => (false, ip.to_string(), String::new()),
            Some(Target::Dns(pool)) => (true, String::new(), fields::display(pool)),
            None => (false, String::new(), String::new()),
        };
        let mut input = |placeholder: &'static str, value: String| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let form = Form {
            profile: profile.name.clone(),
            index,
            domain: input(
                "api.example.com 或 *.example.com",
                original
                    .as_ref()
                    .map(|r| r.domain.clone())
                    .unwrap_or_default(),
            ),
            ip: input("192.0.2.10 或 2001:db8::10", ip),
            servers: input("10.0.0.1, 10.0.0.2:5353", servers),
            comment: input(
                "可选",
                original
                    .as_ref()
                    .map(|r| r.comment.clone())
                    .unwrap_or_default(),
            ),
            enabled: original.as_ref().is_none_or(|r| r.enabled),
            forward,
            deleting: false,
            original,
        };
        // Input events update the unsaved indicator without waiting for service polling.
        for field in [&form.domain, &form.ip, &form.servers, &form.comment] {
            cx.subscribe(field, |s, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && s.page == Page::Single {
                    s.error = None;
                    cx.notify();
                }
            })
            .detach();
        }
        w.focus(&form.domain.read(cx).focus_handle(cx), cx);
        self.single = Some(form);
        self.open(Page::Single, w, cx);
    }

    pub(super) fn single_index(&self) -> Option<usize> {
        self.single
            .as_ref()
            .filter(|_| self.page == Page::Single)?
            .index
    }

    pub(super) fn prefill_domain(
        &mut self,
        domain: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self
            .single
            .as_ref()
            .filter(|f| self.page == Page::Single && f.index.is_none())
        else {
            return;
        };
        if domain.trim().is_empty() || !form.domain.read(cx).value().is_empty() {
            return;
        }
        form.domain.update(cx, |field, cx| {
            field.set_value(domain.trim().to_owned(), w, cx)
        });
        w.focus(&form.ip.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn save_single_shortcut(&mut self, cx: &mut Context<Self>) {
        if self.single.as_ref().is_some_and(|f| !f.deleting) {
            self.confirm_single(cx);
        }
    }

    pub(super) fn single_dirty(&self, cx: &App) -> bool {
        let Some(f) = self.single.as_ref().filter(|_| self.page == Page::Single) else {
            return false;
        };
        if let Some(original) = &f.original {
            return f.value(cx).as_ref().ok() != Some(original);
        }
        f.forward
            || !f.enabled
            || [&f.domain, &f.ip, &f.servers, &f.comment]
                .iter()
                .any(|field| !field.read(cx).value().is_empty())
    }

    pub(super) fn confirm_single(&mut self, cx: &mut Context<Self>) {
        let (Some(f), Some(m)) = (&self.single, &self.manager) else {
            return;
        };
        if self.stale_form || self.offline || !m.managed || self.page != Page::Single {
            return;
        }
        let mut config = m.config.clone();
        let profile = &mut config.profiles[self.selected];
        if profile.name != f.profile
            || f.index.and_then(|i| profile.rules.get(i)) != f.original.as_ref()
        {
            self.report_error("当前规则已变化，请取消后重新打开。".into(), cx);
            return;
        }
        if f.deleting {
            let Some(i) = f.index else {
                return;
            };
            profile.rules.remove(i);
        } else if let Err(e) = f
            .value(cx)
            .and_then(|rule| put(&mut profile.rules, f.index, rule))
        {
            self.report_error(e.to_string(), cx);
            return;
        }
        self.save(config, self.selected, cx);
    }

    fn mark_delete(&mut self, deleting: bool, cx: &mut Context<Self>) {
        if let Some(f) = &mut self.single {
            f.deleting = deleting;
            self.error = None;
            cx.notify();
        }
    }

    fn single_fields(&self, f: &Form, cx: &Context<Self>) -> Div {
        let mut mode = row().gap_1().p(px(3.)).rounded_md().bg(rgb(0xeff3f2));
        for (forward, id, name) in [
            (false, "ip-mode", "固定 IP"),
            (true, "dns-mode", "上游 DNS"),
        ] {
            let selected = forward == f.forward;
            mode = mode.child(
                Button::new(id)
                    .small()
                    .ghost()
                    .flex_1()
                    .aria_selected(selected)
                    .label(name)
                    .when(selected, |b| {
                        b.bg(rgb(0xffffff))
                            .text_color(rgb(ACCENT))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!selected, |b| b.text_color(rgb(SECONDARY)))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(f) = &mut s.single {
                            f.forward = forward;
                            s.error = None;
                            let input = if forward { &f.servers } else { &f.ip };
                            w.focus(&input.read(cx).focus_handle(cx), cx);
                            cx.notify();
                        }
                    })),
            );
        }
        let field = |name: &'static str, input: &Entity<InputState>| {
            col()
                .gap_1()
                .child(label(name))
                .child(Input::new(input).aria_label(name))
        };
        let note = |text: &'static str| {
            hint(text)
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(rgb(SECONDARY))
        };
        col()
            .flex_none()
            .gap_3()
            .child(field("域名", &f.domain).child(note("*.example.com 仅匹配子域名。")))
            .child(mode)
            .child(if f.forward {
                field("上游 DNS 地址", &f.servers)
                    .child(note("逗号分隔，按填写顺序尝试。默认端口 53。"))
            } else {
                field("IP 地址", &f.ip).child(note("填写一个 IPv4 或 IPv6 地址。"))
            })
            .child(field("备注", &f.comment))
            .child(
                row().child(label("启用规则")).child(grow()).child(
                    Switch::new("single-enabled")
                        .small()
                        .color(rgb(ACCENT))
                        .checked(f.enabled)
                        .accessibility_label("启用规则")
                        .on_change(cx.listener(|s, on: &bool, _, cx| {
                            if let Some(f) = &mut s.single {
                                f.enabled = *on;
                                cx.notify();
                            }
                        })),
                ),
            )
    }

    pub(super) fn single_view(&self, _: &Manager, cx: &Context<Self>) -> Div {
        let Some(f) = &self.single else { return div() };
        let locked = self.offline || self.stale_form;
        let title = if f.deleting {
            "删除规则"
        } else if f.index.is_some() {
            "编辑规则"
        } else {
            "新增规则"
        };
        let header = col()
            .flex_none()
            .px_4()
            .py_3()
            .gap_0p5()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                row()
                    .child(label(title).text_size(px(16.)).line_height(px(22.)))
                    .child(grow())
                    .when(self.single_dirty(cx) && !f.deleting, |e| {
                        e.child(div().size(px(6.)).rounded_full().bg(rgb(ACCENT)))
                            .child(hint("未保存").text_size(px(12.)).text_color(rgb(ACCENT)))
                    }),
            )
            .child(
                hint(f.profile.clone())
                    .truncate()
                    .text_color(rgb(SECONDARY))
                    .text_size(px(12.)),
            );
        let mut body = col()
            .id("single-body")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .px_4()
            .py_3()
            .gap_2();
        if locked {
            body = body.child(
                hint(if self.stale_form {
                    "配置已变化，请复制所需内容后重新编辑。"
                } else {
                    "后台未连接，暂时无法保存。"
                })
                .text_color(rgb(RED))
                .flex_none(),
            );
        }
        if f.deleting
            && let Some(rule) = &f.original
        {
            body = body.child(
                col()
                    .flex_none()
                    .gap_2()
                    .child(label("确认删除这条规则？").text_color(rgb(RED)))
                    .child(rule.domain.clone())
                    .child(fields::format_target(&rule.target))
                    .child(hint("删除后无法撤销。")),
            );
        } else {
            body = body.child(self.single_fields(f, cx));
        }
        let footer = row()
            .flex_none()
            .border_t_1()
            .border_color(rgb(BORDER))
            .p_3()
            .when(f.index.is_some() && !f.deleting, |e| {
                e.child(
                    Button::new("delete-rule")
                        .ghost()
                        .label("删除")
                        .text_color(rgb(RED))
                        .disabled(locked)
                        .on_click(cx.listener(|s, _, _, cx| s.mark_delete(true, cx))),
                )
            })
            .child(grow())
            .child(
                Button::new("cancel-single")
                    .label(if f.deleting { "返回编辑" } else { "取消" })
                    .on_click(cx.listener(|s, _, w, cx| {
                        if s.single.as_ref().is_some_and(|f| f.deleting) {
                            s.mark_delete(false, cx)
                        } else {
                            s.navigate(Page::Rules, w, cx)
                        }
                    })),
            )
            .child(
                Button::new("save-single")
                    .label(if f.deleting {
                        "确认删除"
                    } else if cfg!(target_os = "macos") {
                        "保存   ⌘S"
                    } else {
                        "保存   Ctrl+S"
                    })
                    .disabled(locked)
                    .when(f.deleting, |b| b.danger())
                    .when(!f.deleting, |b| b.primary().bg(rgb(ACCENT)))
                    .on_click(cx.listener(|s, _, _, cx| s.confirm(cx))),
            );
        col()
            .w(px(318.))
            .flex_none()
            .h_full()
            .min_h_0()
            .bg(rgb(0xffffff))
            .text_color(rgb(GRAPHITE))
            .text_size(px(13.))
            .line_height(px(18.))
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(header)
            .child(body)
            .when_some(self.error.clone(), |e, err| {
                e.child(
                    hint(err)
                        .id("single-error")
                        .flex_none()
                        .max_h(px(70.))
                        .overflow_y_scroll()
                        .text_color(rgb(RED))
                        .bg(rgb(0xfff1f0))
                        .p_3(),
                )
            })
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{Target, make_rule, put};

    #[test]
    fn wildcard_dns_pool_and_edit_validation() {
        let rule = make_rule(
            " *.CORP.test. ",
            true,
            "10.0.0.1, [2001:db8::1]:5353",
            " 备注 ",
            false,
        )
        .unwrap();
        assert_eq!(rule.domain, "*.corp.test");
        assert_eq!(rule.comment, "备注");
        assert!(!rule.enabled);
        assert!(
            matches!(&rule.target,Target::Dns(a) if a.len()==2 && a[0].port()==53 && a[1].port()==5353)
        );
        let mut list = vec![rule.clone()];
        assert!(put(&mut list, None, rule.clone()).is_err());
        put(&mut list, Some(0), rule).unwrap();
        let ip = make_rule("*.corp.test", false, "192.0.2.1", "", true).unwrap();
        assert!(put(&mut list, None, ip.clone()).is_err());
        put(&mut list, Some(0), ip).unwrap();
        put(
            &mut list,
            None,
            make_rule("*.corp.test", false, "::1", "", true).unwrap(),
        )
        .unwrap();
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn rejects_invalid_single_values() {
        for name in ["", "a b", "x#comment", "a.*.test", "a\nb"] {
            assert!(make_rule(name, false, "127.0.0.1", "", true).is_err());
        }
        for addr in ["", "bad", "10.0.0.1, 10.0.0.1:53"] {
            assert!(make_rule("a.test", true, addr, "", true).is_err());
        }
    }
}
