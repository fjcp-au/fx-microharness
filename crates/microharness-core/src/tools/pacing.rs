//! `set-pacing` (fx-microprotocol's docs/pacing.md; the design is fx-agents-arch's
//! `docs/2026-11-28-pace-to-quota-design.md`): an agent asks the macro harness to change the
//! pacer's policy or override. It exists only under a harness that offers `pacing`.
//!
//! - **The call** takes exactly one of `policy`, `override` (with `for`) or `back`; anything else
//!   is refused before the user is asked, and nothing is sent
//! - **Refused while away:** the agent's MICA is `away` (a third blank Enter at the prompt), so the
//!   call sets nothing; the macro harness checks `away` again for itself
//! - **Always the user's y/N:** the call goes through the ordinary tool approval (`super::gate`); a
//!   decline is answered here and never sent on the wire
//! - **The y/N's subject** is `set-pacing: ` and the change in words (`policy P`, `override P for L` or `back to the
//!   policy`), word for word: the macro harness takes the yes only for that subject (maha's `pacing_yes_given`, item
//!   113452), so a `pacing-set` relayed from the toolbox (`tool_asks`) is asked the same way (`said_of`, `subject`)
//! - **The answer:** `pacing-answer` with the call's `req`, heard on the JSONL reader's thread
//!   (`heard`); a silence or a ^C stops only the wait; a silence says to take the pacing as unchanged (a change needs
//!   the user's yes in FXMacroscope, and only the answer says it was made) and to check there

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use microprotocol::pacing::Change;
use microprotocol::ui_events::{Event as WireEvent, Request, HARNESS_FEATURE_PACING};
use microprotocol::wire as tp;
use serde_json::{json, Map, Value};

use super::shells::{call_id, send};
use crate::waiter::{Asked, Waiter};
use super::{Interrupted, ToolResult};
use microharness_events::events::{self, Attention, Event};

/// the tool's name
pub const TOOL: &str = "set-pacing";

/// how long the call waits for the harness's answer
const ANSWER_WAIT: Duration = Duration::from_secs(30);

/// whether the agent's MICA is away, as the entry loop last said (`set_away`) at a prompt: a turn that a mail
/// nudge starts runs with the value of the last prompt, and the macro harness checks `away` again
static AWAY: AtomicBool = AtomicBool::new(false);

/// the entry loop says whether the agent is away, at each prompt
pub fn set_away(away: bool) {
    AWAY.store(away, Ordering::SeqCst);
}

/// the model's tools with `set-pacing` added after `list-agents` (or at the end, when that isn't
/// listed); none when the harness doesn't offer `pacing`
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    if !crate::ui::viewer::harness_offers(HARNESS_FEATURE_PACING) {
        return all;
    }
    match all.iter().position(|t| t["function"]["name"] == "list-agents") {
        Some(i) => all.insert(i + 1, definition()),
        None => all.push(definition()),
    }
    all
}

const POLICIES: [&str; 4] = ["finish", "economy", "maximum", "off"];

/// the tool's definition, for the model
fn definition() -> Value {
    json!({"type": "function", "function": {"name": TOOL,
        "description": "change how fast the agents run, under FXMacroscope's pacer: `policy` sets it for good (finish: spend \
                        each window's allowance less a reserve by its reset, the default; economy: one turn at a time; maximum: as \
                        many as allowed until a window's budget is gone; off: the pacer holds nothing). `override` runs a policy for \
                        a while, `for` says how long (30m, 1h, or reset: until the five-hour window resets, the default), then it \
                        falls back to the policy; `back` ends the override now. give exactly one of `policy`, `override` or `back`. \
                        the user is asked y/N for every call, and nothing changes without his yes; it is refused while he is away. Do \
                        not call it in night mode or overnight: the overnight rules keep the policy as it is.",
        "parameters": {"type": "object", "properties": {
            "policy": {"type": "string", "enum": POLICIES, "description": "the policy to choose for good"},
            "override": {"type": "string", "enum": POLICIES, "description": "a policy to run for a while (with `for`)"},
            "for": {"type": "string", "enum": ["30m", "1h", "reset"],
                    "description": "with `override`: how long; omitted, until the five-hour window resets"},
            "back": {"type": "boolean", "description": "true ends the override now: back to the policy"}}}}})
}

/// the call's answer when the harness doesn't offer `pacing`, or None when it does
fn unavailable() -> Option<String> {
    if crate::ui::viewer::harness_offers(HARNESS_FEATURE_PACING) {
        return None;
    }
    Some(format!("error: {TOOL} needs FXMacroscope: open this microspace in an FXMacroscope macrospace window, whose harness \
                  runs the pacer (a plain terminal or a direct connection has none)"))
}

/// why a change is refused before the user is asked (no `pacing` from the harness, or he is away), or None; the tool's
/// call and a toolbox built-in's relayed `pacing-set` line (`tool_asks`) both check it
pub fn refusal() -> Option<String> {
    if let Some(why) = unavailable() {
        return Some(why);
    }
    AWAY.load(Ordering::SeqCst)
        .then(|| format!("error: {TOOL} is refused while the human is away from this agent --- nothing changed"))
}

/// a tool call this takes: None when it isn't theirs
pub fn run_tool(name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
    (name == TOOL).then(|| call(args))
}

/// the change the arguments ask for, and what it says to the user; a call that is not exactly one form is an error
fn change_of(args: &Map<String, Value>) -> Result<(Change, String), String> {
    let text = |key: &str| tp::arg_str(args, key).trim().to_string();
    let (policy, over, length) = (text("policy"), text("override"), text("for"));
    let back = tp::flag(args, "back");
    let mut wire = Map::new();
    match (policy.is_empty(), over.is_empty(), back) {
        (false, true, false) if length.is_empty() => {
            wire.insert("policy".into(), json!(policy));
        }
        (true, false, false) => {
            wire.insert("override".into(), json!(over));
            wire.insert("for".into(), json!(if length.is_empty() { "reset" } else { &length }));
        }
        (true, true, true) if length.is_empty() => {
            wire.insert("back".into(), json!(true));
        }
        _ => return Err("set-pacing takes exactly one of `policy`, `override` (with `for`) or `back`".into()),
    }
    let change = known_change(Value::Object(wire))?;
    Ok((change, said_of(&change)))
}

/// the change a `pacing-set`'s fields ask for (other fields, such as a line's `type` and `req`, are ignored): an error
/// for one that is not one known change
pub(crate) fn known_change(fields: Value) -> Result<Change, String> {
    let change: Change = serde_json::from_value(fields).map_err(|e| e.to_string())?;
    change.check()?;
    Ok(change)
}

/// a change in words, as the user's y/N and the call's answer say it: `policy P`, `override P for L` or `back to the
/// policy`, each name as the wire spells it
pub(crate) fn said_of(change: &Change) -> String {
    let name = |named: Value| named.as_str().unwrap_or_default().to_string();
    match change {
        Change::Policy(policy) => format!("policy {}", name(json!(policy))),
        Change::Override { policy, length } => format!("override {} for {}", name(json!(policy)), name(json!(length))),
        Change::Back => "back to the policy".to_string(),
        Change::Other => String::new(),
    }
}

/// the y/N's subject for a change said in words: the one the macro harness approves, word for word (item 113452)
pub(crate) fn subject(said: &str) -> String {
    format!("{TOOL}: {said}")
}

/// the banner and narration of a change about to be asked of the user
pub(crate) fn announce(said: &str) {
    events::emit(events::tool_banner("SET PACING", said.to_string(), Attention::Stop));
    events::emit(Event::Narration { text: format!("asks to set the pacing: {said}") });
}

/// the call: what the model reads
fn call(args: &Map<String, Value>) -> ToolResult {
    if let Some(why) = refusal() {
        return Ok(why.into());
    }
    let (change, said) = match change_of(args) {
        Ok(found) => found,
        Err(why) => return Ok(format!("error: {why} --- nothing changed").into()),
    };
    announce(&said);
    let (approved, comment) = super::gate_no_pass(&subject(&said), "")?;
    if !approved {
        let why = if comment.is_empty() { String::new() } else { format!(": {comment}") };
        return Ok(format!("declined by the human{why} --- nothing changed").into());
    }
    let req = call_id();
    Ok(match ask(WireEvent::PacingSet { req: req.clone(), change }, &req, ANSWER_WAIT) {
        Asked::Answer(Request::PacingAnswer { ok: true, detail, .. }) if !detail.is_empty() => {
            format!("pacing set: {said} --- {detail}")
        }
        Asked::Answer(Request::PacingAnswer { ok: true, .. }) => format!("pacing set: {said} --- the new speed follows in FXMacroscope"),
        Asked::Answer(Request::PacingAnswer { detail, .. }) if !detail.is_empty() => format!("error: the pacing was not changed: {detail}"),
        Asked::Answer(Request::PacingAnswer { .. }) => "error: the pacing was not changed".into(),
        Asked::Answer(_) => "error: the harness answered with something else --- check the pacing in FXMacroscope".into(),
        Asked::Nothing => format!("error: the harness didn't answer within {}s --- take the pacing as unchanged (a change needs \
                                   the user's yes, and only the answer says it was made): check FXMacroscope before asking again", ANSWER_WAIT.as_secs()),
        Asked::Interrupted => return Err(Interrupted),
    }.into())
}

/// the calls waiting for their answers (a call's id is its `req`)
static WAITING: Waiter<Request> = Waiter::new();

/// a `pacing-answer` from the harness (the JSONL reader's thread): to the call waiting for it; one for
/// no waiting call is dropped
pub fn heard(answer: Request) {
    let Request::PacingAnswer { req, .. } = &answer else { return };
    let req = req.clone();
    let waiting = WAITING.waiting();
    // on the session's stderr (never the model's), so a lost answer can be told from one that never came
    if !WAITING.heard(&req, answer) {
        eprintln!("fx-microharness: a pacing-answer for {req:?} arrived with no call waiting for it (waiting: {waiting:?})");
        tracing::warn!(target: "pacing", "a pacing-answer for {req:?} arrived with no call waiting for it (waiting: {waiting:?})");
    }
}

/// one line to the harness and its answer; ^C stops only the wait
fn ask(line: WireEvent, req: &str, wait: Duration) -> Asked<Request> {
    WAITING.ask(req, wait, || send(line))
}

#[cfg(test)]
mod tests;
