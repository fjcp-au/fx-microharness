//! `fx-microharness --archive-agent TARGET [--by WHO] [--json]` and `--sweep-archive DAYS [--json]` through the
//! real binary: the one-shot archive of one agent, and the sweep of old archived agents, for a program to call.

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use microprotocol_testkit::Env;
use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100";
const STAMP_C: &str = "2026-01-04-090500+0100";

/// an agent seeded as a package, `<stamp>.agent/` in the microspace; returns its conversation folder
fn package(env: &Env, stamp: &str) -> PathBuf {
    common::seed_package(env, stamp, &[json!({"kind": "user", "text": "hello"})])
}

/// the conversation folder of the package `<stamp>.agent` in the microspace's `z_archive/`
fn archived(env: &Env, stamp: &str) -> PathBuf {
    env.ms().join("z_archive").join(common::t(&format!("{stamp}.agent"))).join("conversation")
}

fn meta(conversation: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(conversation.join("meta.json")).unwrap()).unwrap()
}

/// set keys in a conversation's meta.json
fn mark(conversation: &Path, keys: Value) {
    let mut value = meta(conversation);
    value.as_object_mut().unwrap().extend(keys.as_object().unwrap().clone());
    std::fs::write(conversation.join("meta.json"), format!("{value}\n")).unwrap();
}

/// hold a conversation's flock, as a live session does, until dropped
fn hold(dir: &Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("mica.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    file
}

/// the audit log's `agent` entries, oldest first
fn agent_entries(env: &Env) -> Vec<Value> {
    let dir = env.state_dir().join("audit");
    let Ok(files) = microprotocol_util::audit::segments(&dir) else { return Vec::new() };
    files.into_iter()
        .flat_map(|file| std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>())
        .filter(|e| e["kind"] == "agent")
        .collect()
}

#[test]
fn it_archives_one_agent_marks_it_and_says_where_it_went() {
    let env = common::env();
    let from = package(&env, STAMP_A);
    mark(&from, json!({"ended": {"at": "2026-01-03T15:00:00+01:00", "reason": "end-agent"}, "name": "fox"}));
    package(&env, STAMP_B);
    // run as no agent's shell would: with no --by, it claims no more than `client`
    let r = env.command(BIN).args(["--archive-agent", STAMP_A, "--json"]).env_remove("MICA_AGENT").env_remove("MICA_CONVERSATION").output().unwrap();
    assert_eq!((r.status.code(), String::from_utf8_lossy(&r.stderr).as_ref()), (Some(0), ""));
    let out: Value = serde_json::from_slice(&r.stdout).unwrap();
    // the folder is the name (this one is seeded under its stamp, so the name is the stamp), never the name meta.json
    // gives it; the archived folder keeps the folder's own name
    assert_eq!(out, json!({"conversation": format!("{STAMP_A}-2026-01-03-140509-0100"), "archived": common::t(&format!("z_archive/{STAMP_A}.agent")), "mail_recipient_cleared": false}));
    assert!(!from.exists());
    let to = archived(&env, STAMP_A);
    let value = meta(&to);
    assert_eq!((value["archived"]["by"].as_str(), value.get("ended"), value["name"].as_str()), (Some("client"), None, Some("fox")));
    let at = value["archived"]["at"].as_str().unwrap();
    assert!(at.len() == 25 && at.as_bytes()[10] == b'T', "{at}"); // local time, to the second, with the offset
    // the audit entry: archived, by client, with the segment count
    let entries = agent_entries(&env);
    let last = entries.last().unwrap();
    assert_eq!((last["event"].as_str(), last["by"].as_str(), last["segments"].as_u64()), (Some("archived"), Some("client"), Some(1)), "{entries:?}");
    // it is archived: no target names it now, and the other stays
    assert_eq!(env.run(BIN, &["--archive-agent", STAMP_A]).code, 3);
    assert!(common::conversation_of(&env, STAMP_B).exists());
}

#[test]
fn by_says_who_asked_and_the_text_form_is_one_line() {
    let env = common::env();
    package(&env, STAMP_A);
    let r = env.run(BIN, &["--archive-agent", "--by", "auto", STAMP_A]);
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, format!("archived <STAMP>-<STAMP> to {}\n", common::t("z_archive/<STAMP>.agent")).as_str(), ""));
    assert_eq!(meta(&archived(&env, STAMP_A))["archived"]["by"], "auto");
    assert_eq!(agent_entries(&env).last().unwrap()["by"], "auto");
}

#[test]
fn a_held_agent_is_exit_5_and_nothing_moves_or_is_marked() {
    let env = common::env();
    let from = package(&env, STAMP_A);
    let guard = hold(&from);
    let r = env.run(BIN, &["--archive-agent", STAMP_A, "--json"]);
    assert_eq!((r.code, r.stdout.as_str()), (5, ""));
    let err: Value = serde_json::from_str(r.stderr.trim()).unwrap();
    assert_eq!(err["error"], "locked");
    assert!(from.exists() && meta(&from).get("archived").is_none());
    assert!(agent_entries(&env).iter().all(|e| e["event"] != "archived"));
    drop(guard);
    assert_eq!(env.run(BIN, &["--archive-agent", STAMP_A]).code, 0);
}

#[test]
fn not_found_and_ambiguous_are_delete_agents_codes() {
    let env = common::env();
    package(&env, STAMP_B);
    package(&env, STAMP_C);
    assert_eq!(env.run(BIN, &["--archive-agent", "no-such-thing"]).code, 3);
    let r = env.run(BIN, &["--archive-agent", "2026-01-04", "--json"]);
    assert_eq!(r.code, 4);
    let err: Value = serde_json::from_str(r.stderr.trim()).unwrap();
    assert_eq!(err["error"], "ambiguous");
}

#[test]
fn bad_arguments_are_exit_2_with_the_usage() {
    let env = common::env();
    package(&env, STAMP_A);
    for args in [&["--archive-agent"][..], &["--archive-agent", "a", "b"], &["--archive-agent", "."], &["--archive-agent", "--by"],
                 &["--archive-agent", "--json"], &["--archive-agent", "--bogus", "a"], &["--archive-agent", "a", "--by", "--json"],
                 &["--archive-agent", "a", "--by", ""]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness --archive-agent TARGET [--by WHO] [--json]"), "{args:?}: {}", r.stderr);
    }
    for args in [&["--sweep-archive"][..], &["--sweep-archive", "0"], &["--sweep-archive", "x"], &["--sweep-archive", "3", "4"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness --sweep-archive DAYS [--json]"), "{args:?}: {}", r.stderr);
    }
}

#[test]
fn the_sweep_deletes_only_agents_whose_mark_is_older_than_the_days() {
    let env = common::env();
    for stamp in [STAMP_A, STAMP_B, STAMP_C] {
        package(&env, stamp);
        assert_eq!(env.run(BIN, &["--archive-agent", stamp]).code, 0);
    }
    // A was archived long ago; B just now; C was put in z_archive/ by hand (no mark)
    mark(&archived(&env, STAMP_A), json!({"archived": {"at": "2025-01-01T10:00:00+11:00", "by": "auto"}}));
    let mut c = meta(&archived(&env, STAMP_C));
    c.as_object_mut().unwrap().remove("archived");
    std::fs::write(archived(&env, STAMP_C).join("meta.json"), format!("{c}\n")).unwrap();
    let r = env.run(BIN, &["--sweep-archive", "30", "--json"]);
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    let out: Value = serde_json::from_str(r.stdout.trim()).unwrap();
    assert_eq!(out, json!({"deleted": [common::t("z_archive/<STAMP>.agent")], "failed": []}));
    assert!(!archived(&env, STAMP_A).parent().unwrap().exists());
    assert!(archived(&env, STAMP_B).exists() && archived(&env, STAMP_C).exists());
    let last = agent_entries(&env).last().cloned().unwrap();
    assert_eq!((last["event"].as_str(), last["by"].as_str(), last["segments"].as_u64()), (Some("deleted"), Some("sweep"), Some(1)));
    // nothing more is due: an empty sweep prints nothing in the text form
    let r = env.run(BIN, &["--sweep-archive", "30"]);
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, "", ""));
}

#[test]
fn the_sweep_reaches_the_old_stores_archive_too() {
    let env = common::env();
    let old = env.ms().join(".microspace/agents/z_archive").join(STAMP_A);
    microprotocol_testkit::write_conversation(&old, &[json!({"kind": "user", "text": "kept"})]);
    let r = env.run(BIN, &["--sweep-archive", "1"]);
    assert_eq!((r.code, r.stdout.as_str()), (0, ""), "unmarked: kept");
    std::fs::write(old.join("meta.json"), r#"{"format": "mica-conversation-meta", "version": 2, "archived": {"at": "2025-06-01T00:00:00Z"}}"#).unwrap();
    let r = env.run(BIN, &["--sweep-archive", "1"]);
    assert_eq!((r.code, r.stdout.as_str()), (0, "deleted .microspace/agents/z_archive/<STAMP>\n"));
    assert!(!old.exists());
}

#[test]
fn outside_a_microspace_they_refuse() {
    let env = common::env();
    let elsewhere = tempfile::tempdir().unwrap();
    for args in [&["--archive-agent", STAMP_A][..], &["--sweep-archive", "30"]] {
        let out = env.command(BIN).args(args).current_dir(elsewhere.path()).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("is not a microspace"), "{args:?}");
    }
}
