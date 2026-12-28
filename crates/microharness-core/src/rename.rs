//! `rename-agent`: a harness renames the live agent from a front end (fx-microprotocol's
//! `docs/rename-agent.md`; a `rename-agent` line answered by `agent-renamed`).
//!
//! - **Idle at the prompt:** the rename is applied at once, on the reader's thread (`conversation::name_as`,
//!   as `/rename-agent` does; `sync_id` sends `conversation-changed`), and answered with the new directory
//!   name
//! - **Mid-turn:** the rename is held, and applied as the prompt loop comes round (`enter_prompt`, beside
//!   `end_agent::at_prompt`), so the record and the core's files never move under a running turn. The
//!   answer comes at once, `ok` and `pending`, after the checks that can be made now (a file agent, an
//!   empty slug, a name another agent has); a failure when it is applied (the name was taken meanwhile) is
//!   a transcript notice only. A second request while one is held replaces it: the last name wins
//! - **One lock** (`STATE`) covers "at the prompt" and the held name, so the loop cannot leave the prompt
//!   (to begin a turn) while a rename is being applied, and a request cannot be held after the loop has
//!   stopped looking
//! - **The tools' `$MICA_AGENT` follows by itself:** `cores::link::ensure`, before every turn, restarts the
//!   core and the toolbox when the conversation's directory name is not the one they were started with, so
//!   the next call sees the new name; `MICA_AGENT_TMP` is under the stamp and does not change

use std::sync::{Mutex, MutexGuard};

use crate::conversation;
use microharness_events::events::{self, Event, Severity, Voice};

#[derive(Default)]
struct State {
    /// the prompt loop is waiting for the human's line (or the client's)
    at_prompt: bool,
    /// a rename held for the prompt: the stamp of the conversation it was asked of (a switch since makes it
    /// moot) and the name it will give
    held: Option<(String, String)>,
}

static STATE: Mutex<State> = Mutex::new(State { at_prompt: false, held: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn reset() {
    *state() = State::default();
}

/// a rename is waiting for the prompt
pub fn pending() -> bool {
    state().held.is_some()
}

/// the prompt loop is about to wait for a line: apply a held rename first, then mark the loop at the
/// prompt, so a request from here on is applied at once
pub fn enter_prompt() {
    let mut state = state();
    if let Some((stamp, name)) = state.held.take() {
        if stamp == current_stamp() {
            apply_held(&name);
        }
    }
    state.at_prompt = true;
}

/// the line has come (or the wait ended): a request from here on is held. Waits for a rename being
/// applied
pub fn leave_prompt() {
    state().at_prompt = false;
}

/// the inbound `rename-agent` request, answered at once with `agent-renamed` (the JSONL reader's thread)
pub fn request(req: &str, name: &str) {
    let mut state = state();
    events::emit(answer(&mut state, req, name));
}

/// the request's answer, with the rename applied or held as it asks (the state's lock held by the caller)
fn answer(state: &mut State, req: &str, name: &str) -> Event {
    match check(name) {
        Err(detail) => refused(req, detail),
        Ok(()) if state.at_prompt => match apply(name) {
            Ok(done) => Event::AgentRenamed { req: req.into(), ok: true, pending: false, conversation: done, detail: String::new() },
            Err(detail) => refused(req, detail),
        },
        Ok(()) => {
            state.held = Some((current_stamp(), name.to_string()));
            Event::AgentRenamed { req: req.into(), ok: true, pending: true, conversation: String::new(), detail: String::new() }
        }
    }
}

fn refused(req: &str, detail: String) -> Event {
    Event::AgentRenamed { req: req.into(), ok: false, pending: false, conversation: String::new(), detail }
}

/// the current conversation's stamp: what a held rename is for, whatever its directory is called by then
fn current_stamp() -> String {
    conversation::names::stamp_of(&conversation::current_path()).unwrap_or_default()
}

/// what can be checked now, without moving anything: the refusal's text, for the person
fn check(name: &str) -> Result<(), String> {
    if crate::file_mode::active() {
        return Err("an agent with a file attached is named by its file, so it cannot be renamed: rename the file instead".into());
    }
    if conversation::names::slug(name).is_empty() {
        return Err(format!("the name {name:?} leaves nothing to make a slug from"));
    }
    let current = conversation::file_name(&conversation::current_path());
    match conversation::store().holder_of_name(name) {
        Some(holder) if holder != current => {
            Err(format!("the name {:?} is taken by another conversation ({holder})", conversation::names::slug(name)))
        }
        _ => Ok(()),
    }
}

/// the rename, now: the new directory name, with `[renamed to NAME]` (its display name) in the transcript; or the
/// refusal's text
fn apply(name: &str) -> Result<String, String> {
    let path = conversation::current_path();
    match conversation::name_as(&path, name) {
        Ok(renamed) => {
            let done = conversation::file_name(&renamed);
            let shown = conversation::display_name(&renamed);
            let text = if renamed == path { format!("[already named {shown}]") } else { format!("[renamed to {shown}]") };
            note(text, Severity::Info);
            Ok(done)
        }
        Err((text, _)) => Err(plain(&text)),
    }
}

/// a held rename, applied: a failure is a notice in the transcript, there being no one to answer
fn apply_held(name: &str) {
    if let Err(detail) = apply(name) {
        note(format!("[rename to {name:?} refused: {detail}]"), Severity::Error);
    }
}

fn note(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Plain, blank_after: false, separate: false, severity });
}

/// a notice's text without its brackets and `ERROR:` label, for the answer's `detail`
fn plain(text: &str) -> String {
    let inner = text.trim().trim_start_matches('[').trim_end_matches(']');
    inner.strip_prefix("ERROR: ").unwrap_or(inner).to_string()
}

#[cfg(test)]
mod tests;
