//! The harness-event line (fx-microprotocol's docs/harness-event.md, since 8.10.0): the macro harness gives the agent a
//! note of its own, such as that FXMacroscope started after a quit, or is quitting now (fx-agents-arch's
//! `2026-11-29-startup-shutdown-notes-design.md`). The JSONL reader's thread keeps the note here (`heard`); it reaches the
//! model as `[harness: TEXT]` once:
//!
//! - **Mid-turn:** on the next tool result, after it, as an urgent-mail line is (`attach`, in `link::OneCall::finish`)
//! - **Otherwise:** first in the next turn's context, ahead of `[resumed: ...]` and `[restarted ...]` (`take_lines`), since
//!   it says why the turn was cut
//! - **The order:** notes kept together come in the order they came
//! - **A newer note of the same kind replaces the older:** the kind is the note's first two words (`FXMacroscope started`,
//!   `FXMacroscope is`, `Claude account`), so a second start-up note replaces the first
//!
//! Unlike urgent mail, a kept note is not dropped when a turn starts or ends: it waits for the model to see it.

use std::sync::Mutex;

use microprotocol_util::sessionlog;
use serde_json::json;

static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn notes() -> std::sync::MutexGuard<'static, Vec<String>> {
    NOTES.lock().unwrap_or_else(|e| e.into_inner())
}

/// the note's kind: its first two words
fn kind(text: &str) -> Vec<&str> {
    text.split_whitespace().take(2).collect()
}

/// a `harness-event` line arrived: keep its note, in place of a kept one of the same kind
pub fn heard(text: String) {
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    sessionlog::log("harness-event", json!({"bytes": text.len()}));
    let mut kept = notes();
    kept.retain(|n| kind(n) != kind(&text));
    kept.push(text);
}

/// the kept notes, each as its `[harness: TEXT]` line, taken (so the model sees each once)
pub fn take_lines() -> Vec<String> {
    std::mem::take(&mut *notes()).into_iter().map(|n| format!("[harness: {n}]")).collect()
}

/// `result` with the kept notes after it, as their own paragraph, when there are any
pub fn attach(result: String) -> String {
    let lines = take_lines();
    match lines.is_empty() {
        true => result,
        false => format!("{result}\n\n{}", lines.join("\n")),
    }
}

/// drop every kept note: tests only
#[cfg(test)]
pub fn clear() {
    notes().clear();
}

#[cfg(test)]
mod tests;
