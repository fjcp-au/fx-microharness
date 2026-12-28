//! The macro harness's agent lines through their tools and typed commands: a stand-in harness (`test_harness`)
//! answers the lines sent, and the features the `harness` line names decide which tools are listed.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use microprotocol::ui_events::{Request, HARNESS_FEATURE_SHELLS};
use serde_json::{json, Map, Value};

use super::*;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::shells::TEST_BUDGET_MS;
use crate::tools::tests::{ctx, Ctx};

/// a test whose harness offers `features`, with the lines sent recorded, and everything back to rest on drop
struct Fx {
    ctx: Ctx,
    sent: Arc<Mutex<Vec<Value>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        test_harness::clear();
        crate::ui::viewer::reset();
        TEST_BUDGET_MS.store(0, Ordering::SeqCst);
        microprotocol_util::take_abort();
    }
}

fn fx(features: &[&str]) -> Fx {
    let ctx = ctx();
    let mut all = vec![HARNESS_FEATURE_SHELLS.to_string()];
    all.extend(features.iter().map(|f| f.to_string()));
    crate::ui::viewer::heard(Request::Harness { features: all, version: "1.200.0".into(), fenced_links: vec![] });
    crate::tools::set_slash_live(true);
    let f = Fx { ctx, sent: Arc::new(Mutex::new(Vec::new())) };
    // the harness answers each line ok, with its type as the detail
    f.answer_with(|line| {
        vec![json!({"type": "tool-answer", "req": line["req"], "line": line["type"], "ok": true,
                    "detail": format!("did {}", line["type"].as_str().unwrap())})]
    });
    f
}

impl Fx {
    /// the lines sent, each without its `req` (a call's own id, never empty)
    fn sent(&self) -> Vec<Value> {
        self.sent.lock().unwrap().iter().map(|l| {
            let mut l = l.clone();
            assert!(l["req"].as_str().is_some_and(|r| !r.is_empty()), "{l}");
            l.as_object_mut().unwrap().remove("req");
            l
        }).collect()
    }

    /// the harness answers each line with what `answer` gives for it
    fn answer_with(&self, answer: impl Fn(&Value) -> Vec<Value> + Send + 'static) {
        let recorded = Arc::clone(&self.sent);
        test_harness::set(move |line| {
            recorded.lock().unwrap().push(line.clone());
            answer(line)
        });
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

/// the command typed, as the slash tools' runner runs it (no gate: the human's own line)
fn typed(line: &str) -> String {
    events::with_call("toolu_1", "typed", &Map::new(), true, || crate::ui::slash_commands::run_for_tool(line, &mut Session::default()))
}

fn listed() -> Vec<String> {
    dispatch::model_tools().iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect()
}

#[test]
fn each_tool_is_listed_only_when_the_harness_offers_its_line() {
    let f = fx(&[]);
    let names = listed();
    for (command, _, _) in COMMANDS {
        assert!(!names.iter().any(|n| n == command), "{command} listed with no feature");
    }
    drop(f);
    let _f = fx(&["line-pause", "line-repair"]);
    let names = listed();
    for shown in ["agent-sleep", "agent-sleep-idle", "agent-relink"] {
        assert!(names.iter().any(|n| n == shown), "{shown} not listed");
    }
    for hidden in ["agent-wake", "microspace-list", "mail-deliver"] {
        assert!(!names.iter().any(|n| n == hidden), "{hidden} listed");
    }
}

#[test]
fn scratch_move_is_gone_even_where_a_harness_offers_its_line() {
    let f = fx(&["line-scratch-move"]);
    f.ctx.gate(true);
    assert!(!is_macro_command("scratch-move"));
    assert!(!listed().iter().any(|n| n == "scratch-move"));
    assert!(!typed("/scratch-move tools").contains("did scratch-move"));
    assert!(f.sent().is_empty());
}

#[test]
fn a_command_the_harness_does_not_offer_says_it_needs_fxmacroscope_and_sends_nothing() {
    let f = fx(&["line-pause"]);
    f.ctx.gate(true);
    let said = typed("/agent-wake arch/comms");
    assert!(said.contains("/agent-wake needs FXMacroscope"), "{said}");
    drop(f);
    // listed under line-repair, but a relink with a file needs line-relink
    let f = fx(&["line-repair"]);
    f.ctx.gate(true);
    let said = typed("/agent-relink comms notes.md");
    assert!(said.contains("doesn't offer `relink`"), "{said}");
    assert!(f.sent().is_empty());
}

#[test]
fn each_tool_sends_its_line() {
    let f = fx(&["line-microspaces", "line-make-microspace", "line-pause", "line-unpause", "line-archive-conversation", "line-nominate",
                 "line-relink", "line-repair", "line-mover-deliver", "line-mover-restart", "line-resume-go", "resume-go-all"]);
    f.ctx.gate(true);
    let calls = [
        ("microspace-list", json!({}), json!({"type": "microspaces"})),
        ("microspace-new", json!({"folder": "tools/fx-new", "mail": "new"}),
         json!({"type": "make-microspace", "location": "tools/fx-new", "address": "new"})),
        ("microspace-new", json!({"folder": "tools/fx-other"}), json!({"type": "make-microspace", "location": "tools/fx-other"})),
        ("agent-sleep", json!({}), json!({"type": "pause"})),
        ("agent-sleep", json!({"agent": "arch/comms"}), json!({"type": "pause", "agent": "arch/comms"})),
        ("agent-sleep-idle", json!({"microspace": "arch"}), json!({"type": "pause", "idle": true, "microspace": "arch"})),
        ("agent-wake", json!({"agent": "comms"}), json!({"type": "unpause", "agent": "comms"})),
        ("agent-archive", json!({"agent": "whipcracker"}), json!({"type": "archive-conversation", "agent": "whipcracker"})),
        ("mail-recipient", json!({}), json!({"type": "nominate"})),
        ("agent-relink", json!({"agent": "comms", "file": "docs/a.md"}), json!({"type": "relink", "agent": "comms", "path": "docs/a.md"})),
        ("agent-relink", json!({"agent": "comms"}), json!({"type": "repair", "agent": "comms"})),
        ("mail-deliver", json!({}), json!({"type": "mover-deliver"})),
        ("mail-mover-restart", json!({}), json!({"type": "mover-restart"})),
        ("resume-start", json!({"agent": "arch/comms"}), json!({"type": "resume-go", "agent": "arch/comms"})),
        ("resume-start", json!({}), json!({"type": "resume-go", "all": true})),
    ];
    for (name, args, line) in calls {
        f.sent.lock().unwrap().clear();
        let said = call(name, args);
        let kind = line["type"].as_str().unwrap().to_string();
        assert_eq!(f.sent(), vec![line], "{name}");
        assert!(said.contains(&format!("[/{name}: did {kind}]")), "{name}: {said}");
    }
}

#[test]
fn the_gates_follow_the_design() {
    let f = fx(&["line-pause", "line-unpause", "line-archive-conversation", "line-mover-deliver", "line-mover-restart", "line-nominate"]);
    f.ctx.gate(false);
    for (name, args) in [("agent-sleep", json!({})), ("agent-wake", json!({"agent": "comms"})),
                         ("agent-archive", json!({"agent": "comms"})), ("mail-deliver", json!({}))] {
        let said = call(name, args);
        assert!(said.contains(&format!("[/{name}: did")), "{name}: {said}");
    }
    assert!(f.ctx.prompt_subjects().is_empty(), "{:?}", f.ctx.prompt_subjects());
    for name in ["mail-mover-restart", "mail-recipient"] {
        let said = call(name, json!({}));
        assert!(said.contains("declined"), "{name}: {said}");
    }
    assert_eq!(f.ctx.prompt_subjects().len(), 2);
    assert_eq!(f.sent().len(), 4);
}

#[test]
fn resume_start_asks_human_every_call_and_an_all_needs_the_harness_to_offer_it() {
    // 040056: the tool is gated approve; a harness without `resume-go-all` would read `all` as a bare go, so none is sent
    let f = fx(&["line-resume-go"]);
    f.ctx.gate(false);
    let said = call("resume-start", json!({"agent": "comms"}));
    assert!(said.contains("declined"), "{said}");
    assert_eq!(f.ctx.prompt_subjects().len(), 1);
    assert!(f.sent().is_empty());
    f.ctx.gate(true);
    let said = call("resume-start", json!({}));
    assert!(said.contains("resume-go-all"), "{said}");
    assert!(f.sent().is_empty(), "no line, since an older harness would read it as a bare go");
    let said = call("resume-start", json!({"agent": "comms"}));
    assert!(said.contains("[/resume-start: did resume-go]"), "{said}");
    assert_eq!(f.sent(), vec![json!({"type": "resume-go", "agent": "comms"})]);
    assert!(typed("/resume-start a b").contains("takes at most 1 word"));
}

#[test]
fn an_idle_pause_says_who_slept_and_who_stayed_awake() {
    let f = fx(&["line-pause"]);
    f.answer_with(|line| {
        vec![json!({"type": "tool-answer", "req": line["req"], "line": "pause", "ok": true, "detail": "1 going to sleep, 1 left awake",
                    "result": {"paused": ["arch/a"], "awake": [{"agent": "arch/b", "why": "mid-turn"}]}})]
    });
    let said = call("agent-sleep-idle", json!({}));
    assert!(said.contains("[/agent-sleep-idle: 1 going to sleep, 1 left awake\n  going to sleep: arch/a\n  left awake: arch/b: mid-turn]"),
            "{said}");
}

#[test]
fn a_refusal_and_a_silence_are_said() {
    let f = fx(&["line-unpause"]);
    f.answer_with(|line| vec![json!({"type": "tool-answer", "req": line["req"], "line": "unpause", "ok": false, "detail": "no agent x"})]);
    let said = call("agent-wake", json!({"agent": "x"}));
    assert!(said.contains("[ERROR: /agent-wake refused: no agent x]"), "{said}");
    // an answer to some other call is not this one's
    TEST_BUDGET_MS.store(100, Ordering::SeqCst);
    f.answer_with(|_| vec![json!({"type": "tool-answer", "req": "someone-else", "line": "unpause", "ok": true, "detail": "x"})]);
    let said = call("agent-wake", json!({"agent": "x"}));
    assert!(said.contains("[ERROR: the harness didn't answer /agent-wake"), "{said}");
}

#[test]
fn a_ctrl_c_while_waiting_stops_only_the_wait() {
    let f = fx(&["line-unpause"]);
    // the harness hears the line, then ^C comes before its answer
    f.answer_with(|_| {
        microprotocol_util::request_abort();
        vec![]
    });
    let said = call("agent-wake", json!({"agent": "x"}));
    assert!(said.contains("[interrupted: /agent-wake may still be done]"), "{said}");
    assert!(!microprotocol_util::abort_requested(), "the ^C is spent on the wait");
    assert!(WAITING.waiting().is_none(), "nothing waits after it");
    // the late answer finds no one waiting, and is dropped
    let req = f.sent.lock().unwrap()[0]["req"].clone();
    heard(json!({"type": "tool-answer", "req": req, "ok": true}));
}

#[test]
fn the_typed_forms_take_their_flags_and_refuse_bad_words() {
    let f = fx(&["line-make-microspace", "line-unpause", "line-microspaces", "line-archive-conversation"]);
    f.ctx.gate(true);
    typed("/microspace-new --mail fx tools/fx");
    assert_eq!(f.sent(), vec![json!({"type": "make-microspace", "location": "tools/fx", "address": "fx"})]);
    for (line, why) in [("/microspace-new", "name the folder"), ("/microspace-new x --mail", "--mail needs a value"),
                        ("/microspace-new x --name y", "no flag --name"), ("/agent-wake", "name the agent"), ("/agent-archive", "name the agent"),
                        ("/agent-archive a b", "takes at most 1 word"),
                        ("/microspace-list extra", "takes at most 0 words")] {
        let said = typed(line);
        assert!(said.contains(why) && said.contains("usage: /"), "{line}: {said}");
    }
}

#[test]
fn a_tool_answer_for_no_waiting_command_is_dropped() {
    let _f = fx(&[]);
    heard(json!({"type": "tool-answer", "req": "nobody", "ok": true}));
    heard(json!({"type": "tool-answer"}));
}

#[test]
fn the_line_goes_out_as_its_own_json() {
    let line = json!({"type": "pause", "req": "r1", "idle": true});
    assert_eq!(events::to_wire_line(&Event::HarnessLine { line: line.clone() }), line.to_string());
}

#[test]
fn a_named_field_is_one_word() {
    let f = fx(&["line-make-microspace"]);
    f.ctx.gate(true);
    let said = call("microspace-new", json!({"folder": "x", "mail": "two words"}));
    assert!(said.contains("`mail` is one word"), "{said}");
    assert!(f.sent().is_empty());
}

// --- restarting another agent (051354) ------------------------------------------------------------

/// a harness that answers `restart-agent` with "needs approval" until a line carries `approved: true`
fn needs_approval(f: &Fx, running: Value) {
    f.answer_with(move |line| {
        let answer = if line["approved"] == json!(true) {
            json!({"type": "tool-answer", "req": line["req"], "line": "restart-agent", "ok": true, "detail": "restarted comms"})
        } else {
            json!({"type": "tool-answer", "req": line["req"], "line": "restart-agent", "ok": false, "detail": "needs approval",
                   "result": {"needs": "approval", "running": running}})
        };
        vec![answer]
    });
}

#[test]
fn parsing_the_restart_words_takes_leading_flags_and_keeps_the_reason() {
    let words = |s: &str| Restart::parse(&s.split_whitespace().collect::<Vec<_>>()).unwrap();
    assert_eq!(words("stuck on a gate"), Restart { agent: None, force: false, reason: "stuck on a gate".into() });
    assert_eq!(words("--agent arch/comms --force lost approval"),
               Restart { agent: Some("arch/comms".into()), force: true, reason: "lost approval".into() });
    assert_eq!(words("--agent comms").reason, "");
    assert_eq!(words("why --force").reason, "why --force", "a flag after the reason is part of it");
    assert!(Restart::parse(&["--agent"]).is_err());
    assert!(Restart::parse(&["--agent", "--force"]).is_err());
}

#[test]
fn a_child_restart_sends_one_line_and_asks_no_y_n() {
    let f = fx(&["line-restart-agent"]);
    f.ctx.gate(true);
    let said = call("agent-restart", json!({"agent": "comms", "reason": "stuck"}));
    assert!(said.contains("[/agent-restart: did restart-agent]"), "{said}");
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "comms", "reason": "stuck"})]);
    assert!(f.ctx.prompt_subjects().is_empty(), "no y/N for an answer that restarted it");
}

#[test]
fn force_goes_on_the_line() {
    let f = fx(&["line-restart-agent"]);
    call("agent-restart", json!({"agent": "arch/comms", "force": true}));
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "arch/comms", "force": true})]);
}

#[test]
fn a_non_child_asks_the_y_n_then_sends_again_with_approved() {
    let f = fx(&["line-restart-agent"]);
    needs_approval(&f, json!(["cargo test"]));
    f.ctx.gate(true);
    let said = call("agent-restart", json!({"agent": "comms"}));
    assert!(said.contains("restarted comms"), "{said}");
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "comms"}),
                              json!({"type": "restart-agent", "agent": "comms", "approved": true})]);
    assert_eq!(f.ctx.prompt_subjects(), vec!["agent-restart --- /agent-restart comms".to_string()]);
}

#[test]
fn a_no_sends_nothing_more_and_says_declined() {
    let f = fx(&["line-restart-agent"]);
    needs_approval(&f, json!([]));
    f.ctx.gate(false);
    let said = call("agent-restart", json!({"agent": "comms"}));
    assert!(said.contains("declined"), "{said}");
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "comms"})]);
}

#[test]
fn a_model_cannot_set_approved() {
    // the tool has no such field: a model's `approved` is dropped before the line is built, and the first line never has it
    let f = fx(&["line-restart-agent"]);
    needs_approval(&f, json!([]));
    f.ctx.gate(false);
    call("agent-restart", json!({"agent": "comms", "approved": true}));
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "comms"})], "approved is only the y/N's to set");
    assert!(!crate::tools::slash_tools::tool_fields("agent-restart").contains(&"approved"));
}

#[test]
fn a_reason_is_never_read_as_flags() {
    let f = fx(&["line-restart-agent"]);
    needs_approval(&f, json!([]));
    // no agent: a reason of flags is refused, and no line goes to the macro harness
    let said = call("agent-restart", json!({"reason": "--agent comms --force"}));
    assert!(format!("{said:?}").contains("may not start with"), "{said:?}");
    assert!(f.sent().is_empty(), "{:?}", f.sent());
    // an agent: a reason of `--force` is refused too, so force stays off
    call("agent-restart", json!({"agent": "comms", "reason": "--force"}));
    assert!(f.sent().is_empty(), "{:?}", f.sent());
}

#[test]
fn alices_typed_restart_counts_as_his_yes() {
    let f = fx(&["line-restart-agent"]);
    needs_approval(&f, json!(["cargo test"]));
    // `run_for_tool` queues every `/agent-restart`; the typed path is `handle`
    let (_, said) = events::intercept(|| crate::ui::slash_commands::handle("/agent-restart --agent comms stuck", &mut Session::default()));
    assert!(said.contains("stopping its running commands: cargo test") && said.contains("restarted comms"), "{said}");
    assert_eq!(f.sent(), vec![json!({"type": "restart-agent", "agent": "comms", "reason": "stuck"}),
                              json!({"type": "restart-agent", "agent": "comms", "reason": "stuck", "approved": true})]);
}

#[test]
fn a_refusal_is_said_and_without_the_feature_nothing_is_sent() {
    let f = fx(&["line-restart-agent"]);
    f.answer_with(|line| vec![json!({"type": "tool-answer", "req": line["req"], "line": "restart-agent", "ok": false,
                                     "detail": "comms isn't running: mail starts it"})]);
    let said = call("agent-restart", json!({"agent": "comms"}));
    assert!(said.contains("refused: comms isn't running"), "{said}");
    drop(f);
    let f = fx(&[]);
    let said = call("agent-restart", json!({"agent": "comms"}));
    assert!(said.contains("needs FXMacroscope"), "{said}");
    assert!(f.sent().is_empty());
}

#[test]
fn no_agent_is_the_agents_own_restart_and_sends_no_line() {
    let f = fx(&["line-restart-agent"]);
    let said = call("agent-restart", json!({"reason": "new release"}));
    assert!(!said.contains("restart-agent"), "{said}");
    assert!(f.sent().is_empty());
}
