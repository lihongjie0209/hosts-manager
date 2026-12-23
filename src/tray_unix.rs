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

use std::{
    process::{Command, Stdio},
    sync::{OnceLock, mpsc},
};

impl Tray {
    pub fn notify(&self, title: &str, body: &str) {
        // A slow desktop notification daemon cannot stall GPUI or cause an
        // unbounded number of subprocesses. Notifications are best effort.
        static QUEUE: OnceLock<mpsc::SyncSender<Command>> = OnceLock::new();
        let sender = QUEUE.get_or_init(|| {
            let (sender, commands) = mpsc::sync_channel::<Command>(8);
            let _ = std::thread::Builder::new()
                .name("hosts-notify".into())
                .spawn(move || {
                    for mut command in commands {
                        let _ = command
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                });
            sender
        });
        let _ = sender.try_send(notification(title, body));
    }
}

#[cfg(target_os = "linux")]
fn notification(title: &str, body: &str) -> Command {
    let mut command = Command::new("/usr/bin/notify-send");
    // The body supports markup. Display externally supplied text literally.
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    command.args(["--app-name=Hosts Manager", "--", title, &body]);
    command
}

#[cfg(target_os = "macos")]
fn notification(title: &str, body: &str) -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    command.args(["-e", r#"display notification (system attribute "HM_BODY") with title (system attribute "HM_TITLE")"#])
        .env("HM_TITLE",title)
        .env("HM_BODY",body);
    command
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn notification_text_is_data() {
        let command = notification("--version", "<b>$HOME & \"hi\"</b>");
        #[cfg(target_os = "linux")]
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--app-name=Hosts Manager",
                "--",
                "--version",
                "&lt;b&gt;$HOME &amp; \"hi\"&lt;/b&gt;",
            ]
        );
        #[cfg(target_os = "macos")]
        assert!(
            command
                .get_args()
                .all(|arg| !arg.to_string_lossy().contains("$HOME"))
        );
    }
}
