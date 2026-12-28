use super::*;
use crate::ui::slash_commands::tests::{start_at, Fx, STAMP_A};
use microprotocol::entry::{KIND_NOTICE, KIND_TOOL_RESULT};

fn rec(body: Body) {
    record::record(&body).expect("the entry is written");
}

fn user(text: &str) {
    rec(Body::User { text: text.into() });
}

fn assistant(calls: u64) {
    rec(Body::Assistant { text: String::new(), calls, native: None });
}

fn call(id: &str, tool: &str) {
    rec(Body::ToolCall { call_id: id.into(), tool: tool.into(), arguments: Default::default() });
}

fn result(id: &str, tool: &str, content: &str) {
    rec(Body::ToolResult { call_id: id.into(), tool: tool.into(), ok: true, content: content.into(), attachments: vec![], show: None,
                           direct: false });
}

fn failed(id: &str, tool: &str, content: &str) {
    rec(Body::ToolResult { call_id: id.into(), tool: tool.into(), ok: false, content: content.into(), attachments: vec![], show: None,
                           direct: false });
}

fn notice(text: &str) {
    rec(Body::Notice { text: text.into(), voice: "harness".into(), net: None });
}

/// a fixture with a fresh record open on a conversation
fn fixture() -> Fx {
    let fx = Fx::new();
    reset();
    start_at(&fx.convos().join(STAMP_A));
    fx
}

fn results() -> Vec<(String, String, bool)> {
    record::entries().iter().filter(|e| e.kind() == KIND_TOOL_RESULT).map(|e| match e.body() {
        Body::ToolResult { call_id, content, ok, .. } => (call_id, content, ok),
        other => panic!("not a result: {other:?}"),
    }).collect()
}

fn notices() -> Vec<String> {
    record::entries().iter().filter(|e| e.kind() == KIND_NOTICE).map(|e| e.str_field("text").to_string()).collect()
}

#[test]
fn test_an_answered_turn_is_left_alone() {
    let _fx = fixture();
    user("hi");
    assistant(1);
    call("a", "read-file");
    result("a", "read-file", "text");
    assistant(0);
    let before = record::entries().len();
    repair_at_load();
    assert_eq!(record::entries().len(), before);
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_dangling_call_is_closed_at_load_and_named_in_the_note() {
    let _fx = fixture();
    user("go");
    assistant(2);
    call("a", "read-file");
    call("b", "run-shell");
    result("a", "read-file", "text");
    repair_at_load();
    let all = results();
    assert_eq!(all.last().unwrap(), &("b".to_string(), CUT_RESULT.to_string(), false));
    assert!(notices().last().unwrap().starts_with(CUT_NOTICE));
    let note = take_note().expect("a cut-off turn leaves a note");
    assert!(note.starts_with("[resumed: "), "{note}");
    assert!(note.contains("Calls with unknown effect: run-shell (call b)."), "{note}");
    assert!(!note.contains("read-file"), "{note}");
    assert!(note.ends_with("Read the `after-a-cut-off-turn` skill first: it says how to check a commit, a push or a mail.]"), "{note}");
    assert_eq!(take_note(), None, "the note comes once");
}

#[test]
fn test_closing_twice_changes_nothing_and_the_note_is_the_same() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    repair_at_load();
    let first = take_note().unwrap();
    let written = record::entries().len();
    repair_at_load();
    assert_eq!(record::entries().len(), written);
    assert_eq!(take_note().unwrap(), first);
}

#[test]
fn test_a_call_whose_approval_was_declined_never_ran() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell-unsandboxed");
    rec(Body::Approval { call_id: "a".into(), subject: "rm x".into(), answer: "(eof)".into(), approved: false });
    repair_at_load();
    assert_eq!(results().last().unwrap().1, UNRUN_RESULT);
    let note = take_note().unwrap();
    assert!(note.contains("No call was running.") && !note.contains("run-shell-unsandboxed"), "{note}");
}

#[test]
fn test_a_turn_with_no_reply_is_cut_off_without_any_call_to_close() {
    let _fx = fixture();
    user("hello");
    repair_at_load();
    assert!(results().is_empty());
    assert!(notices().last().unwrap().starts_with(CUT_NOTICE));
    assert!(take_note().unwrap().contains("No call was running."));
}

#[test]
fn test_a_turn_cut_by_a_move_to_another_microspace_says_so() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    note_moved_microspace(&record::conversation().unwrap());
    repair_at_load();
    let note = take_note().expect("a cut-off turn leaves a note");
    assert!(note.starts_with(&format!("{MOVED_NOTE}\n[resumed: ")), "{note}");
    // the flag is used once
    repair_at_load();
    assert!(!take_note().unwrap().contains(MOVED_NOTE));
}

#[test]
fn test_a_move_with_an_answered_turn_adds_no_note() {
    let _fx = fixture();
    user("hi");
    assistant(0);
    note_moved_microspace(&record::conversation().unwrap());
    repair_at_load();
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_result_with_no_reply_is_cut_off() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "read-file");
    result("a", "read-file", "text");
    repair_at_load();
    assert!(take_note().is_some());
}

#[test]
fn test_a_turn_the_human_interrupted_is_not_cut_off() {
    let _fx = fixture();
    user("go");
    notice("[interrupted]");
    repair_at_load();
    assert_eq!(notices(), vec!["[interrupted]".to_string()]);
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_new_user_line_ends_the_cut_off_turn() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    repair_at_load();
    assert!(take_note().is_some());
    user("[the nudge]");
    assistant(0);
    repair_at_load();
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_shutdown_closes_a_call_it_finds_open() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    repair_at_shutdown();
    assert_eq!(results().last().unwrap().1, CUT_RESULT);
    assert!(notices().last().unwrap().starts_with(CUT_NOTICE));
}

#[test]
fn test_only_a_hang_up_marks_a_turn_cut_before_any_call() {
    let _fx = fixture();
    user("go");
    notice("[interrupted]");
    repair_at_shutdown();
    assert_eq!(notices(), vec!["[interrupted]".to_string()], "a ^C is not a cut-off");
    note_hung_mid_turn();
    repair_at_shutdown();
    assert!(notices().last().unwrap().starts_with(CUT_NOTICE));
}

#[test]
fn test_the_note_waits_for_its_own_conversation() {
    let fx = fixture();
    user("go");
    repair_at_load();
    crate::conversation::set_current_path(fx.convos().join("2026-01-01-000000"));
    assert_eq!(take_note(), None);
    crate::conversation::set_current_path(fx.convos().join(STAMP_A));
    assert!(take_note().is_some());
}

#[test]
fn test_an_interrupted_call_says_who_interrupted_it() {
    reset();
    assert_eq!(interrupted_text(false), "aborted by user (CTRL-C)");
    assert_eq!(interrupted_text(true), CUT_RESULT);
    mark_unrun();
    assert_eq!(interrupted_text(true), UNRUN_RESULT);
    assert_eq!(interrupted_text(true), CUT_RESULT, "the mark is spent");
}

#[test]
fn test_the_turn_context_carries_the_note_once() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    repair_at_load();
    let context = crate::cores::link::turn_context();
    assert!(context.starts_with("[resumed: "), "{context}");
    assert!(!crate::cores::link::turn_context().contains("[resumed:"));
}

fn retract() {
    rec(Body::Retract { of: 1, reason: "withdrawn".into() });
}

fn session_entry() {
    rec(Body::Session { mica: "x".into(), core: "micro".into(), provider: "p/m".into() });
}

#[test]
fn test_a_turn_that_ended_on_purpose_is_not_cut_off() {
    for text in ["[claude: You've hit your session limit]", "[rate limit: rejected (five_hour)]", "[api error: 500]", "[claude exited mid-turn]", "[interrupted]",
                 "[core: the core failed]", "[claude: log in again with `claude auth login` in a terminal]",
                 "[claude ended the turn: max_turns]", "[the model's reply was cut off: length]", "[the model produced no content]"] {
        let _fx = fixture();
        user("go");
        assistant(1);
        call("a", "read-file");
        result("a", "read-file", "text");
        notice(text);
        session_entry();
        let before = record::entries().len();
        repair_at_load();
        assert_eq!(record::entries().len(), before, "{text}");
        assert_eq!(take_note(), None, "{text}");
    }
}

#[test]
fn test_an_informational_notice_after_an_open_call_is_still_a_cut_off() {
    for text in ["[rate limit: allowed_warning (five_hour)]", "[claude: the login is about to expire --- refreshing it outside the sandbox]",
                 "[no response from the model (m) --- retrying]", "[compacted: 1 → 2 tokens]", "Compacting...",
                 "[claude: the refresh failed: no network]",
                 "[claude: the mica tools are not connected --- this turn has no tools; restart the session if it writes tool calls as text]",
                 "[claude: the mica tools connected but listed none --- this turn has no tools; restart the session if it writes tool calls as text]"] {
        let _fx = fixture();
        user("go");
        assistant(1);
        call("a", "run-shell");
        notice(text);
        repair_at_load();
        assert_eq!(results().last().unwrap().1, CUT_RESULT, "{text}");
        assert!(take_note().is_some(), "{text}");
    }
}

#[test]
fn test_a_result_that_quotes_a_closing_text_is_not_one() {
    let _fx = fixture();
    user("go");
    assistant(2);
    call("a", "read-file");
    call("b", "read-file");
    result("a", "read-file", &format!("the file says {CUT_RESULT}"));
    failed("b", "read-file", &format!("the file says {UNRUN_RESULT}"));
    let tail = analyze(&record::entries());
    assert!(tail.unknown.is_empty() && tail.unrun.is_empty(), "{tail:?}");
    repair_at_load(); // the turn has no reply, so it is cut off: but nothing is claimed of the two results
    assert_eq!(results().len(), 2);
    let note = take_note().unwrap();
    assert!(note.contains("No call was running.") && !note.contains("read-file"), "{note}");
}

#[test]
fn test_an_ending_notice_counts_whatever_informational_notice_comes_after_it() {
    for ended in ["[interrupted]", "[api error: 500]"] {
        let _fx = fixture();
        user("go");
        assistant(1);
        call("a", "read-file");
        result("a", "read-file", "text");
        notice(ended);
        notice("[rate limit: allowed_warning (five_hour)]");
        notice("[claude: the login is about to expire --- refreshing it outside the sandbox]");
        let before = record::entries().len();
        repair_at_load();
        assert_eq!(record::entries().len(), before, "{ended}");
        assert_eq!(take_note(), None, "{ended}");
    }
    // the other way round, the ending one is the later: still ended; informational alone: still cut
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "read-file");
    notice("[rate limit: allowed_warning (five_hour)]");
    repair_at_load();
    assert!(take_note().is_some());
}

#[test]
fn test_a_result_a_core_recorded_with_trailing_whitespace_counts_as_closing() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    failed("a", "run-shell", &format!("{CUT_RESULT}\n"));
    let tail = analyze(&record::entries());
    assert_eq!(tail.unknown, vec![Call { call_id: "a".into(), tool: "run-shell".into() }]);
}

#[test]
fn test_a_result_the_repair_wrote_counts_as_closing() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-shell");
    failed("a", "run-shell", CUT_RESULT);
    let tail = analyze(&record::entries());
    assert_eq!(tail.unknown, vec![Call { call_id: "a".into(), tool: "run-shell".into() }]);
}

#[test]
fn test_a_second_relaunch_after_a_ctrl_c_is_not_cut_off() {
    let _fx = fixture();
    user("go");
    notice("[interrupted]");
    session_entry();
    repair_at_load();
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_withdrawn_message_is_not_cut_off() {
    let _fx = fixture();
    user("go");
    retract();
    repair_at_load();
    assert_eq!(take_note(), None);
    assert!(notices().is_empty());
}

#[test]
fn test_a_session_entry_alone_after_a_result_is_still_a_cut() {
    let _fx = fixture();
    user("go");
    assistant(1);
    call("a", "read-file");
    result("a", "read-file", "text");
    session_entry();
    repair_at_load();
    assert!(take_note().is_some());
}

#[test]
fn test_a_segment_with_no_user_line_still_closes_its_calls() {
    let _fx = fixture();
    assistant(1);
    call("a", "run-shell");
    repair_at_load();
    assert_eq!(results().last().unwrap().1, CUT_RESULT);
    assert!(take_note().unwrap().contains("run-shell (call a)"));
}

#[test]
fn test_an_empty_segment_is_left_alone() {
    let _fx = fixture();
    session_entry();
    let before = record::entries().len();
    repair_at_load();
    assert_eq!(record::entries().len(), before);
    assert_eq!(take_note(), None);
}

#[test]
fn test_a_restart_leaves_its_own_note_to_speak() {
    let fx = fixture();
    user("go");
    assistant(1);
    call("a", "run-slash-command");
    result("a", "run-slash-command", "restarting");
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let marker = format!("{{\"at\": {at}, \"announced\": false, \"noted\": false}}");
    std::fs::write(fx.convos().join(STAMP_A).join(crate::restart::MARKER), marker).unwrap();
    let before = record::entries().len();
    repair_at_load();
    assert_eq!(record::entries().len(), before, "no [cut off] beside the restart note");
    assert_eq!(take_note(), None);
}

#[test]
fn test_the_note_survives_a_rename_of_its_conversation() {
    let fx = fixture();
    user("go");
    repair_at_load();
    crate::conversation::set_current_path(fx.convos().join(format!("{STAMP_A}-renamed")));
    assert!(take_note().is_some());
}
