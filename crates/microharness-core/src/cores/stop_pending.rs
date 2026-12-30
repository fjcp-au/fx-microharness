//! The stop-pending line (fx-microprotocol's docs/agent-stop.md, "Reaching a running agent"; the `hello` names
//! `stop-pending`): the macro harness tells a running agent that a stop is pending, so the stop takes effect once the
//! agent's current tool call ends, not at the end of its turn (item 033257, design 032440). The JSONL reader's thread
//! keeps the flag here (`set`); it is never the ^C abort flag, which would cut calls running side by side.
//!
//! - **A call that has not started is refused** (`refusal`, from `link::OneCall::run`): the model reads who stopped it
//!   and when, makes no more calls, and says it was stopped; a call already running finishes and keeps its result
//! - **The backstop:** a second refusal in one turn means the model ignores the first; `backstop` then says the turn is
//!   to be interrupted, once no call is in flight
//! - **A withdrawn line** (`active` false: a carry-on, or the stop reached) clears the flag and the count
//! - **A turn's start and end** reset the count, never the flag: a stop outlives the turn it was asked in

use std::sync::Mutex;

use microprotocol_util::sessionlog;
use serde_json::json;

/// who stopped the agent, and when, as the line said
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stop {
    by:      String,
    at:      String,
    refused: usize,
}

static PENDING: Mutex<Option<Stop>> = Mutex::new(None);

fn pending() -> std::sync::MutexGuard<'static, Option<Stop>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// a `stop-pending` line arrived: `active` raises the flag (a second line replaces who and when, and keeps the
/// count), else it is withdrawn
pub fn set(by: String, at: String, active: bool) {
    sessionlog::log("stop-pending", json!({"active": active}));
    let mut slot = pending();
    *slot = match (active, slot.take()) {
        (false, _) => None,
        (true, kept) => Some(Stop { by, at, refused: kept.map_or(0, |k| k.refused) }),
    };
}

/// the text a call that has not started is answered with, when a stop is pending; counts the refusal
pub fn refusal() -> Option<String> {
    let mut slot = pending();
    let stop = slot.as_mut()?;
    stop.refused += 1;
    Some(format!("not run: stopped by {} at {}; make no more calls, say you were stopped", stop.by, stop.at))
}

/// `result` of a call that ran (not a refused one: the caller leaves that as it is), with a note after it when a stop
/// is pending, so the model knows before its next call
pub fn attach(result: String) -> String {
    match pending().as_ref() {
        Some(stop) => {
            format!("{result}\n\n[harness: stopped by {} at {}; no more calls will run: say you were stopped]", stop.by, stop.at)
        }
        _ => result,
    }
}

/// the model went on asking for calls after a refusal: the turn is to be interrupted
pub fn backstop() -> bool {
    pending().as_ref().is_some_and(|s| s.refused >= 2)
}

/// a turn starts or ends: the refusals of the turn before are forgotten, the stop is not
pub fn new_turn() {
    if let Some(stop) = pending().as_mut() {
        stop.refused = 0;
    }
}

/// drop the flag: tests only
#[cfg(test)]
pub fn clear() {
    *pending() = None;
}

#[cfg(test)]
mod tests;
