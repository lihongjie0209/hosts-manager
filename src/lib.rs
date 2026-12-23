use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub enabled: bool,
    pub domain: String,
    pub ip: IpAddr,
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
pub use manager::{Manager, entry};
#[cfg(feature = "desktop")]
mod desktop;
