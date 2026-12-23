//! Exercise the packaged executable, including IPC. Never use a native adapter.
use hickory_proto::{
    op::{Message, Query},
    rr::{Name, RecordType},
};
use serde_json::{Value, json};
use std::{
    fs,
    net::{SocketAddr, UdpSocket},
    path::Path,
    process::Command,
    time::Duration,
};

fn cli(dir: &Path, args: &[&str], ok: bool) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hosts-manager"))
        .arg("--sandbox")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn run(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&cli(dir, args, true)).unwrap()
}
fn query(addr: SocketAddr, domain: &str) -> Vec<String> {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    s.connect(addr).unwrap();
    let mut msg = Message::new();
    msg.add_query(Query::query(
        Name::from_ascii(domain).unwrap(),
        RecordType::A,
    ));
    s.send(&msg.to_vec().unwrap()).unwrap();
    let mut buf = [0u8; 512];
    let len = s.recv(&mut buf).unwrap();
    let res = Message::from_vec(&buf[..len]).unwrap();
    res.answers().iter().map(|a| a.data().to_string()).collect()
}
#[test]
fn migrate_switch_pause_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let file = dir.join("hosts");
    let original = "\u{feff}127.0.0.1 localhost\r\n10.0.0.2 example.test host.test # 测试\r\ninvalid wrong\r\n";
    fs::write(&file, original).unwrap();
    cli(dir, &["takeover"], false);
    let preview = run(dir, &["status"]);
    assert_eq!(preview["rules"], 2);
    assert_eq!(preview["errors"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    let state = run(dir, &["takeover", "--confirm"]);
    let addr = state["listeners"][0].as_str().unwrap().parse().unwrap();
    assert_eq!(query(addr, "example.test"), ["10.0.0.2"]);
    let mut config = run(dir, &["export"]);
    config["profiles"].as_array_mut().unwrap().push(json!({
        "name":"开发","rules":[{"enabled":true,"domain":"*.example.test","ip":"127.0.0.7","comment":""}],"upstreams":[]
    }));
    config["active"] = json!(1);
    fs::write(dir.join("config.json"), config.to_string()).unwrap();
    let settings = dir.join("config.json");
    let import = ["import", settings.to_str().unwrap()];
    let next = run(dir, &import);
    assert_eq!(state["listeners"], next["listeners"]);
    assert_eq!(query(addr, "dev.example.test"), ["127.0.0.7"]);
    assert!(query(addr, "example.test").is_empty());
    config["active"] = json!(42);
    fs::write(settings.as_path(), config.to_string()).unwrap();
    cli(dir, &import, false);
    assert_eq!(query(addr, "dev.example.test"), ["127.0.0.7"]);
    assert_eq!(run(dir, &["disable"])["enabled"], false);
    let baseline = state["baseline"].as_str().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), baseline);
    assert_eq!(run(dir, &["enable"])["active"], "开发");
    fs::write(&file, "# external").unwrap();
    cli(dir, &["undo", "--confirm"], false);
    assert_eq!(fs::read_to_string(&file).unwrap(), "# external");
    fs::write(&file, baseline).unwrap();
    assert_eq!(run(dir, &["undo", "--confirm"])["managed"], false);
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    cli(dir, &["shutdown"], true);
}

#[test]
fn adapter_policy_is_global_and_never_changes_in_a_profile_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let initial = run(dir, &["status"]);
    assert_eq!(initial["policy"], "smart");
    assert_eq!(initial["targets"], json!(["ethernet", "wifi"]));
    let original = fs::read(dir.join("hosts")).unwrap();
    for bad in [
        vec![],
        vec!["unknown"],
        vec!["vpn"],
        vec!["wifi", "wifi"],
        vec!["wifi", "missing"],
    ] {
        let mut args = vec!["adapters", "manual"];
        args.extend(bad);
        cli(dir, &args, false);
    }
    assert_eq!(run(dir, &["status"])["policy"], "smart");
    let manual = run(dir, &["adapters", "manual", "wifi", "virtual"]);
    assert_eq!(manual["managed"], false);
    assert_eq!(manual["targets"], json!(["wifi", "virtual"]));
    assert_eq!(fs::read(dir.join("hosts")).unwrap(), original);
    let on = run(dir, &["takeover", "--confirm"]);
    assert_eq!(on["targets"], manual["targets"]);
    cli(dir, &["adapters", "smart"], false);
    let mut cfg = run(dir, &["export"]);
    let mut other = cfg["profiles"][0].clone();
    other["name"] = json!("另一环境");
    cfg["profiles"].as_array_mut().unwrap().push(other);
    cfg["active"] = json!(1);
    let file = dir.join("profiles.json");
    fs::write(&file, cfg.to_string()).unwrap();
    let switched = run(dir, &["import", file.to_str().unwrap()]);
    assert_eq!(switched["targets"], manual["targets"]);
    assert_eq!(switched["listeners"], on["listeners"]);
    run(dir, &["disable"]);
    let changed = run(dir, &["adapters", "manual", "ethernet"]);
    assert_eq!(changed["enabled"], false);
    assert_eq!(run(dir, &["enable"])["targets"], json!(["ethernet"]));
    run(dir, &["disable"]);
    run(dir, &["adapters", "smart"]);
    assert_eq!(run(dir, &["enable"])["targets"], initial["targets"]);
    run(dir, &["undo", "--confirm"]);
    cli(dir, &["shutdown"], true);
}

#[test]
fn query_logging_is_opt_in_and_counters_are_independent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("hosts"), "192.0.2.5 first.test second.test\n").unwrap();
    let preview = run(dir, &["status"]);
    assert_eq!(preview["settings"]["logging"], false);
    cli(dir, &["logging", "invalid"], false);
    let active = run(dir, &["takeover", "--confirm"]);
    let addr = active["listeners"][0].as_str().unwrap().parse().unwrap();
    assert_eq!(active["stats"]["queries"], 0);
    assert_eq!(query(addr, "first.test"), ["192.0.2.5"]);
    assert_eq!(run(dir, &["logs"]), json!([]));
    let enabled = run(dir, &["logging", "on"]);
    assert_eq!(enabled["settings"]["logging"], true);
    assert_eq!(enabled["stats"]["queries"], 1);
    for key in ["rx_bytes", "tx_bytes"] {
        assert!(enabled["stats"][key].as_u64().unwrap() > 0);
    }
    assert_eq!(query(addr, "first.test"), ["192.0.2.5"]);
    assert_eq!(query(addr, "second.test"), ["192.0.2.5"]);
    let logs = run(dir, &["logs"]);
    assert_eq!(logs.as_array().unwrap().len(), 2);
    assert_eq!(logs[0]["domain"], "second.test");
    assert_eq!(logs[1]["domain"], "first.test");
    assert_eq!(logs[0]["profile"], active["active"]);
    assert_eq!(logs[0]["qtype"], "A");
    assert_eq!(logs[0]["source"], "本地规则");
    assert!(logs[0]["result"].as_str().unwrap().contains("192.0.2.5"));
    let cleared = run(dir, &["clear-logs"]);
    assert_eq!(cleared["settings"]["logging"], true);
    assert_eq!(cleared["stats"]["queries"], 3);
    assert_eq!(run(dir, &["logs"]), json!([]));
    assert_eq!(query(addr, "first.test"), ["192.0.2.5"]);
    assert_eq!(run(dir, &["logs"]).as_array().unwrap().len(), 1);
    let disabled = run(dir, &["logging", "off"]);
    assert_eq!(disabled["settings"]["logging"], false);
    assert_eq!(query(addr, "second.test"), ["192.0.2.5"]);
    assert_eq!(run(dir, &["logs"]), json!([]));
    // Re-enable to verify the backend discarded history, not just the CLI view.
    let again = run(dir, &["logging", "on"]);
    assert_eq!(again["stats"]["queries"], 5);
    assert_eq!(run(dir, &["logs"]), json!([]));
    run(dir, &["undo", "--confirm"]);
    cli(dir, &["shutdown"], true);
}

#[test]
fn system_history_survives_failures_and_is_independent_of_query_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let events = || run(dir, &["system-logs"]);
    assert_eq!(events(), json!([]));
    cli(dir, &["enable"], false);
    assert_eq!(events()[0]["level"], "错误");
    let state = run(dir, &["takeover", "--confirm"]);
    let addr = state["listeners"][0].as_str().unwrap().parse().unwrap();
    assert!(
        events()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "监听" && e["message"].as_str().unwrap().contains("TCP"))
    );
    run(dir, &["logging", "on"]);
    query(addr, "private-query.test");
    assert_eq!(run(dir, &["logs"])[0]["domain"], "private-query.test");
    assert!(!events().to_string().contains("private-query.test"));
    run(dir, &["clear-logs"]);
    assert!(!events().as_array().unwrap().is_empty());
    query(addr, "second.test");
    cli(dir, &["clear-system-logs"], true);
    assert_eq!(events(), json!([]));
    assert_eq!(run(dir, &["logs"])[0]["domain"], "second.test");
    run(dir, &["undo", "--confirm"]);
    cli(dir, &["shutdown"], true);
    assert!(
        events()
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "Hosts")
    );
    cli(dir, &["clear-system-logs"], true);
    assert_eq!(events(), json!([]));
}
