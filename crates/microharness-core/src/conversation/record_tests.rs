//! The conversation record: open and create, appends and their `seq`, the
//! notice gate and the held compaction notice, retracts, the segment a
//! compaction opens, approvals, a rename under the record, and freshness.

use std::path::{Path, PathBuf};

use serde_json::Value;

use microharness_events::record::*;
use microprotocol::entry::{Body, Entry};
use microprotocol::segment;
use crate::ui::slash_commands::tests::{Fx, STAMP_A, STAMP_B};

fn user(text: &str) -> Body {
    Body::User { text: text.into() }
}

fn assistant(text: &str) -> Body {
    Body::Assistant { text: text.into(), calls: 0, native: None }
}

/// (kind, text) of each entry, for compact assertions
fn kinds_and_texts(entries: &[Entry]) -> Vec<(String, String)> {
    entries.iter().map(|e| (e.kind().to_string(), e.str_field("text").to_string())).collect()
}

fn pair(kind: &str, text: &str) -> (String, String) {
    (kind.to_string(), text.to_string())
}

/// a conversation with a new record open on it
fn created(fx: &Fx, name: &str) -> PathBuf {
    let conversation = fx.convos().join(name);
    create(&conversation).unwrap();
    conversation
}

fn on_disk(conversation: &Path) -> Vec<Entry> {
    segment::load(conversation).unwrap().entries
}

// --- open and create ------------------------------------------------------------------------

#[test]
fn create_makes_an_empty_first_segment_and_opens_it() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    assert_eq!(conversation(), Some(a.clone()));
    assert!(entries().is_empty());
    assert_eq!(segment::names(&a).unwrap().len(), 1);
    assert_eq!(segment_path().unwrap().parent(), Some(segment::segments_dir(&a).as_path()));
    assert!(is_fresh(&a));
}

#[test]
fn open_resumes_the_current_segment_where_it_left_off() {
    let fx = Fx::new();
    let a = fx.convo(STAMP_A, &["one", "two"]);
    assert_eq!(open(&a), Ok(None));
    assert_eq!(kinds_and_texts(&entries()), [pair("user", "one"), pair("user", "two")]);
    let written = record(&user("three")).unwrap();
    assert_eq!(written.seq(), Some(3)); // numbering carries on
    assert!(!is_fresh(&a));
}

#[test]
fn open_cuts_off_a_torn_last_line_and_returns_the_notice() {
    let fx = Fx::new();
    let a = fx.convo(STAMP_A, &["kept"]);
    let file = segment::segments_dir(&a).join(segment::names(&a).unwrap().pop().unwrap());
    let whole = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{whole}{{\"kind\": \"user\", \"te")).unwrap();
    let torn = open(&a).unwrap().expect("a torn notice");
    assert!(torn.starts_with("[dropped an incomplete last entry from"), "{torn}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), whole); // repaired
    record(&user("after"));
    assert_eq!(kinds_and_texts(&on_disk(&a)), [pair("user", "kept"), pair("user", "after")]);
}

#[test]
fn open_refuses_a_conversation_without_segments_and_leaves_it_alone() {
    let fx = Fx::new();
    let old = fx.convos().join(STAMP_A);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("conversation.json"), "[]").unwrap();
    let refusal = open(&old).unwrap_err();
    assert!(matches!(refusal, segment::Refusal::Unreadable { .. }), "{refusal}");
    assert_eq!(check(&old), Some(refusal));
    assert_eq!(conversation(), None);
    assert!(!segment::segments_dir(&old).exists());
    assert!(is_fresh(&old)); // unreadable reads as having nothing in it
}

#[test]
fn check_passes_a_readable_conversation() {
    let fx = Fx::new();
    let a = fx.sys_only(STAMP_A);
    assert_eq!(check(&a), None);
}

#[test]
fn opening_another_closes_the_first() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    record(&user("in a"));
    let b = created(&fx, STAMP_B);
    record(&user("in b"));
    assert_eq!(conversation(), Some(b.clone()));
    assert_eq!(kinds_and_texts(&on_disk(&a)), [pair("user", "in a")]);
    assert_eq!(kinds_and_texts(&on_disk(&b)), [pair("user", "in b")]);
}

#[test]
fn nothing_is_written_without_an_open_record() {
    let _fx = Fx::new();
    assert_eq!(record(&user("lost")), None);
    start_recording();
    notice("[a notice]", "harness");
    retract("user", "nothing to retract");
    compacted("summary", "micro", 2, None, None);
    approval("run it?", "y", true);
    sync();
    close();
    assert_eq!(conversation(), None);
    assert!(entries().is_empty() && segment_path().is_none());
}

// --- appends --------------------------------------------------------------------------------

#[test]
fn appends_number_entries_and_stamp_their_time() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    let first = record(&user("hi")).unwrap();
    let second = record(&assistant("hello")).unwrap();
    assert_eq!((first.seq(), second.seq()), (Some(1), Some(2)));
    assert!(!first.at().is_empty());
    sync();
    assert_eq!(on_disk(&a), [first, second]);
    assert_eq!(entries().len(), 2);
}

#[test]
fn close_syncs_and_lets_go() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    record(&user("hi"));
    close();
    assert_eq!(conversation(), None);
    assert_eq!(kinds_and_texts(&on_disk(&a)), [pair("user", "hi")]);
    assert!(is_fresh(&fx.convos().join(STAMP_B))); // not there at all
    assert!(!is_fresh(&a)); // closed: read from disk
}

// --- notices --------------------------------------------------------------------------------

#[test]
fn notices_are_recorded_only_once_recording_starts() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    notice("[during the replay]", "harness");
    assert!(entries().is_empty());
    start_recording();
    notice("[after it]", "plain");
    let recorded = entries();
    assert_eq!(kinds_and_texts(&recorded), [pair("notice", "[after it]")]);
    assert_eq!(recorded[0].str_field("voice"), "plain");
    stop_recording();
    notice("[stopped]", "harness");
    assert_eq!(entries().len(), 1);
}

#[test]
fn notices_reach_the_record_through_the_event_layer() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    start_recording();
    microharness_events::events::emit(microharness_events::events::Event::Notice {
        text: "[WARNING: careful]".into(), voice: microharness_events::events::Voice::Harness, blank_after: false, separate: false, severity: microharness_events::events::Severity::Warning, });
    let recorded = entries();
    assert_eq!(kinds_and_texts(&recorded), [pair("notice", "[WARNING: careful]")]);
    assert_eq!(recorded[0].str_field("voice"), "harness");
}

#[test]
fn a_network_report_s_notice_is_recorded_with_its_report_and_its_activity_line_is_not() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    start_recording();
    let args = serde_json::Map::new();
    microharness_events::events::with_call("toolu_7", "fetch-url", &args, true, || {
        crate::tools::netproxy::relay(&serde_json::json!({"event": "allowed", "host": "example.com", "port": 443}));
    });
    microharness_events::events::flush_repeats();
    let recorded = on_disk(&a);
    assert_eq!(kinds_and_texts(&recorded), [pair("notice", "[net: allowed example.com:443]")]);
    assert_eq!(recorded[0].get("net"),
               Some(&serde_json::json!({"call": "toolu_7", "verdict": "allowed", "host": "example.com", "port": 443})));
    microharness_events::events::forget_ended_call();
}

#[test]
fn an_intercepted_notice_is_not_recorded() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    start_recording();
    let (_, out) = microharness_events::events::intercept(|| microharness_events::outline!("[captured for a tool result]"));
    assert!(out.contains("captured"), "{out}");
    assert!(entries().is_empty()); // the tool_result carries it
}

#[test]
fn a_compacted_notice_waits_for_a_sync_when_no_compaction_comes() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    start_recording();
    notice("[compacted: 10 messages]", "harness");
    assert!(entries().is_empty()); // held
    sync();
    assert_eq!(kinds_and_texts(&entries()), [pair("notice", "[compacted: 10 messages]")]);
}

#[test]
fn a_held_notice_goes_in_on_close() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    start_recording();
    notice("[compacted: held]", "harness");
    close();
    assert_eq!(kinds_and_texts(&on_disk(&a)), [pair("notice", "[compacted: held]")]);
}

// --- retract --------------------------------------------------------------------------------

#[test]
fn retract_withdraws_the_latest_entry_of_a_kind_not_yet_withdrawn() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    record(&user("one"));
    record(&assistant("reply"));
    record(&user("two"));
    retract("user", "interrupted");
    retract("user", "interrupted again");
    retract("user", "none left"); // logged, not written
    let retracts: Vec<(u64, String)> = entries().iter().filter(|e| e.kind() == "retract")
        .map(|e| (e.get("of").and_then(Value::as_u64).unwrap(), e.str_field("reason").to_string())).collect();
    assert_eq!(retracts, [(3, "interrupted".to_string()), (1, "interrupted again".to_string())]);
}

#[test]
fn a_shell_retract_skips_the_unshared_runs() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    record(&Body::Shell { command: "echo shared".into(), output: "shared\n".into(), code: 0, shared: true });
    record(&Body::Shell { command: "echo local".into(), output: "local\n".into(), code: 0, shared: false });
    retract("shell", "the model produced no content");
    let retracts: Vec<u64> = entries().iter().filter(|e| e.kind() == "retract")
        .map(|e| e.get("of").and_then(Value::as_u64).unwrap()).collect();
    assert_eq!(retracts, [1]);
}

// --- compaction -----------------------------------------------------------------------------

#[test]
fn compacted_opens_the_next_segment_with_the_summary_and_the_kept_copies() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    let first_segment = segment::names(&a).unwrap().pop().unwrap();
    record(&user("one"));
    record(&assistant("a1"));
    record(&user("two"));
    record(&assistant("a2"));
    start_recording();
    notice("[compacted: 4 messages, 2 kept]", "harness");
    compacted("the summary", "micro", 2, Some(1000), Some(200));

    assert_eq!(segment::names(&a).unwrap().len(), 2);
    let loaded = segment::load(&a).unwrap();
    assert_eq!(loaded.header.previous.as_deref(), Some(first_segment.as_str()));
    assert_eq!(loaded.entries, entries()); // the record follows the new segment
    let compaction = &loaded.entries[0];
    assert_eq!((compaction.kind(), compaction.seq()), ("compaction", Some(1)));
    assert_eq!(compaction.str_field("summary"), "the summary");
    assert_eq!(compaction.str_field("core"), "micro");
    assert_eq!(compaction.get("kept").and_then(Value::as_u64), Some(2));
    assert_eq!(compaction.get("pre_tokens").and_then(Value::as_i64), Some(1000));
    assert_eq!(kinds_and_texts(&loaded.entries[1..]),
               [pair("user", "two"), pair("assistant", "a2"), pair("notice", "[compacted: 4 messages, 2 kept]")]);
    assert!(loaded.entries[1].kept() && loaded.entries[2].kept() && !loaded.entries[3].kept());
    assert_eq!(record(&user("three")).unwrap().seq(), Some(5));
    assert!(segment::segments_dir(&a).join(&first_segment).is_file()); // the closed segment stays
}

#[test]
fn compacted_records_the_summary_without_its_reminders_and_lead_in() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    record(&user("one"));
    let wrapped = "This session is being continued from a previous conversation that ran out of context. \
                   The summary below covers the earlier portion of the conversation.\n\n\
                   <system-reminder>\nthe tools used\n</system-reminder>\nSummary:\n1. **Intent:** ship it";
    compacted(wrapped, "claude", 0, None, None);
    let loaded = segment::load(&a).unwrap();
    assert_eq!(loaded.entries[0].str_field("summary"), "Summary:\n1. **Intent:** ship it");
}

#[test]
fn summary_text_strips_leading_reminders_and_the_lead_in_in_either_order() {
    let lead_in = "This session is being continued from a previous conversation that ran out of context.";
    let reminder = "<system-reminder>\nx\n</system-reminder>";
    assert_eq!(summary_text(&format!("{reminder}\n{lead_in}\n\n{reminder}\n\n## Summary\n- a")), "## Summary\n- a");
    assert_eq!(summary_text(&format!("{lead_in}\n\n## Summary")), "## Summary");
}

#[test]
fn summary_text_leaves_a_plain_summary_as_it_is() {
    let plain = "## Summary\n\n- a\n- b\n";
    assert_eq!(summary_text(plain), plain);
}

#[test]
fn summary_text_keeps_a_reminder_inside_the_summary() {
    let inner = "## Summary\n<system-reminder>\nkept\n</system-reminder>\n- a";
    assert_eq!(summary_text(&format!("<system-reminder>\nx\n</system-reminder>\n{inner}")), inner);
    assert_eq!(summary_text(inner), inner);
}

#[test]
fn summary_text_keeps_an_unclosed_reminder() {
    assert_eq!(summary_text("<system-reminder>\nno end\n- a"), "<system-reminder>\nno end\n- a");
}

#[test]
fn compacted_keeping_nothing_carries_only_the_summary() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    record(&user("one"));
    compacted("all of it", "claude", 0, None, None);
    let loaded = segment::load(&a).unwrap();
    assert_eq!(kinds_and_texts(&loaded.entries), [pair("compaction", "")]);
    assert_eq!(loaded.entries[0].get("kept").and_then(Value::as_u64), Some(0));
    assert_eq!(loaded.entries[0].get("pre_tokens"), None);
}

// --- approvals ------------------------------------------------------------------------------

#[test]
fn an_approval_names_the_toolbox_call_being_served() {
    let fx = Fx::new();
    created(&fx, STAMP_A);
    set_call_id("toolu_1");
    approval("RUN SHELL: rm -rf target", "y", true);
    set_call_id("");
    approval("a gate outside any call", "n", false);
    let recorded = entries();
    assert_eq!(recorded[0].str_field("call_id"), "toolu_1");
    assert_eq!(recorded[0].str_field("subject"), "RUN SHELL: rm -rf target");
    assert_eq!(recorded[0].str_field("answer"), "y");
    assert_eq!(recorded[0].get("approved"), Some(&Value::Bool(true)));
    assert_eq!(recorded[1].str_field("call_id"), "");
    assert_eq!(recorded[1].get("approved"), Some(&Value::Bool(false)));
}

// --- rename and reset -----------------------------------------------------------------------

#[test]
fn the_record_follows_its_conversation_through_a_rename() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    record(&user("before"));
    let moved = fx.convos().join(format!("{STAMP_A}-named"));
    std::fs::rename(&a, &moved).unwrap();
    renamed(&a, &moved);
    assert_eq!(conversation(), Some(moved.clone()));
    record(&user("after"));
    sync();
    assert_eq!(kinds_and_texts(&on_disk(&moved)), [pair("user", "before"), pair("user", "after")]);
}

#[test]
fn a_rename_of_another_conversation_leaves_the_record_alone() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    renamed(&fx.convos().join(STAMP_B), &fx.convos().join(format!("{STAMP_B}-x")));
    assert_eq!(conversation(), Some(a));
}

#[test]
fn a_rename_that_cannot_be_followed_keeps_the_old_writer() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    renamed(&a, &fx.convos().join("nowhere")); // nothing there: logged
    assert_eq!(conversation(), Some(a));
}

#[test]
fn reset_forgets_everything_without_writing() {
    let fx = Fx::new();
    let a = created(&fx, STAMP_A);
    start_recording();
    notice("[compacted: held]", "harness");
    set_call_id("toolu_9");
    reset();
    assert_eq!(conversation(), None);
    assert!(on_disk(&a).is_empty()); // the held notice was dropped, not written
    created(&fx, STAMP_B);
    notice("[not recording any more]", "harness");
    approval("gate", "y", true);
    let recorded = entries();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].str_field("call_id"), "");
}
