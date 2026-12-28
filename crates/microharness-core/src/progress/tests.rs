//! The agent's own progress: set, update, clear, refusals, a repeat refreshing the time, the turn-end clear
//! of a finished bar, the stale drop at a start, the announce on a switch, and the tool's definition.

use std::path::PathBuf;
use std::sync::MutexGuard;

use serde_json::json;

use super::*;
use crate::workdir;
use microharness_events::events;

/// a frozen microspace in a temp dir, a current conversation in it, events recorded
struct Space {
    _lock: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Space {
    fn new() -> Self {
        let lock = microprotocol_testkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".microspace/convos")).unwrap();
        microprotocol_util::freeze_microspace(Some(&root.display().to_string()));
        let space = Space { _lock: lock, _dir: dir, root };
        space.switch("2026-11-07-010203+1100");
        events::test_record_on();
        space
    }

    /// make a conversation and make it the current one
    fn switch(&self, name: &str) {
        let path: PathBuf = self.root.join(".microspace/convos").join(name);
        std::fs::create_dir_all(&path).unwrap();
        conversation::set_current_path(path);
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        events::test_record_off();
        conversation::reset();
    }
}

const AT: &str = "2026-11-22 13:20:00+08:00";

fn set(args: Value) -> String {
    call_at(args.as_object().unwrap(), AT)
}

fn events_sent() -> Vec<String> {
    events::test_recorded().into_iter().filter(|l| l.contains("agent-progress")).collect()
}

fn stored(done: u32, total: Option<u32>, label: &str, at: &str) {
    store(Some(&AgentProgress { done, total, label: label.into(), at: at.into() })).unwrap();
}

#[test]
fn set_stores_announces_and_answers_in_one_line() {
    let _s = Space::new();
    assert_eq!(current(), None);
    assert_eq!(set(json!({"done": 3, "total": 7, "label": "tests"})), "progress: 3 of 7 (tests)");
    assert_eq!(current(), Some(AgentProgress { done: 3, total: Some(7), label: "tests".into(), at: AT.into() }));
    assert_eq!(events_sent(), [r#"{"type":"agent-progress","progress":{"done":3,"total":7,"label":"tests","at":"2026-11-22 13:20:00+08:00"}}"#]);
}

#[test]
fn it_is_kept_in_the_conversation_s_meta_beside_its_other_keys() {
    let _s = Space::new();
    workdir::store("docs");
    set(json!({"done": 0, "total": 4}));
    let meta = Meta::read(&conversation::current_path());
    assert_eq!(meta.cwd.as_deref(), Some("docs"));
    assert_eq!(meta.other[KEY], json!({"done": 0, "total": 4, "at": AT}));
}

#[test]
fn set_again_updates_it_and_a_string_count_reads() {
    let _s = Space::new();
    set(json!({"done": 0, "total": 7, "label": "tests"}));
    assert_eq!(set(json!({"done": "4", "total": "7", "label": "tests"})), "progress: 4 of 7 (tests)");
    assert_eq!(current().unwrap().done, 4);
    assert_eq!(events_sent().len(), 2);
}

#[test]
fn the_same_values_again_refresh_the_time_and_are_announced() {
    let _s = Space::new();
    set(json!({"done": 3, "total": 7, "label": "tests"}));
    let answer = call_at(json!({"done": 3, "total": 7, "label": "tests"}).as_object().unwrap(), "2026-11-22 14:00:00+08:00");
    assert_eq!(answer, "progress: 3 of 7 (tests)");
    assert_eq!(current().unwrap().at, "2026-11-22 14:00:00+08:00", "the bar is fresh again");
    assert_eq!(events_sent().len(), 2);
    assert!(events_sent()[1].contains("14:00:00"), "{:?}", events_sent());
}

#[test]
fn without_a_total_it_is_a_label_only() {
    let _s = Space::new();
    assert_eq!(set(json!({"done": 0, "label": "waiting on the build"})), "progress: waiting on the build");
    assert_eq!(current().unwrap().total, None);
    assert_eq!(set(json!({"done": 2})), "progress: 2 done");
}

#[test]
fn clear_removes_it_and_tells_the_viewers_once() {
    let _s = Space::new();
    set(json!({"done": 1, "total": 2}));
    assert_eq!(set(json!({"clear": true, "done": 5})), "progress cleared");
    assert_eq!(current(), None);
    assert!(!std::fs::read_to_string(conversation::current_path().join("meta.json")).unwrap().contains("progress"));
    assert_eq!(events_sent().last().unwrap(), r#"{"type":"agent-progress"}"#);
    let sent = events_sent().len();
    // nothing to clear: nothing sent
    assert_eq!(set(json!({"clear": true})), "progress cleared");
    assert_eq!(events_sent().len(), sent);
}

#[test]
fn refusals_name_the_reason_and_change_nothing() {
    let _s = Space::new();
    set(json!({"done": 1, "total": 5, "label": "keep"}));
    let sent = events_sent().len();
    for (args, reason) in [
        (json!({"total": 5}), "`done` is needed"),
        (json!({"done": -1, "total": 5}), "`done` is -1"),
        (json!({"done": "many"}), "`done` is not a whole number"),
        (json!({"done": 1, "total": -2}), "`total` is -2"),
        (json!({"done": 6, "total": 5}), "`done` (6) is above `total` (5)"),
    ] {
        let answer = set(args);
        assert!(answer.starts_with("error:") && answer.contains(reason) && answer.ends_with("nothing changed"), "{answer}");
    }
    // a total of 0 is dropped by the wire's own reading of a false value? no: it is a number, and refused
    let answer = set(json!({"done": 0, "total": 0}));
    assert!(answer.contains("`total` must be at least 1"), "{answer}");
    assert_eq!(current().unwrap().label, "keep");
    assert_eq!(events_sent().len(), sent);
}

#[test]
fn a_label_is_trimmed_one_line_and_cut() {
    let _s = Space::new();
    set(json!({"done": 0, "total": 1, "label": "  wave 3\nsteps \t now  "}));
    assert_eq!(current().unwrap().label, "wave 3 steps now");
    set(json!({"done": 0, "total": 1, "label": "é".repeat(80)}));
    assert_eq!(current().unwrap().label.chars().count(), LABEL_MAX);
}

#[test]
fn a_finished_bar_clears_at_the_turn_s_end_and_no_other_does() {
    let _s = Space::new();
    set(json!({"done": 2, "total": 3}));
    at_turn_end();
    assert!(current().is_some(), "an unfinished bar spans turns");
    set(json!({"done": 0, "label": "no total, never finished"}));
    at_turn_end();
    assert!(current().is_some());
    set(json!({"done": 3, "total": 3}));
    at_turn_end();
    assert_eq!(current(), None);
    assert_eq!(events_sent().last().unwrap(), r#"{"type":"agent-progress"}"#);
}

#[test]
fn a_start_announces_what_is_stored_and_a_switch_announces_the_new_one_or_none() {
    let s = Space::new();
    set(json!({"done": 1, "total": 2}));
    events::test_record_on();
    // the clock given, an hour after the value was set: a real clock would age the fixed `AT` past a day
    at_start_at(epoch_of(AT).unwrap() + 3600);
    assert_eq!(events_sent().len(), 1);
    assert!(events_sent()[0].contains(r#""done":1"#));
    s.switch("2026-11-08-010203+1100");
    events::test_record_on();
    at_start();
    assert_eq!(events_sent(), [r#"{"type":"agent-progress"}"#], "a conversation without one clears the viewers");
}

#[test]
fn a_start_drops_a_value_older_than_a_day_and_keeps_a_younger_one() {
    let _s = Space::new();
    let set_at = epoch_of(AT).unwrap();
    stored(1, Some(2), "old", AT);
    events::test_record_on();
    at_start_at(set_at + STALE_AFTER);
    assert!(current().is_some(), "a day exactly is not yet stale");
    assert_eq!(events_sent().len(), 1);
    events::test_record_on();
    at_start_at(set_at + STALE_AFTER + 1);
    assert_eq!(current(), None);
    assert_eq!(events_sent(), [r#"{"type":"agent-progress"}"#]);
}

#[test]
fn a_start_drops_a_value_whose_time_doesn_t_read() {
    let _s = Space::new();
    stored(1, Some(2), "odd", "yesterday");
    at_start_at(epoch_of(AT).unwrap());
    assert_eq!(current(), None);
}

#[test]
fn the_time_reads_with_its_offset() {
    // 13:20 at +08:00 is 05:20 UTC
    assert_eq!(epoch_of("2026-11-22 13:20:00+08:00"), epoch_of("2026-11-22 05:20:00+00:00"));
    assert_eq!(epoch_of("2026-11-22 13:20:00+08:00"), epoch_of("2026-11-21 18:20:00-11:00"));
    assert_eq!(epoch_of("1970-01-01 00:00:00+00:00"), Some(0));
    let now = LocalTime::now();
    assert_eq!(epoch_of(&now.ymd_hms_offset()), Some(now.epoch));
    for bad in ["", "2026-11-22", "2026-11-22 13:20:00", "2026-13-22 13:20:00+08:00", "x-y-z 1:2:3+0:0", "2026-11-22 13:20+08:00"] {
        assert_eq!(epoch_of(bad), None, "{bad}");
    }
}

#[test]
fn a_deleted_conversation_gets_no_folder_back() {
    let _s = Space::new();
    let path = conversation::current_path();
    std::fs::remove_dir_all(&path).unwrap();
    let answer = set(json!({"done": 1, "total": 2}));
    assert!(answer.starts_with("error: progress not saved") && answer.ends_with("nothing changed"), "{answer}");
    assert!(!path.exists());
    assert!(events_sent().is_empty(), "nothing is announced that was not kept");
}

#[test]
fn the_definition_is_offered_to_the_model_in_both_forms_of_agent() {
    let _c = crate::tools::tests::ctx();
    let names = |all: &[Value]| all.iter().map(|t| t["function"]["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
    // with neither, after the builtins
    let builtins = microharness_config::config::cfg().builtins.clone();
    let mut list = builtins.clone();
    list.push(json!({"function": {"name": "a-script"}}));
    let added = names(&tools(list));
    assert_eq!(&added[builtins.len()..], [TOOL, "a-script"]);
    let added = names(&tools(vec![json!({"function": {"name": "list-agents"}}), json!({"function": {"name": "after"}})]));
    assert_eq!(added, ["list-agents", TOOL, "after"]);
    let added = names(&tools(vec![json!({"function": {"name": "shell-interrupt"}}), json!({"function": {"name": "after"}})]));
    assert_eq!(added, ["shell-interrupt", TOOL, "after"]);
    assert_eq!(names(&tools(Vec::new())), [TOOL]);
    let def = definition();
    assert_eq!(def["function"]["name"], TOOL);
    let mut keys = def["function"]["parameters"]["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, ["clear", "done", "label", "total"]);
}

#[test]
fn the_real_tool_list_has_it_once_and_the_dispatcher_runs_it_beside_others() {
    let c = crate::tools::tests::ctx();
    let tools = crate::tools::dispatch::model_tools();
    assert_eq!(tools.iter().filter(|t| t["function"]["name"] == TOOL).count(), 1);
    // the schedule's read-only pin
    assert!(crate::cores::toolhost::READ_ONLY_TOOLS.contains(&TOOL));
    let path = c.env.root.join(".microspace/convos/2026-11-07-010203+1100");
    std::fs::create_dir_all(&path).unwrap();
    conversation::set_current_path(path);
    let args = json!({"done": 1, "total": 3, "label": "steps"});
    let out = crate::tools::dispatch::run_beside(TOOL, args.as_object().unwrap()).ok().unwrap();
    assert_eq!(out.text(), "progress: 1 of 3 (steps)");
    assert_eq!(current().unwrap().done, 1);
    conversation::reset();
}
