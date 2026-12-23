//! Exercise split DNS through the executable, without an OS resolver or a real NIC.
use hickory_proto::{
    op::{Message, MessageType, Query, ResponseCode},
    rr::{Name, RData, Record, RecordType, rdata::A},
};
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, UdpSocket},
    process::Command,
    sync::mpsc,
    thread,
    time::Duration,
};

struct Sandbox(tempfile::TempDir);

impl Sandbox {
    fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_hosts-manager"))
            .arg("--sandbox")
            .arg(self.0.path())
            .args(args)
            .output()
            .expect("run sandbox CLI")
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = self.cli(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn import(&self, config: &Value) -> SocketAddr {
        let path = self.0.path().join("profiles.json");
        fs::write(&path, config.to_string()).unwrap();
        listener(self.run(&["import", path.to_str().unwrap()]))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.cli(&["shutdown"]);
    }
}

fn listener(status: Value) -> SocketAddr {
    status["listeners"][0].as_str().unwrap().parse().unwrap()
}

// Record requests before responding so assertions never rely on sleeps or
// daemon logs to determine whether a private query reached the default DNS.
struct Resolver {
    addr: SocketAddr,
    queries: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Resolver {
    fn start(last_octet: u8) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        let (tx, queries) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut buf = [0; 1024];
            loop {
                let (n, peer) = socket.recv_from(&mut buf).unwrap();
                if n == 1 {
                    break;
                }
                let mut reply = Message::from_vec(&buf[..n]).unwrap();
                let name = reply.queries()[0].name().clone();
                let domain = name.to_ascii().trim_end_matches('.').to_owned();
                tx.send(domain.clone()).unwrap();
                reply.set_message_type(MessageType::Response);
                if last_octet == 1
                    && matches!(domain.as_str(), "retry.corp.test" | "private.corp.test")
                {
                    reply.set_response_code(ResponseCode::ServFail);
                } else {
                    reply.add_answer(Record::from_rdata(
                        name,
                        30,
                        RData::A(A::new(192, 0, 2, last_octet)),
                    ));
                }
                socket.send_to(&reply.to_vec().unwrap(), peer).unwrap();
            }
        });
        Self {
            addr,
            queries,
            worker: Some(worker),
        }
    }
}

impl Drop for Resolver {
    fn drop(&mut self) {
        if let Ok(socket) = UdpSocket::bind("127.0.0.1:0")
            && socket.send_to(&[0], self.addr).is_ok()
        {
            let _ = self.worker.take().unwrap().join();
        }
    }
}

fn check(addr: SocketAddr, domain: &str, expected: Option<&str>) {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket.connect(addr).unwrap();
    let mut query = Message::new();
    query.set_id(321).add_query(Query::query(
        Name::from_ascii(domain).unwrap(),
        RecordType::A,
    ));
    socket.send(&query.to_vec().unwrap()).unwrap();
    let mut buf = [0; 1024];
    let n = socket.recv(&mut buf).unwrap();
    let response = Message::from_vec(&buf[..n]).unwrap();
    assert_eq!(response.id(), query.id());
    if let Some(ip) = expected {
        assert_eq!(response.response_code(), ResponseCode::NoError, "{domain}");
        assert_eq!(response.answers().len(), 1);
        assert_eq!(response.answers()[0].data().to_string(), ip, "{domain}");
    } else {
        assert_eq!(response.response_code(), ResponseCode::ServFail, "{domain}");
        assert!(response.answers().is_empty());
    }
}

#[test]
fn split_dns_isolated_failover_and_profile_switch() {
    let internal = Resolver::start(1);
    let default = Resolver::start(2);
    let sandbox = Sandbox(tempfile::tempdir().unwrap());
    sandbox.run(&["logging", "on"]);
    let addr = listener(sandbox.run(&["takeover", "--confirm"]));
    let mut config = sandbox.run(&["export"]);
    config["upstreams"] = json!([default.addr]);
    let report = hosts_manager::rules::parse(&format!(
        "dns://{0} *.corp.test\n192.0.2.3 *.dev.corp.test\ndns://{0} db.dev.corp.test\n192.0.2.4 local.corp.test\ndns://{0},dns://{1} retry.corp.test",
        internal.addr, default.addr
    ));
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    config["profiles"].as_array_mut().unwrap().push(json!({
        "name":"split", "rules":report.rules, "upstreams":[]
    }));
    config["active"] = json!(1);
    assert_eq!(sandbox.import(&config), addr);
    check(addr, "corp.test", Some("192.0.2.2"));
    check(addr, "private.corp.test", None);
    check(addr, "api.corp.test", Some("192.0.2.1"));
    check(addr, "x.deep.dev.corp.test", Some("192.0.2.3"));
    check(addr, "db.dev.corp.test", Some("192.0.2.1"));
    check(addr, "local.corp.test", Some("192.0.2.4"));
    check(addr, "retry.corp.test", Some("192.0.2.2"));
    assert_eq!(
        internal.queries.try_iter().collect::<Vec<_>>(),
        [
            "private.corp.test",
            "api.corp.test",
            "db.dev.corp.test",
            "retry.corp.test"
        ]
    );
    assert_eq!(
        default.queries.try_iter().collect::<Vec<_>>(),
        ["corp.test", "retry.corp.test"]
    );
    let logs = sandbox.run(&["logs"]);
    let event = |domain: &str| {
        logs.as_array()
            .unwrap()
            .iter()
            .find(|e| e["domain"] == domain)
            .unwrap()
    };
    assert_eq!(event("local.corp.test")["source"], "本地规则");
    for (name, target, result) in [
        ("retry.corp.test", default.addr, "192.0.2.2"),
        ("private.corp.test", internal.addr, "SERVFAIL"),
    ] {
        let log = event(name);
        assert_eq!(log["profile"], "split");
        assert!(
            log["source"]
                .as_str()
                .unwrap()
                .contains(&target.to_string()),
            "{log}"
        );
        assert!(log["result"].as_str().unwrap().contains(result), "{log}");
    }
    config["active"] = json!(0);
    assert_eq!(sandbox.import(&config), addr);
    check(addr, "api.corp.test", Some("192.0.2.2"));
    assert_eq!(sandbox.run(&["disable"])["enabled"], false);
    config["active"] = json!(1);
    let path = sandbox.0.path().join("profiles.json");
    fs::write(&path, config.to_string()).unwrap();
    assert_eq!(
        sandbox.run(&["import", path.to_str().unwrap()])["enabled"],
        false
    );
    let addr = listener(sandbox.run(&["enable"]));
    check(addr, "api.corp.test", Some("192.0.2.1"));
    assert_eq!(sandbox.run(&["undo", "--confirm"])["managed"], false);
}
