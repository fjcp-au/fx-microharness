//! `reminder-set` and `reminder-cancel` through the dispatch, run by a fake toolbox (`Ctx::toolbox`), and the `ran`
//! at a reminder turn's start. The lines sent to the harness are recorded by its stand-in (`shells::test_harness`).

use std::sync::{Arc, Mutex};

use microprotocol::ui_events::{Request, HARNESS_FEATURE_SHELLS};
use serde_json::{json, Value};

use super::*;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::shells::test_harness;
use crate::tools::tests::{ctx, Ctx};
use microharness_events::events;

/// a test with (or without) a package agent, under a harness that offers `reminders` (or not); lines sent recorded
struct Fx {
    ctx: Ctx,
    sent: Arc<Mutex<Vec<Value>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        test_harness::clear();
        crate::ui::viewer::reset();
        arrived(None);
        for_turn(None);
    }
}

fn fx(package: bool, offered: bool) -> Fx {
    let ctx = ctx();
    crate::conversation::reset_new_folder();
    if package {
        crate::conversation::launch(None).expect("a package agent");
    }
    let feature = if offered { HARNESS_FEATURE_REMINDERS } else { HARNESS_FEATURE_SHELLS };
    crate::ui::viewer::heard(Request::Harness { features: vec![feature.to_string()], version: "8.11.0".into(), fenced_links: vec![] });
    let sent = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&sent);
    test_harness::set(move |line| {
        record.lock().unwrap().push(serde_json::to_value(line).unwrap());
        Vec::new()
    });
    Fx { ctx, sent }
}

impl Fx {
    /// how many `reminders-changed` lines were sent
    fn changes(&self) -> usize {
        self.sent.lock().unwrap().iter().filter(|l| l["type"] == "reminders-changed").count()
    }

    /// the fake toolbox's argv file: there only once it ran
    fn argv_file(&self) -> std::path::PathBuf {
        self.ctx.env.root.join("fake-toolbox/argv")
    }
}

fn call(name: &str, args: Value) -> String {
    let Value::Object(args) = args else { panic!("args") };
    events::with_call("toolu_1", name, &args, true, || dispatch::run_tool(&mut Session::default(), name, &args))
        .map(|o| o.text()).unwrap_or_else(|e| match e {
            dispatch::Fail::BadArgument(why) => format!("bad argument: {why}"),
            dispatch::Fail::Interrupted => "interrupted".into(),
        })
}

fn names(tools: &[Value]) -> Vec<String> {
    tools.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect()
}

/// the toolbox's argv for a `ran`
fn ran_argv(package: &std::path::Path, id: &str) -> Vec<String> {
    let package = package.to_string_lossy();
    ["reminders", "ran", "--package", package.as_ref(), "--id", id].map(String::from).to_vec()
}

fn base() -> Vec<Value> {
    ["read-file", "list-agents", "set-pacing", "set-progress"].iter().map(|n| json!({"type": "function", "function": {"name": n}})).collect()
}

#[test]
fn the_tools_are_listed_after_set_pacing_for_a_package_agent_under_a_harness_that_offers_reminders() {
    let _fx = fx(true, true);
    assert_eq!(names(&tools(base())), ["read-file", "list-agents", "set-pacing", SET, CANCEL, "set-progress"]);
}

#[test]
fn the_tools_are_not_listed_under_a_harness_that_does_not_offer_reminders() {
    let _fx = fx(true, false);
    assert_eq!(names(&tools(base())), ["read-file", "list-agents", "set-pacing", "set-progress"]);
}

#[test]
fn the_tools_are_not_listed_for_an_agent_with_no_package() {
    let _fx = fx(false, true);
    assert_eq!(names(&tools(base())), ["read-file", "list-agents", "set-pacing", "set-progress"]);
}

#[test]
fn a_call_with_no_harness_feature_says_so_and_runs_nothing() {
    let fx = fx(true, false);
    fx.ctx.toolbox_ok("reminder r1 set; next due 2026-12-04T09:00:00+11:00");
    let text = call(SET, json!({"prompt": "check the build", "every": "2h"}));
    assert!(text.starts_with("error: reminder-set needs FXMacroscope"), "{text}");
    assert!(!fx.ctx.spawned());
    assert_eq!(fx.changes(), 0);
}

#[test]
fn a_reminder_set_runs_in_the_toolbox_and_tells_the_harness() {
    let fx = fx(true, true);
    fx.ctx.toolbox_ok("reminder r1 set; next due 2026-12-04T09:00:00+11:00");
    let args = json!({"prompt": "check the build", "every": "2h", "label": "build"});
    assert_eq!(call(SET, args.clone()), "reminder r1 set; next due 2026-12-04T09:00:00+11:00");
    let request = fx.ctx.request();
    assert_eq!(request["tool"], SET, "{request}");
    assert_eq!(request["args"], args, "{request}");
    assert_eq!(fx.changes(), 1);
}

#[test]
fn a_reminder_the_toolbox_refuses_tells_the_harness_nothing() {
    let fx = fx(true, true);
    fx.ctx.toolbox_ok("error: too-soon: the first firing is at least 1m ahead: a time less than a minute away is refused");
    assert!(call(SET, json!({"prompt": "p", "at": "2026-12-04T09:00:30+11:00"})).starts_with("error: too-soon"));
    assert_eq!(fx.changes(), 0);
}

#[test]
fn a_cancel_tells_the_harness_and_a_bare_list_does_not() {
    let fx = fx(true, true);
    fx.ctx.toolbox_ok("cancelled r1; left:\nno reminders");
    assert!(call(CANCEL, json!({"id": "r1"})).starts_with("cancelled r1"));
    assert_eq!(fx.changes(), 1);
    fx.ctx.toolbox_ok("reminders (1):\n- r2 ...");
    call(CANCEL, json!({}));
    assert_eq!(fx.changes(), 1, "listing changes nothing");
    fx.ctx.toolbox_ok("error: no-reminder: r9");
    call(CANCEL, json!({"id": "r9"}));
    assert_eq!(fx.changes(), 1, "a refused cancel changes nothing");
}

#[test]
fn a_reminder_line_marks_the_reminder_ran_at_the_turn_s_start_then_tells_the_harness() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    arrived(Some("r1".into()));
    for_turn(take_arrived());
    turn_started();
    let package = crate::conversation::package().unwrap();
    assert_eq!(fx.ctx.argv(), ran_argv(&package, "r1"));
    assert_eq!(fx.changes(), 1);
    // the id is taken: the next turn runs nothing
    std::fs::remove_file(fx.argv_file()).unwrap();
    turn_started();
    assert!(!fx.argv_file().exists());
    assert_eq!(fx.changes(), 1);
}

#[test]
fn a_line_that_is_not_a_reminder_s_replaces_the_one_arrived_and_the_id_is_taken_once() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    arrived(Some("r1".into()));
    arrived(None);
    assert_eq!(take_arrived(), None);
    arrived(Some("r2".into()));
    assert_eq!(take_arrived(), Some("r2".into()));
    assert_eq!(take_arrived(), None, "taken once");
    arrived(Some(" ".into()));
    assert_eq!(take_arrived(), None, "a blank id is no reminder's");
    for_turn(None);
    turn_started();
    assert!(!fx.argv_file().exists());
    assert_eq!(fx.changes(), 0);
}

/// the prompt loop's steps for a reminder line a usage limit holds: the id is taken with the line and kept beside it,
/// a typed line (the probe) arrives meanwhile, then the release starts the reminder's turn
#[test]
fn a_reminder_line_held_by_a_limit_is_marked_ran_when_it_is_released_whatever_arrived_meanwhile() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    arrived(Some("r1".into()));
    let mut held_lines = std::collections::VecDeque::from([("check the build".to_string(), take_arrived())]);
    arrived(None); // the typed probe
    assert_eq!(take_arrived(), None);
    turn_started(); // the probe's turn
    assert!(!fx.argv_file().exists(), "the probe's turn is no reminder's");
    let (_, reminder) = held_lines.pop_front().unwrap();
    for_turn(reminder);
    turn_started();
    assert_eq!(fx.ctx.argv(), ran_argv(&crate::conversation::package().unwrap(), "r1"));
    assert_eq!(fx.changes(), 1);
}

/// a kept line the cold gate cancelled, replaced by a typed one (or a reminder's command): marked ran with no turn
#[test]
fn a_reminder_line_that_starts_no_turn_is_marked_ran_at_once() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    let _ = ran_without_turn(None);
    assert!(!fx.argv_file().exists());
    assert_eq!(fx.changes(), 0);
    let _ = ran_without_turn(Some("r1".into()));
    assert_eq!(fx.ctx.argv(), ran_argv(&crate::conversation::package().unwrap(), "r1"));
    assert_eq!(fx.changes(), 1);
}

#[test]
fn a_toolbox_that_never_answers_a_ran_is_killed_and_said() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    std::fs::write(fx.argv_file().with_file_name("sleep"), "30").unwrap();
    let started = std::time::Instant::now();
    let (_, out) = events::intercept(|| mark_ran("r1", std::time::Duration::from_millis(500)));
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "bounded: {:?}", started.elapsed());
    assert!(out.contains("[reminder r1 could not be marked ran: the toolbox gave no answer in 1 s]"), "{out}");
    assert_eq!(fx.changes(), 1, "the harness is told whatever happened");
}

#[test]
fn a_ran_that_fails_is_said_and_the_harness_still_told() {
    let fx = fx(true, true);
    fx.ctx.toolbox("", "fx-microtoolbox: reminders: no reminder r1", 1);
    for_turn(Some("r1".into()));
    let ((), out) = events::intercept(turn_started);
    assert!(out.contains("[reminder r1 could not be marked ran: fx-microtoolbox: reminders: no reminder r1]"), "{out}");
    assert_eq!(fx.changes(), 1);
}

#[test]
fn reminder_set_takes_no_call_where_the_harness_does_not_offer_reminder_calls() {
    let fx = fx(true, true); // offers `reminders` only
    assert!(!calls_offered());
    let properties = tools(base()).into_iter().find(|t| t["function"]["name"] == SET).unwrap()["function"]["parameters"]["properties"].clone();
    assert!(properties.get("call").is_none() && properties.get("timeout").is_none(), "{properties}");
    fx.ctx.toolbox_ok("reminder r1 set");
    let text = call(SET, json!({"call": {"tool": "run-shell", "args": {"command": "df"}}, "every": "1h"}));
    assert!(text.starts_with("error: nothing was set"), "{text}");
    let text = call(SET, json!({"prompt": "x", "every": "1h", "timeout": 30}));
    assert!(text.starts_with("error: nothing was set"), "{text}");
    assert!(!fx.ctx.spawned());
}

#[test]
fn the_call_definition_adds_call_and_timeout_and_makes_the_prompt_optional() {
    let plain = set_definition(false);
    assert_eq!(plain["function"]["parameters"]["required"], json!(["prompt"]));
    let with = set_definition(true);
    let function = &with["function"];
    assert_eq!(function["parameters"]["required"], json!([]));
    assert_eq!(function["parameters"]["properties"]["call"]["required"], json!(["tool"]));
    assert_eq!(function["parameters"]["properties"]["timeout"]["type"], "integer");
    assert!(function["description"].as_str().unwrap().contains("a quiet run"));
    // everything the plain one had is still there
    for key in ["prompt", "label", "at", "every", "calendar"] {
        assert!(function["parameters"]["properties"].get(key).is_some(), "{key}");
    }
}

#[test]
fn a_package_moved_while_idle_is_named_where_it_is_now() {
    let fx = fx(true, true);
    fx.ctx.toolbox("ran r1", "", 0);
    let package = crate::conversation::package().unwrap();
    let folder = package.parent().unwrap().join("moved-here");
    std::fs::create_dir_all(&folder).unwrap();
    let moved = folder.join(package.file_name().unwrap());
    std::fs::rename(&package, &moved).unwrap();
    for_turn(Some("r1".into()));
    // the turn's start: the move followed first, then the ran
    assert!(crate::conversation::follow_package_at_turn_start().is_some());
    turn_started();
    assert_eq!(fx.ctx.argv(), ran_argv(&moved, "r1"));
}

#[test]
fn calls_are_offered_only_when_the_toolbox_lists_them_and_the_answer_is_kept() {
    let fx = fx(true, true);
    crate::ui::viewer::heard(Request::Harness {
        features: vec![HARNESS_FEATURE_REMINDERS.to_string(), call::FEATURE.to_string()], version: "8.29.0".into(), fenced_links: vec![],
    });
    fx.ctx.toolbox(&format!("other\n{}\n", call::FEATURE), "", 0);
    assert!(calls_offered());
    fx.ctx.toolbox("", "", 0); // the same toolbox, asked once: the kept answer stands
    assert!(calls_offered());
    let properties = tools(base()).into_iter().find(|t| t["function"]["name"] == SET).unwrap()["function"]["parameters"]["properties"].clone();
    assert!(properties.get("call").is_some() && properties.get("timeout").is_some(), "{properties}");
}

#[test]
fn a_toolbox_that_does_not_list_calls_offers_none() {
    let fx = fx(true, true);
    crate::ui::viewer::heard(Request::Harness {
        features: vec![HARNESS_FEATURE_REMINDERS.to_string(), call::FEATURE.to_string()], version: "8.29.0".into(), fenced_links: vec![],
    });
    fx.ctx.toolbox("reminders\n", "", 0);
    assert!(!calls_offered());
}

#[test]
fn a_started_turn_is_counted() {
    let _fx = fx(true, true);
    let before = turns();
    turn_started();
    assert!(turns() > before);
}
