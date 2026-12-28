//! The `usage` log line: one numbers-only line per model call, with the cause of any cold start (112327).
//!
//! - **Why:** the cache report must count every call and show where the cache writes go; the figures reached
//!   only the conversation record, which a script must not read (it holds message text)
//! - **One line per call:** the core sends one `usage` event per model call (020130), and each makes one line
//!   - the call that writes a compaction's summary is no `usage` event: its figures arrive on the compaction record,
//!     and it gets its own `usage` line, cause `compaction`
//!   - so every call is exactly one `usage` line; the report sums `usage` lines only, never the `compacted` line's
//!     `usage` (the same figures, kept there for the compaction's own record)
//! - **The cause** comes from the state the cold-check already keeps (`cache.json`, the call's request time, the core's
//!   cache lifetime), read before the call's own `usage` rewrites it; no copy of `start-cache`'s reason fields
//!   - `compaction`: the call that wrote a compaction's summary
//!   - `after-compaction`: the first call after a compaction
//!   - `first`: no last request is kept (a new agent, or after a clear)
//!   - `idle-gap`: the call's request went out a cache lifetime or more after the last one (`gap_min` says how long),
//!     also inside a turn (an approval, a long build)
//!   - `normal`: anything else
//! - **The request time** is the usage event's arrival less its `latency_ms` when it carries one, else the turn's send time
//! - **The trigger** (094841) is what started the turn that made the call, in milo's words: `human`, `mail`, `schedule`,
//!   `agent`, `harness`, plus `limit-retry` (a resend after a usage limit) and `outside-turn` (a call with no turn: an idle,
//!   install or switch compaction); `trigger_id` is a reminder's id or a nudge's first mail id
//! - **Numbers and ids only:** no prompt or message text

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use super::{cold, idle, Core};
use crate::conversation;

/// a compaction happened and no call has followed it yet
static AFTER_COMPACTION: AtomicBool = AtomicBool::new(false);

/// the turn in progress: what started it, and the id of the reminder or nudge's first mail when it has one
static TRIGGER: Mutex<Option<(&'static str, Option<String>)>> = Mutex::new(None);

/// the trigger of a line: `empty` is an empty line, which with an origin is the harness resending a turn a limit cut
pub(crate) fn trigger_of(origin: Option<&str>, empty: bool) -> &'static str {
    match origin {
        None | Some("") => "human",
        _ if empty => "limit-retry",
        Some("mail") => "mail",
        Some("schedule") => "schedule",
        Some("agent") => "agent",
        Some(_) => "harness",
    }
}

/// holds the turn's trigger until dropped, on every way out of the turn
pub struct TurnTrigger;

impl Drop for TurnTrigger {
    fn drop(&mut self) {
        *TRIGGER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// a turn starts (or its cold gate, whose compaction it causes): its calls carry `trigger` and `id` until the guard drops
pub fn turn(trigger: &'static str, id: Option<String>) -> TurnTrigger {
    *TRIGGER.lock().unwrap_or_else(|e| e.into_inner()) = Some((trigger, id));
    TurnTrigger
}

/// the mail ids of a nudge's turn: the first one is the turn's `trigger_id`, when the turn is a mail turn with none yet
pub fn mail_ids(ids: &[String]) {
    if let Some(("mail", id @ None)) = TRIGGER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        *id = ids.first().cloned();
    }
}

fn current() -> (&'static str, Option<String>) {
    TRIGGER.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or(("outside-turn", None))
}

/// the context was compacted: the next call is the first after it
pub fn compacted() {
    AFTER_COMPACTION.store(true, Ordering::SeqCst);
}

/// the cause of a call, and the gap in minutes for an idle gap. `request_at_ms` is when the call's request went out
/// (0 when unknown, which has no gap); `last` is the previous call, whose `usage` rewrote `cache.json`
pub(crate) fn cause(after_compaction: bool, last: Option<&cold::Last>, request_at_ms: i64, ttl: Option<Duration>) -> (&'static str, Option<i64>) {
    if after_compaction {
        return ("after-compaction", None);
    }
    let Some(last) = last else { return ("first", None) };
    let gap_ms = request_at_ms.saturating_sub(last.at_ms);
    match ttl {
        Some(ttl) if request_at_ms > 0 && gap_ms >= ttl.as_millis() as i64 => ("idle-gap", Some(gap_ms / 60_000)),
        _ => ("normal", None),
    }
}

/// when a call's request went out: the event's arrival less its latency, else the turn's send time
pub(crate) fn request_at(now_ms: i64, latency_ms: Option<i64>, turn_sent_at_ms: i64) -> i64 {
    latency_ms.filter(|l| *l >= 0).map_or(turn_sent_at_ms, |l| now_ms - l)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// the line's fields: the conversation's name, the cause and the call's figures, the usage event's names
pub(crate) fn fields(name: &str, cause: &str, trigger: &str, trigger_id: Option<&str>, gap_min: Option<i64>, input: Option<i64>,
                     cache_read: Option<i64>, cache_created: Option<i64>, output: Option<i64>) -> Value {
    let mut fields = json!({"conversation": name, "cause": cause, "trigger": trigger, "input": input, "cache_read": cache_read,
                            "cache_created": cache_created, "output": output});
    if let Some(id) = trigger_id {
        fields["trigger_id"] = json!(id);
    }
    if let Some(minutes) = gap_min {
        fields["gap_min"] = json!(minutes);
    }
    fields
}

/// a `usage` event came: log its line. Call it before `cold::usage`, which rewrites `cache.json`
pub fn on_usage(conversation: &Path, core: Core, input: Option<i64>, cache_read: Option<i64>, cache_created: Option<i64>,
                output: Option<i64>, latency_ms: Option<i64>) {
    let after = AFTER_COMPACTION.swap(false, Ordering::SeqCst);
    let at = request_at(now_ms(), latency_ms, cold::sent_at_ms());
    let (cause, gap_min) = cause(after, cold::read(conversation).as_ref(), at, idle::cache_ttl(core));
    let name = conversation::file_name(conversation);
    let (trigger, id) = current();
    sessionlog::log_at(sessionlog::Level::Info, "usage", fields(&name, cause, trigger, id.as_deref(), gap_min, input, cache_read, cache_created, output));
}

/// a compaction record came: log the summarising call's `usage` line (cause `compaction`) when the core reported its
/// figures, then mark the next call. The order matters: the flag is for the call after, never this one
pub fn on_compaction(conversation: &Path, usage: Option<&microprotocol::core_wire::CompactionUsage>) {
    if let Some(u) = usage {
        let name = conversation::file_name(conversation);
        let (trigger, id) = current();
        sessionlog::log_at(sessionlog::Level::Info, "usage", fields(&name, "compaction", trigger, id.as_deref(), None, u.input, u.cache_read, u.cache_created, u.output));
    }
    compacted();
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn last(at_ms: i64) -> cold::Last {
        cold::Last { at_ms, ..Default::default() }
    }

    const TTL: Option<Duration> = Some(Duration::from_secs(3600));

    #[test]
    fn a_call_with_no_last_request_is_the_first() {
        assert_eq!(cause(false, None, 5_000, TTL), ("first", None));
    }

    #[test]
    fn the_call_after_a_compaction_is_tagged_whatever_else_holds() {
        assert_eq!(cause(true, None, 5_000, TTL), ("after-compaction", None));
        assert_eq!(cause(true, Some(&last(0)), 9_000_000, TTL), ("after-compaction", None));
    }

    #[test]
    fn a_turn_sent_a_cache_lifetime_after_the_last_request_is_an_idle_gap_in_minutes() {
        let at = 1_000_000;
        assert_eq!(cause(false, Some(&last(at)), at + 3_600_000 + 30_000, TTL), ("idle-gap", Some(60)));
        assert_eq!(cause(false, Some(&last(at)), at + 3_599_000, TTL).0, "normal");
    }

    #[test]
    fn a_later_call_in_a_turn_and_a_core_with_no_lifetime_are_normal() {
        // the previous call's `usage` is newer than the turn's send time
        assert_eq!(cause(false, Some(&last(9_000)), 5_000, TTL), ("normal", None));
        assert_eq!(cause(false, Some(&last(0)), 99_999_999, None), ("normal", None));
        assert_eq!(cause(false, Some(&last(0)), 0, TTL), ("normal", None), "before any turn there is no send time");
    }

    #[test]
    fn the_line_holds_numbers_and_ids_only() {
        let v = fields("c.jsonl", "idle-gap", "mail", Some("m1"), Some(75), Some(900), Some(10), Some(800), Some(40));
        assert_eq!(v, json!({"conversation": "c.jsonl", "cause": "idle-gap", "trigger": "mail", "trigger_id": "m1", "gap_min": 75,
                             "input": 900, "cache_read": 10, "cache_created": 800, "output": 40}));
        let v = fields("c.jsonl", "normal", "human", None, None, None, None, None, None);
        assert!(v.get("gap_min").is_none() && v.get("trigger_id").is_none() && v["cache_read"].is_null());
        assert_eq!(v["trigger"], "human");
    }

    #[test]
    fn the_trigger_comes_from_the_origin_and_whether_the_line_is_empty() {
        for (origin, empty, want) in [(None, false, "human"), (None, true, "human"), (Some(""), false, "human"), (Some("mail"), false, "mail"),
                                      (Some("schedule"), false, "schedule"), (Some("agent"), false, "agent"), (Some("harness"), false, "harness"),
                                      (Some("odd"), false, "harness"), (Some("harness"), true, "limit-retry"), (Some("mail"), true, "limit-retry")] {
            assert_eq!(trigger_of(origin, empty), want, "{origin:?} empty={empty}");
        }
    }

    #[test]
    fn the_guard_sets_and_clears_the_turn_and_mail_ids_name_a_mail_turn_once() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(current(), ("outside-turn", None));
        {
            let _t = turn("schedule", Some("r1".into()));
            mail_ids(&["m1".into()]);
            assert_eq!(current(), ("schedule", Some("r1".into())), "only a mail turn takes mail ids");
        }
        assert_eq!(current(), ("outside-turn", None));
        {
            let _t = turn("mail", None);
            mail_ids(&["m1".into(), "m2".into()]);
            mail_ids(&["m3".into()]);
            assert_eq!(current(), ("mail", Some("m1".into())));
        }
        assert_eq!(current(), ("outside-turn", None));
    }

    #[test]
    fn a_second_call_in_a_turn_a_lifetime_after_the_first_is_an_idle_gap() {
        // the turn went out at 1_000; its first call's usage (at 5_000) is in cache.json; the second call's request
        // went out an hour later, after an approval: arrival 3_700_000 less a latency of 4_000
        let first_usage_at = 5_000;
        let at = request_at(3_700_000, Some(4_000), 1_000);
        assert_eq!(at, 3_696_000);
        assert_eq!(cause(false, Some(&last(first_usage_at)), at, TTL), ("idle-gap", Some(61)));
        // with no latency the turn's send time stands, which is before the last usage: no gap
        assert_eq!(cause(false, Some(&last(first_usage_at)), request_at(3_700_000, None, 1_000), TTL).0, "normal");
        assert_eq!(request_at(3_700_000, Some(-1), 1_000), 1_000, "a negative latency is not believed");
    }

    #[test]
    fn compacted_marks_the_next_call_once() {
        AFTER_COMPACTION.store(false, Ordering::SeqCst);
        compacted();
        assert!(AFTER_COMPACTION.swap(false, Ordering::SeqCst));
        assert!(!AFTER_COMPACTION.swap(false, Ordering::SeqCst));
    }
}
