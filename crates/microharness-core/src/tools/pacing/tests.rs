//! `set-pacing` through the dispatch: a stand-in harness (`shells::test_harness`) answers the
//! `pacing-set` line, and the human's y/N is the gate hook (`hooks::GATE`). A call that must be
//! refused is checked to ask nobody.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use microprotocol::ui_events::HARNESS_FEATURE_SHELLS;
use serde_json::{json, Value};

use super::*;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::hooks;
use crate::tools::shells::{test_harness, TEST_BUDGET_MS};
use crate::tools::tests::{ctx, Ctx};

/// a test whose harness offers `pacing` (or not), the lines sent recorded, the commands the human was
/// asked about, and everything back to rest on drop
struct Fx {
    _ctx: Ctx,
    sent: Arc<Mutex<Vec<WireEvent>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        test_harness::clear();
        crate::ui::viewer::reset();
        TEST_BUDGET_MS.store(0, Ordering::SeqCst);
        microprotocol_util::take_abort();
        *hooks::GATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        set_away(false);
    }
}

/// the harness offers `pacing` (or only shells); the human answers the y/N with `approve`, as
/// (approved, comment), or is never asked when `approve` is None
fn fx(offered: bool, approve: Option<(bool, &'static str)>) -> Fx {
    let ctx = ctx();
    let feature = if offered { HARNESS_FEATURE_PACING } else { HARNESS_FEATURE_SHELLS };
    crate::ui::viewer::heard(Request::Harness { features: vec![feature.to_string()], version: "6.16.0".into(), fenced_links: vec![] });
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    *hooks::GATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(move |command: &str, _detail: &str| {
        seen.lock().unwrap().push(command.to_string());
        Ok(approve.map_or((false, String::new()), |(approved, comment)| (approved, comment.to_string())))
    }));
    Fx { _ctx: ctx, sent: Arc::new(Mutex::new(Vec::new())), asked }
}

impl Fx {
    /// the harness answers each line with what `answer` gives for it; the lines sent so far are forgotten
    fn harness(&self, mut answer: impl FnMut(&WireEvent) -> Vec<Request> + Send + 'static) {
        self.sent.lock().unwrap().clear();
        let sent = Arc::clone(&self.sent);
        test_harness::set(move |line| {
            sent.lock().unwrap().push(line.clone());
            answer(line)
        });
    }

    fn sent(&self) -> Vec<Value> {
        self.sent.lock().unwrap().iter().map(|l| serde_json::to_value(l).unwrap()).collect()
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

fn call(args: Value) -> String {
    let Value::Object(args) = args else { panic!("args") };
    events::with_call("toolu_1", TOOL, &args, true, || dispatch::run_tool(&mut Session::default(), TOOL, &args))
        .map(|o| o.text()).unwrap_or_else(|e| match e {
            dispatch::Fail::BadArgument(why) => format!("bad argument: {why}"),
            dispatch::Fail::Interrupted => "interrupted".into(),
        })
}

/// the harness's answer to a `pacing-set` line: the line's `req`, with ok, or refused with a detail
fn answer(ok: bool, detail: &'static str) -> impl FnMut(&WireEvent) -> Vec<Request> + Send + 'static {
    move |line| {
        let req = serde_json::to_value(line).unwrap()["req"].as_str().unwrap_or_default().to_string();
        vec![Request::PacingAnswer { req, ok, detail: detail.into() }]
    }
}

fn names(tools: &[Value]) -> Vec<String> {
    tools.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect()
}

fn listed_under(offered: bool) -> Vec<Value> {
    let _f = fx(offered, None);
    let base: Vec<Value> = ["read-file", "list-agents", "progress"]
        .iter().map(|n| json!({"type": "function", "function": {"name": n}})).collect();
    tools(base)
}

#[test]
fn the_tool_is_listed_only_under_a_harness_that_offers_pacing() {
    assert_eq!(names(&listed_under(false)), ["read-file", "list-agents", "progress"]);
    let listed = listed_under(true);
    assert_eq!(names(&listed), ["read-file", "list-agents", "set-pacing", "progress"]);
    // the definition says what the design asks: the three policies, the lengths, the boolean `back`
    let definition = &listed[2]["function"];
    assert_eq!(definition["parameters"]["properties"]["policy"]["enum"], json!(POLICIES));
    assert_eq!(definition["parameters"]["properties"]["for"]["enum"], json!(["30m", "1h", "reset"]));
    assert_eq!(definition["parameters"]["properties"]["back"]["type"], "boolean");
    let description = definition["description"].as_str().unwrap();
    assert!(description.contains("exactly one of") && description.contains("asked y/N") && description.contains("overnight"),
            "{description}");
}

#[test]
fn without_the_feature_it_says_it_needs_fxmacroscope_and_asks_nothing() {
    let f = fx(false, Some((true, "")));
    f.harness(|_| panic!("nothing goes to the harness"));
    let result = call(json!({"policy": "finish"}));
    assert!(result.starts_with("error: set-pacing needs FXMacroscope"), "{result}");
    assert!(f.sent().is_empty() && f.asked().is_empty());
}

#[test]
fn while_away_it_is_refused_and_asks_nothing() {
    let f = fx(true, Some((true, "")));
    f.harness(|_| panic!("nothing goes to the harness"));
    set_away(true);
    let result = call(json!({"policy": "maximum"}));
    assert!(result.starts_with("error: set-pacing is refused while the human is away"), "{result}");
    assert!(f.sent().is_empty() && f.asked().is_empty());
}

#[test]
fn a_call_that_is_not_exactly_one_form_is_refused_before_anyone_is_asked() {
    let f = fx(true, Some((true, "")));
    f.harness(|_| panic!("nothing goes to the harness"));
    for args in [json!({}), json!({"policy": "finish", "back": true}), json!({"policy": "finish", "override": "maximum"}),
                 json!({"for": "1h"}), json!({"back": true, "for": "1h"}), json!({"policy": "bogus"}),
                 json!({"override": "maximum", "for": "2h"})] {
        let result = call(args.clone());
        assert!(result.starts_with("error: ") && result.ends_with("nothing changed"), "{args}: {result}");
    }
    assert!(f.sent().is_empty() && f.asked().is_empty());
}

#[test]
fn a_gate_that_ends_sends_nothing() {
    let f = fx(true, None);
    *hooks::GATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(|_: &str, _: &str| Err(Interrupted)));
    f.harness(|_| panic!("nothing goes to the harness"));
    assert_eq!(call(json!({"policy": "economy"})), "interrupted");
    assert!(f.sent().is_empty());
}

#[test]
fn a_decline_is_the_answer_and_sends_nothing() {
    let f = fx(true, Some((false, "not now")));
    f.harness(|_| panic!("nothing goes to the harness"));
    let result = call(json!({"policy": "economy"}));
    assert_eq!(result, "declined by the human: not now --- nothing changed");
    assert_eq!(f.asked(), ["set-pacing: policy economy"]);
    assert!(f.sent().is_empty());
}

#[test]
fn an_approved_policy_is_sent_and_the_harness_answers_ok() {
    let f = fx(true, Some((true, "")));
    f.harness(answer(true, ""));
    let result = call(json!({"policy": "finish"}));
    assert!(result.starts_with("pacing set: policy finish"), "{result}");
    let sent = f.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["type"], "pacing-set");
    assert_eq!(sent[0]["policy"], "finish");
    assert!(sent[0]["req"].as_str().is_some_and(|r| !r.is_empty()));
}

#[test]
fn an_override_without_for_is_until_the_reset_and_back_ends_it() {
    let f = fx(true, Some((true, "")));
    f.harness(answer(true, ""));
    assert!(call(json!({"override": "maximum"})).starts_with("pacing set: override maximum for reset"));
    assert_eq!(f.sent()[0]["override"], "maximum");
    assert_eq!(f.sent()[0]["for"], "reset");
    assert!(call(json!({"override": "economy", "for": "30m"})).starts_with("pacing set: override economy for 30m"));
    assert_eq!(f.sent()[1]["for"], "30m");
    assert!(call(json!({"back": true})).starts_with("pacing set: back to the policy"));
    assert_eq!(f.sent()[2]["back"], true);
}

#[test]
fn a_harness_refusal_comes_back_with_its_detail() {
    let f = fx(true, Some((true, "")));
    f.harness(answer(false, "the agent is away"));
    assert_eq!(call(json!({"policy": "off"})), "error: the pacing was not changed: the agent is away");
    assert_eq!(f.sent().len(), 1);
}

#[test]
fn a_silent_harness_says_the_change_may_still_be_made() {
    let f = fx(true, Some((true, "")));
    f.harness(|_| Vec::new());
    TEST_BUDGET_MS.store(20, Ordering::SeqCst);
    let result = call(json!({"policy": "finish"}));
    assert!(result.starts_with("error: the harness didn't answer within 30s --- take the pacing as unchanged"), "{result}");
    assert!(result.contains("only the answer says it was made): check FXMacroscope before asking again"), "{result}");
}

#[test]
fn an_ok_answer_shows_the_harness_s_detail() {
    let f = fx(true, Some((true, "")));
    f.harness(answer(true, "policy maximum, speed 5"));
    assert_eq!(call(json!({"policy": "maximum"})), "pacing set: policy maximum --- policy maximum, speed 5");
}

/// the answer as the JSONL reader's thread meets it, with no stand-in harness: a line parsed and routed
/// by `replay::answer` while the call waits on its own thread, as in a live session
#[test]
fn an_answer_line_from_the_reader_reaches_the_waiting_call() {
    let f = fx(true, Some((true, "")));
    f.harness(|_| Vec::new()); // the line goes out and nothing comes back by itself
    TEST_BUDGET_MS.store(5_000, Ordering::SeqCst);
    let waiter = std::thread::spawn(|| call(json!({"override": "maximum"})));
    let until = std::time::Instant::now() + Duration::from_secs(4);
    // the line goes out after `WAITING` is set, so a sent line means the call waits
    while f.sent().is_empty() {
        assert!(std::time::Instant::now() < until, "the call never sent its line");
        std::thread::sleep(Duration::from_millis(5));
    }
    let req = f.sent()[0]["req"].as_str().unwrap().to_string();
    let line = json!({"type": "pacing-answer", "req": req, "ok": true, "detail": "policy finish, speed 4"}).to_string();
    crate::conversation::replay::answer(serde_json::from_str::<Request>(&line).expect("the line parses"));
    let result = waiter.join().unwrap();
    assert_eq!(result, "pacing set: override maximum for reset --- policy finish, speed 4");
}
