//! The account's usage limits (fx-microprotocol's docs/usage-limits.md): a
//! core's `usage-limits` events go to the front ends as they come, and the
//! last one of each `source` is kept, to send again to a watcher that
//! attaches late (an inbound `replay`). The figures are account-wide, so the
//! kept ones outlive a conversation switch and a core restart; they are
//! state, never part of the conversation record. A new session starts with
//! none until its core sees the figures. Each newer figure is also saved to
//! the account's shared file (`store`), which `--usage` reports (`report`).
//! What is kept and sent on is the figure as it went into the file: one with
//! no status (windows only) carries the file's status while its reset is ahead.

use std::collections::BTreeMap;
use std::sync::Mutex;

use microprotocol::ui_events::UsageLimits;

use microharness_events::events::{self, Event};

pub mod report;
pub mod store;

/// the last figures of each source
static LAST: Mutex<BTreeMap<String, UsageLimits>> = Mutex::new(BTreeMap::new());

/// keep the figures as their source's last, unless older ones than those
/// kept (by `observed_at`): the figures to forward, as they went into the
/// shared file (`store::keep`, merged with its entry; as they came when
/// nothing went in), or None when they are superseded. The merge is against
/// the file, not the kept figures, which a new session has none of
pub fn seen(limits: &UsageLimits) -> Option<UsageLimits> {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.get(&limits.source).is_some_and(|kept| !limits.supersedes(kept)) {
        return None;
    }
    let forwarded = store::keep(limits).unwrap_or_else(|| limits.clone());
    last.insert(forwarded.source.clone(), forwarded.clone());
    Some(forwarded)
}

/// send the kept figures again, one event per source (after a `replay`)
pub fn resend() {
    let kept: Vec<UsageLimits> = LAST.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
    for limits in kept {
        events::emit(Event::UsageLimits(limits));
    }
}

#[cfg(test)]
mod tests;
