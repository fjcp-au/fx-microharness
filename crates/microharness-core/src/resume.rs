//! A turn cut off by the harness stopping (the client hung up, a SIGKILL, a crash) leaves the record
//! mid-turn: tool calls with no result, or a result with no reply to it. This module makes such a
//! record safe to resume, with no change to the wire or the record's format:
//!
//! - **the tail is closed:** each tool call left without a result gets one (`ok: false`, "interrupted,
//!   effect unknown: check before repeating", or "never ran" for a call whose approval was declined or
//!   still pending), then a `[cut off: ...]` notice. It runs at load (a conversation opened, a switch)
//!   and at a clean shutdown, so a core never loads a dangling call
//! - **the next turn says so:** a `[resumed: ...]` line leads that turn's context (never the human's
//!   text): what was cut, when, and which calls have an unknown effect
//! - **nothing re-runs:** the harness never repeats a call, and no approval carries over (a call
//!   that was waiting for approval asks again, if the model repeats it)
//!
//! Everything is derived from the record, so closing the tail twice changes nothing and the note comes
//! out the same however many times the conversation is opened before its next turn.
//!
//! A turn that ended on purpose is not a cut-off one: a human's ^C, a usage or rate limit, an API error,
//! a core's failure notice, a withdrawn message, and a `/restart` (which has its own note) all leave the
//! record open, but the turn said why it ended. The load rule calls a turn silently cut only when nothing
//! but `session`, `shell`, `approval`, `compaction` and informational notice entries follow its last entry
//! that matters (an ending notice anywhere after it is enough, whatever informational notice came later).
//!
//! A SIGTERM has no handler of its own (only ^C is caught): it, like a SIGKILL, is answered by the
//! load-time repair. A clean hang-up is repaired at the shutdown, before the core is stopped, because
//! the client may kill the process soon after it closes stdin.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use microharness_events::record;
use microprotocol::entry::{Body, Entry, KIND_APPROVAL, KIND_COMPACTION, KIND_NOTICE, KIND_RETRACT, KIND_SESSION, KIND_SHELL, KIND_USER};

/// the result of a call that was running (or may have been) when the turn was cut off
pub const CUT_RESULT: &str = "interrupted, effect unknown: check before repeating";

/// the result of a call that was waiting for approval, or declined, and so never ran
pub const UNRUN_RESULT: &str = "[interrupted: this call was waiting for approval and never ran.]";

/// how the notice that closes a cut-off turn begins
pub const CUT_NOTICE: &str = "[cut off";

/// the client hung up while a turn was running: the turn ended cut short
static HUNG_MID_TURN: AtomicBool = AtomicBool::new(false);

/// the conversation the next turn's `[resumed: ...]` line is for, and the line
static NOTE: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// the conversation just opened in another microspace than it last ran in (`conversation::check_root`): a cut-off
/// turn it carries was likely cut by the move, whose turn-end write the new place's sandbox refused
static MOVED: Mutex<Option<PathBuf>> = Mutex::new(None);

/// what the resume note adds for a turn cut by a move to another microspace
pub const MOVED_NOTE: &str = "[moved: the turn before the move wasn't saved in full]";

thread_local! {
    /// the call being served on this thread stopped at its approval gate, unasked. Thread-local on
    /// purpose: a gated call and its `finish` both run on the pump thread, and the worker threads serve
    /// only ungated reads, so the mark never has to cross threads
    static UNRUN: Cell<bool> = const { Cell::new(false) };
}

/// back to the start of a session
pub fn reset() {
    HUNG_MID_TURN.store(false, Ordering::SeqCst);
    *NOTE.lock().expect("resume note lock") = None;
    *MOVED.lock().expect("moved lock") = None;
    UNRUN.with(|u| u.set(false));
}

/// the conversation at `path` last ran in another microspace: its next load's note says a cut-off turn may be the move's
pub fn note_moved_microspace(path: &std::path::Path) {
    *MOVED.lock().expect("moved lock") = Some(path.to_path_buf());
}

/// a turn ended short while the client was gone: the shutdown closes it as cut off
pub fn note_hung_mid_turn() {
    HUNG_MID_TURN.store(true, Ordering::SeqCst);
}

/// the call being served never got its approval (the client hung up at the gate): it never ran
pub fn mark_unrun() {
    UNRUN.with(|u| u.set(true));
}

/// the result text of a call the harness cut short: it never ran (an approval gate the client hung
/// up on), its effect is unknown (cut while running), or the human pressed ^C
pub fn interrupted_text(hung_up: bool) -> String {
    if UNRUN.with(|u| u.replace(false)) {
        UNRUN_RESULT.into()
    } else if hung_up {
        CUT_RESULT.into()
    } else {
        "aborted by user (CTRL-C)".into()
    }
}

/// a tool call of the tail
#[derive(Debug, Clone, PartialEq)]
struct Call {
    call_id: String,
    tool:    String,
}

/// what the record says about the turn after its last `user` entry (the whole segment, when it has none:
/// a compaction mid-turn starts a segment that holds calls and no `user` entry)
#[derive(Debug, Default, PartialEq)]
struct Tail {
    /// calls with no result
    dangling: Vec<Call>,
    /// of those, the ones whose approval was declined: they never ran
    unrun_dangling: Vec<Call>,
    /// calls already answered with `CUT_RESULT`
    unknown: Vec<Call>,
    /// calls already answered with `UNRUN_RESULT`
    unrun: Vec<Call>,
    /// a `[cut off ...]` notice is in the tail
    cut_noticed: bool,
    /// the turn has no final reply: its last entry that matters is the user's line, a call or a result
    open: bool,
    /// the turn ended on purpose: a notice that says why (a ^C, a limit, an API error, a core's failure) or
    /// a retract of the user's line comes anywhere after its last entry that matters
    ended: bool,
    /// when the turn was cut: the entry before the `[cut off]` notice, else the last entry
    cut_at: String,
}

/// the entries that say nothing about whether a turn is answered
fn is_bookkeeping(entry: &Entry) -> bool {
    matches!(entry.kind(), KIND_NOTICE | KIND_SESSION | KIND_APPROVAL | KIND_SHELL | KIND_RETRACT | KIND_COMPACTION)
}

fn is_cut_notice(entry: &Entry) -> bool {
    entry.kind() == KIND_NOTICE && entry.str_field("text").starts_with(CUT_NOTICE)
}

fn analyze(entries: &[Entry]) -> Tail {
    let start = entries.iter().rposition(|e| e.kind() == KIND_USER);
    let tail = &entries[start.map_or(0, |i| i + 1)..];
    if start.is_none() && tail.iter().all(is_bookkeeping) {
        return Tail::default(); // an empty segment: nothing was begun
    }
    let mut calls: Vec<Call> = Vec::new();
    let mut answered: Vec<(Call, String, bool)> = Vec::new();
    let mut declined: Vec<String> = Vec::new();
    for entry in tail {
        match entry.body() {
            Body::ToolCall { call_id, tool, .. } => calls.push(Call { call_id, tool }),
            Body::ToolResult { call_id, tool, content, ok, .. } => answered.push((Call { call_id, tool }, content, ok)),
            Body::Approval { call_id, approved: false, .. } => declined.push(call_id),
            _ => {}
        }
    }
    let is_answered = |call: &Call| answered.iter().any(|(a, ..)| a.call_id == call.call_id);
    let dangling: Vec<Call> = calls.iter().filter(|c| !is_answered(c)).cloned().collect();
    let unrun_dangling = dangling.iter().filter(|c| declined.contains(&c.call_id)).cloned().collect();
    // only a result this module or a core wrote for a hang-up (the cores record the text a call ended with,
    // which may carry trailing whitespace): a failed one with that content, never one that quotes it
    let having = |text: &str| -> Vec<Call> {
        answered.iter().filter(|(_, content, ok)| !ok && content.trim() == text).map(|(call, ..)| call.clone()).collect()
    };
    let last_that_matters = tail.iter().rev().find(|e| !is_bookkeeping(e));
    let open = match last_that_matters.map(Entry::body) {
        None => start.is_some(), // the user's line, and nothing after it
        Some(Body::Assistant { calls, .. }) => calls > 0,
        Some(_) => true, // a call or a result: the model has not answered it
    };
    let cut_index = tail.iter().position(is_cut_notice);
    let user_line = start.map(|i| &entries[i]);
    let cut_at = match cut_index {
        None => tail.last().or(user_line).map(|e| e.at().to_string()).unwrap_or_default(),
        Some(0) => user_line.unwrap_or(&tail[0]).at().to_string(),
        Some(i) => tail[i - 1].at().to_string(),
    };
    // the entries after the last that matters are all bookkeeping: an ending notice or a retract anywhere
    // among them ended the turn, whatever informational notice came after it
    let trailing = tail.iter().rposition(|e| !is_bookkeeping(e)).map_or(tail, |i| &tail[i + 1..]);
    let ended = trailing.iter().any(|e| match e.body() {
        Body::Retract { .. } => true,
        // the notices that say a turn ended on purpose are mitp's list (the cores' and the harness's prefixes);
        // any other notice (a retry, a login refresh, a rate-limit warning) is information
        Body::Notice { net: None, text, .. } => microprotocol::resume::is_turn_ending_notice(&text),
        _ => false,
    });
    Tail {
        unknown: having(CUT_RESULT),
        unrun: having(UNRUN_RESULT),
        cut_noticed: cut_index.is_some(),
        ended,
        dangling,
        unrun_dangling,
        open,
        cut_at,
    }
}

/// when the record is being closed up
#[derive(Debug, Clone, Copy, PartialEq)]
enum When {
    /// a conversation opened; whether it was just restarted (the restart note speaks for the turn)
    Load { restarted: bool },
    /// the session ends; whether the client hung up on a running turn
    Shutdown { hung_mid_turn: bool },
}

/// what to write, and whether the turn is cut off at all
#[derive(Debug, Default, PartialEq)]
struct Repair {
    /// results to write: the calls, and whether each never ran
    results: Vec<(Call, bool)>,
    /// write the `[cut off]` notice
    notice: bool,
    /// the turn is cut off (the next turn says so)
    cut: bool,
}

fn decide(tail: &Tail, when: When) -> Repair {
    let results: Vec<(Call, bool)> = tail.dangling.iter().map(|c| (c.clone(), tail.unrun_dangling.contains(c))).collect();
    let already = tail.cut_noticed || !tail.unknown.is_empty() || !tail.unrun.is_empty();
    let silent = match when {
        // an answered turn is not cut; a ^C, a limit or an API error ended the turn on purpose; a restart has its note
        When::Load { restarted } => tail.open && !tail.ended && !restarted,
        When::Shutdown { hung_mid_turn } => hung_mid_turn,
    };
    let notice = !tail.cut_noticed && (!results.is_empty() || already || silent);
    Repair { cut: notice || tail.cut_noticed, notice, results }
}

fn notice_text(tail: &Tail, closed: usize) -> String {
    match closed {
        0 => format!("{CUT_NOTICE}: the turn was cut off at {}]", tail.cut_at),
        _ => format!("{CUT_NOTICE}: the turn was cut off at {}; its unanswered tool calls are closed as interrupted, effect unknown]",
                     tail.cut_at),
    }
}

/// the `[resumed: ...]` line for the turn that follows a cut-off one
fn note_text(tail: &Tail, repair: &Repair) -> String {
    // a call that never ran (its approval was declined or still pending) has no unknown effect: it is not
    // named, and the model may repeat it (it asks again)
    let unknown = tail.unknown.iter().chain(repair.results.iter().filter(|(_, never_ran)| !never_ran).map(|(call, _)| call));
    let calls: Vec<String> = unknown.map(|c| format!("{} (call {})", c.tool, c.call_id)).collect();
    let note = microprotocol::resume::resumed_note("the harness stopped", &tail.cut_at, &calls);
    // the system prompt no longer carries "After a cut-off turn": the line names the skill that does
    match note.strip_suffix(']') {
        Some(body) => format!("{body} {SKILL_POINTER}]"),
        None => note,
    }
}

/// what the `[resumed: ...]` line adds: where the way to check what a cut-off call did is written
const SKILL_POINTER: &str = "Read the `after-a-cut-off-turn` skill first: it says how to check a commit, a push or a mail.";

/// close the open record's tail as `when` says; the note for the next turn, if the turn is cut off
fn close_tail(when: When) -> Option<String> {
    let tail = analyze(&record::entries());
    let repair = decide(&tail, when);
    for (call, never_ran) in &repair.results {
        let content = if *never_ran { UNRUN_RESULT } else { CUT_RESULT };
        record::record(&Body::ToolResult { call_id: call.call_id.clone(), tool: call.tool.clone(), ok: false,
                                           content: content.into(), attachments: Vec::new(), show: None,
                                           direct: false });
    }
    if repair.notice {
        record::record(&Body::Notice { text: notice_text(&tail, repair.results.len()), voice: "harness".into(), net: None });
    }
    repair.cut.then(|| note_text(&tail, &repair))
}

/// a conversation was opened: its cut-off tail closed, and the note for its next turn kept
pub fn repair_at_load() {
    let Some(path) = record::conversation() else { return };
    let restarted = crate::restart::restarted_in(&path);
    let moved = MOVED.lock().expect("moved lock").take().is_some_and(|p| key(&p) == key(&path));
    let note = close_tail(When::Load { restarted }).map(|text| match moved {
        true => format!("{MOVED_NOTE}\n{text}"),
        false => text,
    }).map(|text| (path, text));
    *NOTE.lock().expect("resume note lock") = note;
}

/// the session is ending cleanly: a call still open is closed before the record is let go
pub fn repair_at_shutdown() {
    close_tail(When::Shutdown { hung_mid_turn: HUNG_MID_TURN.load(Ordering::SeqCst) });
    record::sync();
}

/// a conversation by its stamp, which a rename of its directory leaves alone (the whole name, when it has none)
fn key(path: &std::path::Path) -> String {
    crate::conversation::names::stamp_of(path).unwrap_or_else(|| crate::conversation::file_name(path))
}

/// the `[resumed: ...]` line for this turn, once: the next turn of a conversation that was cut off. A bare
/// Enter (`resend`) carries no turn context, so it leaves the note for the next message
pub fn take_note() -> Option<String> {
    let mut guard = NOTE.lock().expect("resume note lock");
    match guard.take() {
        Some((path, text)) if key(&path) == key(&crate::conversation::current_path()) => Some(text),
        other => {
            *guard = other; // another conversation's: it stays for its own turn
            None
        }
    }
}

#[cfg(test)]
mod tests;
