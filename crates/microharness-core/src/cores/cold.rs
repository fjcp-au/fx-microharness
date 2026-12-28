//! The cold-resume gate: before a turn's first request, when the prompt cache
//! has gone cold and the context is large, ask whether to spend the re-read
//! (design: fx-agents-arch's `docs/2026-11-26-limits-and-cold-resume-design.md`,
//! part 4).
//!
//! - **Knowing it is cold:** the core cannot say beforehand, so MICA estimates
//!   from the clock, as idle compaction does: the time since the conversation's
//!   last request against the core's cache lifetime (`idle::cache_ttl`). The last
//!   request is kept in `cache.json` in the agent's directory at each `usage`
//!   event, so a restart (exactly when a cold resume happens) still knows it. Every core sends one `usage`
//!   per model call (the claude core too, since 020130), so the `cold-check` reads the turn's first call, and
//!   `cache.json` keeps its last.
//! - **Cold means** the last request plus the lifetime has passed, or the model
//!   or provider is not the one the cache was written for, or no record exists
//!   (a conversation older than this, or one just compacted or cleared). A core
//!   with no lifetime known gets no gate.
//! - **Also cold:** the Claude account is not the one the last request went to (each account's cache is its own,
//!   101950), or the preamble's hash differs (the system prompt and the tool list, which open every request and key its
//!   cache, 101952). A record from before these were kept judges on the rest. The claude core's own part of the prompt
//!   (Claude Code's text) is not seen: `cold-check` shows what that misses. A pending MCP change is applied before the
//!   hash, so the hash is of the list the turn sends. The gate comes before the turn's `follow_config`, so a prompt that a
//!   reconfigure at the turn's start changes is missed by the gate; `predict` comes after it and logs it (`why: preamble`).
//! - **Large means** the context is at least `cold-resume-min-tokens`: the last
//!   request's whole input, else the core's `percent` of its compaction threshold.
//! - **The gate** is an approval with choices (Send, Compact first, Clear context,
//!   Cancel; the default is Send). A front end without choices shows y/N: `y` is
//!   Send and any decline is Cancel. Nothing answers it for the human: no
//!   five-minute pass, and no setting, gives it a `y`.
//! - **A turn the harness started** follows `cold-resume-unattended` (ask, compact,
//!   send); a typed line always asks.
//! - **Checked afterwards:** the first `usage` of a turn makes the `cold-check`
//!   line, with what was predicted and what came; it is logged when the turn ends.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use microprotocol::core_wire::Status;
use microprotocol::limits::{self, COLD_CANCEL, COLD_CLEAR, COLD_COMPACT, COLD_SEND};
use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use super::{idle, link, Core, Session};
use crate::conversation;
use microharness_config::config::{self, conversation::ColdUnattended};
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::{gates, record};

/// the file in the agent's directory that keeps the last request
pub const FILE: &str = "cache.json";

/// the claude core's session file (fx-microclaude's `claude-session`): without it the core starts a fresh
/// Claude session, given the record's current segment
const CLAUDE_SESSION_FILE: &str = "claude-session";

/// the last API request of a conversation, as `cache.json` keeps it
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Last {
    /// epoch milliseconds
    pub at_ms: i64,
    pub provider: String,
    pub model: String,
    /// the request's whole input, as the `usage` event's `input` gives it (uncached, read and created together)
    pub input: i64,
    /// the Claude account the request went to (`account_for`); None for another provider, and in a record from before
    pub account: Option<String>,
    /// the hash of what came before the conversation (`hash_preamble`); None in a record from before
    pub preamble: Option<String>,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// the file as written for a request at `at_ms`
fn last_json(last: &Last) -> Value {
    json!({"at_ms": last.at_ms, "at": idle::rfc3339_utc(UNIX_EPOCH + Duration::from_millis(last.at_ms.max(0) as u64)),
           "provider": last.provider, "model": last.model, "input": last.input, "account": last.account, "preamble": last.preamble})
}

/// the last request kept for a conversation: None when there is no file, or one that is not this format
pub fn read(conversation: &Path) -> Option<Last> {
    let value: Value = serde_json::from_str(&std::fs::read_to_string(conversation.join(FILE)).ok()?).ok()?;
    Some(Last { at_ms: value["at_ms"].as_i64()?, provider: value["provider"].as_str()?.to_string(),
                model: value["model"].as_str()?.to_string(), input: value["input"].as_i64().unwrap_or(0),
                account: value["account"].as_str().map(str::to_string), preamble: value["preamble"].as_str().map(str::to_string) })
}

/// the Claude account a request goes to, as `cache.json` keeps it: the name told to the core (`account`), `default` when
/// none is (a lone account); None off the Claude subscription
pub(crate) fn account_for(claude_code: bool, account: Option<String>) -> Option<String> {
    claude_code.then(|| account.unwrap_or_else(|| microprotocol_util::claude_accounts::DEFAULT_ACCOUNT.to_string()))
}

/// the hash of what opens a request, before the conversation: the system prompt and the tool list (each part's length
/// goes first, so the parts never run together); 16 hex digits
pub(crate) fn hash_preamble(system_prompt: &str, tools: &[Value]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for part in std::iter::once(system_prompt.to_string()).chain(tools.iter().map(Value::to_string)) {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hasher.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// the conversation's last request, kept; a directory that is gone (the agent was renamed or deleted
/// under a running core) is not made again
pub fn write(conversation: &Path, last: &Last) {
    if conversation.is_dir() {
        let _ = std::fs::write(conversation.join(FILE), last_json(last).to_string());
    }
}

/// the conversation was compacted or cleared: its new context is not cached yet
pub fn forget(conversation: &Path) {
    let _ = std::fs::remove_file(conversation.join(FILE));
}

/// why the cache is taken as cold, or that it is warm
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Warm,
    /// the last request plus the lifetime has passed
    Expired,
    /// the model or provider is not the one the cache was written for
    Changed,
    /// the Claude account is not the one the last request went to
    Account,
    /// the system prompt or the tool list is not the one the last request opened with
    Preamble,
    /// nothing is kept of a last request
    NoRecord,
}

/// what a request would be written for now; an account or preamble of None is not compared
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub account: Option<&'a str>,
    pub preamble: Option<&'a str>,
}

/// what the clock says of the cache before a request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assessment {
    pub why: Why,
    /// the context, in tokens
    pub tokens: i64,
    /// at least `cold-resume-min-tokens`
    pub large: bool,
    pub ttl: Duration,
    /// since the last request
    pub age: Option<Duration>,
}

impl Assessment {
    pub fn cold(&self) -> bool {
        self.why != Why::Warm
    }

    /// the gate asks
    pub fn asks(&self) -> bool {
        self.cold() && self.large
    }
}

/// the judgement itself, from its facts: the last request kept, the time now, the cache's lifetime, what the cache
/// would be written for now, the context in tokens and the least that is large
pub fn judge(last: Option<&Last>, now_ms: i64, ttl: Duration, target: &Target, status_tokens: i64, min_tokens: i64) -> Assessment {
    let age = last.map(|l| Duration::from_millis((now_ms - l.at_ms).max(0) as u64));
    // only what both sides know is compared: a record from before, or a part not known now, judges on the rest
    let differs = |kept: &Option<String>, now: Option<&str>| matches!((kept.as_deref(), now), (Some(k), Some(n)) if k != n);
    let why = match (last, age) {
        (None, _) | (_, None) => Why::NoRecord,
        (Some(l), _) if l.provider != target.provider || l.model != target.model => Why::Changed,
        (Some(l), _) if differs(&l.account, target.account) => Why::Account,
        (Some(l), _) if differs(&l.preamble, target.preamble) => Why::Preamble,
        (_, Some(age)) if age >= ttl => Why::Expired,
        _ => Why::Warm,
    };
    let tokens = last.map(|l| l.input).filter(|n| *n > 0).unwrap_or(status_tokens);
    Assessment { why, tokens, large: tokens >= min_tokens, ttl, age }
}

/// the least context the gate asks about: the provider's own, else `[agent.context]`'s, which is
/// `idle-compact-min-tokens` when unset
pub fn min_tokens() -> i64 {
    config::inference::tuning().cold_resume_min.unwrap_or(config::cfg().conversation.cold_resume_min)
}

/// the first turn back from the emergency provider: the agent is on its own provider again, and the last request kept
/// is the emergency provider's (the record's latest mark is that provider's `off`). Its cache is cold by nature, and
/// the request is the whole segment resent, not the small context the last request had
pub fn first_turn_back(last: Option<&Last>) -> bool {
    let Some((false, emergency, _)) = record::latest_emergency_mark() else { return false };
    // no request kept (an emergency clear or compaction drops `cache.json`) is the first turn back too
    config::inference::emergency_active().is_none()
        && last.is_none_or(|l| l.provider == emergency && l.provider != config::inference::provider().name)
}

/// the first turn on the emergency provider: its context starts at the switch, so there is no cache to lose and no
/// large resend to ask about; the last request kept is the normal provider's
pub(crate) fn first_emergency_turn(last: Option<&Last>) -> bool {
    config::inference::emergency_active().is_some() && last.is_none_or(|l| l.provider != config::inference::provider().name)
}

/// the whole resend of the normal view, in tokens, by the rough measure of a token to four bytes of the record's lines
pub(crate) fn resend_tokens() -> i64 {
    let bytes: usize = record::entries_for_send(false).iter().map(|e| e.to_line().len()).sum();
    (bytes / 4) as i64
}

/// the assessment now, for the current conversation and core; None when the core's cache lifetime is not known, and for
/// the first turn on the emergency provider (it has no gate). Before a turn starts, the account is the record's active
/// one: the turn's start moves the agent to it
pub fn assess(core: Core, status: &Status) -> Option<Assessment> {
    idle::cache_ttl(core)?;
    let claude_code = config::inference::is_claude_code(&config::inference::provider());
    let account = account_for(claude_code, config::inference::active_account());
    assess_for(core, status, account.as_deref(), &link::preamble_hash(core)).map(|(a, _)| a)
}

/// [`assess`] for a request on `account` that opens with `preamble`; the last request kept rides with it
fn assess_for(core: Core, status: &Status, account: Option<&str>, preamble: &str) -> Option<(Assessment, Option<Last>)> {
    let ttl = idle::cache_ttl(core)?;
    let provider = config::inference::provider();
    let last = read(&conversation::current_path());
    if first_emergency_turn(last.as_ref()) {
        return None;
    }
    let status_tokens = status.percent.saturating_mul(link::compact_at(core)) / 100;
    let target = Target { provider: &provider.name, model: &provider.model, account, preamble: Some(preamble) };
    let mut assessment = judge(last.as_ref(), now_ms(), ttl, &target, status_tokens, min_tokens());
    if first_turn_back(last.as_ref()) {
        assessment.tokens = resend_tokens();
        assessment.large = assessment.tokens >= min_tokens();
    }
    Some((assessment, last))
}

/// the prediction a turn's first request is checked against
struct Prediction {
    assessment: Option<Assessment>,
    /// the Claude account the turn's requests go to
    account: Option<String>,
    /// whether the account is the last request's; None when either is not known
    account_same: Option<bool>,
    /// whether the preamble's hash is the last request's; None when the record keeps none
    preamble_same: Option<bool>,
}

static PREDICTED: Mutex<Option<Prediction>> = Mutex::new(None);

/// what the turn's requests are written for, as `usage` keeps them in `cache.json`: the account and the preamble's hash
#[derive(Debug, Clone, Default)]
struct Written {
    account: Option<String>,
    preamble: Option<String>,
    /// the provider and model the turn's requests went to: a switch made during the turn moves the config, not the
    /// running core, so the cache is the old one's until the turn's end (133819)
    provider: Option<(String, String)>,
}

static WRITTEN: Mutex<Option<Written>> = Mutex::new(None);

/// a turn is about to make its request: what the clock says, kept for `usage`
pub fn predict(session: &Session) {
    SENT_AT_MS.store(now_ms(), std::sync::atomic::Ordering::SeqCst); // the start's gap is to here, not to the `usage`
    let core = super::current();
    // the account the turn's start has just told the core
    let claude_code = config::inference::is_claude_code(&config::inference::provider());
    let account = account_for(claude_code, config::inference::last_account());
    let preamble = link::preamble_hash(core);
    let assessed = assess_for(core, &session.status, account.as_deref(), &preamble);
    let kept = assessed.as_ref().and_then(|(_, last)| last.as_ref());
    let account_same = kept.and_then(|l| Some(l.account.as_deref()? == account.as_deref()?));
    let preamble_same = kept.and_then(|l| l.preamble.as_ref().map(|k| *k == preamble));
    let assessment = assessed.map(|(a, _)| a);
    let provider = config::inference::provider();
    *WRITTEN.lock().expect("cold lock") = Some(Written { account: account.clone(), preamble: Some(preamble),
                                                          provider: Some((provider.name, provider.model)) });
    *PREDICTED.lock().expect("cold lock") = Some(Prediction { assessment, account, account_same, preamble_same });
}

/// the check of a turn's first request, logged when the turn ends: the core's own log lines for the request
/// are written beside it, and the session log reads the same each run
static CHECKED: Mutex<Option<Value>> = Mutex::new(None);

/// the turn is over: log its `cold-check`, if its first request made one
pub fn flush() {
    if let Some(check) = CHECKED.lock().expect("cold lock").take() {
        sessionlog::log("cold-check", check);
    }
}

/// the request's `usage` came: note what was predicted against what came (logged by `flush`), then keep the request
pub fn usage(conversation: &Path, input: Option<i64>, cache_read: Option<i64>, cache_created: Option<i64>) {
    // the wire's `input` is the whole prompt (uncached, read and created); a core that sends none has its parts summed
    let whole = input.unwrap_or_else(|| cache_read.unwrap_or(0) + cache_created.unwrap_or(0));
    if let Some(prediction) = PREDICTED.lock().expect("cold lock").take() {
        let read = cache_read.unwrap_or(0);
        let came = if whole > 0 && read.saturating_mul(2) >= whole { "warm" } else { "cold" };
        let (predicted, why, age, ttl) = match &prediction.assessment {
            Some(a) => (if a.cold() { "cold" } else { "warm" }, format!("{:?}", a.why).to_lowercase(), a.age.map(|d| d.as_secs()), Some(a.ttl.as_secs())),
            None => ("unknown", String::new(), None, None),
        };
        *CHECKED.lock().expect("cold lock") = Some(json!({"conversation": conversation::file_name(conversation), "predicted": predicted,
                                                          "why": why, "age_secs": age, "ttl_secs": ttl, "input": whole,
                                                          "cache_read": cache_read, "cache_created": cache_created, "came": came,
                                                          "account": prediction.account, "account_matched": prediction.account_same,
                                                          "preamble_matched": prediction.preamble_same}));
    }
    let written = WRITTEN.lock().expect("cold lock").clone().unwrap_or_default();
    let (provider, model) = written.provider.clone().unwrap_or_else(|| {
        let p = config::inference::provider();
        (p.name, p.model)
    });
    write(conversation, &Last { at_ms: now_ms(), provider, model, input: whole,
                                account: written.account, preamble: written.preamble });
}

/// the state file of the last start's hashes, account and model, in the agent's directory
pub const START_FILE: &str = "start-cache.json";

/// the core processes started so far in this MICA process, and whether the latest one's first request has been logged
static CORE_STARTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static START_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// a core process has started (a new one for a model or role switch, the emergency provider, or one that exited): its
/// first request is a start of its own
pub fn core_started() {
    CORE_STARTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    START_LOGGED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// when the turn's request went out (`predict`): the gap is measured to here, the turn's first request
/// (the claude core sends one `usage` per call, the first at the end of its first call); 0 before any turn
static SENT_AT_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// when the turn's request went out (0 before any turn): the `usage` line's idle gap is measured to here
pub(crate) fn sent_at_ms() -> i64 {
    SENT_AT_MS.load(std::sync::atomic::Ordering::SeqCst)
}

/// why this start: the process's first core is a new agent (no `cache.json` kept) or a resume; a later one is a core restart
fn start_reason(starts: usize, had_record: bool) -> &'static str {
    match (starts <= 1, had_record) {
        (false, _) => "core_restart",
        (true, false) => "new_agent",
        (true, true) => "resume",
    }
}

/// what one start opens its requests with: hashes only, never prompt text
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StartKey {
    pub account: Option<String>,
    pub model: String,
    pub system: String,
    /// None when the toolbox has given no list yet
    pub tools: Option<String>,
}

/// the `start-cache` line's fields for a start's first request, and the state to keep for the next start. A cache
/// miss with every `same_*` true is the finding. The figures are the first `usage` miha sees, which the claude core
/// sends once per model call (020130), so it is the start's first call, the one the check means;
/// the core reports no 5-minute / 1-hour split, so none is logged
pub(crate) fn start_fields(now: &StartKey, input: Option<i64>, cache_read: Option<i64>, cache_created: Option<i64>,
                           last: Option<&Value>, gap_secs: Option<i64>, reason: &str) -> (Value, Value) {
    let state = json!({"system": now.system, "tools": now.tools, "account": now.account, "model": now.model});
    let same = |key: &str| last.map(|l| l[key] == state[key]);
    let fields = json!({"scope": "first_usage_of_start", "reason": reason, "gap_secs": gap_secs, "input": input, "cache_read": cache_read, "cache_created": cache_created, "account": now.account,
                        "model": now.model, "system_prompt": now.system, "tools": now.tools, "first": last.is_none(),
                        "same_prompt": same("system"), "same_tools": same("tools").filter(|_| !state["tools"].is_null() && last.is_some_and(|l| !l["tools"].is_null())), "same_account": same("account"),
                        "same_model": same("model")});
    (fields, state)
}

/// the first `usage` of this process: log its `start-cache` line against the last start, and keep this start's hashes
pub fn start_usage(conversation: &Path, core: Core, input: Option<i64>, cache_read: Option<i64>, cache_created: Option<i64>) {
    if START_LOGGED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let starts = CORE_STARTS.load(std::sync::atomic::Ordering::SeqCst);
    let (prompt, tools) = link::preamble_parts(core);
    let provider = config::inference::provider();
    let account = account_for(config::inference::is_claude_code(&provider), config::inference::last_account());
    let now = StartKey { account, model: provider.model, system: hash_preamble(&prompt, &[]), tools: (!tools.is_empty()).then(|| hash_preamble("", &tools)) };
    let sent = SENT_AT_MS.load(std::sync::atomic::Ordering::SeqCst);
    let sent_at = if sent > 0 { sent } else { now_ms() };
    sessionlog::log_at(sessionlog::Level::Info, "start-cache", start_line(conversation, &now, starts, sent_at, input, cache_read, cache_created));
}

/// the line's fields for a start at `conversation`: the gap, to when the request went out, is read from `cache.json` (so
/// call it before `usage` rewrites it); a record is `cache.json` or the last start's file, since a compaction drops the first, the last start from `start-cache.json`, which is rewritten with this start's
pub(crate) fn start_line(conversation: &Path, now: &StartKey, starts: usize, sent_at_ms: i64, input: Option<i64>,
                         cache_read: Option<i64>, cache_created: Option<i64>) -> Value {
    let last = std::fs::read_to_string(conversation.join(START_FILE)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let record = read(conversation);
    let gap = record.as_ref().map(|r| ((sent_at_ms - r.at_ms) / 1000).max(0));
    let (fields, state) = start_fields(now, input, cache_read, cache_created, last.as_ref(), gap, start_reason(starts, record.is_some() || last.is_some()));
    if conversation.is_dir() {
        // a temp file renamed into place: a torn write would read as a first start
        let temp = conversation.join(format!("{START_FILE}.tmp"));
        if std::fs::write(&temp, state.to_string()).is_ok() {
            let _ = std::fs::rename(&temp, conversation.join(START_FILE));
        }
    }
    fields
}

/// what a switch does with the cache it leaves behind (133819)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// the old cache is warm and the context large: compact on the old settings first
    Compact,
    /// leave it: why (`cold`, `small`, `limited`, `no-account-compact`)
    Skip(&'static str),
}

/// the decision, from the assessment of the new settings against the last request kept: None when the settings did not
/// move (the cache is the new settings' own); else compact only when the old cache is still warm and the context large.
/// `limited`: the account is at its limit, so a compaction would only be refused. `account_compact`: the core takes a
/// `compact` naming the old account, which a switch of account needs
pub fn switch_plan(a: &Assessment, limited: bool, account_compact: bool) -> Option<Switch> {
    if !matches!(a.why, Why::Changed | Why::Account) {
        return None;
    }
    // the assessment ranks a change above the clock: the age is the old cache's own
    if a.age.is_none_or(|age| age >= a.ttl) {
        return Some(Switch::Skip("cold"));
    }
    Some(if !a.large {
        Switch::Skip("small")
    } else if limited {
        Switch::Skip("limited")
    } else if a.why == Why::Account && !account_compact {
        Switch::Skip("no-account-compact")
    } else {
        Switch::Compact
    })
}

/// whether the core takes a `compact` that names its account (mitp 8.35.0's `compact.account`, claimed as
/// `compact-account` in its `ready`)
fn account_compact_offered(_core: Core) -> bool {
    link::compact_account_offered()
}

/// before the running core moves to the new settings: while it still holds the old ones and their cache is warm,
/// compact. Called by `link::switch`, never for the emergency provider's switches. A failed compaction is logged and the
/// switch goes on, cold as it would have
pub fn before_switch(session: &mut Session) {
    let Some(core) = link::running_core() else { return };
    let Some(ttl) = idle::cache_ttl(core) else { return };
    if config::inference::emergency_active().is_some() {
        return; // the emergency provider is billed per token, and its switch is made because the old one is down
    }
    let last = read(&conversation::current_path());
    if first_turn_back(last.as_ref()) {
        return; // leaving the emergency provider: its cache is not the one to save
    }
    let provider = config::inference::provider();
    let account = account_for(config::inference::is_claude_code(&provider), config::inference::active_account());
    let target = Target { provider: &provider.name, model: &provider.model, account: account.as_deref(), preamble: None };
    let status_tokens = session.status.percent.saturating_mul(link::compact_at(core)) / 100;
    let a = judge(last.as_ref(), now_ms(), ttl, &target, status_tokens, min_tokens());
    let Some(plan) = switch_plan(&a, super::limited::is_limited(), account_compact_offered(core)) else { return };
    let path = conversation::current_path();
    let mut fields = json!({"conversation": conversation::file_name(&path), "why": format!("{:?}", a.why).to_lowercase(), "tokens": a.tokens});
    match plan {
        Switch::Skip(reason) => fields["skipped"] = json!(reason),
        Switch::Compact => {
            notice("[switching: compacting first, while the cache is still warm]");
            let before = session.status.percent;
            // after an account switch the warm cache is the old account's: the core is told to compact under it
            let old_account = last.as_ref().and_then(|l| l.account.as_deref()).filter(|_| a.why == Why::Account);
            link::compact_under(session, old_account);
            fields["after"] = json!(session.status.percent.saturating_mul(link::compact_at(core)) / 100);
            if before > 0 && session.status.percent >= before {
                // the core reports its context no smaller: the compaction failed (the core's own notice says why)
                fields["failed"] = json!(true);
                notice("[compaction failed; switching as it is]");
            }
        }
    }
    sessionlog::log_at(sessionlog::Level::Info, "pre-cold-compact", fields);
}

/// the running core's cache as it stands now, for the settings it holds: `None` for a core with no cache lifetime.
/// What `prepare-cold` (133819, `prepare_cold`) judges a compaction by: only `Why::Warm` and `large` make one worth it
pub fn current(session: &Session) -> Option<Assessment> {
    let core = link::running_core()?;
    let ttl = idle::cache_ttl(core)?;
    let last = read(&conversation::current_path());
    let provider = config::inference::provider();
    let account = account_for(config::inference::is_claude_code(&provider), config::inference::active_account());
    let target = Target { provider: &provider.name, model: &provider.model, account: account.as_deref(), preamble: None };
    let status_tokens = session.status.percent.saturating_mul(link::compact_at(core)) / 100;
    Some(judge(last.as_ref(), now_ms(), ttl, &target, status_tokens, min_tokens()))
}

/// what the human chose at the gate, or the setting chose for a turn the harness started
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// the request goes as it is
    Send,
    /// compact, then the request
    Compact,
    /// clear the context in place, then the request
    Clear,
    /// nothing is sent
    Cancel,
}

/// what to do with a turn whose context is cold and large. `ask` puts the gate to the human and is called
/// exactly when the gate asks: a typed line always, and a turn the harness started when the setting is
/// `ask`. Nothing but the setting `send`, written in the config, sends it unasked
pub fn plan(attended: bool, unattended: ColdUnattended, ask: impl FnOnce() -> Action) -> Action {
    match (attended, unattended) {
        (false, ColdUnattended::Send) => Action::Send,
        (false, ColdUnattended::Compact) => Action::Compact,
        _ => ask(),
    }
}

/// the gate's words: the size, and why it is cold
pub fn detail(a: &Assessment) -> String {
    let size = if a.tokens >= 1000 { format!("{}k tokens", a.tokens / 1000) } else { format!("{} tokens", a.tokens) };
    let cause = match (a.why, a.age) {
        (Why::Expired, Some(age)) => format!("the last request was {} ago, and the cache lasts {}", span(age), span(a.ttl)),
        (Why::Changed, _) => "the model or provider is not the one the cache was written for".to_string(),
        (Why::Account, _) => "the Claude account changed since the last request".to_string(),
        (Why::Preamble, _) => "the system prompt or the tool list changed since the last request".to_string(),
        _ => "no earlier request is on record, so the cache is taken as cold".to_string(),
    };
    format!("{size} to re-read uncached: {cause}")
}

/// `3 h 12 min`, `5 min`, `40 s`
fn span(d: Duration) -> String {
    let s = d.as_secs();
    match (s / 3600, s % 3600 / 60) {
        (0, 0) => format!("{s} s"),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// the gate before a turn's first request: Send when the turn may go (warm, small, or chosen), Cancel when it
/// may not. `attended`: a human typed the line
pub fn gate(session: &mut Session, attended: bool) -> Action {
    let Some(a) = assess(super::current(), &session.status).filter(Assessment::asks) else { return Action::Send };
    // the first turn back is a resend of the whole conversation: no setting answers it for the human
    let configured = if first_turn_back(read(&conversation::current_path()).as_ref()) { ColdUnattended::Ask }
                     else { config::cfg().conversation.cold_resume_unattended };
    let action = plan(attended, configured, || ask(&a));
    sessionlog::log("cold-gate", json!({"conversation": conversation::file_name(&conversation::current_path()), "attended": attended,
                                        "tokens": a.tokens, "why": format!("{:?}", a.why).to_lowercase(), "action": format!("{action:?}").to_lowercase()}));
    match action {
        Action::Compact => {
            notice("[cold prompt cache: compacting first, so the re-read happens once]");
            let before = session.status.percent;
            link::compact(session);
            if before > 0 && session.status.percent >= before {
                // the core reports its context no smaller: the compaction failed (the core's own notice says why)
                notice("[compaction failed; sending as it is]");
            }
            Action::Send
        }
        Action::Clear => {
            clear(session);
            Action::Send
        }
        other => other,
    }
}

/// the approval, answered by the human
fn ask(a: &Assessment) -> Action {
    match gates::approve_choice(limits::COLD_RESUME_COMMAND, &detail(a), &limits::cold_resume_choices(), COLD_SEND, COLD_CANCEL) {
        Ok((id, _comment)) => match id.as_str() {
            COLD_SEND => Action::Send,
            COLD_COMPACT => Action::Compact,
            COLD_CLEAR => Action::Clear,
            _ => Action::Cancel,
        },
        Err(_) => Action::Cancel, // ^C at the gate
    }
}

/// the note a cleared context holds in place of the conversation
pub fn clear_note(at: &microprotocol_util::clock::LocalTime) -> String {
    note_why(at, "before a cold resume")
}

/// the note `/context-clear` leaves in place of the conversation
pub fn context_clear_note(at: &microprotocol_util::clock::LocalTime) -> String {
    note_why(at, "by /context-clear")
}

/// how every clear note starts: a compaction whose summary starts so is a clear, not a summary of work
pub const CLEAR_NOTE_START: &str = "[context cleared on ";

fn note_why(at: &microprotocol_util::clock::LocalTime, why: &str) -> String {
    let stamp = at.ymd_hms_offset(); // 2026-11-26 18:22:07+08:00
    format!("{CLEAR_NOTE_START}{} at {}{}, {why}: the earlier conversation is in the transcript and the record, not in this context]",
            &stamp[..10], &stamp[11..16], &stamp[19..])
}

/// Clear context, in place: a compaction whose summary is the fixed note, with no model call. The record
/// opens its next segment with the note (every entry stays on disk), and the core is started again to load it;
/// the claude core also loses its session file, so Claude Code starts a fresh session given that segment. The
/// agent's address, name, mail thread and starter are untouched
fn clear(session: &mut Session) {
    clear_as(session, true);
}

/// `/context-clear`: the cold-resume gate's Clear, asked for by name (its note and notice say so)
pub fn clear_context(session: &mut Session) {
    clear_as(session, false);
}

fn clear_as(session: &mut Session, cold: bool) {
    let path = conversation::current_path();
    let core = super::current();
    let now = microprotocol_util::clock::LocalTime::now();
    let note = if cold { clear_note(&now) } else { context_clear_note(&now) };
    if config::inference::emergency_active().is_some() {
        record::emergency_cleared(&note); // the emergency context only: the main one is left as it was
    } else {
        record::compacted(&note, core.name(), 0, None, None);
    }
    record::sync();
    super::direct::drop_queue(); // the direct output waiting for the next turn goes with the context
    link::stop();
    if core == Core::Claude {
        let _ = std::fs::remove_file(path.join(CLAUDE_SESSION_FILE));
    }
    idle::forget(&path); // also drops cache.json
    session.status = Status::default();
    sessionlog::log_at(sessionlog::Level::Info, if cold { "cold-clear" } else { "context-clear" }, json!({"conversation": conversation::file_name(&path), "core": core.name()}));
    notice(if cold {
        "[context cleared before a cold resume: the earlier conversation stays in the transcript and the record]"
    } else {
        "[context cleared: the earlier conversation stays in the transcript and the record]"
    });
    if let Err(e) = link::ensure(session) {
        notice(format!("[core: {e}]"));
    }
}

fn notice(text: impl Into<String>) {
    events::emit(Event::Notice { text: text.into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
}

#[cfg(test)]
mod tests;
