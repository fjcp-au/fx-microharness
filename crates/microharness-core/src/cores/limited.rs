//! The limited state: a core said a usage limit stopped the turn (`turn_end.limit`, fx-microprotocol's
//! `docs/limits.md`; design: fx-agents-arch's `2026-11-26-limits-and-cold-resume-design.md`, parts 2 and 3).
//!
//! - **Entering it:** a `turn_end` with a `limit` writes `limited.json` in the agent's directory (the limit's key,
//!   `since`, the cut turn's first line and origin, its tool calls, whether the beacon went), emits the `limit`
//!   event and mails the beacon once. The cut turn stays resendable. A restart reads the file back, so it keeps the
//!   state and sends no second beacon; but not when a switch has moved the agent off the limit's Claude account: then
//!   the start lifts it (lim-miha-2), as below, and keeps the cut turn to resend at the first idle prompt.
//! - **An empty line** (a bare Enter, the macro harness's try, MICA's own retry) resends the cut turn: the core
//!   resends it when it can (`resendable`); else the harness submits the cut turn's line again (`retry`), when the
//!   account moved, the reset passed, no reset is known, or the line was typed. An empty harness line that sends
//!   nothing says why: it never falls through silently.
//! - **The same limit** on another account is a new one: its own state and beacon, so the account it holds at is
//!   the right one.
//! - **The key** names a limit: a window by its source (or provider), window and `resets_at`; credit, a cap and
//!   the rest by their kind and provider. The same key rejected again (a probe, a retry, a restart) is the same
//!   limit: no new state, no new beacon.
//! - **While limited:** a line the harness sends (a resume note, a starter's task) is held by the prompt
//!   loop and sent after the cut turn's resend once the limit lifts; a line the human types goes through and is
//!   the probe; a mail nudge wakes the agent like any other and is a probe too (refused again, it is the same
//!   limit); the one empty line with origin `harness` (the macro harness's own probe) goes through too, and so does
//!   a `harness` line `/emergency-on` or `/emergency-off`, and a `harness` line `/provider`, `/model` or `/tier` with one
//!   name (a command another agent sent: `agent_command`); a
//!   figure past its `resets_at` counts as not rejected, so nothing is held then, nor when the limit's Claude account
//!   is no longer the active one (a switch while idle). Idle compaction is off.
//! - **Leaving it:** the first turn that ends answered deletes the file and emits the bare `limit` event; so does a
//!   turn that starts on another Claude account than the limit's (a switch), at its start, however that turn ends;
//!   and so does every `announce` on another account (a start, a switch of agent, a `replay`), with a notice, and the
//!   bare event even when none was sent before, so a watcher holding the agent lets it go. An `announce` that lifts
//!   keeps the cut turn's line and origin (`RESEND`): the first idle prompt submits it once, as MICA's own retry, with
//!   or without a macro harness; a line from the prompt first (typed, or sent) wins, and a new limit replaces it.
//! - **A move off the limit's provider:** a `/provider`, `/model` or `/tier` (typed, or sent by another agent) that
//!   leaves the agent off the provider the limit is on (off Claude Code, for a Claude subscription's) lifts it, as the
//!   emergency switch does (`lifted_by_switch`): nothing is resent, so the move starts no turn (a macro harness owns
//!   the resume).
//! - **Lifting without a macro harness:** MICA's own timer for `resets_at` plus a minute resends the cut turn as a
//!   harness-started line, once per limit; a limit with no reset waits for a typed line (a bare Enter resends).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use microprotocol::limits::{Limit, LimitKind, LimitNotice};
use microprotocol::ui_events::{ORIGIN_HARNESS, ORIGIN_MAIL, USAGE_SOURCE_CLAUDE_SUBSCRIPTION};
use microprotocol_util::clock::LocalTime;
use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use super::beacon;
use crate::claude_account::shown;
use crate::conversation;
use microharness_config::config::inference;
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::record;

/// the file in the agent's directory that keeps the state
pub const FILE: &str = "limited.json";

/// the wait after `resets_at` before MICA's own timer resends the cut turn
pub const GRACE_SECS: i64 = 60;

/// what MICA keeps of a limit
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub key: String,
    pub limit: Limit,
    /// when it was first seen, local time with its offset (`2026-11-26 14:07:54+08:00`)
    pub since: String,
    /// the cut turn's first line, and where it came from (None: typed)
    pub line: String,
    pub origin: Option<String>,
    /// the tool calls the cut turn made before the cut
    pub tool_calls: u64,
    /// the beacon was sent (or decided): never sent twice
    pub beacon: bool,
    /// the address the beacon went to
    pub beacon_to: Option<String>,
}

impl State {
    fn to_json(&self) -> Value {
        json!({"key": self.key, "limit": self.limit, "since": self.since, "line": self.line, "origin": self.origin,
               "tool_calls": self.tool_calls, "beacon": self.beacon, "beacon_to": self.beacon_to})
    }

    fn from_json(value: &Value) -> Option<State> {
        Some(State {
            key: value["key"].as_str()?.to_string(),
            limit: serde_json::from_value(value["limit"].clone()).ok()?,
            since: value["since"].as_str().unwrap_or("").to_string(),
            line: value["line"].as_str().unwrap_or("").to_string(),
            origin: value["origin"].as_str().map(str::to_string),
            tool_calls: value["tool_calls"].as_u64().unwrap_or(0),
            beacon: value["beacon"].as_bool().unwrap_or(false),
            beacon_to: value["beacon_to"].as_str().map(str::to_string),
        })
    }

    /// the `limit` event's object
    pub fn notice(&self) -> LimitNotice {
        LimitNotice { limit: self.limit.clone(), since: Some(self.since.clone()), beacon_to: self.beacon_to.clone() }
    }

    /// the figure is past its reset: it counts as not rejected
    pub fn past_reset(&self, now_epoch: i64) -> bool {
        self.limit.resets_at.is_some_and(|at| now_epoch >= at)
    }
}

/// the limit's key: one beacon per agent per limit
pub fn key(limit: &Limit) -> String {
    let kind = format!("{:?}", limit.kind).to_lowercase();
    match limit.kind {
        LimitKind::Window => {
            let who = limit.source.as_deref().or(limit.provider.as_deref()).unwrap_or("");
            format!("{kind}:{who}:{}:{}", limit.window.as_deref().unwrap_or(""), limit.resets_at.map(|r| r.to_string()).unwrap_or_default())
        }
        _ => format!("{kind}:{}", limit.provider.as_deref().or(limit.source.as_deref()).unwrap_or("")),
    }
}

// ---- the file and the state kept ----------------------------------------------------------------------

pub fn read(conversation: &Path) -> Option<State> {
    State::from_json(&serde_json::from_str(&std::fs::read_to_string(conversation.join(FILE)).ok()?).ok()?)
}

/// a directory that is gone (the agent was renamed or deleted under a running session) is not made again
fn write(conversation: &Path, state: &State) {
    if conversation.is_dir() {
        let _ = std::fs::write(conversation.join(FILE), state.to_json().to_string());
    }
}

/// the conversation the state in memory belongs to, and the state
static CURRENT: Mutex<Option<(PathBuf, Option<State>)>> = Mutex::new(None);

/// the limits MICA's timer has already retried, by key
static RETRIED: Mutex<Option<String>> = Mutex::new(None);

/// the cut turn of a limit an `announce` lifted (a start on another account): its conversation, line and origin, for
/// the first idle prompt to submit once
static RESEND: Mutex<Option<(PathBuf, String, Option<String>)>> = Mutex::new(None);

/// whether a lifted limit's cut turn waits to be resent in this conversation (none while it is limited again)
fn resend_waits() -> bool {
    let path = conversation::current_path();
    RESEND.lock().expect("limited lock").as_ref().is_some_and(|(p, _, _)| *p == path) && current().is_none()
}

/// the lifted limit's cut turn, taken: it is resent once
fn take_resend() -> Option<(String, Option<String>)> {
    if !resend_waits() {
        return None;
    }
    RESEND.lock().expect("limited lock").take().map(|(_, line, origin)| (line, origin))
}

/// a lifted limit's cut turn is not resent: a line from the prompt came first (it wins), the core resent its own
/// cut turn, or a new limit came
pub fn drop_resend() {
    *RESEND.lock().expect("limited lock") = None;
}


fn now_epoch() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// the current conversation's state: read from its file the first time, and after a switch
pub fn current() -> Option<State> {
    let path = conversation::current_path();
    let mut kept = CURRENT.lock().expect("limited lock");
    if kept.as_ref().is_none_or(|(p, _)| *p != path) {
        let state = read(&path);
        *kept = Some((path, state));
    }
    kept.as_ref().and_then(|(_, state)| state.clone())
}

/// the Claude account active now (None: no record, so nothing to compare a limit's account with); a test sets its own
fn active_account() -> Option<String> {
    #[cfg(test)]
    return TEST_ACTIVE.lock().expect("limited lock").clone();
    #[cfg(not(test))]
    inference::active_account()
}

/// the active account a test stands in for the record's
#[cfg(test)]
pub(crate) static TEST_ACTIVE: Mutex<Option<String>> = Mutex::new(None);

/// the limit is on a Claude account that is no longer the active one: a switch moved the agent off it
pub fn account_moved(state: &State, active: Option<&str>) -> bool {
    matches!((state.limit.account.as_deref(), active), (Some(on), Some(now)) if on != now)
}

fn set(state: Option<State>) {
    let path = conversation::current_path();
    match &state {
        Some(state) => {
            // a new limit: a flag left by an earlier lift is not its own
            RELEASE_WAITS.store(false, Ordering::SeqCst);
            write(&path, state)
        }
        None => {
            let _ = std::fs::remove_file(path.join(FILE));
        }
    }
    *CURRENT.lock().expect("limited lock") = Some((path, state));
}

pub fn is_limited() -> bool {
    current().is_some()
}

/// whether the last `limit` event said a limit: a bare one is sent only to take one back, so a session that never
/// had a limit sends none (not limited is what a watcher assumes)
static ANNOUNCED: AtomicBool = AtomicBool::new(false);

/// tell the front ends: the limit, or none (at a start and a switch, after a `replay`, and on every change). A limit
/// held on a Claude account that is no longer the active one goes first, so a start never restores it (lim-miha-2):
/// its file goes, and the bare event is sent even when nothing was announced before, so a watcher lets the agent go;
/// its cut turn waits to be resent at the first idle prompt
pub fn announce() {
    announce_lifting(true);
}

/// `announce`; `resend`: a lift keeps the cut turn to resend (not when a turn starting lifts it: that turn is the line)
fn announce_lifting(resend: bool) {
    let lifted = lift_if_moved();
    if let Some((state, _, _)) = &lifted {
        ANNOUNCED.store(true, Ordering::SeqCst);
        if resend && !state.line.is_empty() {
            *RESEND.lock().expect("limited lock") = Some((conversation::current_path(), state.line.clone(), state.origin.clone()));
        }
    }
    announce_state();
    if let Some((_, old, new)) = lifted {
        events::emit(Event::Notice { text: format!("[the account switched to {}: the usage limit on account {} no longer holds]",
                                                     shown(&new), shown(&old)),
                                     voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
    }
}

fn announce_state() {
    let state = current();
    let notice = state.map(|s| s.notice());
    if notice.is_none() && !ANNOUNCED.swap(false, Ordering::SeqCst) {
        return;
    }
    ANNOUNCED.store(notice.is_some(), Ordering::SeqCst);
    events::emit(Event::Limit(notice));
}

// ---- the words ----------------------------------------------------------------------------------------------

/// `five_hour` reads as `5-hour window`, `seven_day` as `7-day window`; any other window is shown by its name
pub fn window_name(window: &str) -> String {
    match window {
        "five_hour" => "5-hour window".to_string(),
        "seven_day" => "7-day window".to_string(),
        other => other.to_string(),
    }
}

fn who_of(limit: &Limit) -> String {
    limit.provider.clone().or_else(|| limit.source.clone()).unwrap_or_else(|| "the provider".to_string())
}

/// the limit in a sentence: `the Claude subscription's 5-hour window`
pub fn what(limit: &Limit) -> String {
    let claude = limit.source.as_deref() == Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION);
    match limit.kind {
        LimitKind::Window => {
            let window = limit.window.as_deref().map(window_name).unwrap_or_else(|| "usage window".to_string());
            match (claude, limit.source.as_deref().or(limit.provider.as_deref())) {
                (true, _) => format!("the Claude subscription's {window}"),
                (false, Some(who)) => format!("{who}'s {window}"),
                (false, None) => format!("the {window}"),
            }
        }
        LimitKind::Credit => format!("the {} provider's credit balance is too low", who_of(limit)),
        LimitKind::Cap => format!("the {} provider's spending cap is reached", who_of(limit)),
        LimitKind::Other => format!("a usage limit of {}", who_of(limit)),
    }
}

/// the same, short, for a subject: `Claude 5-hour window`
pub fn short(limit: &Limit) -> String {
    let claude = limit.source.as_deref() == Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION);
    match limit.kind {
        LimitKind::Window => {
            let window = limit.window.as_deref().map(window_name).unwrap_or_else(|| "usage window".to_string());
            match (claude, limit.source.as_deref().or(limit.provider.as_deref())) {
                (true, _) => format!("Claude {window}"),
                (false, Some(who)) => format!("{who} {window}"),
                (false, None) => window,
            }
        }
        LimitKind::Credit => format!("{} credit balance too low", who_of(limit)),
        LimitKind::Cap => format!("{} spending cap reached", who_of(limit)),
        LimitKind::Other => format!("{} usage limit", who_of(limit)),
    }
}

/// a time of day with its offset (`18:20+08:00`), the date first when it is not `now`'s day
pub fn clock_text(at: &LocalTime, now: &LocalTime) -> String {
    let stamp = at.ymd_hms_offset(); // 2026-11-26 18:20:07+08:00
    let time = format!("{}{}", &stamp[11..16], &stamp[19..]);
    if (at.year, at.month, at.day) == (now.year, now.month, now.day) {
        time
    } else {
        format!("{} {time}", &stamp[..10])
    }
}

/// when the limit lifts, as `clock_text`; None with no reset
pub fn resets_text(limit: &Limit, now: &LocalTime) -> Option<String> {
    let at = LocalTime::at(UNIX_EPOCH + Duration::from_secs(limit.resets_at?.max(0) as u64));
    Some(clock_text(&at, now))
}

// ---- entering and leaving -----------------------------------------------------------------------------------

/// the cut turn's first line and origin: the conversation's last `user` entry
fn cut_turn() -> (String, Option<String>) {
    let entries = record::entries();
    entries.iter().rev().find(|e| e.kind() == "user").map_or((String::new(), None), |e| {
        let text = match e.body() {
            microprotocol::entry::Body::User { text } => text,
            _ => String::new(),
        };
        (text, e.origin().filter(|o| !o.is_empty()).map(str::to_string))
    })
}

/// `limit` with the Claude account the agent runs on (nb-miha-2): only a subscription limit has one, and a core's own
/// stays; `account` is none for another provider, and always a name for the subscription's (a lone `default` included)
fn with_account(mut limit: Limit, account: Option<String>) -> Limit {
    if limit.account.is_none() && limit.source.as_deref() == Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION) {
        limit.account = account;
    }
    limit
}

/// a turn ended with `limit`: the agent is limited. The same limit again changes nothing but is told to the harness
/// again (no notice, no beacon), so it knows the turn did not end answered (194306)
pub fn entered(limit: Limit, tool_calls: u64) {
    drop_resend(); // a new limit has its own cut turn
    let limit = with_account(limit, Some(inference::limit_account()));
    let key = key(&limit);
    // the same limit on another account (the agent was switched, and the new one is limited too) is a new one
    if current().is_some_and(|s| s.key == key && s.limit.account == limit.account) {
        sessionlog::log_at(sessionlog::Level::Warning, "limit-again", json!({"conversation": conversation::file_name(&conversation::current_path()), "key": key}));
        announce();
        return;
    }
    let (line, origin) = cut_turn();
    let now = LocalTime::now();
    let mut state = State { key, limit, since: now.ymd_hms_offset(), line, origin, tool_calls, beacon: false, beacon_to: None };
    set(Some(state.clone()));
    sessionlog::log_at(sessionlog::Level::Info, "limit", json!({"conversation": conversation::file_name(&conversation::current_path()), "key": state.key,
                                    "kind": format!("{:?}", state.limit.kind).to_lowercase(), "window": state.limit.window,
                                    "resets_at": state.limit.resets_at, "topup": state.limit.topup, "account": state.limit.account, "tool_calls": tool_calls}));
    tracing::info!(target: "limits", "usage limit reached: {:?}, window {:?}, resets at {:?}", state.limit.kind, state.limit.window, state.limit.resets_at);
    announce();
    // a limit on an account the agent has already left was lifted by that announce (and its cut turn queued for a
    // resend): no stop notice, no beacon, and no write that would undo the lift (063005)
    if current().is_none() {
        return;
    }
    let until = resets_text(&state.limit, &now).map(|t| format!(", until {t}")).unwrap_or_default();
    events::emit(Event::Notice {
        text: format!("[stopped by a usage limit ({}{until}): a line you type, or mail, is the probe; any other line the harness sends is held until it lifts]", short(&state.limit)),
        voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning,
    });
    // once per limit: decided before the mail goes, so a crash in between sends no second one
    state.beacon = true;
    set(Some(state.clone()));
    state.beacon_to = beacon::send_for(&state, &now);
    set(Some(state));
    announce();
}

/// the turn ended: a limit puts the agent in the state, an answer takes it out; any other end leaves it as it was
pub fn turn_ended(outcome: &str, limit: Option<Limit>, tool_calls: u64) {
    match (limit, outcome) {
        (Some(mut limit), _) => {
            // a limit met on the emergency provider is that provider's (a credit-out there is a `credit` limit)
            limit.emergency |= microharness_config::config::inference::emergency_active().is_some();
            entered(limit, tool_calls)
        }
        (None, "answered" | "yielded") => left(),
        _ => {}
    }
}

/// whether the limit held is on a Claude account a switch has moved the agent off
fn moved_now(state: Option<&State>) -> bool {
    state.is_some_and(|s| account_moved(s, active_account().as_deref()))
}

/// a limit held on a Claude account a switch has moved the agent off no longer holds: the state and its file go, and
/// the lift is logged; the state lifted and the accounts it moved from and to, or none when nothing was lifted
/// (`announce` tells the front ends)
fn lift_if_moved() -> Option<(State, String, String)> {
    let state = current()?;
    let active = active_account();
    if !account_moved(&state, active.as_deref()) {
        return None;
    }
    let (old, new) = (state.limit.account.clone().unwrap_or_default(), active.unwrap_or_default());
    set(None);
    *RETRIED.lock().expect("limited lock") = None;
    sessionlog::log_at(sessionlog::Level::Info, "limit-lifted", json!({"conversation": conversation::file_name(&conversation::current_path()),
                                           "key": state.key, "by": "account-switch", "from": old, "account": new}));
    tracing::info!(target: "limits", "usage limit lifted: the account was switched");
    Some((state, old, new))
}

/// a turn is starting: a limit held on a Claude account a switch has moved the agent off goes now (the file, and the
/// bare event), not when the turn ends, which a long, failed or cut turn may never do. A limit on the new account is
/// met by its own `turn_end`, as a new limit
pub fn turn_started() {
    if moved_now(current().as_ref()) {
        announce_lifting(false);
    }
}

/// the limit lifted: the first turn that succeeded
pub fn left() {
    let Some(state) = current() else { return };
    set(None);
    *RETRIED.lock().expect("limited lock") = None;
    sessionlog::log_at(sessionlog::Level::Info, "limit-lifted", json!({"conversation": conversation::file_name(&conversation::current_path()), "key": state.key}));
    tracing::info!(target: "limits", "usage limit lifted: a turn succeeded");
    announce();
    events::emit(Event::Notice { text: "[the usage limit has lifted]".into(), voice: Voice::Harness, blank_after: false, separate: true,
                                 severity: Severity::Info });
}

/// the agent was switched to the emergency provider while limited (docs/emergency-provider.md): the state and its file
/// go, the front ends are told the limit lifted, and the limit is returned for the override to keep. None when it was
/// not limited
pub fn lifted_by_switch() -> Option<Limit> {
    let state = current()?;
    set(None);
    *RETRIED.lock().expect("limited lock") = None;
    sessionlog::log_at(sessionlog::Level::Info, "limit-lifted", json!({"conversation": conversation::file_name(&conversation::current_path()),
                                           "key": state.key, "by": "emergency-on"}));
    tracing::info!(target: "limits", "usage limit lifted: the agent moved to the emergency provider");
    announce();
    Some(state.limit)
}

/// whether `limit` holds no more where the agent runs now (`claude_code`: on a Claude Code provider; `provider`: the
/// provider's name, as a core names it in a limit): a Claude subscription's limit holds only on Claude Code, and one a
/// provider names only on that provider. A limit that names neither is taken to hold
pub fn off_limit(limit: &Limit, claude_code: bool, provider: &str) -> bool {
    match (limit.source.as_deref(), limit.provider.as_deref()) {
        (Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION), _) => !claude_code,
        (_, Some(on)) => on != provider,
        _ => false,
    }
}

/// a provider move lifted the limit (`lift_if_off`): the lines held while limited are not released on their own, but
/// wait for the next line from the prompt that isn't a sent command (one the macro harness sent, so its stop and pacer
/// gated it, or a typed one), or the macro harness's resume. So a sent command wakes no stopped, away or asleep agent.
/// The emergency switch's lift (`lifted_by_switch`) doesn't set it
static RELEASE_WAITS: AtomicBool = AtomicBool::new(false);

/// whether the held lines wait for a line from the prompt (`RELEASE_WAITS`)
pub fn release_waits() -> bool {
    RELEASE_WAITS.load(Ordering::SeqCst)
}

/// a line came from the prompt (`sent`: a sent command, which releases nothing): any other lets the held lines go
pub fn prompted(sent: bool) {
    if !sent {
        RELEASE_WAITS.store(false, Ordering::SeqCst);
    }
}

/// `/provider`, `/model` or `/tier` (typed, or sent by another agent) has just moved the agent: a limit it no longer
/// runs under lifts, as the emergency switch's does (`lifted_by_switch`): its cut turn is not resent, and the held
/// lines wait for a line from the prompt (`RELEASE_WAITS`), so the move starts no turn. Whether it lifted
pub fn lift_if_off_provider() -> bool {
    let provider = inference::provider();
    lift_if_off(inference::is_claude_code(&provider), &provider.name)
}

/// the same, with where the agent runs now given
pub(crate) fn lift_if_off(claude_code: bool, provider: &str) -> bool {
    let Some(state) = current() else { return false };
    if !off_limit(&state.limit, claude_code, provider) {
        return false;
    }
    set(None);
    *RETRIED.lock().expect("limited lock") = None;
    RELEASE_WAITS.store(true, Ordering::SeqCst);
    sessionlog::log_at(sessionlog::Level::Info, "limit-lifted", json!({"conversation": conversation::file_name(&conversation::current_path()),
                                                                     "key": state.key, "by": "provider-move", "provider": provider}));
    tracing::info!(target: "limits", "usage limit lifted: the agent moved to another provider");
    announce();
    events::emit(Event::Notice { text: format!("[moved to {provider}: the usage limit ({}) no longer holds]", short(&state.limit)),
                                 voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
    true
}

/// the state `/emergency-off` puts an agent back in while the limit it was switched under still holds: no beacon again
fn held_again(limit: &Limit, now: &LocalTime) -> State {
    State { key: key(limit), limit: limit.clone(), since: now.ymd_hms_offset(), line: String::new(), origin: None,
            tool_calls: 0, beacon: true, beacon_to: None }
}

/// whether `limit` still holds at `now` (epoch seconds): a limit with no reset time known is taken to hold
pub fn still_holds(limit: &Limit, now: i64) -> bool {
    limit.resets_at.is_none_or(|at| now < at)
}

/// `/emergency-off` of the running agent: back on hold under the limit it was switched under, when that still holds.
/// Whether it was put back
pub fn hold_again(limit: &Limit) -> bool {
    if !still_holds(limit, now_epoch()) {
        return false;
    }
    set(Some(held_again(limit, &LocalTime::now())));
    announce();
    true
}

/// the same for an agent no session runs: its `limited.json` is written, which its next start reads. Whether it was put back
pub fn hold_again_in(conversation: &Path, limit: &Limit) -> bool {
    if !still_holds(limit, now_epoch()) {
        return false;
    }
    write(conversation, &held_again(limit, &LocalTime::now()));
    true
}

/// the file gone from an agent no session runs (it was switched to the emergency provider)
pub fn lift_in(conversation: &Path) -> Option<Limit> {
    let state = read(conversation)?;
    let _ = std::fs::remove_file(conversation.join(FILE));
    Some(state.limit)
}

// ---- while limited -------------------------------------------------------------------------------------------

/// a line at the prompt is held: it came from the harness (it has an `origin`), the agent is limited and its
/// figure is not past its reset. A typed line is the probe, and so is the macro harness's one empty `harness` line,
/// and the `harness` line `/emergency-on` or `/emergency-off` (the switch is how a limited agent gets out),
/// and a sent command (`sent`: a `harness` line with `by`, `/provider`, `/model` or `/tier` with one name; another
/// way out),
/// and so is a mail nudge: it wakes the agent like any other, and if the limit still holds the first request is
/// refused and the agent is limited again, under the same key (no new beacon)
pub fn holds(user: &str, origin: Option<&str>, sent: bool) -> bool {
    let state = current();
    if moved_now(state.as_ref()) {
        return false; // a switch while idle: the line goes, and its turn's start lifts the limit
    }
    holds_at(state.as_ref(), user, origin, sent, now_epoch())
}

pub fn holds_at(state: Option<&State>, user: &str, origin: Option<&str>, sent: bool, now: i64) -> bool {
    let Some(state) = state else { return false };
    if origin.is_none_or(str::is_empty) {
        return false;
    }
    if origin == Some(ORIGIN_HARNESS) && (user.is_empty() || is_emergency_command(user) || sent) {
        return false; // the probe, the macro harness's switch to or from the emergency provider, and a sent command
    }
    if origin == Some(ORIGIN_MAIL) {
        return false;
    }
    !state.past_reset(now)
}

/// a line that is `/emergency-on` or `/emergency-off`, with or without arguments
pub(crate) fn is_emergency_command(user: &str) -> bool {
    let word = user.split_whitespace().next().unwrap_or_default();
    word == "/emergency-on" || word == "/emergency-off"
}

/// what an empty line does when the core has nothing to resend
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retry {
    /// submit the cut turn's line again, with its origin
    Submit(String, Option<String>),
    /// the limit still holds on the same account: nothing is sent, and the notice says why
    Holds(String),
    /// nothing was cut
    Nothing,
}

/// an empty line, and the core has nothing to resend (the claude core after a restart, or one before micl 1.101.2):
/// the limited state's cut turn
pub fn retry(typed: bool) -> Retry {
    if let Some((line, origin)) = take_resend() {
        return Retry::Submit(line, origin); // a lifted limit's cut turn, once
    }
    retry_of(current().as_ref(), typed, active_account().as_deref(), now_epoch())
}

/// the pure part: the cut turn goes again when it can get through (the account moved, the reset passed or is not
/// known, or the human pressed Enter: the probe). No state, or a cut turn with no line, has nothing to send
pub fn retry_of(state: Option<&State>, typed: bool, active: Option<&str>, now: i64) -> Retry {
    let Some(s) = state else { return Retry::Nothing };
    if !(typed || account_moved(s, active) || s.past_reset(now) || s.limit.resets_at.is_none()) {
        let on = s.limit.account.as_deref().map(|a| format!(" on account {}", shown(a))).unwrap_or_default();
        let until = resets_text(&s.limit, &LocalTime::now()).map(|t| format!(" until {t}")).unwrap_or_default();
        return Retry::Holds(format!("[usage limit: it still holds{on}{until}; the try sends nothing]"));
    }
    if s.line.is_empty() { Retry::Nothing } else { Retry::Submit(s.line.clone(), s.origin.clone()) }
}

/// when MICA's own timer resends the cut turn: the reset plus a minute, with no macro harness (it owns the
/// resume) and no retry made yet for this limit; now, for a lifted limit's cut turn; None otherwise
pub fn deadline() -> Option<Instant> {
    if resend_waits() {
        return Some(Instant::now());
    }
    let state = current()?;
    let wait = retry_wait(&state, now_epoch(), crate::ui::viewer::harness_attached(), RETRIED.lock().expect("limited lock").as_deref())?;
    Some(Instant::now() + wait)
}

/// the pure part: how long until the retry, if it is to be made
pub fn retry_wait(state: &State, now: i64, harness: bool, retried: Option<&str>) -> Option<Duration> {
    if harness || retried == Some(state.key.as_str()) {
        return None;
    }
    let at = state.limit.resets_at? + GRACE_SECS;
    Some(Duration::from_secs((at - now).max(0) as u64))
}

/// the prompt's deadline passed: the retry is due now, and counted as made
pub fn retry_due() -> bool {
    if resend_waits() {
        sessionlog::log_at(sessionlog::Level::Warning, "limit-retry", json!({"conversation": conversation::file_name(&conversation::current_path()), "by": "account-switch"}));
        return true;
    }
    let Some(state) = current() else { return false };
    let due = retry_wait(&state, now_epoch(), crate::ui::viewer::harness_attached(), RETRIED.lock().expect("limited lock").as_deref())
        .is_some_and(|wait| wait.is_zero());
    if due {
        *RETRIED.lock().expect("limited lock") = Some(state.key.clone());
        sessionlog::log_at(sessionlog::Level::Warning, "limit-retry", json!({"conversation": conversation::file_name(&conversation::current_path()), "key": state.key}));
    }
    due
}

/// every state in memory and the retry mark gone: a fresh session (and a test's start)
pub fn reset() {
    *CURRENT.lock().expect("limited lock") = None;
    *RETRIED.lock().expect("limited lock") = None;
    *RESEND.lock().expect("limited lock") = None;
    ANNOUNCED.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests;
