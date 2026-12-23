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
    Close,
}

impl Desktop {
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
            Destination::Profile(index) => {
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
