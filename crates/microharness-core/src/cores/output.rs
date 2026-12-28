//! A running call's live output, for display only (docs/streaming-output-design.md,
//! option (b); the wire is fx-microprotocol's docs/tool-output.md). The
//! toolbox sends an exec's output as `exec_output` frames before its
//! `exec_result` (control protocol 7); they go to the front ends as
//! `tool-output` events with the call's id, and nowhere else: never in the
//! model's result, never in the conversation record or the session log.
//!
//! - **ANSI escapes are stripped** (`\r` kept, for a progress bar's redraw);
//!   an escape cut at a frame's end is held for the next frame
//! - **At most 4 events a second per call** (`MIN_GAP`): what arrives in
//!   between is coalesced. Over the rate the newest stream's run is sent, and
//!   the bytes skipped (with the runner's own) go as `dropped` on that event
//! - **The tail:** each running call keeps its last 16 KiB (`TAIL_BYTES`),
//!   sent once after a `replay` with `tail: true`, so a watcher that attaches
//!   mid-call has it; it goes when the call ends
//! - **Threads:** the frames land from the toolbox's reader thread (`frame`);
//!   the session thread, waiting on its exec, sends them (`pump`, `end`), so
//!   no `tool-output` follows the call's `tool-result`
//!
//! The call's id is the model's own (`call_id`): the conversation's
//! `tool_call` entries carry it too, so a watcher's replay links the tail to
//! its row.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use microprotocol::context::strip_ansi;
use microprotocol_util::spawn::OutputStream;

use microharness_events::events::{self, Event};

/// the least time between two `tool-output` events of one call
pub const MIN_GAP: Duration = Duration::from_millis(250);
/// how much of a running call's output its tail keeps, in bytes
pub const TAIL_BYTES: usize = 16 * 1024;
/// the longest escape sequence held back for the next frame
const HELD_MAX: usize = 64;

/// one running call's output
struct Running {
    call: String,
    /// what arrived since the last event, in runs by stream
    pending: Vec<(OutputStream, String)>,
    /// bytes skipped since the last event (the runner's and the throttle's)
    dropped: u64,
    /// when its last event went
    last: Option<Instant>,
    /// its last `TAIL_BYTES`, in runs by stream
    tail: Vec<(OutputStream, String)>,
    /// an escape sequence cut at a frame's end, per stream
    held: HashMap<OutputStream, String>,
}

/// the running calls, by exec id
static RUNNING: Mutex<BTreeMap<u64, Running>> = Mutex::new(BTreeMap::new());
/// the ids made for calls the model gave none
static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

fn running() -> std::sync::MutexGuard<'static, BTreeMap<u64, Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// the wire id of a model's call: its own id, else one made here (unique in
/// the session)
pub fn call_id(model_id: &str) -> String {
    if model_id.is_empty() {
        format!("mica-{}", NEXT_CALL.fetch_add(1, Ordering::SeqCst))
    } else {
        model_id.to_string()
    }
}

/// an exec for `call` starts: its frames are relayed from now on
pub fn begin(exec: u64, call: &str) {
    running().insert(exec, Running {
        call: call.to_string(),
        pending: Vec::new(),
        dropped: 0,
        last: None,
        tail: Vec::new(),
        held: HashMap::new(),
    });
}

/// append to runs by stream: a run of the same stream grows
fn push_run(runs: &mut Vec<(OutputStream, String)>, stream: OutputStream, text: &str) {
    match runs.last_mut() {
        Some((s, run)) if *s == stream => run.push_str(text),
        _ => runs.push((stream, text.to_string())),
    }
}

/// the runs' total size in bytes
fn size(runs: &[(OutputStream, String)]) -> usize {
    runs.iter().map(|(_, t)| t.len()).sum()
}

/// `text` cut to its last `max` bytes, at a character boundary
fn last_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut at = text.len() - max;
    while !text.is_char_boundary(at) {
        at += 1;
    }
    &text[at..]
}

/// the runs cut to their last `max` bytes
fn trim_runs(runs: &mut Vec<(OutputStream, String)>, max: usize) {
    let mut over = size(runs).saturating_sub(max);
    while over > 0 {
        let Some((_, first)) = runs.first_mut() else { return };
        if first.len() <= over {
            over -= first.len();
            runs.remove(0);
        } else {
            let kept = last_bytes(first, first.len() - over).to_string();
            *first = kept;
            return;
        }
    }
}

/// the text without its escape sequences, and a cut one at its end to hold
/// back for the next frame
fn clean(text: &str) -> (String, String) {
    let (body, held) = match text.rfind('\x1b') {
        Some(at) if text.len() - at <= HELD_MAX && !text[at..].contains('\n') && strip_ansi(&text[at..]).starts_with('\x1b') => {
            (&text[..at], &text[at..])
        }
        _ => (text, ""),
    };
    (strip_ansi(body).replace('\x1b', ""), held.to_string())
}

/// a frame from the toolbox (its reader thread): kept for the next event
/// and the tail. An exec not begun here (no call to show it under) is skipped
pub fn frame(exec: u64, stream: OutputStream, text: &str, dropped: u64) {
    let mut running = running();
    let Some(call) = running.get_mut(&exec) else { return };
    call.dropped += dropped;
    let joined = call.held.remove(&stream).unwrap_or_default() + text;
    let (text, held) = clean(&joined);
    if !held.is_empty() {
        call.held.insert(stream, held);
    }
    if text.is_empty() {
        return;
    }
    push_run(&mut call.pending, stream, &text);
    push_run(&mut call.tail, stream, &text);
    trim_runs(&mut call.tail, TAIL_BYTES);
}

/// the event a call is due, if any: what came since the last one, when the
/// last went `MIN_GAP` or more before `now`
fn due(call: &mut Running, now: Instant) -> Option<Event> {
    if call.pending.is_empty() || call.last.is_some_and(|last| now.duration_since(last) < MIN_GAP) {
        return None;
    }
    let mut runs = std::mem::take(&mut call.pending);
    let (stream, text) = runs.pop()?;
    let kept = last_bytes(&text, TAIL_BYTES);
    let dropped = call.dropped + (size(&runs) + text.len() - kept.len()) as u64;
    call.dropped = 0;
    call.last = Some(now);
    Some(Event::ToolOutput { call: call.call.clone(), stream, text: kept.to_string(), dropped: (dropped > 0).then_some(dropped), tail: false })
}

/// send the exec's output when it is due (the session thread, waiting on it)
pub fn pump(exec: u64) {
    pump_at(exec, Instant::now());
}

fn pump_at(exec: u64, now: Instant) {
    let event = running().get_mut(&exec).and_then(|call| due(call, now));
    if let Some(event) = event {
        events::emit(event);
    }
}

/// the exec ended: what is left goes if the rate allows (else the result
/// replaces it), and its tail with it
pub fn end(exec: u64) {
    end_at(exec, Instant::now());
}

fn end_at(exec: u64, now: Instant) {
    let event = running().remove(&exec).and_then(|mut call| due(&mut call, now));
    if let Some(event) = event {
        events::emit(event);
    }
}

/// every running call's tail, after a `replay`: its first run marked `tail`
/// (replace what you hold), the rest after it
pub fn resend_tails() {
    let tails: Vec<(String, Vec<(OutputStream, String)>)> =
        running().values().filter(|c| !c.tail.is_empty()).map(|c| (c.call.clone(), c.tail.clone())).collect();
    for (call, runs) in tails {
        for (i, (stream, text)) in runs.into_iter().enumerate() {
            events::emit(Event::ToolOutput { call: call.clone(), stream, text, dropped: None, tail: i == 0 });
        }
    }
}

#[cfg(test)]
mod tests;
