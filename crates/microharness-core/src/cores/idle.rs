//! Idle compaction: compact a conversation left idle shortly before its
//! prompt cache expires. While the cache is warm, the compaction reads the
//! history at a tenth of the input price; after expiry, the next request
//! (a turn or a compaction) re-sends all of it at full price.
//!
//! - **The timer** restarts at every API request the core makes (its `usage`
//!   event), not at the human's last message: a long turn keeps the cache
//!   warm. One per conversation; only the current one is ever compacted.
//! - **It fires** a sixth of the cache lifetime before expiry (at least 30
//!   seconds before), at the prompt only: no turn is running and no question
//!   or approval is open. A line the human sends meanwhile waits for it, as
//!   for `/compact-agent`, whose path it takes.
//! - **Only when** the conversation's context holds at least the minimum
//!   size (the core's own measure: its `percent` of the compaction
//!   threshold), and nothing is left for a bare Enter to resend.
//! - **The lifetime:** the claude core's is an hour, or five minutes while
//!   the account is on usage overage (the core's `usage-limits` event says
//!   so); the micro core's is its provider's `prompt-cache-ttl`, else five
//!   minutes on an anthropic-messages provider, and a provider with neither
//!   gets no idle compaction.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use microprotocol::core_wire::Status;
use microprotocol_util::sessionlog;
use microprotocol::ui_events::{UsageLimits, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use serde_json::json;

use super::{link, Core, Session};
use microharness_config::config;
use crate::conversation;
use microharness_events::events::{self, Event, Severity, Voice};

/// each conversation's last API request
static LAST_REQUEST: Mutex<BTreeMap<PathBuf, Instant>> = Mutex::new(BTreeMap::new());

/// the notice in the transcript when it compacts, so the human knows why
pub const NOTICE: &str = "[compacting while idle, before the prompt cache expires]";

/// the Claude subscription is on usage overage, as the claude core last saw
static OVERAGE: AtomicBool = AtomicBool::new(false);

/// the claude core's cache lifetime: Claude Code writes its cache for an hour
/// (nearly every cache write measured was 1h), and for five minutes on usage
/// overage
fn claude_cache_ttl() -> Duration {
    Duration::from_secs(if OVERAGE.load(Ordering::SeqCst) { 5 * 60 } else { 60 * 60 })
}

/// a core's `usage-limits` event: the subscription's overage state, when the
/// figures are Claude's and report it (absent leaves the last one standing)
pub fn usage_limits(limits: &UsageLimits) {
    if limits.source != USAGE_SOURCE_CLAUDE_SUBSCRIPTION {
        return;
    }
    if let Some(in_use) = limits.overage.as_ref().and_then(|o| o.in_use) {
        OVERAGE.store(in_use, Ordering::SeqCst);
    }
}

/// how long before expiry it fires: a sixth of the lifetime (10 minutes of
/// an hour, so it lands at 50 while the cache is warm), at least 30 s (and at
/// most half of it, for a lifetime shorter than a minute)
pub fn lead(ttl: Duration) -> Duration {
    (ttl / 6).max(Duration::from_secs(30)).min(ttl / 2)
}

/// a debug build's test seam: the cache lifetime in milliseconds, so a test
/// sees an idle compaction in seconds. A release build (every install)
/// ignores it
const TTL_FOR_TESTS: &str = "MICA_TEST_CACHE_TTL_MS";

fn ttl_for_tests() -> Option<Duration> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var(TTL_FOR_TESTS).ok()?.parse().ok().map(Duration::from_millis)
}

/// idle compaction's settings for a core, on the bound provider
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// the prompt cache's lifetime
    pub ttl: Duration,
    /// the smallest context it compacts, in tokens
    pub min_tokens: i64,
    /// the core's compaction threshold, which its `percent` is of
    pub compact_at: i64,
}

/// None when idle compaction is off: switched off (globally, or for the
/// provider), or a micro-core provider with no known cache lifetime
pub fn policy(core: Core) -> Option<Policy> {
    let policy = configured_policy(core)?;
    Some(Policy { ttl: ttl_for_tests().unwrap_or(policy.ttl), ..policy })
}

fn configured_policy(core: Core) -> Option<Policy> {
    let conversation = &config::cfg().conversation;
    let compact_at = link::compact_at(core);
    match core {
        Core::Claude => {
            let tuning = config::inference::tuning();
            tuning.idle_compact.unwrap_or(conversation.idle_compact).then(|| Policy {
                ttl: claude_cache_ttl(), min_tokens: tuning.idle_compact_min.unwrap_or(conversation.idle_compact_min), compact_at })
        }
        Core::Micro => {
            let tuning = config::inference::tuning();
            if !tuning.idle_compact.unwrap_or(conversation.idle_compact) {
                return None;
            }
            Some(Policy { ttl: config::inference::cache_ttl()?, min_tokens: tuning.idle_compact_min.unwrap_or(conversation.idle_compact_min),
                          compact_at })
        }
    }
}

/// a core's cache lifetime, idle compaction on or off: None for a
/// micro-core provider with no known one
pub(crate) fn cache_ttl(core: Core) -> Option<Duration> {
    let ttl = match core {
        Core::Claude => claude_cache_ttl(),
        Core::Micro => config::inference::cache_ttl()?,
    };
    Some(ttl_for_tests().unwrap_or(ttl))
}

/// when the current conversation's prompt cache expires, for the prompt
/// frame's countdown (fx-microprotocol 1.92.0, its `docs/cache-countdown.md`):
/// its last API request plus the core's cache lifetime, RFC 3339 in UTC. A
/// time already past is sent as it is (the front end shows the cache cold);
/// None with no lifetime known, or no request since the session began or the
/// conversation was compacted
pub fn cache_expires_at() -> Option<String> {
    let last = *LAST_REQUEST.lock().expect("idle lock").get(&conversation::current_path())?;
    let expires = last + cache_ttl(super::current())?;
    let (now, wall) = (Instant::now(), SystemTime::now());
    let at = if expires >= now { wall + (expires - now) } else { wall - (now - expires) };
    Some(rfc3339_utc(at))
}

/// `2026-11-13T13:20:00Z`: a time in UTC, to the second (rounded to the
/// nearest, so a countdown does not read a second short)
pub fn rfc3339_utc(at: SystemTime) -> String {
    let epoch = at.duration_since(UNIX_EPOCH).map(|d| (d.as_millis() + 500) / 1000).unwrap_or(0) as i64;
    let (y, m, d) = microprotocol_util::clock::civil_from_days(epoch.div_euclid(86_400));
    let s = epoch.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s % 3600 / 60, s % 60)
}

/// the core made an API request for `conversation`: its timer restarts
pub fn request_seen(conversation: &Path) {
    seen_at(conversation, Instant::now());
}

pub(crate) fn seen_at(conversation: &Path, at: Instant) {
    LAST_REQUEST.lock().expect("idle lock").insert(conversation.to_path_buf(), at);
}

/// `conversation` was compacted: its new context is not cached yet (and the cold-resume gate's
/// record of its last request goes too)
pub fn forget(conversation: &Path) {
    LAST_REQUEST.lock().expect("idle lock").remove(conversation);
    super::cold::forget(conversation);
    // the context's size goes with it: the next prompt carries 0 (075216)
    if conversation == conversation::current_path() {
        super::context_size::reset();
    }
}

/// every timer gone: a fresh session
pub fn reset() {
    LAST_REQUEST.lock().expect("idle lock").clear();
    super::context_size::unknown(); // a fresh session: no figure until its first usage
    OVERAGE.store(false, Ordering::SeqCst);
}

/// when the prompt gives way to an idle compaction of the current
/// conversation, at `status` (the core's last report); None when it does not
pub fn due(status: &Status) -> Option<Instant> {
    if status.resendable {
        return None; // the last turn did not end in an answer: a bare Enter resends it
    }
    if super::limited::is_limited() {
        return None; // a limited agent's request would only be rejected
    }
    let policy = policy(super::current())?;
    if status.percent.saturating_mul(policy.compact_at) / 100 < policy.min_tokens {
        return None;
    }
    let last = *LAST_REQUEST.lock().expect("idle lock").get(&conversation::current_path())?;
    let expires = last + policy.ttl;
    (Instant::now() < expires).then(|| expires - lead(policy.ttl))
}

/// the prompt waited until `due` with nothing sent: compact now, through
/// `/compact-agent`'s path (which forgets the timer)
pub fn compact(session: &mut Session) {
    let path = conversation::current_path();
    if super::limited::is_limited() {
        // a limit arrived since the deadline was set: the request would only be rejected
        sessionlog::log("idle-compact-skipped", json!({"conversation": conversation::file_name(&path), "reason": "limited"}));
        forget(&path);
        return;
    }
    let idle = LAST_REQUEST.lock().expect("idle lock").get(&path).map(|at| at.elapsed().as_secs());
    sessionlog::log_at(sessionlog::Level::Info, "idle-compact", json!({"conversation": conversation::file_name(&path), "percent": session.status.percent,
                                           "idle_secs": idle}));
    tracing::info!(target: "core", "idle compact: context {:?}% full, idle {idle:?} s", session.status.percent);
    events::emit(Event::Notice { text: NOTICE.into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
    link::compact(session);
    forget(&path); // a compaction that failed must not fire again and again
}

#[cfg(test)]
mod tests;
