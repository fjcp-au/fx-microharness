//! `end-agent`: an agent started by another closes itself, its work done.
//!
//! - **The tool** has no target, so it can only close the caller; it answers at
//!   once and sets a pending end, and the turn runs to its end as usual, so the
//!   last reply and the tool's result are saved. The prompt loop then sees the
//!   pending end before it prompts or takes the next mail line (`ending`, beside
//!   `restart::restarting`), releases the conversation and exits 0 --- a plain
//!   exit, which the macro harness already takes as the agent's end: its slot is
//!   free, and mail to the conversation starts it again. No wire line, no
//!   harness feature
//! - **Offered only** to an agent another agent started (its meta.json has a
//!   `starter`), a file attached or not: a human's own agents never see the
//!   tool, so a model cannot quit on the human by mistake
//! - **Refused, with the reason in the result, and nothing closes:** unread mail
//!   for this conversation, a shell command still running, a restart or a
//!   deletion already pending. A second call while an end is pending answers
//!   the same and does nothing more. Mail that arrives after the call cancels the
//!   end instead (`at_prompt`: the mail is looked at again as the prompt loop
//!   comes round, and it becomes the next turn's line)
//! - **No approval gate:** it only stops the caller and loses nothing, and the
//!   point is that nobody is there to approve
//! - **The `ended` mark:** the exit writes `"ended": {"at", "reason": "end-agent"}` in `meta.json`, with the lock
//!   still held; the macro harness archives an ended agent an hour later, and the next start, resume or turn
//!   clears the mark (`conversation::touch`)
//! - **`keep: true`** (the agent's item has more rounds to come): the same exit, but no `ended` mark, so the
//!   macro harness never archives the agent; mail still starts it again, and its notice says "kept for its item"
//! - **A barrier in the schedule:** it is no read-only tool, so nothing runs
//!   beside it (`cores::link`'s `Kind::Barrier`)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::conversation;
use microharness_events::events::{self, Attention, Event, Severity, Voice};

/// the tool's name
pub const TOOL: &str = "end-agent";

/// an end asked for, waiting for the prompt loop: the reason, if given
static PENDING: Mutex<Option<Option<String>>> = Mutex::new(None);

/// the pending end is a session's that a quiet reminder run started and nothing else needed (`end_quietly`)
static QUIET: AtomicBool = AtomicBool::new(false);

/// the pending end was asked with `keep: true`: it writes no `ended` mark
static KEEP: AtomicBool = AtomicBool::new(false);

pub fn reset() {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    QUIET.store(false, Ordering::SeqCst);
    KEEP.store(false, Ordering::SeqCst);
}

/// a session started only for a reminder whose call ran quietly ends again, as `end-agent` ends it, when the prompt
/// loop comes round: a plain exit, but with no `ended` mark (the agent is no agent's job that is done, so nothing
/// archives it an hour later). The prompt loop cannot tell who started the session, so it also ends a human-opened one
/// whose first line was a quiet reminder: rare, and accepted
pub fn end_quietly() {
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
    QUIET.store(true, Ordering::SeqCst);
}

/// an end is waiting
pub fn pending() -> bool {
    PENDING.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// whether the tool is offered: an agent that another agent started, a file attached or not
pub fn offered() -> bool {
    starter().is_some()
}

/// who started this agent, from its `agent.json`
fn starter() -> Option<String> {
    microharness_convos::store::agent_field(&conversation::current_path(), microharness_convos::meta::STARTER_KEY)
}

/// the tool's definition, for the model
pub fn definition() -> Value {
    json!({"type": "function", "function": {"name": TOOL,
        "description": "end this agent, your own work being done: it closes when this turn ends, so finish your reply, then it \
                        goes inactive and frees its slot. the conversation is kept, and mail to this agent starts it again. \
                        only for an agent another agent started, when its starter said its work is done, or when you reported \
                        done and nothing is queued. never while a reply you asked for is outstanding, and never if you are the \
                        agent the human is talking with. there is NO approval gate. \
                        it has no target: it ends only you. refused, with the reason, when you have unread mail, a shell \
                        command still running, or a restart pending. \
                        keep true: for an agent whose item has more rounds to come (a send-back, a fix): it ends the same way \
                        but is not archived, and mail to it starts it again. \
                        before calling it, write what outlives the job (MEMORY.md, the docs, the item). \
                        an ended agent is archived after an hour, and its $(tmp)/ is deleted then: hand back nothing that \
                        lives only there.",
        "parameters": {"type": "object", "properties": {
            "reason": {"type": "string", "description": "optional, one line: why it ends, shown to the human"},
            "keep": {"type": "boolean", "description": "optional: end without being archived an hour later, for an agent whose item has more rounds to come"}}}}})
}

/// the model's tools with `end-agent` added after `list-agents` (or the shells' tools) when it is offered
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    if !offered() {
        return all;
    }
    let at = all.iter().position(|t| t["function"]["name"] == "list-agents")
        .or_else(|| all.iter().position(|t| t["function"]["name"] == "shell-interrupt"))
        .or_else(|| all.iter().position(|t| t["function"]["name"] == "run-shell"))
        .map_or(all.len(), |i| i + 1);
    all.insert(at, definition());
    all
}

/// the call: what the model reads
pub fn call(reason: Option<String>, keep: bool) -> String {
    // the toolbox's shells when it holds them (`agent-shells`); none else
    let busy = || crate::tools::shells::held::busy_names().unwrap_or_default();
    let was_pending = pending();
    let said = call_with(reason, busy, crate::mail_check::unread);
    if keep && !was_pending && pending() {
        KEEP.store(true, Ordering::SeqCst);
        return "this agent closes when the turn ends, kept for its item (not archived): finish your reply. mail to this agent \
                starts it again".into();
    }
    said
}

/// `call`, with where the busy shells and the unread mail come from given (the tests' seam)
fn call_with(reason: Option<String>, busy: impl FnOnce() -> Vec<String>, unread: impl FnOnce() -> Vec<String>) -> String {
    if !offered() {
        return "error: end-agent is for an agent another agent started, and this agent was not --- nothing closes".into();
    }
    if pending() {
        return "this agent is already closing: it ends when this turn does --- finish your reply".into();
    }
    if crate::restart::pending() || crate::ui::slash_commands::deleting() || crate::switch::pending() {
        return "error: a restart, a switch or a deletion of this agent is already pending --- nothing closes".into();
    }
    let busy = busy();
    if !busy.is_empty() {
        let names = busy.iter().map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", ");
        return format!("error: a shell command is still running in {names} --- `shell-wait` for it or `shell-interrupt` it first; \
                        nothing closes");
    }
    let unread = unread();
    if !unread.is_empty() {
        return format!("error: unread mail for this agent: {} --- read them all with `mail-read` (`new` true) and deal with \
                        them first; nothing closes", unread.join(", "));
    }
    let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    events::emit(events::tool_banner("END AGENT", reason.clone().unwrap_or_default(), Attention::Plain));
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
    "this agent closes when the turn ends: finish your reply. mail to this agent starts it again".into()
}

/// the prompt loop's check, with the mail looked at again: mail that came after the call's own
/// check cancels the end, says so, and becomes the next turn's line (`mail_line`, kept if the
/// turn's end already made one; `notified` is told of the ids); else as `ending`. `unread` is
/// only asked while an end is waiting
pub fn at_prompt(mail_line: &mut Option<String>, notified: &mut crate::mail_check::Notified,
                 unread: impl FnOnce() -> Vec<String>) -> Option<i32> {
    if pending() {
        let ids = unread();
        if !ids.is_empty() {
            reset();
            // `notified` is told only of what a line names: a line the turn's end already made
            // names its own ids, and the next turn's follow-up names any newer ones
            if mail_line.is_none() {
                notified.fresh(ids.clone());
                *mail_line = Some(crate::mail_check::tell(&ids));
            }
            events::emit(Event::Notice { text: "[agent not ended: mail arrived]".into(), voice: Voice::Harness,
                                         blank_after: false, separate: true, severity: Severity::Info });
            return None;
        }
    }
    ending()
}

/// the prompt loop's check: when an end is waiting, save and let go of the
/// conversation and give the exit code (0). None when nothing waits
pub fn ending() -> Option<i32> {
    let reason = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    let quiet = QUIET.swap(false, Ordering::SeqCst);
    let keep = KEEP.swap(false, Ordering::SeqCst);
    crate::tools::set_slash_live(false);
    microharness_events::record::close();
    if !quiet && !keep {
        mark_ended(&conversation::current_path());
    }
    conversation::release_lock();
    let text = match reason {
        Some(reason) if keep => format!("[agent ended, kept for its item: {reason}]"),
        None if keep => "[agent ended, kept for its item]".into(),
        Some(reason) => format!("[agent ended: {reason}]"),
        None if quiet => "[agent ended: its reminder ran quietly]".into(),
        None => "[agent ended]".into(),
    };
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
    Some(0)
}

/// the reason written in the `ended` mark
pub const ENDED_REASON: &str = "end-agent";

/// write the `ended` mark, now, in the conversation's meta.json; a failed write costs the automatic archive, never the end
fn mark_ended(path: &std::path::Path) {
    let ended = microprotocol::packages::Ended {
        at: microprotocol_util::clock::LocalTime::now().iso_seconds(),
        reason: Some(ENDED_REASON.into()),
        ..Default::default()
    };
    if let Err(e) = conversation::meta::Meta::update(path, |m| m.set_ended(Some(&ended))) {
        events::emit(Event::Notice { text: format!("[ERROR: could not mark the agent ended in its meta.json: {}]",
                                                   microprotocol_util::pyfmt::oserror(&e, None)),
                                     voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error });
    }
}

#[cfg(test)]
mod tests;
