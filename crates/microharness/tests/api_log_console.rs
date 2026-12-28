//! The API, session-log and console cases that need the real binary: the
//! --set-title intercept, and one-shot sessions whose session log is checked
//! (the scripted fake model answers and the stderr front end draws). The
//! REPL-over-pty cases live in fx-microscope's terminal.rs.

use std::process::Command;

mod common;

use microprotocol_testkit::Pty;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// the fields of each of the harness's session-log events of this kind, in order
fn of(rows: &[(String, Value)], event: &str) -> Vec<Value> {
    rows.iter().filter(|(kind, _)| kind == event).map(|(_, fields)| fields.clone()).collect()
}

// --- the --set-title intercept, before any config loads ---------------------

#[test]
fn test_main_intercepts_a_leading_set_title() {
    // no microspace, no global config: the fast exit needs neither
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(BIN);
    cmd.args(["--set-title", "deploy", "watch\x07⌚"]).current_dir(dir.path()).env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("nothing"));
    let mut t = Pty::spawn(cmd);
    assert_eq!(t.wait(), 0);
    let seen = t.drain(std::time::Duration::from_millis(200)); // everything the child wrote
    assert!(seen.contains("\x1b]2;deploy watch ⌚\x07"), "{seen:?}"); // the whole argv tail, space-joined, BEL collapsed
}

#[test]
fn test_set_title_is_silent_when_piped() {
    let env = common::env();
    let run = env.run(BIN, &["--set-title", "piped"]);
    assert_eq!((run.code, run.stdout.as_str(), run.stderr.as_str()), (0, "", ""));
}

#[test]
fn test_main_intercept_demands_a_title() {
    let env = common::env();
    let run = env.run(BIN, &["--set-title"]);
    assert_ne!(run.code, 0);
    assert!(run.stderr.contains("usage"), "{run:?}");
}

#[test]
fn test_main_falls_through_to_the_cli() {
    let env = common::env();
    env.model.script(json!([{"text": "hi"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "hello");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("hi"), "{run:?}"); // the client draws the answer
    assert_eq!(env.model.requests().len(), 1); // the CLI ran: a model turn
}

// --- what a session writes to its log ---------------------------------

#[test]
fn test_tool_calls_and_results_are_logged() {
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "version", "args": {}}]},
        {"text": "done"},
    ]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "go");
    assert_eq!(run.code, 0, "{run:?}");
    let rows = common::harness_events(&env);
    let (calls, results) = (of(&rows, "tool-call"), of(&rows, "tool-result"));
    assert_eq!((calls.len(), results.len()), (1, 1), "{rows:?}");
    // sizes, never contents: no arguments, no result text, no typed line (the one-shot client answers the gate EOF)
    assert_eq!((&calls[0]["tool"], &calls[0]["call_id"], &calls[0]["bytes"]), (&json!("version"), &json!("t1"), &json!(2)), "{calls:?}");
    assert!(calls[0].get("arguments").is_none(), "{calls:?}");
    let declined = "user declined to run this command".len() as u64; // the result's text holds at least that
    assert_eq!(results[0]["call_id"], "t1", "{results:?}");
    assert!(results[0]["bytes"].as_u64().is_some_and(|b| b >= declined), "{results:?}");
    assert!(results[0].get("content").is_none(), "{results:?}");
    let input = &of(&rows, "human-input")[0];
    assert_eq!((&input["bytes"], &input["source"]), (&json!(2), &json!("jsonl")), "{input}");
    assert!(input.get("text").is_none(), "{input}");
    let log = common::log_lines(&env, "fx-microharness").join("\n");
    assert!(!log.contains("declined to run") && !log.contains("\"go\""), "no content in the log:\n{log}");
}

#[test]
fn malformed_tool_arguments_never_reach_the_turn() {
    // test_malformed_tool_arguments_are_logged scripted send_to_model to return
    // `{not json`; through the real stream the reply is normalized first: a
    // non-object arguments value goes out (and is logged) as {}
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "t9", "name": "version", "args": "{not json"}]},
        {"text": "ok"},
    ]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "go");
    assert_eq!(run.code, 0, "{run:?}");
    let rows = common::harness_events(&env);
    assert_eq!(of(&rows, "tool-call")[0]["bytes"], json!(2), "{rows:?}"); // `{}`
    assert_eq!(of(&rows, "tool-result").len(), 1);
}
