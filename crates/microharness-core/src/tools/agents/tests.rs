//! `start-agent` and `list-agents` through a folder or file session's harness: a
//! stand-in harness (`shells::test_harness`) answers the lines MICA sends, and
//! the fake toolbox (`tools::tests::ctx`) must never be spawned.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use microprotocol::agents::AgentState;
use microprotocol::ui_events::{HARNESS_FEATURE_RED_ALERT, HARNESS_FEATURE_SHELLS};
use serde_json::{json, Value};

use super::*;
use crate::conversation;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::shells::{test_harness, TEST_BUDGET_MS};
use crate::tools::tests::{ctx, Ctx};

/// a test with a current conversation, the harness offering `start-agent` (or not),
/// the lines sent recorded, and everything back to rest on drop
struct Fx {
    _ctx: Ctx,
    sent: Arc<Mutex<Vec<WireEvent>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        test_harness::clear();
        crate::ui::viewer::reset();
        TEST_BUDGET_MS.store(0, Ordering::SeqCst);
        microprotocol_util::take_abort();
    }
}

fn fx(offered: bool) -> Fx {
    let feature = if offered { HARNESS_FEATURE_START_AGENT } else { HARNESS_FEATURE_SHELLS };
    fx_offering(&[feature])
}

/// the harness offering starting agents and stopping them after the turn, as maha does
fn fx_stop() -> Fx {
    fx_offering(&[HARNESS_FEATURE_START_AGENT])
}

fn fx_offering(features: &[&str]) -> Fx {
    let ctx = ctx();
    let conversation = conversation::agents_dir().join("2026-11-19-090000+1100");
    std::fs::create_dir_all(&conversation).unwrap();
    conversation::set_current_path(conversation);
    crate::ui::viewer::heard(Request::Harness { features: features.iter().map(|f| f.to_string()).collect(), version: "0.21.0".into(),
                                                 fenced_links: vec![] });
    Fx { _ctx: ctx, sent: Arc::new(Mutex::new(Vec::new())) }
}

impl Fx {
    /// the harness answers each line with what `answer` gives for it; the
    /// lines sent so far are forgotten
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

fn start_args() -> Value {
    json!({"name": "Rev One", "provider": "glm", "model": "big", "role": "review", "task": "review the diff"})
}

fn entry(name: &str, address: &str, starter: &str) -> AgentEntry {
    AgentEntry { name: name.into(), address: address.into(), starter: starter.into(), role: Role::new("coding"), provider: "glm/big".into(),
                 state: AgentState::Working, started: Some("2026-11-19 14:30:00+11:00".into()), file: None, tier: None, limit: None, stop: None, status: None }
}

/// the `req` a line carries
fn req_of(line: &WireEvent) -> String {
    serde_json::to_value(line).unwrap()["req"].as_str().unwrap_or_default().to_string()
}

#[test]
fn the_tools_follow_the_shells_tools_or_run_shell() {
    let _f = fx(true);
    let listed = names(&dispatch::model_tools());
    let interrupt = listed.iter().position(|n| n == "shell-interrupt").or_else(|| listed.iter().position(|n| n == "run-shell")).unwrap();
    assert_eq!(&listed[interrupt + 1..interrupt + 3], TOOLS);
    // with shells' tools they come after shell-interrupt
    let with_shells = tools(["run-shell", "shell-wait", "shell-interrupt", "read-file"].iter()
        .map(|n| json!({"type": "function", "function": {"name": n}})).collect());
    assert_eq!(names(&with_shells), ["run-shell", "shell-wait", "shell-interrupt", "start-agent", "list-agents",
                                     "stop-agent-after-turn", "carry-on-agent", "read-file"]);
    // the definitions say what the design asks of them
    let start = &with_shells[3]["function"];
    assert_eq!(start["parameters"]["required"], json!(["name", "role", "task"]), "a tier stands for the pair");
    assert!(start["parameters"]["properties"]["provider"]["description"].as_str().unwrap().contains("required unless `tier` is given"));
    // any role's name (135630): no list of them
    assert!(start["parameters"]["properties"]["role"].get("enum").is_none());
    let description = start["description"].as_str().unwrap();
    assert!(description.contains("NO approval gate") && description.contains("do not start again"), "{description}");
}

#[test]
fn without_the_feature_both_say_they_need_fxmacroscope_and_send_nothing() {
    let f = fx(false);
    f.harness(|_| panic!("nothing goes to the harness"));
    for (name, args) in [("start-agent", start_args()), ("list-agents", json!({}))] {
        let result = call(name, args);
        assert!(result.starts_with(&format!("error: {name} needs FXMacroscope")), "{result}");
    }
    assert!(f.sent().is_empty());
    assert!(!names(&dispatch::model_tools()).iter().any(|n| TOOLS.contains(&n.as_str())), "not listed when not offered");
}

#[test]
fn a_file_session_gets_the_tools_when_the_feature_is_offered() {
    let f = fx(true);
    f.harness(|line| vec![Request::Agents { req: req_of(line), agents: vec![] }]);
    crate::file_mode::start("docs/notes.md".into(), microprotocol::file_session::View::Editor);
    let result = call("list-agents", json!({}));
    let listed = names(&dispatch::model_tools());
    crate::file_mode::reset_for_tests();
    assert!(TOOLS.iter().all(|t| listed.iter().any(|n| n == t)), "{listed:?}");
    assert!(!result.starts_with("error:"), "{result}");
    assert_eq!(f.sent().len(), 1);
}

#[test]
fn a_file_session_without_the_feature_says_it_needs_fxmacroscope() {
    let f = fx(false);
    f.harness(|_| panic!("nothing goes to the harness"));
    crate::file_mode::start("docs/notes.md".into(), microprotocol::file_session::View::Editor);
    let result = call("list-agents", json!({}));
    let listed = names(&dispatch::model_tools());
    crate::file_mode::reset_for_tests();
    assert!(!listed.iter().any(|n| TOOLS.contains(&n.as_str())), "{listed:?}");
    assert!(result.starts_with("error: list-agents needs FXMacroscope"), "{result}");
    assert!(f.sent().is_empty());
}

#[test]
fn start_agent_sends_the_line_and_reports_the_address() {
    let f = fx(true);
    // the macro harness warns of a role it doesn't know (135630)
    f.harness(|line| {
        let warning = if serde_json::to_value(line).unwrap()["role"] == "janitor" { "no role janitor here" } else { "" };
        vec![Request::AgentStarted { req: req_of(line), address: "miha/rev-one".into(), session: "s-7".into(), warning: warning.into() }]
    });
    let mut args = start_args();
    args["microspace"] = json!("mitp");
    let result = call("start-agent", args);
    assert!(result.starts_with("started miha/rev-one (session s-7)") && result.contains("reach it by macromail at miha/rev-one"), "{result}");
    assert_eq!(f.sent(), vec![json!({"type": "start-agent", "req": "toolu_1", "microspace": "mitp", "name": "Rev One", "provider": "glm",
                                     "model": "big", "role": "review", "task": "review the diff"})]);
    // the caller's own microspace: the key is left out
    let result = call("start-agent", start_args());
    assert!(result.starts_with("started miha/rev-one"), "{result}");
    assert!(f.sent()[1].get("microspace").is_none(), "{:?}", f.sent());
    // any role's name goes on the wire, in lower case (135630)
    let mut args = start_args();
    args["role"] = json!("Design-Reviewer");
    let result = call("start-agent", args);
    assert!(result.starts_with("started miha/rev-one"), "{result}");
    assert_eq!(f.sent()[2]["role"], json!("design-reviewer"));
    assert!(!result.contains("warning"), "{result}");
    // its warning ends the line
    let mut args = start_args();
    args["role"] = json!("janitor");
    let result = call("start-agent", args);
    assert!(result.starts_with("started miha/rev-one") && result.ends_with(" --- warning: no role janitor here"), "{result}");
    assert!(WAITING.waiting().is_none());
}

#[test]
fn a_start_with_a_tier_sends_it_beside_the_pair_and_the_listing_shows_it() {
    let f = fx(true);
    f.harness(|line| vec![Request::AgentStarted { req: req_of(line), address: "miha/rev-one".into(), session: String::new(), warning: String::new() }]);
    // the pair beside the tier is the config's (the test config maps no tier, so the settled pair is given here): a
    // tier-aware harness drops it
    send_start(None, "Rev One".into(), ("cfg".into(), "mapped".into()), "review".into(), "review the diff".into(),
               (Some("large".into()), None)).unwrap();
    let sent = f.sent()[0].clone();
    assert_eq!((sent["tier"].clone(), sent["provider"].clone(), sent["model"].clone()), (json!("large"), json!("cfg"), json!("mapped")));
    call("start-agent", start_args());
    assert!(f.sent()[1].get("tier").is_none(), "{:?}", f.sent());
    let mut tiered = entry("Rev One", "miha/rev-one", "felix");
    tiered.tier = Some("large".into());
    assert!(entries(&[tiered]).contains(", on glm/big (large)"));
}

#[test]
fn a_start_with_neither_a_tier_nor_the_pair_is_refused_and_so_is_a_tier_the_config_does_not_map() {
    let f = fx(true);
    f.harness(|_| panic!("nothing goes to the harness"));
    let mut args = start_args();
    args.as_object_mut().unwrap().remove("provider");
    args.as_object_mut().unwrap().remove("model");
    let result = call("start-agent", args.clone());
    assert_eq!(result, "error: start-agent needs `provider`, `model` (or a `tier` instead of the two) --- nothing started");
    args["tier"] = json!("nonesuch");
    let result = call("start-agent", args);
    assert!(result.starts_with("error: no model of provider ") && result.contains("maps the tier \"nonesuch\"") && result.ends_with("--- nothing started"), "{result}");
    assert!(f.sent().is_empty());
}

#[test]
fn a_refused_start_says_why_and_lists_the_active_agents() {
    let f = fx(true);
    for (reason, says) in [(StartRefusal::MicrospaceFull, "cap of active agents"), (StartRefusal::NameTaken, "mail the agent that has it"),
                           (StartRefusal::BadProvider, "provider didn't resolve"), (StartRefusal::BadModel, "model didn't resolve"),
                           (StartRefusal::BadConfig, "config didn't load"), (StartRefusal::UnknownMicrospace, "isn't in this macrospace"), (StartRefusal::NotOffered, "doesn't offer"),
                           (StartRefusal::Other, "refused it")] {
        f.harness(move |line| vec![Request::StartRefused {
            req: req_of(line), reason, detail: "no provider matches 'zz'".into(),
            active: vec![entry("miha-coder", "miha/miha-coder", "arch/20261119-1")] }]);
        let result = call("start-agent", start_args());
        assert!(result.starts_with("error: nothing started --- "), "{result}");
        assert!(result.contains(says) && result.contains(": no provider matches 'zz'"), "{result}");
        assert!(result.contains("the active agents:\n- miha-coder (miha/miha-coder): role coding, working, on glm/big, \
                                  started by arch/20261119-1 at 2026-11-19 14:30:00+11:00"), "{result}");
    }
    // nothing active, no detail: neither is mentioned
    f.harness(|line| vec![Request::StartRefused { req: req_of(line), reason: StartRefusal::NameTaken, detail: String::new(), active: vec![] }]);
    let result = call("start-agent", start_args());
    assert!(!result.contains("active agents") && result.ends_with("start the free name the detail offers"), "{result}");
    // a taken name says what to do, then maha's detail: the holder, its state and a free name
    let detail = "designer-3 is taken by arch/designer-3 (inactive: mail wakes it with its old context); designer-4 is free";
    f.harness(move |line| vec![Request::StartRefused { req: req_of(line), reason: StartRefusal::NameTaken, detail: detail.into(), active: vec![] }]);
    let result = call("start-agent", start_args());
    assert_eq!(result, format!("error: nothing started --- name-taken: an agent in that microspace has that name, or one that slugs \
                                the same: mail the agent that has it, or start the free name the detail offers: {detail}"));
}

#[test]
fn a_start_missing_something_or_with_a_bad_role_sends_nothing() {
    let f = fx(true);
    f.harness(|_| panic!("nothing goes to the harness"));
    let result = call("start-agent", json!({"name": "x", "provider": "glm"}));
    assert_eq!(result, "error: start-agent needs `model`, `role`, `task` --- nothing started");
    let mut args = start_args();
    args["role"] = json!("../boss");
    let result = call("start-agent", args);
    assert!(result.starts_with("error: bad role \"../boss\"") && result.ends_with("nothing started"), "{result}");
    // `default` is the word for no role, never a role's name
    let mut args = start_args();
    args["role"] = json!("default");
    assert!(call("start-agent", args).starts_with("error: bad role \"default\""));
    assert!(f.sent().is_empty());
}

#[test]
fn a_start_nobody_answers_says_it_may_have_started() {
    let f = fx(true);
    TEST_BUDGET_MS.store(100, Ordering::SeqCst);
    f.harness(|_| Vec::new());
    let result = call("start-agent", start_args());
    assert!(result.starts_with("error: the harness didn't answer within 210s") && result.contains("do not start it again"), "{result}");
    assert_eq!(f.sent().len(), 1);
    // an answer for another call is not this call's
    f.harness(|_| vec![Request::AgentStarted { req: "other".into(), address: "a/b".into(), session: String::new(), warning: String::new() }]);
    let result = call("start-agent", start_args());
    assert!(result.starts_with("error: the harness didn't answer"), "{result}");
    assert!(WAITING.waiting().is_none());
}

#[test]
fn a_c_stops_the_wait_never_the_start_and_says_so() {
    let f = fx(true);
    f.harness(|_| {
        microprotocol_util::request_abort();
        Vec::new()
    });
    let result = call("start-agent", start_args());
    assert!(result.starts_with("stopped waiting --- the start itself can't be stopped") && result.contains("check list-agents, and do not start it again"),
            "{result}");
    assert!(!microprotocol_util::abort_requested(), "the ^C is spent");
    assert_eq!(f.sent().len(), 1, "the start is not sent again");
    assert!(WAITING.waiting().is_none());
    // a list is only read: its ^C is the plain interruption
    assert_eq!(call("list-agents", json!({})), "interrupted");
}

#[test]
fn list_agents_lists_them_or_says_there_are_none() {
    let f = fx(true);
    f.harness(|line| vec![Request::Agents { req: req_of(line), agents: vec![
        entry("miha-coder", "miha/miha-coder", "felix"),
        AgentEntry { name: "rev".into(), address: "miha/rev".into(), starter: String::new(), role: Role::new("review"), provider: String::new(),
                     state: AgentState::Idle, started: None, file: Some("docs/notes.md".into()), tier: None, limit: None, stop: None, status: None },
        AgentEntry { name: "nap".into(), address: "miha/nap".into(), starter: String::new(), role: Role::new("review"), provider: String::new(),
                     state: AgentState::Paused, started: None, file: None, tier: None, limit: None, stop: None, status: None }] }]);
    let result = call("list-agents", json!({"microspace": "miha"}));
    // the wire's `paused` reads as `asleep`
    assert_eq!(result, "the agents of microspace miha:\n\
                        - miha-coder (miha/miha-coder): role coding, working, on glm/big, started by felix at 2026-11-19 14:30:00+11:00\n\
                        - rev (miha/rev): role review, idle, file docs/notes.md\n\
                        - nap (miha/nap): role review, asleep");
    assert_eq!(f.sent(), vec![json!({"type": "list-agents", "req": "toolu_1", "microspace": "miha"})]);
    // a limited agent's row says the kind, the account and when it lifts
    let mut limited = entry("lim", "miha/lim", "");
    limited.state = AgentState::Limited;
    limited.provider = String::new();
    limited.started = None;
    limited.limit = Some(microprotocol::limits::LimitSummary { kind: microprotocol::limits::LimitKind::Window, resets_at: Some(1795000000),
                                                               account: Some("work".into()), ..Default::default() });
    let row = super::entries(&[limited.clone()]);
    assert!(row.starts_with("- lim (miha/lim): role coding, limited (window limit, account work, until "), "{row}");
    // the base account, stored as default, is shown as anthropic1
    limited.limit = Some(microprotocol::limits::LimitSummary { kind: microprotocol::limits::LimitKind::Window, account: Some("default".into()),
                                                               ..Default::default() });
    assert_eq!(super::entries(&[limited.clone()]), "- lim (miha/lim): role coding, limited (window limit, account anthropic1)");
    limited.limit = Some(microprotocol::limits::LimitSummary::default());
    assert_eq!(super::entries(&[limited]), "- lim (miha/lim): role coding, limited (other limit)");
    f.harness(|line| vec![Request::Agents { req: req_of(line), agents: vec![] }]);
    assert_eq!(call("list-agents", json!({})), "no agents in this microspace");
    assert_eq!(f.sent(), vec![json!({"type": "list-agents", "req": "toolu_1"})]);
    // a refusal (an unknown microspace) reads as a refused listing, with the harness's detail; an answer that is something else is said so
    f.harness(|line| vec![Request::StartRefused { req: req_of(line), reason: StartRefusal::UnknownMicrospace,
                                                  detail: "the microspaces are arch, miha".into(), active: vec![] }]);
    assert_eq!(call("list-agents", json!({"microspace": "zz"})), "error: no microspace zz in this macrospace: the microspaces are arch, miha");
    f.harness(|line| vec![Request::StartRefused { req: req_of(line), reason: StartRefusal::Other, detail: String::new(), active: vec![] }]);
    assert_eq!(call("list-agents", json!({})), "error: the harness refused the listing");
    f.harness(|line| vec![Request::AgentStarted { req: req_of(line), address: "a/b".into(), session: String::new(), warning: String::new() }]);
    assert_eq!(call("list-agents", json!({})), "error: the harness answered with something else");
    TEST_BUDGET_MS.store(100, Ordering::SeqCst);
    f.harness(|_| Vec::new());
    assert_eq!(call("list-agents", json!({})), "error: the harness didn't answer within 30s");
}

#[test]
fn list_agents_of_all_groups_them_by_microspace() {
    let f = fx(true);
    f.harness(|line| vec![Request::Agents { req: req_of(line), agents: vec![
        entry("comms", "arch/comms", ""), entry("coder", "miha/coder", ""), entry("mgr", "arch/mgr", "")] }]);
    let result = call("list-agents", json!({"microspace": "all"}));
    assert_eq!(f.sent(), vec![json!({"type": "list-agents", "req": "toolu_1", "microspace": "all"})]);
    let lines: Vec<&str> = result.lines().map(|l| l.split(':').next().unwrap()).collect();
    assert_eq!(lines, ["the agents of the macrospace", "microspace arch", "- comms (arch/comms)", "- mgr (arch/mgr)",
                       "microspace miha", "- coder (miha/coder)"], "{result}");
    f.harness(|line| vec![Request::Agents { req: req_of(line), agents: vec![] }]);
    assert_eq!(call("list-agents", json!({"microspace": "all"})), "no agents in the macrospace");
}

/// an inactive agent of `status` (maha's entry for it: no live state)
fn inactive(name: &str, address: &str, status: AgentStatus) -> AgentEntry {
    AgentEntry { state: AgentState::Unknown, started: None, status: Some(status), ..entry(name, address, "arch/comms") }
}

#[test]
fn list_agents_shows_the_inactive_agents_under_their_own_lines() {
    let f = fx(true);
    let mut stopped = inactive("halt", "miha/halt", AgentStatus::StoppedHasMail);
    stopped.stop = Some(Stop { state: StopState::Stopped, by: "felix".into(), ..Default::default() });
    let on_file = AgentEntry { file: Some("docs/notes.md".into()), ..inactive("notes", "miha/notes", AgentStatus::Inactive) };
    // an active agent stopped after its turn keeps its live state: it stays with the active ones
    let mut live_stop = entry("held", "miha/held", "");
    live_stop.state = AgentState::Idle;
    live_stop.status = Some(AgentStatus::Stopped);
    live_stop.stop = Some(Stop { state: StopState::Stopped, by: "felix".into(), ..Default::default() });
    // one a MICA outside this harness runs (maha: no session, state unknown) is active too, elsewhere
    let elsewhere = AgentEntry { state: AgentState::Unknown, started: None, provider: String::new(), status: Some(AgentStatus::ActiveElsewhere),
                                 ..entry("term", "miha/term", "") };
    let agents = vec![entry("coder", "miha/coder", "felix"), live_stop, elsewhere, inactive("rev-1", "miha/rev-1", AgentStatus::Inactive), on_file,
                      inactive("gone", "miha/gone", AgentStatus::Exited), stopped];
    let answer = agents.clone();
    f.harness(move |line| vec![Request::Agents { req: req_of(line), agents: answer.clone() }]);
    assert_eq!(call("list-agents", json!({})), "the agents of this microspace:\n\
        - coder (miha/coder): role coding, working, on glm/big, started by felix at 2026-11-19 14:30:00+11:00\n\
        - held (miha/held): role coding, Stopped (by the user), on glm/big at 2026-11-19 14:30:00+11:00\n\
        - term (miha/term): role coding, Active elsewhere\n\
        inactive (mail wakes each one with its old context, unless it is stopped):\n\
        - rev-1 (miha/rev-1): role coding, Inactive, on glm/big, started by arch/comms\n\
        - gone (miha/gone): role coding, Exited, on glm/big, started by arch/comms\n\
        - halt (miha/halt): role coding, Stopped (has mail) (by the user), on glm/big, started by arch/comms\n\
        inactive on files (mail doesn't wake them):\n\
        - notes (miha/notes): role coding, Inactive, file docs/notes.md, on glm/big, started by arch/comms");
    // under `all`, each microspace's inactive agents follow its active ones
    let mut all = agents;
    all.push(inactive("old", "arch/old", AgentStatus::Failed));
    f.harness(move |line| vec![Request::Agents { req: req_of(line), agents: all.clone() }]);
    let heads: Vec<String> = call("list-agents", json!({"microspace": "all"})).lines().filter(|l| !l.starts_with("- "))
        .map(String::from).collect();
    assert_eq!(heads, ["the agents of the macrospace:", "microspace miha:", "inactive (mail wakes each one with its old context, unless it is stopped):",
                       "inactive on files (mail doesn't wake them):", "microspace arch:",
                       "inactive (mail wakes each one with its old context, unless it is stopped):"]);
}

#[test]
fn an_agent_whose_address_has_no_code_is_grouped_under_no_address() {
    let text = grouped(&[entry("a", "", ""), entry("b", "odd", ""), entry("c", "/c", ""), entry("d", "arch/d", "")]);
    let heads: Vec<&str> = text.lines().filter(|l| !l.starts_with("- ")).collect();
    assert_eq!(heads, ["(no address):", "microspace arch:"], "{text}");
}

#[test]
fn an_answer_nobody_waits_for_is_dropped() {
    let _f = fx(true);
    heard(Request::AgentStarted { req: "late".into(), address: "a/b".into(), session: String::new(), warning: String::new() });
    heard(Request::Agents { req: "late".into(), agents: vec![] });
    heard(Request::StopAnswer { req: "late".into(), ok: true, detail: String::new() });
    heard(Request::Harness { features: vec![], version: String::new(), fenced_links: vec![] }); // not one of ours
    assert!(WAITING.waiting().is_none());
}

#[test]
fn the_stop_tools_follow_list_agents_wherever_starting_agents_is_offered() {
    let f = fx(false);
    let listed = names(&dispatch::model_tools());
    assert!(!listed.iter().any(|n| STOP_TOOLS.contains(&n.as_str())), "not listed without start-agent: {listed:?}");
    f.harness(|_| panic!("nothing goes to the harness"));
    for name in STOP_TOOLS {
        let result = call(name, json!({"agent": "miha/rev"}));
        assert!(result.starts_with(&format!("error: {name} needs FXMacroscope")), "{result}");
    }
    assert!(f.sent().is_empty());
    drop(f);
    // `start-agent` alone lists them: no harness offers it without stopping agents too
    let _f = fx(true);
    let listed = names(&dispatch::model_tools());
    // after list-agents, side by side (the tools placed after list-agents come between)
    let list = listed.iter().position(|n| n == "list-agents").unwrap();
    let stop = listed.iter().position(|n| n == STOP_TOOLS[0]).unwrap();
    assert!(stop > list, "{listed:?}");
    assert_eq!(&listed[stop..stop + 2], STOP_TOOLS);
    let defs = stop_definitions();
    assert!(defs.iter().all(|d| d["function"]["parameters"]["required"] == json!(["agent"])));
    assert!(defs[0]["function"]["description"].as_str().unwrap().contains("your own address is allowed"));
}

#[test]
fn a_stop_and_a_carry_on_send_their_lines_and_report_the_answer() {
    let f = fx_stop();
    f.harness(|line| vec![Request::StopAnswer { req: req_of(line), ok: true, detail: String::new() }]);
    let result = call("stop-agent-after-turn", json!({"agent": "miha/rev"}));
    assert!(result.starts_with("miha/rev stops after its current tool call ends"), "{result}");
    assert_eq!(f.sent(), vec![json!({"type": "stop-after-turn", "req": "toolu_1", "agent": "miha/rev"})]);
    f.harness(|line| vec![Request::StopAnswer { req: req_of(line), ok: true, detail: String::new() }]);
    let result = call("carry-on-agent", json!({"agent": "miha/rev"}));
    assert!(result.starts_with("miha/rev carries on"), "{result}");
    assert_eq!(f.sent(), vec![json!({"type": "carry-on", "req": "toolu_1", "agent": "miha/rev"})]);
    // a refusal says why, with the harness's detail or without one
    f.harness(|line| vec![Request::StopAnswer { req: req_of(line), ok: false, detail: "only its stopper may lift it".into() }]);
    assert_eq!(call("carry-on-agent", json!({"agent": "miha/rev"})),
               "error: the harness refused it --- nothing changed: only its stopper may lift it");
    f.harness(|line| vec![Request::StopAnswer { req: req_of(line), ok: false, detail: String::new() }]);
    assert_eq!(call("stop-agent-after-turn", json!({"agent": "x/y"})), "error: the harness refused it --- nothing changed");
    // no agent: nothing is asked
    f.harness(|_| panic!("nothing goes to the harness"));
    assert!(call("stop-agent-after-turn", json!({})).starts_with("error: stop-agent-after-turn needs `agent`"));
    assert!(f.sent().is_empty());
}

#[test]
fn a_stop_nobody_answers_says_to_check_and_a_c_is_the_plain_interruption() {
    let f = fx_stop();
    TEST_BUDGET_MS.store(100, Ordering::SeqCst);
    f.harness(|_| Vec::new());
    let result = call("stop-agent-after-turn", json!({"agent": "miha/rev"}));
    assert!(result.starts_with("error: the harness didn't answer within 30s") && result.contains("check list-agents"), "{result}");
    assert!(WAITING.waiting().is_none());
    f.harness(|_| {
        microprotocol_util::request_abort();
        Vec::new()
    });
    assert_eq!(call("carry-on-agent", json!({"agent": "miha/rev"})), "interrupted");
    assert!(WAITING.waiting().is_none());
}

#[test]
fn list_agents_says_who_stopped_an_agent_and_which_stop_after_their_turn() {
    let stop = |state, by: &str| Some(Stop { state, by: by.into(), at: "2026-11-29 15:04:05+11:00".into(), ..Default::default() });
    let mut by_agent = entry("a", "miha/a", "");
    by_agent.stop = stop(StopState::Stopped, "arch/comms/2026-11-29-101500+1100");
    let mut by_felix = entry("b", "miha/b", "");
    by_felix.stop = stop(StopState::Stopped, "felix");
    let mut pending = entry("c", "miha/c", "");
    pending.stop = stop(StopState::Pending, "felix");
    let mut odd = entry("d", "miha/d", "");
    odd.stop = stop(StopState::Other, "felix");
    let rows = super::entries(&[by_agent, by_felix, pending, odd]);
    let states: Vec<&str> = rows.lines().map(|r| r.split(", ").nth(1).unwrap()).collect();
    assert_eq!(states, ["stopped (by arch/comms)", "stopped (by the user)", "working (stops after this turn)", "working"]);
    assert_eq!(stopper(""), "someone");
    assert_eq!(stopper("odd"), "odd");
}

#[test]
fn list_agents_names_the_harness_status_and_falls_back_to_the_state_without_one() {
    let stop = |state| Some(Stop { state, by: "felix".into(), at: "2026-12-01 12:30:00+08:00".into(), ..Default::default() });
    let with = |status: AgentStatus, mark: Option<Stop>| {
        let mut e = entry("a", "miha/a", "");
        e.status = Some(status);
        e.stop = mark;
        e
    };
    let mut idle = entry("b", "miha/b", "");
    idle.state = AgentState::Idle;
    idle.status = Some(AgentStatus::Unknown); // a token this build doesn't know: today's words
    let rows = super::entries(&[
        with(AgentStatus::WaitingOnAi, None),
        with(AgentStatus::PausedByPacer, None),
        with(AgentStatus::Exited, None),
        with(AgentStatus::Stopped, stop(StopState::Stopped)),
        with(AgentStatus::StoppedHasMail, stop(StopState::Stopped)),
        with(AgentStatus::Failed, stop(StopState::Stopped)),
        with(AgentStatus::StopsAfterTurn, stop(StopState::Pending)),
        with(AgentStatus::NeedsApproval, stop(StopState::Pending)),
        idle,
    ]);
    let states: Vec<&str> = rows.lines().map(|r| r.split(", ").nth(1).unwrap()).collect();
    assert_eq!(states, ["Waiting on AI", "Paused by pacer", "Exited", "Stopped (by the user)", "Stopped (has mail) (by the user)",
                        "Failed (stopped by the user)", "Stopping after turn", "Needs approval (stops after this turn)", "idle"]);
}

#[test]
fn the_start_wait_outlasts_the_macro_harness_hold_of_a_start_reply() {
    // maha holds a start reply 195 s (114440); this side must wait longer
    assert!(START_WAIT >= Duration::from_secs(195 + 15), "{START_WAIT:?}");
}

#[test]
fn declare_red_alert_is_refused_after_a_turn_no_line_of_the_user_began() {
    let _f = fx_offering(&[HARNESS_FEATURE_RED_ALERT]);
    crate::red_alert::line_began(false); // a mail, a reminder or a starter's task began the turn
    let said = call("declare-red-alert", json!({"topic": "x"}));
    assert!(said.starts_with("error: nothing declared"), "{said}");
}

#[test]
fn declare_red_alert_is_listed_only_when_the_hub_names_the_feature() {
    let defs = |features: &[&str]| { let _f = fx_offering(features); names(&dispatch::model_tools()) };
    assert!(defs(&[HARNESS_FEATURE_START_AGENT, HARNESS_FEATURE_RED_ALERT]).contains(&"declare-red-alert".to_string()));
    assert!(!defs(&[HARNESS_FEATURE_START_AGENT]).contains(&"declare-red-alert".to_string()), "an old hub can't take it");
}
