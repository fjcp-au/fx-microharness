//! `set-progress`: an agent's own progress, drawn beside its name in a viewer
//! (fx-microprotocol's docs/agent-progress.md; the design is fx-agents-arch's
//! `docs/plans/2026-11-22-agent-progress-design.md`).
//!
//! - **The tool** takes `done`, `total`, `label` or `clear`. The value is kept in the conversation's
//!   `meta.json` (key `progress`), so it spans turns and restarts, and every change is sent as the
//!   last-value event `agent-progress` (`Event::AgentProgress`; none when cleared)
//! - **Announced** at every start and switch, after `cwd-changed` (`at_start`), so a switch to a
//!   conversation without one clears the viewers
//! - **Cleared by the turn's end** when it is finished, `done` having reached `total`
//!   (`at_turn_end`); **dropped at a start** when it is older than a day (`at_start`)
//! - **Refused, with the reason in the result:** a missing or negative `done`, a `total` under 1, a
//!   `done` above `total`; a label is trimmed, made one line and cut at `LABEL_MAX`
//! - **The same values again** are stored with a fresh `at` and announced, so an agent repeating them
//!   through a long step keeps its bar from dimming in a viewer
//! - **No approval gate, offered to every agent**, and read-only in the schedule (it writes only its
//!   own meta key), so it runs beside the other calls of a block

use std::sync::Mutex;

use microprotocol::agents::{AgentProgress, LABEL_MAX};
use microprotocol::wire as tp;
use microprotocol_util::clock::{days_from_civil, LocalTime};
use serde_json::{json, Map, Value};

use crate::conversation::{self, meta::Meta};
use microharness_events::events::{self, Event};

/// the tool's name
pub const TOOL: &str = "set-progress";

/// the key in the conversation's meta.json
const KEY: &str = "progress";

/// a stored value this old (seconds) is dropped at a start or a switch
const STALE_AFTER: i64 = 24 * 60 * 60;

/// one call at a time: a call reads the stored value, compares and writes, and calls overlap on worker threads
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// the tool's definition, for the model
pub fn definition() -> Value {
    json!({"type": "function", "function": {"name": TOOL,
        "description": "show your progress beside your name in FXMacroscope and FXIsoscope: `done` of `total` steps, with a \
                        short `label`. when you start work with several steps (a plan's steps, test cases, files, repos, \
                        items), count them and call it with done=0; call it again as each step finishes; clear=true when the \
                        work is over or dropped. it survives across turns, so a plan that waits on mail keeps its bar; a bar \
                        with done == total is cleared when your turn ends. no approval needed; batch it with your other calls. \
                        leave out total for a step you can't count (label only).",
        "parameters": {"type": "object", "properties": {
            "done": {"type": "integer", "description": "the steps finished"},
            "total": {"type": "integer", "description": "optional: the steps in all, at least 1; may grow if the plan grows"},
            "label": {"type": "string", "description": "optional, under 60 characters: what is being counted, e.g. `tests`, \
                                                         `wave 3 steps`"},
            "clear": {"type": "boolean", "description": "optional: remove it; the others are ignored"}}}}})
}

/// the model's tools with `set-progress` added after `list-agents` (or the shells' tools; or, with
/// neither, after the builtins, which stay first and static)
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    let builtins = microharness_config::config::cfg().builtins.len().min(all.len());
    let at = all.iter().position(|t| t["function"]["name"] == "list-agents")
        .or_else(|| all.iter().position(|t| t["function"]["name"] == "shell-interrupt"))
        .map_or(builtins, |i| i + 1);
    all.insert(at, definition());
    all
}

/// the current conversation's progress, from its meta.json
pub fn current() -> Option<AgentProgress> {
    Meta::read(&conversation::current_path()).other.get(KEY).and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// keep it (or, none, remove it) in the current conversation's meta.json; a failed write costs the bar, never the
/// session: the error is for the tool's answer, and every other caller ignores it
fn store(progress: Option<&AgentProgress>) -> std::io::Result<()> {
    let path = conversation::current_path();
    if !path.is_dir() {
        // a conversation just deleted: its directory is not to come back for a bar
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "the conversation's folder is gone"));
    }
    Meta::update(&path, |m| match progress.and_then(|p| serde_json::to_value(p).ok()) {
        Some(value) => {
            m.other.insert(KEY.into(), value);
        }
        None => {
            m.other.remove(KEY);
        }
    })
}

/// tell the front ends the current conversation's progress, none included
pub fn announce() {
    events::emit(Event::AgentProgress(current()));
}

/// the one-line form the tool answers with
fn describe(p: &AgentProgress) -> String {
    let steps = match p.total {
        Some(total) => format!("{} of {total}", p.done),
        None if p.label.is_empty() => format!("{} done", p.done),
        None => String::new(),
    };
    match (steps.is_empty(), p.label.is_empty()) {
        (false, false) => format!("{steps} ({})", p.label),
        (false, true) => steps,
        (true, _) => p.label.clone(),
    }
}

/// a label as one line, trimmed, cut at `LABEL_MAX` characters
fn tidy_label(label: &str) -> String {
    let one_line = label.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(LABEL_MAX).collect::<String>().trim_end().to_string()
}

/// a count argument: absent is `None`; junk, negative or past what fits is an error naming it
fn count(args: &Map<String, Value>, key: &str) -> Result<Option<u32>, String> {
    let Some(value) = tp::arg(args, key) else { return Ok(None) };
    let n = tp::to_int(value).map_err(|e| format!("error: `{key}` is not a whole number ({e})"))?;
    u32::try_from(n).map(Some).map_err(|_| format!("error: `{key}` is {n}: it must be between 0 and {}", u32::MAX))
}

/// the call: what the model reads
pub fn call(args: &Map<String, Value>) -> String {
    call_at(args, &LocalTime::now().ymd_hms_offset())
}

/// `call`, with the time it is set at given (the tests' seam)
fn call_at(args: &Map<String, Value>, at: &str) -> String {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = current();
    if tp::flag(args, "clear") {
        if before.is_some() {
            if let Err(e) = store(None) {
                return format!("error: progress not cleared ({e})");
            }
            announce();
        }
        return "progress cleared".into();
    }
    let parsed = count(args, "done").and_then(|done| Ok((done, count(args, "total")?)));
    let (done, total) = match parsed {
        Ok((Some(done), total)) => (done, total),
        Ok((None, _)) => return "error: `done` is needed (the steps finished), or `clear`: nothing changed".into(),
        Err(e) => return format!("{e}: nothing changed"),
    };
    if total == Some(0) {
        return "error: `total` must be at least 1 (leave it out for a step you can't count): nothing changed".into();
    }
    if total.is_some_and(|t| done > t) {
        return format!("error: `done` ({done}) is above `total` ({}): raise `total` first, or lower `done`: nothing changed",
                       total.unwrap_or_default());
    }
    let label = tidy_label(&tp::arg_str(args, "label"));
    let next = AgentProgress { done, total, label, at: at.to_string() };
    if let Err(e) = store(Some(&next)) {
        return format!("error: progress not saved ({e}): nothing changed");
    }
    announce();
    format!("progress: {}", describe(&next))
}

/// the turn's end: a finished bar goes
pub fn at_turn_end() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if current().is_some_and(|p| p.finished()) {
        let _ = store(None);
        announce();
    }
}

/// a start or a switch: a stored value older than a day is dropped, then the conversation's is announced
pub fn at_start() {
    at_start_at(LocalTime::now().epoch);
}

/// `at_start`, with the time now given (the tests' seam)
fn at_start_at(now: i64) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    // a value whose time doesn't read is of no use either
    if current().is_some_and(|p| epoch_of(&p.at).is_none_or(|set| now - set > STALE_AFTER)) {
        let _ = store(None);
    }
    announce();
}

/// the epoch seconds of `2026-11-22 13:20:00+08:00`, none for anything else
fn epoch_of(at: &str) -> Option<i64> {
    let (date, rest) = at.split_once(' ')?;
    let mut ymd = date.split('-');
    let (y, m, d) = (ymd.next()?.parse::<i64>().ok()?, ymd.next()?.parse::<u32>().ok()?, ymd.next()?.parse::<u32>().ok()?);
    if ymd.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let i = rest.rfind(['+', '-'])?;
    let (time, sign, zone) = (&rest[..i], if rest.as_bytes()[i] == b'-' { -1 } else { 1 }, &rest[i + 1..]);
    let mut hms = time.split(':');
    let (h, mi, s) = (hms.next()?.parse::<i64>().ok()?, hms.next()?.parse::<i64>().ok()?, hms.next()?.parse::<i64>().ok()?);
    let (zh, zm) = zone.split_once(':')?;
    let offset = sign * (zh.parse::<i64>().ok()? * 3600 + zm.parse::<i64>().ok()? * 60);
    Some(days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60 + s - offset)
}

#[cfg(test)]
mod tests;
