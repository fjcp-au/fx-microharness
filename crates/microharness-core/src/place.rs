//! The agent's place (fx-microprotocol's docs/place.md, since 6.14.0): where the human is, as the macro harness has it
//! from their iPhone, written into a turn's context as a `[place: ...]` line, above `[now: ...]`.
//!
//! - **Held in memory only:** the harness's `place` request (`heard`, on the JSONL reader's thread) replaces the place
//!   held; a re-executed MICA gets it back through `carry` and `restore`, over a pipe the exec inherits. A place is
//!   never written to stderr, a log or a file of its own, nor into the environment: the one text that leaves this
//!   module is the context line, at the level `[agent] place` allows, which the conversation's JSON keeps with the rest
//!   of the history
//! - **The level** (`PlaceLevel`: `precise`, `time-zone`, `off`) is the config's, the narrowest of all its tiers; at
//!   `off` no line is written
//! - **When a line is written** (`line_for`): the first message of a conversation (or after a switch), after a
//!   compaction or a retracted message (`forget_shown`), when the place moved over 100 m or changed locality or
//!   zone since the line last shown, and once when it is withdrawn; a still agent carries its line in the history
//! - **Never without a harness that offered `place`:** a terminal MICA has no place to read

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use microprotocol::place::{gone_line, Place, PlaceGone, PlaceLevel, HARNESS_FEATURE_PLACE};
use serde_json::Value;

/// what the harness last said of the place
enum Held {
    /// nothing yet
    Nothing,
    /// a valid place
    Place(Place),
    /// withdrawn, with the place it was, when there was one
    Gone { why: PlaceGone, last: Option<Place> },
}

/// what the model last read, in the conversation `shown` names
enum Shown {
    Place(Place),
    Gone,
}

struct State {
    held:  Held,
    shown: Option<(PathBuf, Shown)>,
}

static STATE: Mutex<State> = Mutex::new(State { held: Held::Nothing, shown: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// a session starts holding no place
pub fn reset() {
    let mut state = state();
    state.held = Held::Nothing;
    state.shown = None;
}

/// whether the harness that spawned this MICA offered `place`
fn offered() -> bool {
    crate::ui::viewer::harness_offers(HARNESS_FEATURE_PLACE)
}

/// the harness's `place` request: a place replaces the one held (a place that is not `valid()` is ignored, and the
/// last one stays), and `null` withdraws it, for `why` (`off` when none is given). Skipped, in silence, from a
/// harness that did not offer `place`. Writes nothing anywhere: no log, no stderr
pub fn heard(place: Option<Place>, why: Option<PlaceGone>) {
    if !offered() {
        return;
    }
    let mut state = state();
    match place {
        Some(place) if place.valid() => state.held = Held::Place(place),
        Some(_) => {}
        None => {
            let last = match &state.held {
                Held::Place(place) => Some(place.clone()),
                Held::Gone { last, .. } => last.clone(),
                Held::Nothing => None,
            };
            state.held = Held::Gone { why: why.unwrap_or(PlaceGone::Off), last };
        }
    }
}

/// the next line shows the place again: the earlier one went into a compaction's summary, or went with a retracted message
pub fn forget_shown() {
    state().shown = None;
}

/// the `[place: ...]` line this turn of `conversation` needs at `level`, if any; what it gives is what the model
/// has read from now on
pub fn line_for(conversation: &Path, level: PlaceLevel) -> Option<String> {
    if level == PlaceLevel::Off || !offered() {
        return None;
    }
    let mut guard = state();
    let State { held, shown: slot } = &mut *guard;
    let shown = slot.take().filter(|(path, _)| path == conversation).map(|(_, shown)| shown);
    let (line, shown) = match held {
        Held::Nothing => (None, shown),
        Held::Place(place) => {
            let due = match &shown {
                None | Some(Shown::Gone) => true,
                Some(Shown::Place(earlier)) => place.differs(earlier, level),
            };
            match due {
                true => (place.line(level), Some(Shown::Place(place.clone()))),
                false => (None, shown),
            }
        }
        // a withdrawal is news to a conversation that was told the place: this process showed it (`Shown::Place`), or
        // the history may hold it (nothing shown yet, after a compaction, a resume or a restart) when there was a
        // place to withdraw; one that never had a place says nothing
        Held::Gone { why, last } => match shown {
            Some(Shown::Place(_)) => (Some(gone_line(*why, last.as_ref())), Some(Shown::Gone)),
            None if last.is_some() => (Some(gone_line(*why, last.as_ref())), Some(Shown::Gone)),
            other => (None, other),
        },
    };
    *slot = shown.map(|shown| (conversation.to_path_buf(), shown));
    line
}

/// the line for the turn starting now, at the config's level
pub fn turn_line() -> Option<String> {
    if !offered() {
        return None;
    }
    line_for(&crate::conversation::current_path(), microharness_config::config::cfg().conversation.place)
}

/// the place held, for a re-executed MICA (`restart::reexec` puts it in a pipe the exec inherits, never in the
/// environment, which stays readable to the user's other processes): only as much as the level shows (at
/// `time-zone` the coordinates are zeroed and the names left out). None when there is none, or at `off`
pub fn carry() -> Option<Value> {
    let level = microharness_config::config::cfg().conversation.place;
    if level == PlaceLevel::Off {
        return None;
    }
    let narrow = |place: Place| if level == PlaceLevel::TimeZone { zone_only(place) } else { place };
    match &state().held {
        Held::Place(place) => serde_json::to_value(narrow(place.clone())).ok(),
        // a withdrawal crosses too, with the place it withdrew: the history may still hold that place's line, and the
        // new process must tell the model it is gone. Only `gone_line` reads that place, and it needs no coordinates
        Held::Gone { why, last: Some(last) } => Some(serde_json::json!({ "gone": why, "last": zone_only(last.clone()) })),
        Held::Nothing | Held::Gone { last: None, .. } => None,
    }
}

/// `place` with only what the `time-zone` level shows: the zone, when and from what
fn zone_only(place: Place) -> Place {
    Place { lat: 0.0, lon: 0.0, accuracy_m: 0, locality: None, region: None, country: None, ..place }
}

/// whether `place` is one `zone_only` made
fn is_zone_only(place: &Place) -> bool {
    *place == zone_only(place.clone())
}

/// the other half of `carry`, after the `harness` line has been restored: as if the request had arrived. A place
/// carried at `time-zone` is dropped when the level was widened since: it has no coordinates to show
pub fn restore(carried: &Value) {
    if let Some(why) = carried.get("gone") {
        // a withdrawal: held with the place it was (nothing shown yet, so the first turn tells it once)
        let why = serde_json::from_value::<PlaceGone>(why.clone()).ok();
        let last = carried.get("last").and_then(|last| serde_json::from_value::<Place>(last.clone()).ok());
        if let (Some(why), Some(last), true) = (why, last, offered()) {
            state().held = Held::Gone { why, last: Some(last) };
        }
        return;
    }
    let Ok(place) = serde_json::from_value::<Place>(carried.clone()) else { return };
    if is_zone_only(&place) && microharness_config::config::cfg().conversation.place == PlaceLevel::Precise {
        return;
    }
    heard(Some(place), None);
}

#[cfg(test)]
mod tests;
