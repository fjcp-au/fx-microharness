//! `/red-alert`: the user declares a Red Alert for a topic, or ends it (142614, 093434).
//!
//! - **The record, its path, its read and its writes** are mitp's `microprotocol::red_alert`, shared with the hubs; this
//!   module keeps the callers: the reply text, and the check that the user's own words reached the turn
//! - **Under a hub** the hub takes the user's lines first, so this runs only under no hub (or for a sent line)
//! - **Under no hub** MICA writes the record itself, and says that no hub stopped anything
//! - **The agent's tool** (`declare-red-alert`) declares only, and only after a line the user typed reached this turn

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub use microprotocol::red_alert::{read_at, record_path, Alert, Line, FILE_NAME, NAMES};
use microprotocol::red_alert::{declare_at, off_at};
use microprotocol_util::clock::LocalTime;

/// a line the user typed, or his answer to an `ask-human`, reached the turn now running
static HUMAN_SPOKE: AtomicBool = AtomicBool::new(false);

/// a line begins a turn: `typed` says the user typed it (no origin, no reminder, not another agent's sent command)
pub fn line_began(typed: bool) {
    HUMAN_SPOKE.store(typed, Ordering::SeqCst);
}

/// the user answered an `ask-human` in this turn
pub fn human_answered() {
    HUMAN_SPOKE.store(true, Ordering::SeqCst);
}

/// the check behind `declare-red-alert`: a mail, a reminder, a starter's task or another agent never makes it fire
pub fn human_spoke() -> bool {
    HUMAN_SPOKE.load(Ordering::SeqCst)
}

/// whether `command` (a name or alias the resolver gave) is one of the red-alert words: each of mitp's `NAMES`, and its
/// one-word form (`redalert`); the one predicate the handler and the human-only refusal share
pub fn is_red_alert_command(command: &str) -> bool {
    NAMES.iter().any(|(name, _)| *name == command || name.replace('-', "") == command)
}

/// a line began a turn: whether it is the user's own, typed (no origin, no reminder, not another agent's sent command)
pub fn is_human_typed(origin: Option<&str>, reminder: Option<&str>, sent: bool) -> bool {
    origin.is_none() && reminder.is_none() && !sent
}

/// `42m`, `3h05m` or `20s`: how long ago `started` was, at `now` (epoch seconds)
pub fn age_text(started: &str, now: i64) -> String {
    let Some(then) = microharness_convos::store::iso_epoch(started) else { return "an unknown time".into() };
    let secs = (now - then).max(0);
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// what the parsed line does against the record at `path`, as the reply text; `by` is the agent whose chat it was typed in
/// and `now` the current time as RFC 3339 and as epoch seconds
pub fn run_at(path: &Path, line: &Line, by: &str, now: (&str, i64)) -> String {
    let current = read_at(path);
    let args = match line {
        Line::Declare { topic } => topic.trim(),
        Line::Status | Line::Off => "",
    };
    if matches!(line, Line::Status) {
        return match current {
            Some(a) => format!("[Red Alert on: {} --- for {}, since {}, by {}]", a.topic, age_text(&a.started, now.1), a.started, a.by),
            None => "[no Red Alert is on]".into(),
        };
    }
    if matches!(line, Line::Off) {
        return match current {
            None => "[no Red Alert is on]".into(),
            Some(a) => match off_at(path) {
                Ok(_) => {
                    tracing::info!(target: "red-alert", "ended: topic {:?}, declared by {} at {}, ended by {} at {}", a.topic, a.by, a.started, by, now.0);
                    format!("[Red Alert ended: {} --- it lasted {}]", a.topic, age_text(&a.started, now.1))
                }
                Err(e) => format!("[ERROR: could not delete the Red Alert record: {}]", microprotocol_util::pyfmt::oserror(&e, None)),
            },
        };
    }
    // a replaced topic keeps the start time (mitp's declare retitles, keeping started, by and builds)
    let old_topic = current.map(|a| a.topic);
    match declare_at(path, args, by, now.0) {
        Ok(alert) => {
            match old_topic {
                Some(old) => tracing::info!(target: "red-alert", "topic changed: {:?} -> {:?}, by {} at {}", old, alert.topic, by, now.0),
                None => tracing::info!(target: "red-alert", "declared: topic {:?}, by {} at {}", alert.topic, alert.by, alert.started),
            }
            format!("[Red Alert on: {} --- started {}]", alert.topic, alert.started)
        }
        Err(e) => format!("[ERROR: could not write the Red Alert record: {}]", microprotocol_util::pyfmt::oserror(&e, None)),
    }
}

/// a line on the real record: the reply text; under no hub a declaration says that nothing was stopped
pub fn slash(line: &Line) -> String {
    let by = crate::conversation::current_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(path) = record_path() else { return "[ERROR: no home directory, so no Red Alert record]".into() };
    let text = run_at(&path, line, &by, (&LocalTime::now().iso_seconds(), now_epoch()));
    if text.starts_with("[Red Alert on") && !crate::ui::viewer::has_harness() {
        return format!("{} --- no hub is running this agent, so nothing was stopped: the record is written]", text.trim_end_matches(']'));
    }
    text
}

/// the agent's `declare-red-alert`: refused unless the user's words reached this turn, else declares `topic`
pub fn declare_tool(topic: &str) -> String {
    if !human_spoke() {
        return "error: nothing declared --- no line the user typed reached this turn (a mail, a reminder, a task or another agent can't declare a Red Alert)".into();
    }
    slash(&Line::Declare { topic: topic.to_string() })
}

#[cfg(test)]
mod tests;
