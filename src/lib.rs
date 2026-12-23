use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Ip(IpAddr),
    Dns(Vec<SocketAddr>),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub enabled: bool,
    pub domain: String,
    #[serde(flatten)]
    pub target: Target,
    pub comment: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub rules: Vec<Rule>,
    pub upstreams: Vec<SocketAddr>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub profiles: Vec<Profile>,
    pub active: usize,
    pub upstreams: Vec<SocketAddr>,
}
pub mod dns;
pub mod platform;
pub mod rules;

mod files;
mod ipc;
mod manager;
mod service;
mod system_log;
mod update;
pub use manager::{Manager, entry};
pub use system_log::SystemLog;
#[cfg(feature = "desktop")]
mod desktop;

mod autostart;
#[cfg(feature = "desktop")]
#[cfg_attr(unix, path = "tray_unix.rs")]
mod tray;
pub use dns::QueryLog;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub tray: bool,
    pub autostart: bool,
    pub logging: bool,
    pub auto_update: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            tray: true,
            autostart: false,
            logging: false,
            auto_update: true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub queries: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub qps: f64,
    pub rx_bps: f64,
    pub tx_bps: f64,
    #[serde(skip)]
    last: Option<std::time::Instant>,
}
impl Stats {
    fn sample(&mut self, (q, rx, tx): (u64, u64, u64)) {
        let now = std::time::Instant::now();
        let elapsed = self
            .last
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or_default();
        let rate = |value: u64, old| {
            if elapsed > 0. {
                value.saturating_sub(old) as f64 / elapsed
            } else {
                0.
            }
        };
        self.qps = rate(q, self.queries);
        self.rx_bps = rate(rx, self.rx_bytes);
        self.tx_bps = rate(tx, self.tx_bytes);
        (self.queries, self.rx_bytes, self.tx_bytes) = (q, rx, tx);
        self.last = Some(now);
    }
}

#[cfg(windows)]
mod network_watch;
