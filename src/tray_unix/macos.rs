use super::{Event, toggle_label};
use anyhow::{Context, Result, bail};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength};
use objc2_foundation::{MainThreadMarker, NSObject, NSString};
use std::cell::Cell;
use std::sync::mpsc::{self, Receiver, Sender};

define_class!(
    // SAFETY: NSObject has no special subclassing requirements. AppKit dispatches
    // menu actions on the main thread, with a single sender object and void result.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Sender<Event>]
    struct HostsManagerTrayTarget;

    impl HostsManagerTrayTarget {
        #[unsafe(method(showHostsWindow:))]
        fn show(&self, _sender: &AnyObject) {
            let _ = self.ivars().send(Event::Show);
        }

        #[unsafe(method(toggleHostsDNS:))]
        fn toggle(&self, _sender: &AnyObject) {
            let _ = self.ivars().send(Event::Toggle);
        }

        #[unsafe(method(quitHostsManager:))]
        fn quit(&self, _sender: &AnyObject) {
            let _ = self.ivars().send(Event::Quit);
        }
    }
);

impl HostsManagerTrayTarget {
    fn item(&self, label: &str, action: Sel) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.mtm());
        item.setTitle(&NSString::from_str(label));
        // SAFETY: All selectors passed here are defined above. Tray retains the
        // action target for the entire lifetime of the attached menu.
        unsafe {
            item.setTarget(Some(self));
            item.setAction(Some(action));
        }
        item
    }
}

pub struct Tray {
    status: Retained<NSStatusItem>,
    toggle: Retained<NSMenuItem>,
    target: Retained<HostsManagerTrayTarget>,
    events: Receiver<Event>,
    state: Cell<(bool, bool)>,
}

impl Tray {
    pub fn start() -> Result<Self> {
        let mtm = MainThreadMarker::new().context("macOS 状态栏需要在主线程初始化")?;
        let (sender, events) = mpsc::channel();
        let target = HostsManagerTrayTarget::alloc(mtm).set_ivars(sender);
        // SAFETY: NSObject's designated initializer takes no arguments.
        let target: Retained<HostsManagerTrayTarget> = unsafe { msg_send![super(target), init] };
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let toggle = target.item(toggle_label(false), sel!(toggleHostsDNS:));
        toggle.setEnabled(false);
        menu.addItem(&target.item("打开 Hosts Manager", sel!(showHostsWindow:)));
        menu.addItem(&toggle);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&target.item("完全退出", sel!(quitHostsManager:)));
        let bar = NSStatusBar::systemStatusBar();
        let status = bar.statusItemWithLength(NSVariableStatusItemLength);
        let Some(button) = status.button(mtm) else {
            bar.removeStatusItem(&status);
            bail!("无法创建 macOS 状态栏按钮");
        };
        button.setTitle(&NSString::from_str("Hosts"));
        status.setMenu(Some(&menu));
        Ok(Self {
            status,
            toggle,
            target,
            events,
            state: Cell::new((false, false)),
        })
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn update(&self, managed: bool, enabled: bool) {
        if self.state.replace((managed, enabled)) != (managed, enabled) {
            self.toggle.setEnabled(managed);
            self.toggle
                .setTitle(&NSString::from_str(toggle_label(enabled)));
            if let Some(button) = self.status.button(self.target.mtm()) {
                button.setTitle(&NSString::from_str(if enabled {
                    "● Hosts"
                } else {
                    "Hosts"
                }));
            }
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.status.setMenu(None);
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status);
    }
}
