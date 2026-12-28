//! The urgent-mail line (fx-microprotocol's docs/urgent-mail.md, since 5.12.0): the macro harness tells a working agent,
//! in the middle of its turn, that urgent macromail has arrived. The JSONL reader's thread stores the line here
//! (`set`); the next tool result of the running turn carries its text (`take`, in `link::OneCall::finish`), so the agent
//! reads it with the result and decides whether to change course, and nothing running is stopped. A turn's start and
//! end drop a line still waiting (`clear`): the mail is unread then, and the end-of-turn nudge carries it instead.

use std::sync::Mutex;

use microharness_events::events::{self, Event, Severity, Voice};
use microprotocol_util::sessionlog;
use serde_json::json;

/// what a line left waiting: the text the model reads, and the macromail ids it covers
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pending {
    pub text: String,
    pub ids:  Vec<String>,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn pending() -> std::sync::MutexGuard<'static, Option<Pending>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// a line arrived: it waits for the next tool result. A second one before that replaces the first's text, and the ids
/// of both are kept (each once, in the order they came)
pub fn set(text: String, ids: Vec<String>) {
    let mut slot = pending();
    let mut all = slot.take().map(|p| p.ids).unwrap_or_default();
    for id in ids {
        if !all.contains(&id) {
            all.push(id);
        }
    }
    *slot = Some(Pending { text, ids: all });
}

/// the waiting line, if any, taken (so exactly one result carries it, whatever calls run side by side)
pub fn take() -> Option<Pending> {
    pending().take()
}

/// drop a waiting line: a turn starts or ends
pub fn clear() {
    *pending() = None;
}

/// `result` with the waiting line's text after it, as its own paragraph, when there is one, and the line's ids to
/// `shown` once the result has been shown (so the notice follows the result it rides on)
pub fn attach(result: String) -> (String, Option<Vec<String>>) {
    match take() {
        Some(urgent) => (format!("{result}\n\n{}", urgent.text), Some(urgent.ids)),
        None => (result, None),
    }
}

/// the line `attach` added is shown to the human as a warning notice naming the ids, and logged; `tool` is the call
/// it rode on
pub fn shown(ids: &[String], tool: &str) {
    events::emit(Event::Notice { text: format!("urgent mail: {} shown to the agent", ids.join(", ")), voice: Voice::Harness,
                                 blank_after: false, separate: true, severity: Severity::Warning });
    sessionlog::log("urgent-mail", json!({"ids": ids, "tool": tool}));
}

#[cfg(test)]
mod tests;
