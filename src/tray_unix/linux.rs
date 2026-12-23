use super::{Event, toggle_label};
use anyhow::{Context, Result};
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use std::cell::Cell;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

struct Indicator {
    events: Sender<Event>,
    managed: bool,
    enabled: bool,
}

impl Indicator {
    fn item(label: &str, event: Event, enabled: bool) -> ksni::MenuItem<Self> {
        StandardItem {
            label: label.into(),
            enabled,
            activate: Box::new(move |tray: &mut Self| {
                let _ = tray.events.send(event);
            }),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Indicator {
    fn id(&self) -> String {
        "hosts-manager".into()
    }
    fn title(&self) -> String {
        "Hosts Manager".into()
    }
    fn icon_name(&self) -> String {
        if self.enabled {
            "network-transmit-receive"
        } else {
            "network-offline"
        }
        .into()
    }
    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.events.send(Event::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            Self::item("打开 Hosts Manager", Event::Show, true),
            Self::item(toggle_label(self.enabled), Event::Toggle, self.managed),
            ksni::MenuItem::Separator,
            Self::item("完全退出", Event::Quit, true),
        ]
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        // Restore access if the desktop disables its tray while our window is hidden.
        let _ = self.events.send(Event::Show);
        true
    }
}

pub struct Tray {
    handle: Handle<Indicator>,
    events: Receiver<Event>,
    state: Cell<(bool, bool)>,
}

impl Tray {
    pub fn start() -> Result<Self> {
        let (sender, events) = mpsc::channel();
        let (ready, startup) = mpsc::sync_channel(1);
        // A stalled D-Bus watcher must not block the main window indefinitely.
        std::thread::Builder::new()
            .name("tray-start".into())
            .spawn(move || {
                let result = Indicator {
                    events: sender,
                    managed: false,
                    enabled: false,
                }
                .spawn();
                if let Err(mpsc::SendError(Ok(handle))) = ready.send(result) {
                    handle.shutdown().wait();
                }
            })?;
        let handle = startup
            .recv_timeout(Duration::from_secs(2))
            .context("系统托盘未响应")?
            .context("无法注册系统托盘，请检查桌面是否支持 StatusNotifierItem")?;
        Ok(Self {
            handle,
            events,
            state: Cell::new((false, false)),
        })
    }
    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
    pub fn update(&self, managed: bool, enabled: bool) {
        if self.state.replace((managed, enabled)) != (managed, enabled) {
            self.handle.update(|tray| {
                tray.managed = managed;
                tray.enabled = enabled;
            });
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.handle.shutdown().wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    #[test]
    fn menu_actions_and_takeover_gating() {
        let (sender, events) = mpsc::channel();
        let mut tray = Indicator {
            events: sender,
            managed: false,
            enabled: false,
        };
        let ksni::MenuItem::Standard(toggle) = &tray.menu()[1] else {
            panic!()
        };
        assert!(!toggle.enabled);
        tray.managed = true;
        tray.enabled = true;
        tray.activate(0, 0);
        assert_eq!(events.try_recv(), Ok(Event::Show));
        for action in tray.menu() {
            if let ksni::MenuItem::Standard(item) = action {
                assert!(item.enabled);
                (item.activate)(&mut tray);
            }
        }
        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [Event::Show, Event::Toggle, Event::Quit]
        );
    }
}
