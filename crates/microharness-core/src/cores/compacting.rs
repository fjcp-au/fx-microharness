//! The `title` line's `step` `compacting` (mitp 7.15.0) while any compaction
//! runs: the idle one, the cold check's "Compact first" and `/context-compact`
//! (all through `link::compact`), and one the core starts in a turn.
//!
//! - **Asked for:** `link::compact` calls `begin` before its request and `end` after.
//! - **In a turn:** the core says so only in its lines, so `observe` reads them:
//!   - the micro core opens a `Progress` line "Compacting... " and closes it with `ProgressDone`
//!   - the claude core sends a "Compacting..." notice, then "[compacted: ...]" or "[compaction failed: ...]"
//!   - a `compacted` record, or the end of the pump, ends it too, so a missed close never leaves it on
//! - **While on,** a `title` line from the core keeps the step.

use std::sync::atomic::{AtomicBool, Ordering};

use microprotocol::ui_events::STEP_COMPACTING;
use microharness_events::events::{self, Activity, Event};

static ON: AtomicBool = AtomicBool::new(false);

/// what a core's event says of a compaction: Some(true) it starts, Some(false) it ended
pub fn signal(event: &Event, on: bool) -> Option<bool> {
    match event {
        Event::Progress { text } if text.starts_with("Compacting") => Some(true),
        Event::Notice { text, .. } if text.trim_end() == "Compacting..." => Some(true),
        Event::ProgressDone { .. } if on => Some(false),
        Event::Notice { text, .. } if on && (text.starts_with("[compacted:") || text.starts_with("[compaction failed")) => Some(false),
        _ => None,
    }
}

/// a compaction starts: the title says so (once)
pub fn begin() {
    if !ON.swap(true, Ordering::SeqCst) {
        events::emit(title(true));
    }
}

/// the compaction is over: the title is plain Working again (the prompt's Idle follows when the turn is over)
pub fn end() {
    if ON.swap(false, Ordering::SeqCst) {
        events::emit(title(false));
    }
}

/// a core's event on its way to the front end: a compaction's start or end
/// is noted, and a `title` keeps the step while one runs
pub fn observe(event: &mut Event) {
    let on = ON.load(Ordering::SeqCst);
    if let Event::Title { activity: Activity::Working, step } = event {
        if on && step.is_none() {
            *step = Some(STEP_COMPACTING.into());
        }
    }
    match signal(event, on) {
        Some(true) => begin(),
        Some(false) => end(),
        None => {}
    }
}

fn title(compacting: bool) -> Event {
    Event::Title { activity: Activity::Working, step: compacting.then(|| STEP_COMPACTING.into()) }
}

#[cfg(test)]
pub(crate) fn reset() {
    ON.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests;
