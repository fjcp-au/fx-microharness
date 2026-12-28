//! `/emergency-on NAME... | all` and `/emergency-off NAME... | all`: the macro harness switches the agents named (or every
//! agent of the macrospace) and answers with one result each (fx-microprotocol's `docs/emergency-provider.md`, "The
//! requests"). It exists only under a harness that offers `emergency`; the bare form never comes here.
//!
//! - **The answer** is `emergency-result` with the request's `req`, heard on the JSONL reader's thread (`heard`)
//! - **A silence or a ^C** stops only the wait: the switches may still be made, and the notice says so

use std::time::Duration;

use microprotocol::emergency_provider::{AgentResult, Outcome, Scope, ALL_AGENTS, HARNESS_FEATURE_EMERGENCY};
use microprotocol::ui_events::{Event as WireEvent, Request};

use crate::tools::shells::{call_id, send};
use crate::waiter::{Asked, Waiter};
use microharness_events::events::{self, Event, Severity, Voice};

/// how long the command waits for the harness's answer: it asks each agent, and an inactive one is switched in its files
const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// the scope the arguments name: `all` alone is everyone, any other is the names; one that isn't a valid scope is an error
pub fn scope_of(args: &[&str]) -> Result<Scope, String> {
    let all = args.iter().filter(|a| a.eq_ignore_ascii_case(ALL_AGENTS)).count();
    let scope = match (all, args.len()) {
        (0, _) => Scope::of(args),
        (1, 1) => Scope::everyone(),
        _ => return Err(format!("'{ALL_AGENTS}' stands alone: name agents, or say {ALL_AGENTS}")),
    };
    if scope.is_valid() { Ok(scope) } else { Err("name the agents to switch (or `all`)".into()) }
}

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

/// whether the harness this agent runs under does the forms with names or `all`
pub fn offered() -> bool {
    crate::ui::viewer::harness_offers(HARNESS_FEATURE_EMERGENCY)
}

/// the command with names or `all`
pub fn slash(on: bool, args: &[&str]) {
    let word = if on { "/emergency-on" } else { "/emergency-off" };
    if !offered() {
        notice(format!("[ERROR: {word} with names or `all` needs FXMacroscope: open this microspace in an FXMacroscope macrospace \
                        window (a plain terminal or a direct connection has none). {word} alone switches this agent]"),
               Severity::Error);
        return;
    }
    let scope = match scope_of(args) {
        Ok(scope) => scope,
        Err(why) => return notice(format!("[ERROR: {word}: {why}]"), Severity::Error),
    };
    let req = call_id();
    let line = if on { WireEvent::EmergencyOn { req: req.clone(), scope } } else { WireEvent::EmergencyOff { req: req.clone(), scope } };
    match ask(line, &req, ANSWER_WAIT) {
        Asked::Answer(Request::EmergencyResult { results, detail, .. }) => {
            let (text, severity) = report(on, &results, &detail);
            notice(text, severity);
        }
        Asked::Answer(_) => notice("[ERROR: the harness answered with something else --- check the agents in FXMacroscope]".into(),
                                   Severity::Error),
        Asked::Nothing => notice(format!("[ERROR: the harness didn't answer within {}s --- the switches may still be made: check the \
                                          agents in FXMacroscope before asking again]", ANSWER_WAIT.as_secs()), Severity::Error),
        Asked::Interrupted => notice("[interrupted: the switches may still be made]".into(), Severity::Warning),
    }
}

/// the answer in words, one line for each agent; a worse one than the rest sets the severity
pub fn report(on: bool, results: &[AgentResult], detail: &str) -> (String, Severity) {
    if results.is_empty() {
        let why = if detail.is_empty() { "the harness switched no agent" } else { detail };
        return (format!("[ERROR: {why}]"), Severity::Error);
    }
    let verb = if on { "switched to the emergency provider" } else { "switched back" };
    let mut severity = Severity::Info;
    let mut lines = Vec::new();
    for r in results {
        let line = match r.outcome {
            Outcome::Switched => {
                let model = r.model.as_ref().map(|m| format!(" ({} -> {})", m.from, m.to)).unwrap_or_default();
                format!("{}: {verb}{model}", r.agent)
            }
            Outcome::Already if on => format!("{}: already on the emergency provider", r.agent),
            Outcome::Already => format!("{}: was not switched", r.agent),
            Outcome::NotSwitched | Outcome::Refused | Outcome::Other => {
                severity = Severity::Warning;
                let why = if r.detail.is_empty() { "no reason given" } else { r.detail.as_str() };
                format!("{}: left as it was: {why}", r.agent)
            }
        };
        lines.push(line);
    }
    (format!("[emergency provider:\n  {}]", lines.join("\n  ")), severity)
}

/// the call waiting for its answer (a call's id is its `req`)
static WAITING: Waiter<Request> = Waiter::new();

/// an `emergency-result` from the harness (the JSONL reader's thread): to the command waiting for it; one for none
/// waiting is dropped
pub fn heard(answer: Request) {
    let Request::EmergencyResult { req, .. } = &answer else { return };
    let req = req.clone();
    WAITING.heard(&req, answer);
}

/// one line to the harness and its answer; ^C stops only the wait
fn ask(line: WireEvent, req: &str, wait: Duration) -> Asked<Request> {
    WAITING.ask(req, wait, || send(line))
}

#[cfg(test)]
mod tests;
