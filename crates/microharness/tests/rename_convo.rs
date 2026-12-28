//! `fx-microharness --rename-agent TARGET NAME` through the real binary: the one-shot rename of
//! one inactive conversation, for a program to call (fx-microprotocol's `docs/rename-agent.md`).

use std::os::fd::AsRawFd;
use std::path::PathBuf;

use microprotocol_testkit::Env;
use serde_json::json;

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100-quick-fox";
const STAMP_C: &str = "2026-01-04-090500+0100-quick-owl";
const PREFIXES: [&str; 3] = ["2026-01-03-140509+0100", "2026-01-04-090000+0100", "2026-01-04-090500+0100"];

/// the testkit masks stamps in the output it captures
fn masked(s: &str) -> String {
    PREFIXES.iter().fold(s.to_string(), |s, p| s.replace(p, "<STAMP>"))
}

fn convos(env: &Env) -> PathBuf {
    env.ms().join(".microspace/agents")
}

fn convo(env: &Env, name: &str) -> PathBuf {
    let dir = convos(env).join(name);
    microprotocol_testkit::write_conversation(&dir, &[json!({"kind": "user", "text": "hello"})]);
    dir
}

fn names(env: &Env) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(convos(env)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// hold a conversation's flock, as a live session does, until dropped
fn hold(dir: &std::path::Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join("mica.lock")).unwrap();
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    file
}

#[test]
fn it_renames_an_inactive_conversation_and_prints_the_new_directory_name() {
    let env = common::env();
    convo(&env, STAMP_A);
    let r = env.run(BIN, &["--rename-agent", STAMP_A, "Scratch Pad"]);
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, "<STAMP>-scratch-pad\n", ""));
    assert_eq!(names(&env), [format!("{STAMP_A}-scratch-pad")]);
    // the name as typed is kept in its meta.json, and the files came along
    let dir = convos(&env).join(format!("{STAMP_A}-scratch-pad"));
    let meta: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta["name"], json!("Scratch Pad"));
    // a slug is a target too, and a rename of a named one replaces the slug
    let r = env.run(BIN, &["--rename-agent", "scratch-pad", "Other"]);
    assert_eq!((r.code, r.stdout.as_str()), (0, "<STAMP>-other\n"));
    assert_eq!(names(&env), [format!("{STAMP_A}-other")]);
}

#[test]
fn a_name_another_conversation_has_is_a_refusal_exit_1_and_renames_nothing() {
    let env = common::env();
    convo(&env, STAMP_A);
    convo(&env, STAMP_B);
    let r = env.run(BIN, &["--rename-agent", STAMP_A, "Quick Fox"]);
    assert_eq!((r.code, r.stdout.as_str()), (1, ""));
    assert!(r.stderr.starts_with("fx-microharness: error: the name 'quick-fox' is taken by "), "{}", r.stderr);
    assert_eq!(names(&env), [STAMP_A, STAMP_B]);
}

#[test]
fn a_name_with_no_slug_is_a_refusal_exit_1() {
    let env = common::env();
    convo(&env, STAMP_A);
    for name in ["!!!", "", "   "] {
        let r = env.run(BIN, &["--rename-agent", STAMP_A, name]);
        assert_eq!((r.code, r.stdout.as_str()), (1, ""), "{name:?}");
        assert!(r.stderr.contains("slugifies to nothing"), "{name:?}: {}", r.stderr);
    }
    assert_eq!(names(&env), [STAMP_A]);
}

#[test]
fn a_target_that_is_not_found_or_ambiguous_is_a_refusal_exit_1() {
    let env = common::env();
    convo(&env, STAMP_B);
    convo(&env, STAMP_C);
    let r = env.run(BIN, &["--rename-agent", "no-such", "x"]);
    assert_eq!((r.code, r.stdout.as_str()), (1, ""));
    assert!(r.stderr.contains("no agent matching 'no-such'"), "{}", r.stderr);
    let r = env.run(BIN, &["--rename-agent", "quick", "x"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert_eq!(names(&env), [STAMP_B, STAMP_C]);
}

#[test]
fn a_conversation_a_live_session_holds_is_exit_3_and_stays() {
    let env = common::env();
    let dir = convo(&env, STAMP_A);
    let guard = hold(&dir);
    let r = env.run(BIN, &["--rename-agent", STAMP_A, "Scratch"]);
    assert_eq!((r.code, r.stdout.as_str()), (3, ""));
    assert!(r.stderr.starts_with(&masked(&format!("fx-microharness: error: {STAMP_A} is active in another window: "))), "{}", r.stderr);
    assert!(dir.exists());
    drop(guard);
    assert_eq!(env.run(BIN, &["--rename-agent", STAMP_A, "Scratch"]).code, 0);
    assert_eq!(names(&env), [format!("{STAMP_A}-scratch")]);
}

#[test]
fn an_archived_conversation_is_never_matched() {
    let env = common::env();
    convo(&env, &format!("z_archive/{STAMP_A}"));
    let r = env.run(BIN, &["--rename-agent", STAMP_A, "x"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(convos(&env).join("z_archive").join(STAMP_A).exists());
}

#[test]
fn bad_arguments_are_exit_2_with_the_usage() {
    let env = common::env();
    convo(&env, STAMP_A);
    for args in [&["--rename-agent"][..], &["--rename-agent", "a"], &["--rename-agent", "a", "b", "c"], &["--rename-agent", ".", "b"],
                 &["--rename-agent", "", "b"], &["--rename-agent", "--bogus", "b"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness --rename-agent TARGET NAME"), "{args:?}: {}", r.stderr);
    }
    assert_eq!(names(&env), [STAMP_A]);
}

#[test]
fn outside_a_microspace_it_refuses() {
    let env = common::env();
    let elsewhere = tempfile::tempdir().unwrap();
    let out = env.command(BIN).args(["--rename-agent", STAMP_A, "x"]).current_dir(elsewhere.path()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a microspace"));
}
