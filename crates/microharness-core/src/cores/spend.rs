//! The account's extra usage spend (fx-microprotocol 6.9.0's `usage-spend`): a
//! core's `usage-spend` events go to the front ends as they come, and the last
//! one of each `source` (newest by `fetched_at`) is kept, to send again to a
//! watcher that attaches late (an inbound `replay`), like the usage limits
//! (`limits`). The figures are account-wide, so the kept ones outlive a
//! conversation switch; they are state, never part of the conversation record.
//! MICA never saves them: micl writes one file per Claude account in
//! `$(user-state)` (`file_for`), and `--usage` prints the active account's
//! after the windows (`line`) and each other account's with its age (`summary`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microprotocol::ui_events::UsageSpend;

use microharness_events::events::{self, Event};

use super::limits::report::{ago, when};

/// `default`'s file; each other account's is `usage-spend-NAME.json`
pub const FILE_NAME: &str = "usage-spend.json";

/// the last figures of each source
static LAST: Mutex<BTreeMap<String, UsageSpend>> = Mutex::new(BTreeMap::new());

/// keep the figures as their source's last, unless older ones than those
/// kept (by `fetched_at`): whether they are the newest, to forward
pub fn seen(spend: &UsageSpend) -> bool {
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.get(&spend.source).is_some_and(|kept| !spend.supersedes(kept)) {
        return false;
    }
    last.insert(spend.source.clone(), spend.clone());
    true
}

/// send the kept figures again, one event per source (after a `replay`)
pub fn resend() {
    let kept: Vec<UsageSpend> = LAST.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
    for spend in kept {
        events::emit(Event::UsageSpend(spend));
    }
}

/// the file in `state` that holds the spend of `account`: `usage-spend.json` is `default`'s,
/// `usage-spend-NAME.json` each other account's; None for an invalid name. Unlike the limits
/// (`usage-limits.json` always holds the active account's), these names are fixed and never
/// renamed on a switch, so the active account's spend is `file_for(state, active)`. micl keeps
/// the files; each has a lock file beside it, which is micl's. The rule is fx-microprotocol's
/// `claude_accounts::spend_file_for` (since v6.13.0), the one micl writes by
pub fn file_for(state: &Path, account: &str) -> Option<PathBuf> {
    microprotocol_util::claude_accounts::spend_file_for(state, account)
}

/// the file's figures: none when it is missing or cannot be read (its extra
/// keys, `next_after` and `backoff`, are micl's and ignored here)
pub fn read(path: &Path) -> Option<UsageSpend> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// what `--usage` adds after the windows for the file at `path`, at `now`: a
/// line, or nothing when there is no file
pub fn report(path: &Path, now: i64) -> String {
    read(path).map(|spend| format!("{}\n", line(&spend, now))).unwrap_or_default()
}

/// another account's line for `--usage`: `line` and its age, `(5 min ago)`
pub fn summary(spend: &UsageSpend, now: i64) -> String {
    format!("{} ({})", line(spend, now), ago(now - spend.fetched_at))
}

/// `extra usage: US$5.41 of US$20.00 this month (US$14.59 left); balance unknown; as of 14:05+08:00`
pub fn line(spend: &UsageSpend, now: i64) -> String {
    let mut parts: Vec<String> = Vec::new();
    if spend.enabled == Some(false) {
        parts.push("off".into());
    } else {
        parts.push(match (&spend.used, &spend.limit, spend.capped) {
            (Some(used), Some(limit), _) => match limit.minus(used) {
                Some(left) if left.amount_minor < 0 => {
                    let over = used.minus(limit).map_or(String::new(), |over| format!("over by {}", over.display()));
                    format!("{} of {} this month ({over})", used.display(), limit.display())
                }
                Some(left) => format!("{} of {} this month ({} left)", used.display(), limit.display(), left.display()),
                None => format!("{} of {} this month", used.display(), limit.display()),
            },
            (Some(used), None, Some(false)) => format!("{} this month, no cap", used.display()),
            (Some(used), None, _) => format!("{} this month", used.display()),
            (None, Some(limit), _) => format!("capped at {} a month, spend unknown", limit.display()),
            (None, None, _) => "no spend figures".into(),
        });
        if spend.limit_hit == Some(true) {
            parts.push("limit reached".into());
        }
        parts.push(match &spend.balance {
            Some(balance) => format!("balance {}", balance.display()),
            None => "balance unknown".into(),
        });
    }
    parts.push(format!("as of {}", when(spend.fetched_at, now, false)));
    if let Some(failed) = spend.failed_at {
        let why = spend.error.as_deref().map_or(String::new(), |e| format!(": {e}"));
        parts.push(format!("the fetch at {} failed{why}", when(failed, now, false)));
    }
    format!("extra usage: {}", parts.join("; "))
}

#[cfg(test)]
mod tests;
