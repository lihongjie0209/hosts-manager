//! Agent workflows always use the packaged executable against an isolated sandbox.
mod common;
use serde_json::{Value, json};
use std::{path::Path, process::Command};

fn invoke(dir: &Path, args: &[&str], ok: bool) -> Value {
    let out = Command::new(common::binary())
        .args(["--json", "--sandbox"])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    let msg: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{args:?} {out:?}"));
    assert_eq!(msg["ok"], ok, "{args:?} {msg}");
    assert_eq!(out.status.success(), ok, "{args:?} {msg}");
    if ok {
        msg["result"].clone()
    } else {
        assert!(msg["error"].is_string());
        Value::Null
    }
}

#[test]
fn agent_workflow() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let run = |args: &[&str]| invoke(dir, args, true);
    let reject = |args: &[&str]| invoke(dir, args, false);
    assert!(run(&["--skill"]).as_str().unwrap().contains("rule add"));
    assert!(
        run(&["profile", "--help"])
            .as_str()
            .unwrap()
            .contains("profile create")
    );
    assert_eq!(run(&["--version"]), env!("CARGO_PKG_VERSION"));
    reject(&["update", "install"]);
    reject(&["update", "install", "--confirm"]);
    assert!(!dir.join("hosts").exists());
    reject(&["takeover"]);
    assert!(run(&["hosts", "original"])["original"].is_string());
    assert_eq!(run(&["adapters", "list"])["policy"], "smart");
    assert_eq!(
        run(&["adapters", "refresh"])["targets"],
        json!(["ethernet", "wifi"])
    );
    reject(&["adapters", "smart", "ignored"]);
    reject(&["profile", "create", "dev"]);
    reject(&["settings", "set", "autostart", "on"]);
    assert_eq!(run(&["settings", "get"])["auto_update"], true);
    run(&["settings", "set", "auto-update", "off"]);
    run(&["settings", "set", "tray", "off"]);
    assert_eq!(run(&["settings", "get"])["auto_update"], false);
    assert_eq!(run(&["settings", "get"])["tray"], false);
    run(&["settings", "set", "logging", "on"]);
    run(&["takeover", "--confirm"]);
    let sys = run(&["status"])["active"].as_str().unwrap().to_owned();
    run(&["profile", "create", "dev"]);
    reject(&["profile", "create", "dev"]);
    run(&["profile", "rename", "dev", "Dev Work"]);
    let name = "Dev Work";
    run(&[
        "rule",
        "add",
        name,
        "*.test.lab",
        "dns://192.0.2.2,dns://[2001:db8::1]:1053",
        "web",
    ]);
    reject(&["rule", "add", name, "*.test.lab", "10.1.2.3"]);
    reject(&["rule", "add", name, "other.lab", "dns://127.0.0.1"]);
    let rev = run(&["rule", "list", name])["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    run(&[
        "--if-revision",
        &rev,
        "rule",
        "add",
        name,
        "a.test.lab",
        "10.0.0.3",
    ]);
    reject(&[
        "--if-revision",
        &rev,
        "rule",
        "delete",
        name,
        "1",
        "--confirm",
    ]);
    assert_eq!(
        run(&["rule", "list", name, "a.test.lab"])["rules"][0]["index"],
        2
    );
    let query = || run(&["lookup", name, "a.test.lab"]);
    assert_eq!(query()["ips"], json!(["10.0.0.3"]));
    run(&["rule", "disable", name, "2"]);
    assert_eq!(
        query()["upstreams"],
        json!(["192.0.2.2:53", "[2001:db8::1]:1053"])
    );
    run(&[
        "rule",
        "set",
        name,
        "2",
        "a.test.lab",
        "10.0.0.4",
        "precise",
    ]);
    assert_eq!(query()["source"], "dns");
    run(&["rule", "enable", name, "2"]);
    assert_eq!(query()["ips"], json!(["10.0.0.4"]));
    assert_eq!(
        run(&["profile", "show", name])["rules"][1]["comment"],
        "precise"
    );
    reject(&["rule", "delete", name, "2"]);
    run(&["rule", "delete", name, "2", "--confirm"]);
    run(&["profile", "use", name]);
    run(&["upstream", "set", "global", "192.0.2.1", "192.0.2.2:5555"]);
    let lookup = || run(&["lookup", name, "test.lab"]);
    assert_eq!(lookup()["source"], "global");
    run(&["upstream", "set", "profile", name, "192.0.2.3"]);
    assert_eq!(run(&["status"])["defaults"]["source"], "profile");
    assert_eq!(lookup()["source"], "profile");
    assert_eq!(run(&["upstream", "get"])["global"][1], "192.0.2.2:5555");
    run(&["upstream", "clear", "profile", name]);
    run(&["upstream", "clear", "global"]);
    assert_eq!(lookup()["source"], "automatic");
    reject(&["profile", "delete", name, "--confirm"]);
    reject(&["profile", "delete", &sys, "--confirm"]);
    run(&["profile", "use", &sys]);
    reject(&["profile", "delete", name]);
    run(&["profile", "delete", name, "--confirm"]);
    assert_eq!(
        run(&["profile", "list"])["profiles"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    reject(&["undo", "--confirm", "unexpected"]);
    run(&["undo", "--confirm"]);
    run(&["shutdown"]);
    assert!(!run(&["system-logs"]).as_array().unwrap().is_empty());
}
