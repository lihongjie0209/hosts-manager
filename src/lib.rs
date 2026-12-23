use serde::{Serialize,Deserialize};
use std::net::{SocketAddr,IpAddr};
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
pub struct Rule {pub enabled:bool,pub domain:String,pub ip:IpAddr,pub comment:String}
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
pub struct Profile {pub name:String,pub rules:Vec<Rule>,pub upstreams:Vec<SocketAddr>}
#[derive(Clone,Debug,Serialize,Deserialize,PartialEq,Eq)]
pub struct Config {pub profiles:Vec<Profile>,pub active:usize,pub upstreams:Vec<SocketAddr>}
pub mod rules;
pub mod dns;
pub mod platform;
