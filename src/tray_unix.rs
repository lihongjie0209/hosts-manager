#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Show,
    Toggle,
    Quit,
}

fn toggle_label(enabled: bool) -> &'static str {
    if enabled {
        "关闭全局解析"
    } else {
        "开启全局解析"
    }
}

#[cfg(target_os = "linux")]
#[path = "tray_unix/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "tray_unix/macos.rs"]
mod platform;

pub use platform::Tray;
