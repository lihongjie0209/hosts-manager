use super::views::{BORDER, RED, col, grow, heading, hint, label, row};
use super::*;
use crate::{Rule, Target, rules};
use anyhow::Context as _;
use gpui_kit::{
    component::{Disableable, IconName, button::*, input::Input, switch::Switch},
    prelude::FluentBuilder,
};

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
                "可选，记录规则用途",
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
        w.focus(&form.domain.read(cx).focus_handle(cx), cx);
        self.single = Some(form);
        self.open(Page::Single, w, cx);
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
            self.report_error(format!("{e:#}"), cx);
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

    pub(super) fn single_view(&self, _: &Manager, cx: &Context<Self>) -> Div {
        let Some(f) = &self.single else {
            return div();
        };
        let locked = self.offline || self.stale_form;
        let title = if f.deleting {
            "删除规则"
        } else if f.index.is_some() {
            "编辑规则"
        } else {
            "新增规则"
        };
        let mut body = col()
            .id("single-body")
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(0xffffff))
            .p_4()
            .rounded_lg()
            .overflow_y_scroll()
            .flex_1()
            .min_h_0();
        if f.deleting
            && let Some(rule) = &f.original
        {
            body = body.child(
                col()
                    .flex_none()
                    .gap_2()
                    .rounded_lg()
                    .bg(rgb(0xfff1f0))
                    .p_4()
                    .child(label("确认删除这条规则？删除后无法撤销。").text_color(rgb(RED)))
                    .child(rule.domain.clone())
                    .child(fields::format_target(&rule.target)),
            );
        } else {
            let mut mode = row().child(label("解析方式")).child(div().w_2());
            for (forward, id, name) in [
                (false, "ip-mode", "固定 IP"),
                (true, "dns-mode", "DNS 分流"),
            ] {
                mode = mode.child(
                    Button::new(id)
                        .w(px(114.))
                        .label(name)
                        .when(f.forward == forward, |b| b.primary().icon(IconName::Check))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(f) = &mut s.single {
                                f.forward = forward;
                                s.error = None;
                                cx.notify();
                            }
                        })),
                );
            }
            body = body.child(col().gap_4().flex_none()
                .child(col().gap_2().child(label("域名")).child(Input::new(&f.domain))
                    .child(hint("通配符 *.example.com 匹配所有层级的子域名，不包括 example.com 本身。")))
                .child(mode)
                .child(if f.forward {
                    col().gap_2().child(label("上游 DNS 地址")).child(Input::new(&f.servers))
                        .child(hint("多个地址用逗号分隔，默认端口 53。指定 IPv6 端口时使用 [2001:db8::1]:5353。"))
                } else {
                    col().gap_2().child(label("IP 地址")).child(Input::new(&f.ip))
                        .child(hint("填写一个 IPv4 或 IPv6 地址。同一域名可添加多条固定 IP 规则。"))
                })
                .child(col().gap_2().child(label("备注")).child(Input::new(&f.comment))));
        }
        col()
            .flex_1()
            .min_h_0()
            .p_6()
            .gap_4()
            .child(
                row()
                    .flex_none()
                    .child(heading(title))
                    .child(grow().truncate().child(hint(f.profile.clone())))
                    .when(!f.deleting, |e| {
                        e.child("启用规则").child(
                            Switch::new("single-enabled")
                                .checked(f.enabled)
                                .accessibility_label("启用规则")
                                .on_change(cx.listener(|s, on: &bool, _, cx| {
                                    if let Some(f) = &mut s.single {
                                        f.enabled = *on;
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .when(locked, |e| {
                e.child(
                    hint(if self.stale_form {
                        "配置已变化，请复制需要保留的内容，取消后重新编辑。"
                    } else {
                        "无法连接后台，暂时不能保存。"
                    })
                    .text_color(rgb(RED)),
                )
            })
            .child(body)
            .child(
                row()
                    .flex_none()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .pt_4()
                    .when(f.index.is_some() && !f.deleting, |e| {
                        e.child(
                            Button::new("delete-rule")
                                .ghost()
                                .label("删除规则")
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
                            } else {
                                "保存规则"
                            })
                            .disabled(locked)
                            .when(f.deleting, |b| b.danger())
                            .when(!f.deleting, |b| b.primary())
                            .on_click(cx.listener(|s, _, _, cx| s.confirm(cx))),
                    ),
            )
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
