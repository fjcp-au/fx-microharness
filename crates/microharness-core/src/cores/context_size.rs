//! The size of the context's last request, and the recommended maximum it is warned against (075216, design 004435).
//!
//! - **`tokens`** is the whole input of the last `usage` the core reported. It rides on the `prompt` frame and, after a
//!   `usage`, on a `context-status`.
//! - **The maximum** is `[agent.context] context-max-tokens`; 0 turns the warning off. It is advice: nothing is capped.
//! - **One `context-over-max` log line** is written when `tokens` goes from at or under the maximum to over it, and again
//!   after a drop and a new crossing.
//! - **The reset:** a compaction or a clear forgets the context (`idle::forget`): `tokens` is 0, and the estimate of the new
//!   context is set by whoever starts it (a core's `ready` after a clear, the `compacted` record), never by the reset.
//! - **The estimate** (175628): before a real figure exists, the size miha expects the first request to have (what it
//!   sends: the prompt, the instructions, the tools, and the core's own additions). It is for display only: `tokens`, the
//!   over-maximum line, idle compaction and the cold gate never read it. The first real `usage`, or a core `status` above
//!   0%, ends it, and one `context-estimate` line says how far off it was.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Mutex;

use microprotocol_util::sessionlog;
use serde_json::json;

use microharness_config::config;

/// the last request's input size; -1 until a `usage` has come in this session
static TOKENS: AtomicI64 = AtomicI64::new(-1);
/// whether the last size was over the maximum (the crossing is logged once)
static OVER: AtomicBool = AtomicBool::new(false);

/// the estimate of the context's size, -1 when none stands (175628)
static ESTIMATE: AtomicI64 = AtomicI64::new(-1);
/// where the estimate came from: `sum`, `cache`, `post-tokens` or `summary`
static SOURCE: Mutex<&'static str> = Mutex::new("sum");
/// the denominator of the estimate's percent: the core's compaction threshold, 0 when unknown
static COMPACTS_AT: AtomicI64 = AtomicI64::new(0);

/// the recommended maximum, None when the warning is off
pub fn max_tokens() -> Option<u64> {
    max_tokens_i64().map(|m| m as u64)
}

fn max_tokens_i64() -> Option<i64> {
    Some(config::cfg().conversation.context_max_tokens).filter(|m| *m > 0)
}

/// the last request's size, None before any `usage`; 0 after a compaction or a clear
pub fn tokens() -> Option<u64> {
    Some(TOKENS.load(Ordering::SeqCst)).filter(|t| *t >= 0).map(|t| t as u64)
}

/// a `usage` came in with the request's whole input
pub fn record(input: i64) {
    record_against(input, max_tokens_i64());
}

/// what the core adds to every request beyond the prompt and tools it was given (its `ready`'s `overhead_tokens`)
static OVERHEAD: AtomicI64 = AtomicI64::new(0);

pub fn set_overhead(tokens: i64) {
    OVERHEAD.store(tokens.max(0), Ordering::SeqCst);
}

pub fn overhead() -> i64 {
    OVERHEAD.load(Ordering::SeqCst)
}

/// the core's compaction threshold, the denominator of the estimate's percent (0: the core has none)
pub fn set_compacts_at(tokens: i64) {
    COMPACTS_AT.store(tokens.max(0), Ordering::SeqCst);
}

/// an estimate of the context's size now, from `source`; a figure of 0 or less leaves none
pub fn set_estimate(tokens: i64, source: &'static str) {
    ESTIMATE.store(if tokens > 0 { tokens } else { -1 }, Ordering::SeqCst);
    *SOURCE.lock().expect("estimate source lock") = source;
}

/// the estimate that stands as a front end gets it: its percent of the threshold (None without one) and its tokens
pub fn estimate() -> Option<(Option<i64>, u64)> {
    let tokens = Some(ESTIMATE.load(Ordering::SeqCst)).filter(|t| *t > 0)?;
    let at = COMPACTS_AT.load(Ordering::SeqCst);
    let percent = (at > 0).then(|| (tokens * 100 / at).min(100));
    Some((percent, tokens as u64))
}

/// the core's threshold: the one it reports, else miha's own for it
pub fn compacts_at_of(reported: Option<i64>, fallback: i64) -> i64 {
    reported.unwrap_or(fallback)
}

/// the estimate a core's `ready` opens with, and where it came from; None when a real figure already stands
/// (the core's own percent, or a size from a call: a core restarted mid-session)
/// - no messages: the sum
/// - messages and a `cache.json` input: that input
/// - messages and none: the sum and the entries' tokens
pub fn opening(core_percent: i64, messages: usize, cache_input: Option<i64>, sum: i64, entries_tokens: i64) -> Option<(i64, &'static str)> {
    if core_percent > 0 || tokens().is_some_and(|t| t > 0) {
        return None;
    }
    Some(match (messages, cache_input.filter(|i| *i > 0)) {
        (0, _) => (sum, "sum"),
        (_, Some(input)) => (input, "cache"),
        _ => (sum + entries_tokens, "sum"),
    })
}

/// the estimate after a compaction: the core's `post_tokens`, else the sum and the summary
pub fn compacted(post_tokens: Option<i64>, sum: i64, summary_tokens: i64) -> (i64, &'static str) {
    match post_tokens.filter(|p| *p > 0) {
        Some(post) => (post, "post-tokens"),
        None => (sum + summary_tokens, "summary"),
    }
}

/// the figures a `prompt` frame carries: the estimate's percent and size together, flagged, while one stands; else the
/// given percent and the last real size
pub fn frame_figures(percent: i64) -> (i64, Option<u64>, bool) {
    match estimate() {
        Some((p, tokens)) => (p.unwrap_or(percent), Some(tokens), true),
        None => (percent, tokens(), false),
    }
}

/// a real figure has come: the estimate ends; one line says how far off it was
fn end_estimate(real: i64) {
    let estimate = ESTIMATE.swap(-1, Ordering::SeqCst);
    if estimate > 0 {
        let source = *SOURCE.lock().expect("estimate source lock");
        sessionlog::log_at(sessionlog::Level::Info, "context-estimate", json!({"estimate": estimate, "real": real, "source": source}));
    }
}

/// a core's `status` above 0% is a real figure: the estimate ends (its `percent` is not logged against it)
pub fn real_percent() {
    ESTIMATE.store(-1, Ordering::SeqCst);
}

/// true when the size crossed the maximum with this call, and the line was written
fn record_against(input: i64, max: Option<i64>) -> bool {
    end_estimate(input);
    TOKENS.store(input, Ordering::SeqCst);
    // over means above: exactly at the maximum is no flag and no line
    let over = max.is_some_and(|m| input > m);
    if !over {
        OVER.store(false, Ordering::SeqCst);
        return false;
    }
    let crossed = !OVER.swap(true, Ordering::SeqCst);
    if crossed {
        sessionlog::log_at(sessionlog::Level::Info, "context-over-max", json!({"tokens": input, "max_tokens": max}));
    }
    crossed
}

/// the context was compacted or cleared: no size, and the next crossing logs again
pub fn reset() {
    TOKENS.store(0, Ordering::SeqCst);
    OVER.store(false, Ordering::SeqCst);
}

/// a fresh session: no figure until a `usage`, and the next crossing logs again
pub fn unknown() {
    TOKENS.store(-1, Ordering::SeqCst);
    OVER.store(false, Ordering::SeqCst);
    ESTIMATE.store(-1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests;
