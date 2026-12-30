//! The asks of the toolbox's built-ins (fx-microprotocol's `tool_ask`, control protocol 12; item 122006, miha-1): a
//! built-in flagged `asks-harness` asks the harness while its call runs, and this answers it.
//!
//! - **Only a call in flight:** `toolhost` hands an ask here only from the exec serving that call (its control id);
//!   an ask for any other id is refused there, at once
//! - **Only the tool's own ask:** `ask_allowed` checks each against mitp's fixed table (`TOOL_ASKS`) and the commands
//!   table this harness sends (`slash_tools::commands`); a refusal lands in the session log
//! - **The kinds:**
//!   - `line`: relayed to the macro harness with a `req` of its own, as today's tools send it; the answer is the
//!     harness's answer line, whole. A silence or a ^C stops only the wait, as today. Each line shows its tool's banner
//!     and narration, as the tool did. A gated tool's line (`set-pacing`'s, an Approve-gated macro command's) then gets
//!     the human's y/N, on every ask: an ask comes from an agent's call. Declined, or the gate ended: nothing is sent
//!     (fail closed)
//!   - a `set-pacing` line is asked as the tool's own call asks it, with the subject the macro harness approves
//!     (`set-pacing: override maximum for reset`; item 113452); a line that is no known change is refused unasked
//!   - a `start-agent` line under a `tier` comes with `provider` and `model` empty (the toolbox has no config): they
//!     are filled here from the config; a tier it maps nothing for is answered `start-refused` (`bad-model`)
//!   - `command`: the slash command, run as the agent's typed line through today's gate; it needs the session, which
//!     the call lends its exec (`toolhost::exec_lending`)
//!   - `human`, `progress`, `end`: `ask-human`, `set-progress` and `end-agent`, as their tools run today (a missing
//!     request and a blank reason as theirs)
//! - **The answer's `ok`:** whether the harness did what was asked; for a `line`, whether the harness answered (its
//!   own `ok` is in the body)

use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use microprotocol::agents::StartRefusal;
use microprotocol::tool_ask::{ask_allowed, AskKind};
use microprotocol::ui_events::Request;
use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use super::slash_tools::{self, Gate};
use super::{Interrupted, ToolResult};
use crate::tools::shells::{call_id, test_budget};
use microharness_events::events::{self, Attention, Event};

/// how long a relayed line waits for the harness's answer: the longest of today's waits (`start-agent`'s)
const LINE_WAIT: Duration = Duration::from_secs(210);

/// the answer to one ask: whether it was done, and the result (or why not)
pub type Answer = (bool, Value);

/// answer the ask of kind `kind` made by tool `tool`'s call; `session` is the session when the call holds it (a
/// command needs it)
pub fn answer(tool: &str, kind: AskKind, body: Value, session: Option<&mut crate::cores::Session>) -> Answer {
    if !ask_allowed(tool, kind, &body, &slash_tools::commands()) {
        sessionlog::log_at(sessionlog::Level::Warning, "tool-ask-refused", json!({"tool": tool, "kind": kind, "line": body["type"],
                                                                                "bytes": body["command"].as_str().map_or(0, str::len)}));
        return (false, json!(format!("refused: {tool} may not ask the harness this")));
    }
    match kind {
        AskKind::Line => {
            let line = match fill_tier(tool, body, &|tier| tier_pair(Some(tier), &None, &None)) {
                Ok(line) => line,
                Err(refused) => return refused,
            };
            match approve_line(tool, &line) {
                Ok(()) => relay(line),
                Err(refused) => refused,
            }
        }
        AskKind::Command => command(&body, session),
        AskKind::Human => match super::ask_human(body["request"].as_str().unwrap_or("(no request given)")) {
            Ok(reply) => (true, json!(reply.text())),
            Err(Interrupted) => (false, json!("interrupted: the human gave no answer")),
        },
        AskKind::YesNo => match super::ask_yes_no(body["question"].as_str().unwrap_or("(no question given)")) {
            Ok(reply) => (true, json!(reply.text())),
            Err(Interrupted) => (false, json!("interrupted: the human gave no answer")),
        },
        AskKind::Progress => said_text(crate::progress::call(body.as_object().unwrap_or(&serde_json::Map::new()))),
        AskKind::End => said_text(crate::end_agent::call(body["reason"].as_str().filter(|r| !r.trim().is_empty()).map(String::from),
                                                         body["keep"].as_bool().unwrap_or(false))),
        AskKind::Unknown => (false, json!("refused: an ask of a kind this harness doesn't know")),
    }
}

/// a tier's provider and model, or why it maps none
type TierPair = dyn Fn(&str) -> Result<(String, String), String>;

/// a `start-agent` line under a tier, with `provider` and `model` filled from the config (`pair_of`, the tier's pair);
/// any other line as it came. A tier that maps nothing is answered here, as the harness answers a start it refuses:
/// `start-refused`, `bad-model`, with the text naming the tier; nothing is sent
fn fill_tier(tool: &str, mut line: Value, pair_of: &TierPair) -> Result<Value, Answer> {
    let tier = line["tier"].as_str().filter(|t| !t.is_empty()).map(String::from);
    let (Some(tier), "start-agent") = (tier, tool) else { return Ok(line) };
    match pair_of(&tier) {
        Ok((provider, model)) => {
            line["provider"] = json!(provider);
            line["model"] = json!(model);
            Ok(line)
        }
        Err(detail) => {
            let refused = Request::StartRefused { req: call_id(), reason: StartRefusal::BadModel, detail, active: vec![] };
            Err((true, serde_json::to_value(refused).unwrap_or_default()))
        }
    }
}

/// the provider and model a start carries. Without a tier they are the call's own; under one, the call's are ignored and
/// they are the config's provider and that provider's model for the tier (a harness that knows tiers passes the tier alone on)
pub(crate) fn tier_pair(tier: Option<&str>, provider: &Option<String>, model: &Option<String>) -> Result<(String, String), String> {
    use microharness_config::config::inference;
    let Some(tier) = tier else { return Ok((provider.clone().unwrap_or_default(), model.clone().unwrap_or_default())) };
    pair_under_tier(&inference::default_provider_name, &|provider| {
        inference::tier_model(provider, tier).or_else(|| inference::chain_tier_model(provider).filter(|(_, t)| t == tier).map(|(model, _)| model))
    })
    .map_err(|provider| format!("no model of provider {provider} maps the tier {tier:?} (the tiers the config maps: {})",
                                inference::tier_names().join(", ")))
}

/// `tier_pair` under a tier, with the config's answers passed in: the provider it names, and a provider's model for the
/// tier. The error is the provider that maps none
fn pair_under_tier(default_provider: &dyn Fn() -> String, model_of: &dyn Fn(&str) -> Option<String>) -> Result<(String, String), String> {
    let provider = default_provider();
    model_of(&provider).map(|model| (provider.clone(), model)).ok_or(provider)
}

/// a line's banner and narration, as its tool shows them; then, for a gated tool's line, the human's y/N, asked on every
/// ask with no five-minute pass (arch/leadarch, 2026-12-04): the answer to send instead when it is not a yes.
/// `set-pacing`'s refusals come first, as for its own call: with no pacer, or while the human is away, nobody is asked
fn approve_line(tool: &str, line: &Value) -> Result<(), Answer> {
    let subject = if tool == super::pacing::TOOL {
        if let Some(why) = super::pacing::refusal() {
            return Err((false, json!(why)));
        }
        let change = super::pacing::known_change(line.clone()).map_err(|why| (false, json!(format!("error: {why} --- nothing changed"))))?;
        let said = super::pacing::said_of(&change);
        super::pacing::announce(&said);
        super::pacing::subject(&said)
    } else {
        let gated = gated_line(tool);
        if super::macro_lines::is_macro_command(tool) {
            let source = slash_tools::gate_in_force(tool).map_or_else(|| slash_tools::DEFAULT_SOURCE.to_string(), |(_, s)| s);
            crate::audit::note_gate(gated, &source);
        }
        let (title, detail, narration) = banner_of(tool, line);
        events::emit(events::tool_banner(title, detail, if gated { Attention::Stop } else { Attention::Plain }));
        events::emit(Event::Narration { text: narration });
        if !gated {
            return Ok(());
        }
        format!("{tool} --- {}", said_of(line))
    };
    match super::gate_no_pass(&subject, "") {
        Ok((true, _)) => Ok(()),
        Ok((false, comment)) => Err((false, json!(super::declined("command", &comment)))),
        Err(Interrupted) => Err((false, json!("interrupted: the human gave no answer --- nothing ran"))),
    }
}

/// a line's banner (its title and detail) and narration: the agent tools' as they show them today; any other's (but
/// `set-pacing`'s, which `pacing::announce` shows), its line as the y/N shows it
fn banner_of(tool: &str, line: &Value) -> (&'static str, String, String) {
    let text = |key: &str| line[key].as_str().unwrap_or_default().to_string();
    let place = match line["microspace"].as_str().filter(|m| !m.is_empty()) {
        None => "this microspace".to_string(),
        Some("all") if tool == "list-agents" => "the macrospace".to_string(),
        Some(m) => format!("microspace {m}"),
    };
    let agent = text("agent");
    match tool {
        "start-agent" => {
            let name = text("name");
            ("START AGENT", format!("{name} in {place}"),
             format!("starts agent {name} ({}, {}/{}) in {place}", text("role"), text("provider"), text("model")))
        }
        "list-agents" => ("LIST AGENTS", place.clone(), format!("lists the agents of {place}")),
        "stop-agent-after-turn" => ("STOP AGENT AFTER TURN", agent.clone(), format!("stops {agent} after its current tool call")),
        "carry-on-agent" => ("CARRY ON AGENT", agent.clone(), format!("lets {agent} carry on")),
        _ => {
            let said = said_of(line);
            ("SLASH TOOL", said.clone(), format!("asks to run {tool}: {said}"))
        }
    }
}

/// whether `tool`'s lines need the human's y/N: `set-pacing`'s, and an Approve-gated macro command's
pub fn gated_line(tool: &str) -> bool {
    tool == super::pacing::TOOL
        || (super::macro_lines::is_macro_command(tool) && slash_tools::gate_of(tool) == Some(Gate::Approve))
}

/// a line as the y/N shows it: its type, then its other fields (not its `req`)
fn said_of(line: &Value) -> String {
    let mut rest = line.as_object().cloned().unwrap_or_default();
    let kind = rest.remove("type").and_then(|t| t.as_str().map(String::from)).unwrap_or_default();
    rest.remove("req");
    if rest.is_empty() { kind } else { format!("{kind} {}", Value::Object(rest)) }
}

/// a tool's text: done unless it says `error`, or the human declined it
fn said_text(text: String) -> Answer {
    (!text.starts_with("error") && !super::is_declined(&text), json!(text))
}

/// the slash command, as the agent's call to its tool runs it today (`slash_tools::call`: its checks, its gate)
fn command(body: &Value, session: Option<&mut crate::cores::Session>) -> Answer {
    let name = body["command"].as_str().unwrap_or_default();
    let Some(session) = session else {
        return (false, json!(format!("error: /{name} needs the session, and this call runs without it")));
    };
    let arguments = body["arguments"].as_object().cloned().unwrap_or_default();
    said(slash_tools::call(session, name, &arguments))
}

fn said(result: ToolResult) -> Answer {
    match result {
        Ok(output) => said_text(output.text()),
        Err(Interrupted) => (false, json!("interrupted")),
    }
}

/// the relayed lines waiting for their answers, by `req`: one per call in flight that asks
static LINES: Mutex<Vec<(String, mpsc::Sender<Value>)>> = Mutex::new(Vec::new());

fn lines() -> std::sync::MutexGuard<'static, Vec<(String, mpsc::Sender<Value>)>> {
    LINES.lock().unwrap_or_else(|e| e.into_inner())
}

/// the line to the macro harness with a `req` of its own, and its answer; ^C stops only the wait (left for the exec
/// to see, which cancels the call)
fn relay(body: Value) -> Answer {
    let Value::Object(mut line) = body else { return (false, json!("refused: a line is a JSON object")) };
    let req = call_id();
    line.insert("req".into(), json!(req));
    let (to, from) = mpsc::channel();
    lines().push((req.clone(), to));
    send(Value::Object(line));
    let until = Instant::now() + test_budget(LINE_WAIT);
    let answer = loop {
        if microprotocol_util::abort_requested() {
            break (false, json!("interrupted: the harness may still do it"));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break (false, json!(format!("the harness didn't answer within {}s --- it may still be done", LINE_WAIT.as_secs())));
        }
        match from.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(answer) => break (true, answer),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break (false, json!("the harness's answer was lost")),
        }
    };
    lines().retain(|(waiting, _)| *waiting != req);
    answer
}

/// one line to the harness (a test's stand-in, `macro_lines::test_harness`, answers it at once)
fn send(line: Value) {
    #[cfg(test)]
    let answers = crate::tools::macro_lines::test_harness::answer(&line);
    events::emit(Event::HarnessLine { line });
    #[cfg(test)]
    answers.iter().for_each(|answer| {
        heard(answer);
    });
}

/// a `tool-answer` from the harness (the JSONL reader's thread): to the relayed line waiting for it. False when none
/// waits, so the caller hands it on
pub fn heard(answer: &Value) -> bool {
    let Some(req) = answer["req"].as_str() else { return false };
    let lines = lines();
    match lines.iter().find(|(waiting, _)| waiting == req) {
        Some((_, to)) => {
            let _ = to.send(answer.clone());
            true
        }
        None => false,
    }
}

/// a request from the harness that answers a relayed line (`agent-started`, `pacing-answer` and the rest, by their
/// `req`): to the line waiting for it, as its JSON. False when none waits, or for a request that answers nothing (a
/// command such as `rename-agent`, whatever its `req`), so the caller handles it as today
pub fn heard_request(request: &Request) -> bool {
    if lines().is_empty() || !is_answer(request) {
        return false;
    }
    serde_json::to_value(request).is_ok_and(|answer| heard(&answer))
}

/// whether `request` is the harness's answer to a line (never a command to this harness)
fn is_answer(request: &Request) -> bool {
    matches!(request,
             Request::AgentStarted { .. } | Request::StartRefused { .. } | Request::Agents { .. }
             | Request::WorkerScheduled { .. } | Request::WorkerCancelled { .. } | Request::WorkerRefused { .. }
             | Request::PromptScheduled { .. } | Request::PromptCancelled { .. } | Request::PromptRefused { .. }
             | Request::PacingAnswer { .. } | Request::StopAnswer { .. } | Request::EmergencyResult { .. }
             | Request::AgentCommandResult { .. })
}

#[cfg(test)]
mod tests;
