//! The built-ins' asks: each only as its tool may make it, a line relayed with its own `req` and its answer back
//! whole, a command through today's gate. A stand-in harness (`macro_lines::test_harness`) answers the lines sent

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use microprotocol::ui_events::Request;
use serde_json::{json, Map, Value};

use super::*;
use crate::cores::Session;
use crate::tools::hooks;
use crate::tools::macro_lines::test_harness;
use crate::tools::shells::TEST_BUDGET_MS;
use crate::tools::tests::{ctx, Ctx};

/// a test with the lines sent recorded, and everything back to rest on drop
struct Fx {
    _ctx: Ctx,
    sent: Arc<Mutex<Vec<Value>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        test_harness::clear();
        hooks::clear();
        TEST_BUDGET_MS.store(0, Ordering::SeqCst);
        microprotocol_util::take_abort();
        crate::ui::viewer::reset();
        crate::tools::pacing::set_away(false);
        events::test_record_off();
    }
}

/// the harness offers `pacing`, as FXMacroscope's does
fn offer_pacing() {
    crate::ui::viewer::heard(Request::Harness {
        features: vec![microprotocol::ui_events::HARNESS_FEATURE_PACING.to_string()],
        version: "6.16.0".into(),
        fenced_links: vec![],
    });
}

/// the harness answers each line with what `answer` gives for it
fn fx(answer: impl Fn(&Value) -> Vec<Value> + Send + 'static) -> Fx {
    let f = Fx { _ctx: ctx(), sent: Arc::new(Mutex::new(Vec::new())) };
    let recorded = Arc::clone(&f.sent);
    test_harness::set(move |line| {
        recorded.lock().unwrap().push(line.clone());
        answer(line)
    });
    f
}

/// the ask, made by `tool`'s call
fn ask(tool: &str, kind: AskKind, body: Value) -> Answer {
    events::with_call("toolu_ask", tool, &Map::new(), true, || answer(tool, kind, body, None))
}

#[test]
fn a_line_goes_out_with_its_own_req_and_its_answer_comes_back_whole() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "line": line["type"], "ok": true, "detail": "slept"})]);
    let (ok, body) = ask("agent-sleep", AskKind::Line, json!({"type": "pause", "agent": "notes"}));
    assert!(ok, "{body}");
    assert_eq!(body["detail"], "slept");
    let sent = f.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["type"], "pause");
    assert_eq!(sent[0]["agent"], "notes");
    // the req is the call's own, and the answer carried it back
    assert_eq!(sent[0]["req"], "toolu_ask");
    assert_eq!(body["req"], "toolu_ask");
    // nothing is left waiting
    assert!(lines().is_empty());
}

#[test]
fn an_ask_its_tool_may_not_make_is_refused_and_never_sent() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    for (tool, kind, body) in [
        ("agent-wake", AskKind::Line, json!({"type": "pause"})),                // another tool's line
        ("agent-wake", AskKind::Line, json!({"agent": "notes"})),               // a line with no type
        ("read-file", AskKind::Line, json!({"type": "list-agents"})),           // a tool that asks nothing
        ("set-progress", AskKind::Human, json!({"request": "?"})),              // another kind
        ("agent-rename", AskKind::Command, json!({"command": "agent-delete"})), // another command
        ("agent-sleep", AskKind::Command, json!({"command": "agent-sleep"})),   // a macro command is no command
        ("ask-human", AskKind::Unknown, json!({})),
        ("ask-human", AskKind::YesNo, json!({"question": "?"})),                // another tool's kind
        ("ask-yes-no", AskKind::Human, json!({"request": "?"})),                // ask-yes-no asks only its own kind
    ] {
        let (ok, why) = ask(tool, kind, body.clone());
        assert!(!ok, "{tool} {body}");
        assert!(why.as_str().is_some_and(|w| w.starts_with("refused")), "{tool} {body}: {why}");
    }
    assert!(f.sent.lock().unwrap().is_empty());
}

#[test]
fn a_silent_harness_ends_only_the_wait() {
    let f = fx(|_| vec![]);
    TEST_BUDGET_MS.store(100, Ordering::SeqCst);
    let (ok, why) = ask("list-agents", AskKind::Line, json!({"type": "list-agents"}));
    assert!(!ok);
    assert!(why.as_str().is_some_and(|w| w.contains("didn't answer") && w.contains("may still be done")), "{why}");
    assert_eq!(f.sent.lock().unwrap().len(), 1);
    assert!(lines().is_empty());
}

#[test]
fn an_answer_reaches_only_the_line_waiting_for_it() {
    let f = fx(|_| vec![]);
    assert!(!heard(&json!({"type": "tool-answer", "req": "toolu_waiting"})), "nothing waits yet");
    let asking = std::thread::spawn(|| {
        events::with_call("toolu_waiting", "list-agents", &Map::new(), true, || {
            answer("list-agents", AskKind::Line, json!({"type": "list-agents"}), None)
        })
    });
    while f.sent.lock().unwrap().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // another call's answer is handed on, not taken
    assert!(!heard(&json!({"type": "tool-answer", "req": "toolu_other"})));
    assert!(!heard_request(&Request::Agents { req: "toolu_other".into(), agents: vec![] }));
    // a command to this harness is never an answer, whatever its req: the caller runs it as today
    assert!(!heard_request(&Request::RenameAgent { req: "toolu_waiting".into(), name: "x".into() }));
    // a request answering this line, by its req, reaches it as its JSON
    assert!(heard_request(&Request::Agents { req: "toolu_waiting".into(), agents: vec![] }));
    let (ok, body) = asking.join().unwrap();
    assert!(ok);
    assert_eq!(body["type"], "agents");
    assert_eq!(body["req"], "toolu_waiting");
    assert!(lines().is_empty());
}

/// the human's y/N answers in turn, from `verdicts` (None: the gate ended); the prompts asked are recorded
fn gate_answers(verdicts: Vec<Option<bool>>) -> Arc<Mutex<Vec<String>>> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let mut verdicts = verdicts.into_iter();
    *hooks::GATE.lock().unwrap() = Some(Box::new(move |command: &str, _: &str| {
        seen.lock().unwrap().push(command.to_string());
        match verdicts.next().flatten() {
            Some(approved) => Ok((approved, String::new())),
            None => Err(Interrupted),
        }
    }));
    asked
}

#[test]
fn a_gated_line_asks_the_human_every_time_and_a_no_sends_nothing() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    offer_pacing();
    let asked = gate_answers(vec![Some(false), Some(false), None, Some(true), Some(true)]);
    let pacing = json!({"type": "pacing-set", "policy": "finish"});
    let nominate = json!({"type": "nominate", "agent": "notes"});
    // declined, or the gate ended: refused, and nothing sent
    for (tool, body) in [("set-pacing", &pacing), ("mail-recipient", &nominate), ("set-pacing", &pacing)] {
        let (ok, why) = ask(tool, AskKind::Line, body.clone());
        assert!(!ok, "{tool}: {why}");
        assert!(why.as_str().is_some_and(|w| crate::tools::is_declined(w) || w.starts_with("interrupted")), "{tool}: {why}");
    }
    assert!(f.sent.lock().unwrap().is_empty());
    // approved: sent; and the next ask is asked again (no pass)
    for (tool, body) in [("set-pacing", &pacing), ("set-pacing", &pacing)] {
        let (ok, said) = ask(tool, AskKind::Line, body.clone());
        assert!(ok, "{tool}: {said}");
    }
    assert_eq!(f.sent.lock().unwrap().len(), 2);
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 5, "{asked:?}");
    assert_eq!(asked[0], "set-pacing: policy finish", "{asked:?}");
    assert!(asked[1].starts_with("mail-recipient --- nominate") && asked[1].contains("notes"), "{asked:?}");
}

/// 113452: the y/N's subject for a relayed `set-pacing` is the one the macro harness takes as the approval (maha's
/// `pacing_yes_given`), word for word: `set-pacing: ` and the change as `set-pacing`'s own call says it
#[test]
fn a_relayed_set_pacing_asks_with_the_subject_the_macro_harness_approves() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    offer_pacing();
    let asked = gate_answers(vec![Some(true), Some(true), Some(true), Some(true)]);
    for change in [json!({"override": "maximum", "for": "reset"}), json!({"override": "economy", "for": "30m"}),
                   json!({"policy": "finish"}), json!({"back": true})] {
        let mut line = json!({"type": "pacing-set"});
        line.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let (ok, said) = ask("set-pacing", AskKind::Line, line);
        assert!(ok, "{said}");
    }
    assert_eq!(*asked.lock().unwrap(), ["set-pacing: override maximum for reset", "set-pacing: override economy for 30m",
                                        "set-pacing: policy finish", "set-pacing: back to the policy"]);
    assert_eq!(f.sent.lock().unwrap().len(), 4);
}

/// a relayed `set-pacing` that is not one known change is refused before the human is asked, and nothing is sent
#[test]
fn a_relayed_set_pacing_that_is_no_known_change_is_refused_unasked() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    offer_pacing();
    let asked = gate_answers(vec![Some(true)]);
    let (ok, why) = ask("set-pacing", AskKind::Line, json!({"type": "pacing-set", "policy": "finish", "back": true}));
    assert!(!ok);
    assert!(why.as_str().is_some_and(|w| w.starts_with("error:") && w.ends_with("nothing changed")), "{why}");
    assert!(asked.lock().unwrap().is_empty());
    assert!(f.sent.lock().unwrap().is_empty());
}

#[test]
fn a_relayed_set_pacing_is_refused_unasked_while_away_or_without_the_pacer() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    let asked = gate_answers(vec![]);
    let pacing = json!({"type": "pacing-set", "policy": "finish"});
    // no pacer offered: today's text, nobody asked, nothing sent
    let (ok, why) = ask("set-pacing", AskKind::Line, pacing.clone());
    assert!(!ok);
    assert!(why.as_str().is_some_and(|w| w.contains("needs FXMacroscope")), "{why}");
    // offered, but the human is away: the same
    offer_pacing();
    crate::tools::pacing::set_away(true);
    let (ok, why) = ask("set-pacing", AskKind::Line, pacing);
    assert!(!ok);
    assert!(why.as_str().is_some_and(|w| w.contains("away")), "{why}");
    assert!(asked.lock().unwrap().is_empty());
    assert!(f.sent.lock().unwrap().is_empty());
}

#[test]
fn a_tier_start_gets_the_config_s_pair_and_a_tier_it_doesn_t_map_is_refused_and_not_sent() {
    let f = fx(|line| vec![json!({"type": "agent-started", "req": line["req"], "address": "miha/rev-one"})]);
    let asked = gate_answers(vec![]);
    let start = |tier: &str, provider: &str| json!({"type": "start-agent", "name": "Rev One", "role": "review", "task": "t",
                                                  "tier": tier, "provider": provider, "model": ""});
    let large = |tier: &str| if tier == "large" { Ok(("claude-code".to_string(), "opus".to_string())) } else { Err(format!("no tier {tier:?}")) };
    // under a tier the pair is the config's, whatever came
    let filled = fill_tier("start-agent", start("large", "glm"), &large).unwrap();
    assert_eq!((filled["provider"].clone(), filled["model"].clone(), filled["tier"].clone()), (json!("claude-code"), json!("opus"), json!("large")));
    // no tier, or another tool's line: as it came
    assert_eq!(fill_tier("start-agent", start("", "glm"), &large).unwrap(), start("", "glm"));
    let pause = json!({"type": "pause", "agent": "notes", "tier": "large"});
    assert_eq!(fill_tier("agent-sleep", pause.clone(), &large).unwrap(), pause);
    // the config's pair, as `tier_pair` finds it
    let model_of = |p: &str| (p == "claude-code").then(|| "opus".to_string());
    assert_eq!(pair_under_tier(&|| "claude-code".to_string(), &model_of), Ok(("claude-code".into(), "opus".into())));
    assert_eq!(pair_under_tier(&|| "glm".to_string(), &model_of), Err("glm".to_string()));
    let some = |s: &str| Some(s.to_string());
    assert_eq!(tier_pair(None, &some("glm"), &some("big")), Ok(("glm".into(), "big".into())));
    // a tier the test config maps nothing for: start-refused, bad-model, naming the tier; nothing sent, nobody asked
    let (ok, body) = ask("start-agent", AskKind::Line, start("nonesuch", ""));
    assert!(ok, "{body}");
    assert_eq!((body["type"].clone(), body["reason"].clone()), (json!("start-refused"), json!("bad-model")), "{body}");
    assert!(body["detail"].as_str().is_some_and(|d| d.contains("maps the tier \"nonesuch\"")), "{body}");
    assert!(serde_json::from_value::<Request>(body).is_ok(), "the answer is the wire's own start-refused");
    assert!(f.sent.lock().unwrap().is_empty());
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn each_relayed_line_shows_its_tool_s_banner_and_narration() {
    let _f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    let _asked = gate_answers(vec![Some(false)]);
    events::test_record_on();
    let start = json!({"type": "start-agent", "name": "Rev One", "role": "review", "task": "t", "provider": "glm", "model": "big"});
    ask("start-agent", AskKind::Line, start);
    ask("list-agents", AskKind::Line, json!({"type": "list-agents", "microspace": "all"}));
    ask("stop-agent-after-turn", AskKind::Line, json!({"type": "stop-after-turn", "agent": "mitp/helper"}));
    ask("carry-on-agent", AskKind::Line, json!({"type": "carry-on", "agent": "mitp/helper"}));
    ask("agent-sleep", AskKind::Line, json!({"type": "pause", "agent": "notes"}));
    ask("mail-recipient", AskKind::Line, json!({"type": "nominate", "agent": "notes"}));
    let recorded = events::test_recorded();
    let banners: Vec<(String, String, String)> = recorded.iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|b| b["type"] == "tool-banner")
        .map(|b| (b["name"].as_str().unwrap_or_default().into(), b["args"].as_str().unwrap_or_default().into(),
                  b["attention"].as_str().unwrap_or_default().into()))
        .collect();
    let plain = |name: &str, args: &str| (name.to_string(), args.to_string(), "plain".to_string());
    assert_eq!(banners, [plain("START AGENT", "Rev One in this microspace"), plain("LIST AGENTS", "the macrospace"),
                         plain("STOP AGENT AFTER TURN", "mitp/helper"), plain("CARRY ON AGENT", "mitp/helper"),
                         plain("SLASH TOOL", r#"pause {"agent":"notes"}"#),
                         ("SLASH TOOL".to_string(), r#"nominate {"agent":"notes"}"#.to_string(), "stop".to_string())]);
    for narration in ["starts agent Rev One (review, glm/big) in this microspace", "lists the agents of the macrospace",
                      "stops mitp/helper after its current tool call", "lets mitp/helper carry on", r#"asks to run agent-sleep: pause {"agent":"notes"}"#,
                      r#"asks to run mail-recipient: nominate {"agent":"notes"}"#] {
        assert!(recorded.iter().any(|l| l == narration), "{narration}: {recorded:?}");
    }
}

#[test]
fn an_ungated_line_raises_no_prompt() {
    let f = fx(|line| vec![json!({"type": "tool-answer", "req": line["req"], "ok": true})]);
    let asked = gate_answers(vec![]);
    assert!(ask("list-agents", AskKind::Line, json!({"type": "list-agents"})).0);
    assert!(ask("agent-sleep", AskKind::Line, json!({"type": "pause", "agent": "notes"})).0);
    assert!(asked.lock().unwrap().is_empty());
    assert_eq!(f.sent.lock().unwrap().len(), 2);
    // which lines are gated: set-pacing's and the Approve-gated macro commands'
    let gated: Vec<&str> = microprotocol::tool_ask::TOOL_ASKS.iter().map(|(tool, _, _)| *tool).filter(|t| gated_line(t)).collect();
    assert_eq!(gated, ["set-pacing", "microspace-new", "mail-recipient", "agent-relink", "mail-mover-restart", "resume-start"]);
}

#[test]
fn a_command_runs_through_today_s_gate_and_needs_the_session() {
    let _f = fx(|_| vec![]);
    crate::tools::set_slash_live(true);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    *hooks::GATE.lock().unwrap() = Some(Box::new(move |command: &str, _: &str| {
        seen.lock().unwrap().push(command.to_string());
        Ok((false, "not tonight".to_string()))
    }));
    let body = json!({"command": "agent-rename", "arguments": {"target": "current", "name": "reading-news"}});
    // without the session: not run, and nobody asked
    let (ok, why) = ask("agent-rename", AskKind::Command, body.clone());
    assert!(!ok);
    assert!(why.as_str().is_some_and(|w| w.contains("needs the session")), "{why}");
    assert!(asked.lock().unwrap().is_empty());
    // with it: the human is asked, as for the agent's own call, and the decline is the answer
    let mut session = Session::default();
    let (ok, said) = events::with_call("toolu_ask", "agent-rename", &Map::new(), true, || {
        answer("agent-rename", AskKind::Command, body, Some(&mut session))
    });
    assert!(!ok, "{said}");
    assert!(said.as_str().is_some_and(crate::tools::is_declined), "{said}");
    assert_eq!(asked.lock().unwrap().len(), 1);
}

#[test]
fn the_line_wait_outlasts_the_macro_harness_hold_of_a_start_reply() {
    // maha holds a start reply 195 s (114440); a relayed start-agent line must wait longer
    assert!(LINE_WAIT >= Duration::from_secs(195 + 15), "{LINE_WAIT:?}");
}
