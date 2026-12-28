//! `fx-microharness --delete-agent TARGET [--json]` through the real binary:
//! the one-shot delete of one conversation, for a program to call.

use std::os::fd::AsRawFd;
use std::path::PathBuf;

use microprotocol_testkit::Env;
use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const PREFIXES: [&str; 3] = ["2026-01-03-140509+0100", "2026-01-04-090000+0100", "2026-01-04-090500+0100"];

/// the testkit masks stamps in the output it captures
fn masked(s: &str) -> String {
    PREFIXES.iter().fold(s.to_string(), |s, p| s.replace(p, "<STAMP>"))
}
const STAMP_B: &str = "2026-01-04-090000+0100-quick-fox";
const STAMP_C: &str = "2026-01-04-090500+0100-quick-owl";

fn convos(env: &Env) -> PathBuf {
    env.ms().join(".microspace/agents")
}

fn convo(env: &Env, name: &str) -> PathBuf {
    let dir = convos(env).join(name);
    microprotocol_testkit::write_conversation(&dir, &[json!({"kind": "user", "text": "hello"})]);
    dir
}

/// the folder that stands in for the Bin (`common::isolate` names it)
fn bin(env: &Env) -> PathBuf {
    env.root.join("Bin")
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
fn it_deletes_one_conversation_and_says_so_on_one_line() {
    let env = common::env();
    convo(&env, STAMP_A);
    convo(&env, STAMP_B);
    let r = env.run(BIN, &["--delete-agent", STAMP_A]);
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, masked(&format!("moved {STAMP_A} to the Bin\n")).as_str(), ""));
    assert_eq!(names(&env), [STAMP_B]);
    assert!(bin(&env).join(STAMP_A).join("segments").is_dir(), "in the Bin, whole");
    // a slug is a target too
    let r = env.run(BIN, &["--delete-agent", "quick-fox"]);
    assert_eq!((r.code, r.stdout.as_str()), (0, masked(&format!("moved {STAMP_B} to the Bin\n")).as_str()));
    assert!(names(&env).is_empty());
}

#[test]
fn json_form_is_one_object_each_way() {
    let env = common::env();
    convo(&env, STAMP_A);
    let r = env.run(BIN, &["--delete-agent", STAMP_A, "--json"]);
    assert_eq!(r.code, 0);
    let mut out: Value = serde_json::from_str(r.stdout.trim()).unwrap();
    let went = out["bin"].take();
    assert_eq!(out, json!({"deleted": "<STAMP>", "bin": null, "mail_recipient_cleared": false}));
    assert!(went.as_str().is_some_and(|p| p.ends_with("/Bin/<STAMP>")), "where it went in the Bin: {went}");
    let r = env.run(BIN, &["--json", "--delete-agent"]);
    assert_eq!(r.code, 2); // the flag leads: --json is not a target
    let r = env.run(BIN, &["--delete-agent", STAMP_A, "--json"]);
    assert_eq!(r.code, 3);
    let err: Value = serde_json::from_str(r.stderr.trim()).unwrap();
    assert_eq!(err["error"], "not-found");
    assert!(r.stdout.is_empty());
}

#[test]
fn a_target_that_is_not_found_is_exit_3_and_deletes_nothing() {
    let env = common::env();
    convo(&env, STAMP_A);
    let r = env.run(BIN, &["--delete-agent", "no-such-thing"]);
    assert_eq!((r.code, r.stdout.as_str()), (3, ""));
    assert_eq!(r.stderr, "fx-microharness: error: no agent matching 'no-such-thing'\n");
    assert_eq!(names(&env), [STAMP_A]);
}

#[test]
fn an_ambiguous_target_is_exit_4_and_deletes_nothing() {
    let env = common::env();
    convo(&env, STAMP_B);
    convo(&env, STAMP_C);
    let r = env.run(BIN, &["--delete-agent", "2026-01-04"]);
    assert_eq!((r.code, r.stdout.as_str()), (4, ""));
    assert_eq!(r.stderr, "fx-microharness: error: '2026-01-04' matches 2 agents: quick-fox, quick-owl\n");
    assert_eq!(names(&env), [STAMP_B, STAMP_C]);
    let r = env.run(BIN, &["--delete-agent", "2026-01-04", "--json"]);
    let err: Value = serde_json::from_str(r.stderr.trim()).unwrap();
    assert_eq!((err["error"].clone(), err["matches"].clone()), (json!("ambiguous"), json!(["quick-fox", "quick-owl"])));
}

#[test]
fn a_conversation_a_live_session_holds_is_exit_5_and_stays() {
    let env = common::env();
    let dir = convo(&env, STAMP_A);
    let guard = hold(&dir);
    let r = env.run(BIN, &["--delete-agent", STAMP_A]);
    assert_eq!((r.code, r.stdout.as_str()), (5, ""));
    assert!(r.stderr.starts_with(&masked(&format!("fx-microharness: error: {STAMP_A} is active in another window: "))), "{}", r.stderr);
    assert!(dir.exists());
    let r = env.run(BIN, &["--delete-agent", STAMP_A, "--json"]);
    let err: Value = serde_json::from_str(r.stderr.trim()).unwrap();
    assert_eq!((err["error"].clone(), err["conversation"].clone()), (json!("locked"), json!("<STAMP>")));
    drop(guard);
    assert_eq!(env.run(BIN, &["--delete-agent", STAMP_A]).code, 0);
    assert!(!dir.exists());
}

#[test]
fn an_archived_conversation_is_never_matched() {
    let env = common::env();
    let archived = convos(&env).join("z_archive").join(STAMP_A);
    microprotocol_testkit::write_conversation(&archived, &[json!({"kind": "user", "text": "kept"})]);
    for target in [STAMP_A, "z_archive", "2026-01"] {
        let r = env.run(BIN, &["--delete-agent", target]);
        assert_eq!(r.code, 3, "{target}: {}", r.stderr);
    }
    assert!(archived.exists());
}

#[test]
fn the_mail_recipient_is_cleared_when_it_was_the_one_deleted() {
    let env = common::env();
    convo(&env, STAMP_A);
    convo(&env, STAMP_B);
    let microbox = env.ms().join(".microbox");
    std::fs::create_dir_all(&microbox).unwrap();
    std::fs::write(microbox.join("config.local.toml"), format!("recipient = \"{STAMP_A}\"\n")).unwrap();
    // a stand-in fx-macromail that records how it was called
    let bin = env.ms().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = env.ms().join("macromail.log");
    let script = bin.join("fx-macromail");
    std::fs::write(&script, format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display())).unwrap();
    std::process::Command::new("chmod").arg("+x").arg(&script).status().unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let run = |args: &[&str]| {
        let out = env.command(BIN).args(args).current_dir(env.ms()).env("PATH", &path).output().unwrap();
        (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    // another conversation: the recipient is left alone
    assert_eq!(run(&["--delete-agent", STAMP_B]).0, 0);
    assert!(!log.exists());
    let (code, stdout, stderr) = run(&["--delete-agent", STAMP_A, "--json"]);
    assert_eq!((code, stderr.as_str()), (0, ""));
    let mut out: Value = serde_json::from_str(stdout.trim()).unwrap();
    assert!(out["bin"].take().is_string());
    assert_eq!(out, json!({"deleted": STAMP_A, "bin": null, "mail_recipient_cleared": true}));
    let logged = std::fs::read_to_string(&log).unwrap();
    assert_eq!(logged, format!("recipient --clear --microbox {}\n", std::fs::canonicalize(env.ms()).unwrap().display()));
}

#[test]
fn a_failed_recipient_clear_is_a_warning_and_the_delete_stands() {
    let env = common::env();
    convo(&env, STAMP_A);
    let microbox = env.ms().join(".microbox");
    std::fs::create_dir_all(&microbox).unwrap();
    std::fs::write(microbox.join("config.local.toml"), format!("recipient = \"{STAMP_A}\"\n")).unwrap();
    let bin = env.ms().join("fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = bin.join("fx-macromail");
    std::fs::write(&script, "#!/bin/sh\necho boom >&2\nexit 3\n").unwrap();
    std::process::Command::new("chmod").arg("+x").arg(&script).status().unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let out = env.command(BIN).args(["--delete-agent", STAMP_A]).current_dir(env.ms()).env("PATH", &path).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stdout), format!("moved {STAMP_A} to the Bin\n"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("fx-microharness: warning: ") && stderr.contains("boom"), "{stderr}");
    assert!(names(&env).is_empty());
}

/// a package goes to the Bin whole, `agent.json` too; put back where it was, it is an agent again
#[test]
fn a_package_goes_to_the_bin_whole_and_put_back_is_an_agent_again() {
    let env = common::env();
    let conversation = common::seed_package(&env, STAMP_A, &[json!({"kind": "user", "text": "hello"})]);
    let package = conversation.parent().unwrap().to_path_buf();
    let r = env.run(BIN, &["--delete-agent", STAMP_A, "--json"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let out: Value = serde_json::from_str(r.stdout.trim()).unwrap();
    let in_bin = bin(&env).join(package.file_name().unwrap());
    assert!(!package.exists() && in_bin.join("agent.json").exists() && in_bin.join("conversation/meta.json").exists());
    assert!(out["bin"].as_str().is_some_and(|p| p.ends_with(&format!("/Bin/{}", common::t("<STAMP>.agent")))), "{out}");
    // the Finder's Put Back: the folder goes back where it was
    std::fs::rename(&in_bin, &package).unwrap();
    let r = env.run(BIN, &["--list-agents", "--json"]);
    assert!(r.stdout.contains("<STAMP>"), "listed again: {}", r.stdout);
}

#[test]
fn bad_arguments_are_exit_2_with_the_usage() {
    let env = common::env();
    convo(&env, STAMP_A);
    for args in [&["--delete-agent"][..], &["--delete-agent", "a", "b"], &["--delete-agent", "."], &["--delete-agent", ""],
                 &["--delete-agent", "--json"], &["--delete-agent", "--bogus"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness --delete-agent TARGET [--json]"), "{args:?}: {}", r.stderr);
    }
    assert_eq!(names(&env), [STAMP_A]);
}

#[test]
fn outside_a_microspace_it_refuses() {
    let env = common::env();
    let elsewhere = tempfile::tempdir().unwrap();
    let out = env.command(BIN).args(["--delete-agent", STAMP_A]).current_dir(elsewhere.path()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a microspace"));
}
