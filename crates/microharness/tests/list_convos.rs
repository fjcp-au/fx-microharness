//! `fx-microharness --list-agents [--json]` through the real binary: the
//! listing for a program that does not link `microharness-convos` to call.

use std::os::fd::AsRawFd;
use std::path::PathBuf;

use microprotocol_testkit::Env;
use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100-quick-fox";

fn convo(env: &Env, name: &str) -> PathBuf {
    let dir = env.ms().join(".microspace/agents").join(name);
    microprotocol_testkit::write_conversation(&dir, &[json!({"kind": "user", "text": "hello"})]);
    dir
}

fn json_of(env: &Env) -> Value {
    let r = env.run(BIN, &["--list-agents", "--json"]);
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    serde_json::from_str(r.stdout.trim()).unwrap()
}

#[test]
fn the_json_lists_each_conversation_with_its_names_and_whether_it_is_held() {
    let env = common::env();
    convo(&env, STAMP_A);
    let b = convo(&env, STAMP_B);
    std::fs::create_dir_all(env.ms().join(".microspace/agents/z_archive/2026-01-02-000000+0100")).unwrap();
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(b.join("mica.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);

    let out = json_of(&env);
    let convos = out.as_array().unwrap(); // a plain array
    assert_eq!(convos.len(), 2); // z_archive is never listed
    let by_id = |id: &str| convos.iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no {id}"));
    // the testkit shows every stamp it captures as <STAMP>
    let (a, b) = (by_id("<STAMP>"), by_id("<STAMP>-quick-fox"));
    for key in ["stamp", "id", "slug", "short", "last_active", "held", "about"] {
        assert!(a.get(key).is_some() && b.get(key).is_some(), "{key}");
    }
    assert_eq!((a["slug"].clone(), a["short"].as_str(), a["held"].as_bool()), (Value::Null, Some("<TIME>"), Some(false)));
    assert_eq!((b["slug"].as_str(), b["short"].as_str(), b["held"].as_bool()), (Some("quick-fox"), Some("quick-fox"), Some(true)));
    assert_eq!((b["stamp"].as_str(), b["last_active"].as_str().map(|t| t.contains('T'))), (Some("<STAMP>"), Some(true)));
    drop(file);
}

#[test]
fn the_text_form_is_a_line_each_and_an_empty_list_is_not_an_error() {
    let env = common::env();
    let r = env.run(BIN, &["--list-agents"]);
    assert_eq!((r.code, r.stdout.as_str()), (0, "no agents\n"));
    assert_eq!(json_of(&env), json!([]));
    convo(&env, STAMP_B);
    let r = env.run(BIN, &["--list-agents"]);
    assert_eq!(r.code, 0);
    assert_eq!(r.stdout.lines().count(), 1);
    assert!(r.stdout.starts_with("quick-fox"), "{}", r.stdout);
}

#[test]
fn a_usage_error_exits_2() {
    let env = common::env();
    for args in [&["--list-agents", "x"][..], &["--list-agents", "--json", "x"], &["--list-agents", "--bogus"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.contains("usage: fx-microharness --list-agents"), "{}", r.stderr);
    }
}
