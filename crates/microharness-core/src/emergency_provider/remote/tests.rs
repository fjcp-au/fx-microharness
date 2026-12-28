use super::*;

fn result(agent: &str, outcome: Outcome, detail: &str) -> AgentResult {
    AgentResult { agent: agent.into(), outcome, detail: detail.into(), ..Default::default() }
}

#[test]
fn all_alone_is_everyone_and_names_are_names() {
    assert_eq!(scope_of(&["all"]), Ok(Scope::everyone()));
    assert_eq!(scope_of(&["ALL"]), Ok(Scope::everyone()));
    assert_eq!(scope_of(&["a", "b/c"]), Ok(Scope::of(&["a", "b/c"])));
}

#[test]
fn all_beside_names_is_refused() {
    assert!(scope_of(&["all", "a"]).unwrap_err().contains("stands alone"));
    assert!(scope_of(&["all", "all"]).is_err());
}

#[test]
fn a_report_has_a_line_for_each_agent_and_the_worst_sets_the_severity() {
    let mut switched = result("arch/one", Outcome::Switched, "");
    switched.model = Some(microprotocol::emergency_provider::ModelChange { from: "a (x)".into(), to: "b (y)".into() });
    let (text, severity) = report(true, &[switched.clone(), result("arch/two", Outcome::Already, "")], "");
    assert_eq!(severity, Severity::Info);
    assert!(text.contains("arch/one: switched to the emergency provider (a (x) -> b (y))"), "{text}");
    assert!(text.contains("arch/two: already on the emergency provider"), "{text}");
    let (text, severity) = report(false, &[switched, result("arch/two", Outcome::Already, ""), result("arch/three", Outcome::Refused, "a session runs it")], "");
    assert_eq!(severity, Severity::Warning);
    assert!(text.contains("arch/one: switched back") && text.contains("arch/two: was not switched"), "{text}");
    assert!(text.contains("arch/three: left as it was: a session runs it"), "{text}");
    let (text, _) = report(true, &[result("arch/four", Outcome::NotSwitched, "")], "");
    assert!(text.contains("left as it was: no reason given"), "{text}");
}

#[test]
fn no_results_is_an_error_with_the_harness_s_words() {
    let (text, severity) = report(true, &[], "no such agent: zz");
    assert_eq!((text.as_str(), severity), ("[ERROR: no such agent: zz]", Severity::Error));
    assert!(report(true, &[], "").0.contains("switched no agent"));
}

#[test]
fn an_answer_reaches_only_the_call_waiting_for_it() {
    let answer = |req: &str| Request::EmergencyResult { req: req.into(), results: vec![result("a", Outcome::Switched, "")], detail: String::new() };
    let asked = WAITING.ask("req-1", Duration::from_millis(200), || {
        heard(answer("other")); // another call's: dropped
        heard(answer("req-1"));
    });
    assert!(matches!(asked, Asked::Answer(Request::EmergencyResult { req, .. }) if req == "req-1"));
    assert!(WAITING.waiting().is_none());
    heard(answer("req-1")); // none waiting: dropped
}
