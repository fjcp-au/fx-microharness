//! The replay wire's sending side: every replay bracketed and named, a
//! stale `replay-more` skipped, and a live entry capped (tests/jsonl_mode.rs
//! drives the same through the real binary).

use microprotocol::entry::Body;
use serde_json::{json, Value};

use super::*;
use crate::ui::slash_commands::tests::{Fx, STAMP_A};

/// what reached the front end since recording started, as wire JSON
fn sent() -> Vec<Value> {
    events::test_recorded().iter().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn opened(fx: &Fx, texts: &[&str]) {
    let conversation = fx.convo(STAMP_A, texts);
    record::open(&conversation).unwrap();
}

#[test]
fn a_request_is_one_bracket_naming_its_conversation_and_tag() {
    let fx = Fx::new();
    opened(&fx, &["one", "two"]);
    events::test_record_on();
    answer(Request::Replay { tag: "w".into() });
    let lines = sent();
    events::test_record_off();
    assert_eq!(lines.first(), Some(&json!({"type": "history-begin", "conversation": STAMP_A, "reason": "request", "tag": "w"})));
    assert_eq!(lines[1..3].iter().map(|v| v["entry"]["text"].clone()).collect::<Vec<_>>(), [json!("one"), json!("two")]);
    assert_eq!(lines.last(), Some(&json!({"type": "history-done", "omitted": 0})));
    assert_eq!(lines.len(), 4);
}

#[test]
fn more_takes_the_entries_before_a_seq_and_a_stale_conversation_is_skipped() {
    let fx = Fx::new();
    opened(&fx, &["one", "two", "three"]);
    events::test_record_on();
    answer(Request::ReplayMore { before: 3, count: 1, conversation: "2001-01-01-000000+0000".into(), tag: String::new() });
    assert!(sent().is_empty(), "skipped: the conversation is no longer current");
    answer(Request::ReplayMore { before: 3, count: 1, conversation: String::new(), tag: String::new() });
    let lines = sent();
    events::test_record_off();
    assert_eq!(lines[0], json!({"type": "history-begin", "conversation": STAMP_A, "reason": "more"}));
    assert_eq!(lines[1]["entry"]["text"], json!("two"));
    assert_eq!(lines[2], json!({"type": "history-done", "omitted": 1}));
}

#[test]
fn a_live_entry_is_capped_and_none_is_nothing() {
    let fx = Fx::new();
    opened(&fx, &[]);
    events::test_record_on();
    live(None);
    let long = "x".repeat(config::cfg().conversation.replay_field_bytes + 10);
    live(record::record(&Body::Shell { command: "c".into(), output: long, code: 0, shared: true }));
    let lines = sent();
    events::test_record_off();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!((&lines[0]["type"], &lines[0]["entry"]["kind"], &lines[0]["entry"]["truncated"]),
               (&json!("entry"), &json!("shell"), &json!(true)));
    assert_eq!(lines[0]["entry"]["seq"], json!(1));
}

#[test]
fn a_retract_is_sent_live() {
    let fx = Fx::new();
    opened(&fx, &["one"]);
    events::test_record_on();
    super::retract("user", "interrupted");
    let lines = sent();
    events::test_record_off();
    assert_eq!((&lines[0]["entry"]["kind"], &lines[0]["entry"]["of"]), (&json!("retract"), &json!(1)), "{lines:?}");
}
