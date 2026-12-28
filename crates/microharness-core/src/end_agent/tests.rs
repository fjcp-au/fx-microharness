//! `end-agent`: offered to an agent another started, refused for the four reasons, and a
//! plain exit at the prompt loop's check.

use serde_json::{json, Value};

use super::*;
use crate::conversation::meta::{Meta, STARTER_KEY};
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::tests::{ctx, Ctx};

/// a test with a current conversation, started by `starter` (a human's own, if None), and
/// everything back to rest on drop
struct Fx {
    _ctx: Ctx,
}

impl Drop for Fx {
    fn drop(&mut self) {
        crate::ui::slash_commands::reset();
        crate::file_mode::reset_for_tests();
    }
}

fn fx(starter: Option<&str>) -> Fx {
    let ctx = ctx();
    reset();
    crate::restart::reset();
    let conversation = conversation::agents_dir().join("2026-11-20-090000+1100");
    std::fs::create_dir_all(&conversation).unwrap();
    if let Some(starter) = starter {
        let mut meta = Meta::default();
        meta.set_extra(STARTER_KEY, starter);
        meta.write(&conversation).unwrap();
    }
    conversation::set_current_path(conversation);
    Fx { _ctx: ctx }
}

fn none() -> Vec<String> {
    Vec::new()
}

fn names(tools: &[Value]) -> Vec<String> {
    tools.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect()
}

fn base() -> Vec<Value> {
    ["run-shell", "shell-interrupt", "list-agents", "fetch-url"]
        .iter().map(|n| json!({"type": "function", "function": {"name": n}})).collect()
}

#[test]
fn it_is_offered_to_an_agent_another_started_after_list_agents() {
    let _fx = fx(Some("arch/comms"));
    assert!(offered());
    assert_eq!(names(&tools(base())), ["run-shell", "shell-interrupt", "list-agents", "end-agent", "fetch-url"]);
}

#[test]
fn it_follows_the_shells_tools_when_there_is_no_list_agents() {
    let _fx = fx(Some("arch/comms"));
    let only = base().into_iter().filter(|t| t["function"]["name"] != "list-agents").collect();
    assert_eq!(names(&tools(only)), ["run-shell", "shell-interrupt", "end-agent", "fetch-url"]);
}

#[test]
fn it_is_not_offered_to_an_agent_nobody_started() {
    let _fx = fx(None);
    assert!(!offered());
    assert_eq!(names(&tools(base())), ["run-shell", "shell-interrupt", "list-agents", "fetch-url"]);
    assert!(call_with(None, none, none).starts_with("error: end-agent is for an agent another agent started"));
    assert!(!pending());
}

#[test]
fn it_is_offered_to_an_agent_with_a_file_attached_and_a_starter() {
    let _fx = fx(Some("arch/comms"));
    crate::file_mode::start("docs/notes.md".into(), microprotocol::file_session::View::Editor);
    let (offered_then, listed) = (offered(), names(&tools(base())).contains(&"end-agent".to_string()));
    crate::file_mode::reset_for_tests();
    assert!(offered_then && listed);
}

#[test]
fn a_call_sets_the_end_and_the_prompt_loop_exits_zero_once() {
    let _fx = fx(Some("arch/comms"));
    assert_eq!(ending(), None);
    let said = call_with(Some("  reviewed, nothing left ".into()), none, none);
    assert!(said.starts_with("this agent closes when the turn ends"), "{said}");
    assert!(pending());
    assert_eq!(ending(), Some(0));
    assert!(!pending());
    assert_eq!(ending(), None);
}

#[test]
fn the_end_writes_the_ended_mark_now_with_the_local_offset_and_keeps_the_other_keys() {
    let _fx = fx(Some("arch/comms"));
    let path = conversation::current_path();
    assert_eq!(Meta::read(&path).ended(), None);
    call_with(Some("done".into()), none, none);
    assert_eq!(Meta::read(&path).ended(), None, "nothing is marked until the turn ends");
    assert_eq!(ending(), Some(0));
    let meta = Meta::read(&path);
    let ended = meta.ended().expect("the ended mark");
    assert_eq!(ended.reason.as_deref(), Some("end-agent"), "the reason is the tool, not the model's words");
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d$").unwrap().is_match(&ended.at), "{}", ended.at);
    assert_eq!(meta.extra(STARTER_KEY), Some("arch/comms"));
}

#[test]
fn a_touch_clears_the_ended_and_archived_marks() {
    let _fx = fx(Some("arch/comms"));
    let path = conversation::current_path();
    call_with(None, none, none);
    ending();
    Meta::update(&path, |m| m.set_archived(Some(&microprotocol::packages::Archived {
        at: "2026-12-02T01:00:00+11:00".into(), by: Some("auto".into()), ..Default::default() }))).unwrap();
    assert!(Meta::read(&path).ended().is_some() && Meta::read(&path).archived().is_some());
    conversation::touch(&path); // a start, a resume or a turn
    let meta = Meta::read(&path);
    assert_eq!((meta.ended(), meta.archived()), (None, None));
    assert_eq!(meta.extra(STARTER_KEY), Some("arch/comms"));
}

#[test]
fn a_second_call_in_the_turn_answers_the_same_and_does_nothing_more() {
    let _fx = fx(Some("arch/comms"));
    call_with(Some("one".into()), none, none);
    let said = call_with(Some("two".into()), || vec!["1".into()], || vec!["mail".into()]);
    assert!(said.starts_with("this agent is already closing"), "{said}");
    assert_eq!(PENDING.lock().unwrap().clone(), Some(Some("one".to_string())));
}

#[test]
fn unread_mail_refuses_and_names_the_ids() {
    let _fx = fx(Some("arch/comms"));
    let said = call_with(None, none, || vec!["20261120-a-b".into(), "20261120-c-d".into()]);
    assert!(said.starts_with("error: unread mail for this agent: 20261120-a-b, 20261120-c-d"), "{said}");
    assert!(said.contains("`mail-read` (`new` true)"), "{said}");
    assert!(said.ends_with("nothing closes"));
    assert!(!pending());
}

#[test]
fn a_running_shell_command_refuses_and_names_the_shells() {
    let _fx = fx(Some("arch/comms"));
    let said = call_with(None, || vec!["1".into(), "!".into()], none);
    assert!(said.starts_with("error: a shell command is still running in `1`, `!`"), "{said}");
    assert!(!pending());
}

#[test]
fn a_pending_restart_refuses() {
    let _fx = fx(Some("arch/comms"));
    crate::restart::request("new release");
    assert!(crate::restart::pending());
    let said = call_with(None, none, none);
    assert!(said.starts_with("error: a restart, a switch or a deletion"), "{said}");
    assert!(!pending());
}

#[test]
fn a_pending_deletion_refuses() {
    let _fx = fx(Some("arch/comms"));
    crate::ui::slash_commands::set_deleting_for_tests("2026-11-20-090000+1100");
    assert!(crate::ui::slash_commands::deleting());
    let said = call_with(None, none, none);
    assert!(said.starts_with("error: a restart, a switch or a deletion"), "{said}");
    assert!(!pending());
}

#[test]
fn a_pending_switch_refuses() {
    let _fx = fx(Some("arch/comms"));
    crate::switch::request("2026-11-20-090000+1100".into());
    let said = call_with(None, none, none);
    crate::switch::reset();
    assert!(said.starts_with("error: a restart, a switch or a deletion"), "{said}");
    assert!(!pending());
}

#[test]
fn mail_that_arrives_after_the_call_cancels_the_end_and_starts_the_next_turn() {
    let _fx = fx(Some("arch/comms"));
    call_with(None, none, none);
    assert!(pending());
    let mut line = None;
    let mut notified = crate::mail_check::Notified::default();
    crate::mail_prompt::take();
    let code = at_prompt(&mut line, &mut notified, || vec!["20261120-a-b".into()]);
    assert_eq!(code, None);
    assert!(!pending());
    let line = line.expect("a mail line for the next turn");
    assert!(line.contains("20261120-a-b"), "{line}");
    assert_eq!(crate::mail_prompt::take(), vec!["20261120-a-b.md"], "its mail rides with that turn");
    // and the end can be asked for again once the mail is dealt with
    assert!(call_with(None, none, none).starts_with("this agent closes"));
}

#[test]
fn a_mail_line_the_turn_already_made_is_kept_when_the_end_is_cancelled() {
    let _fx = fx(Some("arch/comms"));
    call_with(None, none, none);
    let mut line = Some("Mail for you: earlier".to_string());
    let mut notified = crate::mail_check::Notified::default();
    assert_eq!(at_prompt(&mut line, &mut notified, || vec!["20261120-a-b".into()]), None);
    assert_eq!(line.as_deref(), Some("Mail for you: earlier"));
    assert!(!pending());
    // the kept line does not name that id, so it is not counted as told: the next follow-up names it
    assert_eq!(notified.fresh(vec!["20261120-a-b".into()]), ["20261120-a-b"]);
}

#[test]
fn with_no_mail_the_prompt_check_ends_the_agent_and_without_an_end_it_asks_nothing() {
    let _fx = fx(Some("arch/comms"));
    let mut line = None;
    let mut notified = crate::mail_check::Notified::default();
    assert_eq!(at_prompt(&mut line, &mut notified, || panic!("no end waits: the mail is not looked at")), None);
    call_with(None, none, none);
    assert_eq!(at_prompt(&mut line, &mut notified, none), Some(0));
    assert_eq!(line, None);
    assert!(!pending());
}

#[test]
fn a_blank_reason_is_no_reason() {
    let _fx = fx(Some("arch/comms"));
    call_with(Some("   ".into()), none, none);
    assert_eq!(PENDING.lock().unwrap().clone(), Some(None));
}

#[test]
fn the_tool_through_dispatch_sets_the_end() {
    let _fx = fx(Some("arch/comms"));
    let Value::Object(args) = json!({"reason": "done"}) else { panic!("args") };
    let said = microharness_events::events::with_call("toolu_1", TOOL, &args, true, || dispatch::run_tool(&mut Session::default(), TOOL, &args))
        .map(|o| o.text()).unwrap_or_else(|_| "failed".into());
    // no mailbox in the test microspace, and no shell running
    assert!(said.starts_with("this agent closes when the turn ends"), "{said}");
    assert!(pending());
}

#[test]
fn a_kept_end_exits_zero_with_no_ended_mark_and_says_it_is_kept() {
    let _fx = fx(Some("arch/comms"));
    let path = conversation::current_path();
    let said = call(Some("fix round next".into()), true);
    assert!(said.contains("kept for its item"), "{said}");
    assert!(pending());
    assert_eq!(ending(), Some(0));
    assert_eq!(Meta::read(&path).ended(), None, "a kept agent is never marked, so the archive timer leaves it alone");
    assert_eq!(Meta::read(&path).extra(STARTER_KEY), Some("arch/comms"));
    assert!(!KEEP.load(Ordering::SeqCst), "the keep is spent with the end");
}

#[test]
fn a_plain_end_after_a_kept_one_is_marked_again() {
    let _fx = fx(Some("arch/comms"));
    let path = conversation::current_path();
    call(None, true);
    assert_eq!(ending(), Some(0));
    call(None, false);
    assert_eq!(ending(), Some(0));
    assert!(Meta::read(&path).ended().is_some());
}

#[test]
fn a_second_call_with_keep_does_not_turn_a_plain_end_into_a_kept_one() {
    let _fx = fx(Some("arch/comms"));
    call(None, false);
    let said = call(None, true);
    assert!(said.starts_with("this agent is already closing"), "{said}");
    assert!(!KEEP.load(Ordering::SeqCst));
    reset();
}

#[test]
fn a_reset_drops_a_keep() {
    let _fx = fx(Some("arch/comms"));
    call(None, true);
    assert!(KEEP.load(Ordering::SeqCst));
    reset();
    assert!(!KEEP.load(Ordering::SeqCst) && !pending());
}

#[test]
fn the_tool_through_dispatch_takes_keep() {
    let _fx = fx(Some("arch/comms"));
    let Value::Object(args) = json!({"keep": true}) else { panic!("args") };
    let said = microharness_events::events::with_call("toolu_1", TOOL, &args, true, || dispatch::run_tool(&mut Session::default(), TOOL, &args))
        .map(|o| o.text()).unwrap_or_else(|_| "failed".into());
    assert!(said.contains("kept for its item"), "{said}");
    assert!(KEEP.load(Ordering::SeqCst));
}

#[test]
fn the_definition_offers_keep() {
    assert_eq!(definition()["function"]["parameters"]["properties"]["keep"]["type"], "boolean");
}
