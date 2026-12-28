//! The conversation record: the agent's handle on the current segment
//! (fx-microprotocol's docs/segment-format.md). The agent is its only writer --- its own entries
//! (session, user, approval, shell, notice, retract) and the ones its core
//! reports (assistant, tool_call, tool_result), in the order they happen.
//!
//! A write that fails goes to the session log only: the session carries on,
//! and a notice about it would itself be recorded.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use microprotocol_util::clock::LocalTime;
use microprotocol::context;
use microprotocol::emergency_provider::Mark;
use microprotocol::entry::{Body, Entry, KIND_RETRACT};
use microprotocol::segment::{self, Refusal, Writer};

use microprotocol_util::sessionlog;
use serde_json::json;

struct Recorder {
    conversation: PathBuf,
    writer: Writer,
    /// the current segment's entries, as written
    entries: Vec<Entry>,
    /// the current segment's header version (`segment::VERSION`, or `VERSION_EMERGENCY` once it carries an emergency entry)
    version: u64,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);
/// notices are recorded from the end of the startup replay on
static RECORDING: AtomicBool = AtomicBool::new(false);
/// a `[compacted ...]` notice that came before its `compacted`: it is the new
/// segment's first entry after the copies
static PENDING: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
/// the toolbox call being served, for its approval entry
static CALL_ID: Mutex<String> = Mutex::new(String::new());

fn failed(what: &str, conversation: &Path, e: &std::io::Error) {
    sessionlog::log_at(sessionlog::Level::Error, "record-failed", json!({"what": what, "conversation": conversation.display().to_string(),
                                            "error": e.to_string()}));
}

/// open a conversation's record: its current segment, a torn last line cut
/// off (logged, and the notice returned). A refusal leaves the files alone
/// and the record closed
pub fn open(conversation: &Path) -> Result<Option<String>, Refusal> {
    let mut loaded = segment::load(conversation)?;
    let torn = loaded.torn_notice();
    if let Some(t) = &loaded.torn {
        sessionlog::log_at(sessionlog::Level::Warning, "segment-torn-line", json!({"file": loaded.path.display().to_string(), "dropped": t.dropped}));
    }
    let id = conversation.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let file = format!("{}/{}", segment::SEGMENTS_DIR, loaded.name);
    let unreadable = |e: std::io::Error| Refusal::Unreadable { id: id.clone(), file: file.clone(), error: e.to_string() };
    loaded.repair().map_err(unreadable)?;
    let writer = Writer::resume(&loaded).map_err(unreadable)?;
    install(Recorder { conversation: conversation.to_path_buf(), writer, version: loaded.header.version, entries: loaded.entries });
    Ok(torn)
}

/// a new conversation's record: `segments/` with its first, empty segment
pub fn create(conversation: &Path) -> std::io::Result<()> {
    let writer = Writer::create(conversation, &LocalTime::now())?;
    install(Recorder { conversation: conversation.to_path_buf(), writer, version: segment::VERSION, entries: Vec::new() });
    Ok(())
}

fn install(recorder: Recorder) {
    close();
    *RECORDER.lock().expect("record lock") = Some(recorder);
}

/// back to the start of a session: no record open, notices not yet recorded
pub fn reset() {
    *RECORDER.lock().expect("record lock") = None;
    RECORDING.store(false, Ordering::SeqCst);
    PENDING.lock().expect("pending lock").clear();
    CALL_ID.lock().expect("call lock").clear();
}

/// whether `conversation` can be opened: None when it can, else why not
pub fn check(conversation: &Path) -> Option<Refusal> {
    segment::load(conversation).err()
}

/// fsync and let go of the record (a switch, or the session ending)
pub fn close() {
    flush_pending();
    if let Some(recorder) = RECORDER.lock().expect("record lock").take() {
        if let Err(e) = recorder.writer.sync() {
            failed("sync", &recorder.conversation, &e);
        }
    }
}

/// the conversation the record is open on
pub fn conversation() -> Option<PathBuf> {
    RECORDER.lock().expect("record lock").as_ref().map(|r| r.conversation.clone())
}

/// a conversation renamed under us: the record follows it
pub fn renamed(old: &Path, new: &Path) {
    let mut guard = RECORDER.lock().expect("record lock");
    let Some(recorder) = guard.as_mut().filter(|r| r.conversation == old) else { return };
    match segment::load(new).map_err(|e| e.to_string()).and_then(|s| Writer::resume(&s).map_err(|e| e.to_string())) {
        Ok(writer) => {
            recorder.writer = writer;
            recorder.conversation = new.to_path_buf();
        }
        Err(error) => {
            sessionlog::log_at(sessionlog::Level::Error, "record-failed", json!({"what": "rename", "error": error}));
        }
    }
}

/// the current segment's entries, as written
pub fn entries() -> Vec<Entry> {
    RECORDER.lock().expect("record lock").as_ref().map(|r| r.entries.clone()).unwrap_or_default()
}

/// the entries a core is sent: the whole segment, or, with emergency entries in it, the view of the provider the
/// agent is on (`emergency`: the emergency provider's; see mitp's `context::for_send`)
pub fn entries_for_send(emergency: bool) -> Vec<Entry> {
    RECORDER.lock().expect("record lock").as_ref().map(|r| context::for_send(&r.entries, emergency)).unwrap_or_default()
}

/// the conversation the record is open on and its segment's entries, read
/// under one lock (a replay's bracket names the conversation it sends)
pub fn snapshot() -> (Option<PathBuf>, Vec<Entry>) {
    match RECORDER.lock().expect("record lock").as_ref() {
        Some(r) => (Some(r.conversation.clone()), r.entries.clone()),
        None => (None, Vec::new()),
    }
}

/// where the current segment lives
pub fn segment_path() -> Option<PathBuf> {
    RECORDER.lock().expect("record lock").as_ref().map(|r| r.writer.path())
}

/// no entries yet: a new conversation (the core is still open). A conversation
/// whose record is not open reads the disk
pub fn is_fresh(conversation: &Path) -> bool {
    if let Some(fresh) = RECORDER.lock().expect("record lock").as_ref()
        .filter(|r| r.conversation == conversation).map(|r| r.entries.is_empty()) {
        return fresh;
    }
    segment::load(conversation).map(|s| s.is_fresh()).unwrap_or(true)
}

/// from here on, notices are recorded (the startup replay is over)
pub fn start_recording() {
    RECORDING.store(true, Ordering::SeqCst);
}

#[cfg(any(test, feature = "test-support"))]
pub fn stop_recording() {
    RECORDING.store(false, Ordering::SeqCst);
}

/// append one entry; the entry as written
pub fn append(entry: Entry) -> Option<Entry> {
    let mut guard = RECORDER.lock().expect("record lock");
    let recorder = guard.as_mut()?;
    match recorder.writer.append(&entry) {
        Ok(written) => {
            recorder.entries.push(written.clone());
            Some(written)
        }
        Err(e) => {
            failed(entry.kind(), &recorder.conversation, &e);
            None
        }
    }
}

/// append one entry of the agent's own, at the current time
pub fn record(body: &Body) -> Option<Entry> {
    append(Entry::now(body))
}

/// a notice the session showed (from the end of the replay on). A
/// `[compacted ...]` one waits for its `compacted`, so it opens the new segment
pub fn notice(text: &str, voice: &str) {
    notice_with(text, voice, None);
}

/// a notice, with its session-proxy report as `net` when it is one
pub fn notice_with(text: &str, voice: &str, net: Option<&microprotocol::ui_events::NetReport>) {
    if !RECORDING.load(Ordering::SeqCst) || RECORDER.lock().expect("record lock").is_none() {
        return;
    }
    let entry = Entry::now(&Body::Notice { text: text.into(), voice: voice.into(), net: net.cloned() });
    if text.starts_with("[compacted") {
        PENDING.lock().expect("pending lock").push(entry);
        return;
    }
    append(entry);
}

/// the held compaction notice goes in now (a turn ended without its `compacted`)
pub fn flush_pending() {
    let pending: Vec<Entry> = std::mem::take(&mut *PENDING.lock().expect("pending lock"));
    for entry in pending {
        append(entry);
    }
}

/// the core withdrew the latest in-context entry of `kind`: a `shell` entry is
/// in context only when shared (a `$$` run), so a plain `$` run is never the one.
/// The entry written, for the caller to show live (`replay::live`: the core's
/// `conversation::replay::retract` does)
pub fn retract(kind: &str, reason: &str) -> Option<Entry> {
    let of = {
        let guard = RECORDER.lock().expect("record lock");
        let recorder = guard.as_ref()?;
        let withdrawn: Vec<u64> = recorder.entries.iter().filter(|e| e.kind() == KIND_RETRACT)
            .filter_map(|e| e.get("of").and_then(serde_json::Value::as_u64)).collect();
        recorder.entries.iter().rev().filter(|e| e.kind() == kind && in_context(e))
            .filter_map(Entry::seq).find(|s| !withdrawn.contains(s))
    };
    match of {
        Some(of) => record(&Body::Retract { of, reason: reason.into() }),
        None => {
            sessionlog::log_at(sessionlog::Level::Error, "record-failed", json!({"what": "retract", "error": format!("no {kind} entry to retract")}));
            None
        }
    }
}

fn in_context(entry: &Entry) -> bool {
    entry.kind() != "shell" || entry.get("shared").and_then(serde_json::Value::as_bool) == Some(true)
}

/// the core compacted: close this segment and open the next, with the
/// compaction entry and the kept copies, then the held notice
pub fn compacted(summary: &str, core: &str, kept: usize, pre_tokens: Option<i64>, post_tokens: Option<i64>) {
    compacted_with_usage(summary, core, kept, pre_tokens, post_tokens, None);
}

/// as `compacted`, the entry also recording what the compaction request cost, when the core said (`usage`)
pub fn compacted_with_usage(summary: &str, core: &str, kept: usize, pre_tokens: Option<i64>, post_tokens: Option<i64>,
                            usage: Option<microprotocol::core_wire::CompactionUsage>) {
    if on_emergency_provider() {
        // the core saw the emergency context only: the compaction is of that, and the main one is left as it was
        emergency_compacted(summary, core, kept, pre_tokens, post_tokens);
        return;
    }
    {
        let mut guard = RECORDER.lock().expect("record lock");
        let Some(recorder) = guard.as_mut() else { return };
        // the copies are of the normal view: the next segment carries no marks, so it stays at version 1
        let copies = context::kept_copies(&context::for_send(&recorder.entries, false), kept);
        let body = Body::Compaction { summary: summary_text(summary), core: core.into(), kept: copies.len() as u64, pre_tokens,
                                      post_tokens, usage };
        match recorder.writer.open_next(&LocalTime::now(), &Entry::now(&body), &copies) {
            Ok(written) => {
                recorder.entries = written;
                recorder.version = segment::VERSION;
            }
            Err(e) => failed("compaction", &recorder.conversation, &e),
        }
    }
    flush_pending();
}

/// whether the record says the agent is on the emergency provider: its latest `on`/`off` mark is `on`
pub fn on_emergency_provider() -> bool {
    RECORDER.lock().expect("record lock").as_ref().is_some_and(|r| context::on_by_record(&r.entries))
}

/// the latest `on`/`off` mark in the segment: (is it `on`, provider, by), None when it has none
pub fn latest_emergency_mark() -> Option<(bool, String, String)> {
    RECORDER.lock().expect("record lock").as_ref().and_then(|r| context::latest_mark(&r.entries))
}

/// the segment carries an emergency entry that is in context: raise its header to `VERSION_EMERGENCY`, so an older
/// MICA refuses it instead of leaving the entry out. The first line is rewritten through a temp file and a rename,
/// then the writer is opened again on the new file (its append handle was on the old one)
fn raise_version(recorder: &mut Recorder) -> std::io::Result<()> {
    if recorder.version >= segment::VERSION_EMERGENCY {
        return Ok(());
    }
    recorder.writer.sync()?;
    let path = recorder.writer.path();
    let bytes = std::fs::read(&path)?;
    let end = bytes.iter().position(|&b| b == b'\n').ok_or_else(|| std::io::Error::other("the segment has no header line"))?;
    let mut header: segment::Header = serde_json::from_slice(&bytes[..end]).map_err(std::io::Error::other)?;
    header.version = segment::VERSION_EMERGENCY;
    let mut text = serde_json::to_vec(&header).map_err(std::io::Error::other)?;
    text.extend_from_slice(&bytes[end..]);
    let temp = path.with_file_name(format!(".{}.tmp", recorder.writer.name()));
    {
        let mut file = std::fs::File::create(&temp)?;
        std::io::Write::write_all(&mut file, &text)?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, &path)?;
    if let Some(dir) = path.parent() {
        std::fs::File::open(dir)?.sync_all()?;
    }
    let loaded = segment::load(&recorder.conversation).map_err(|e| std::io::Error::other(e.to_string()))?;
    recorder.writer = Writer::resume(&loaded)?;
    recorder.version = segment::VERSION_EMERGENCY;
    Ok(())
}

/// append `entry` after raising the segment's version when it needs one; the entry as written
fn append_emergency(recorder: &mut Recorder, entry: &Entry, raise: bool) -> Option<Entry> {
    if raise {
        if let Err(e) = raise_version(recorder) {
            failed("raise-version", &recorder.conversation, &e);
            return None;
        }
    }
    match recorder.writer.append(entry) {
        Ok(written) => {
            recorder.entries.push(written.clone());
            Some(written)
        }
        Err(e) => {
            failed(entry.kind(), &recorder.conversation, &e);
            None
        }
    }
}

/// the agent switched to the emergency provider (`on`) or back (`off`): the mark in the record, the truth of it. An
/// `on` mark raises the segment to version 2 first. The entry written, None when it could not be (nothing changed)
pub fn emergency_mark(state: Mark, provider: &str, by: &str) -> Option<Entry> {
    let mut guard = RECORDER.lock().expect("record lock");
    let recorder = guard.as_mut()?;
    let entry = Entry::now(&Body::Emergency { state, provider: provider.into(), by: by.into() });
    append_emergency(recorder, &entry, state == Mark::On)
}

/// the emergency context was compacted: an `emergency_compaction` entry, then copies of the entries the core kept,
/// taken from the emergency view. The main context is left as it was
pub fn emergency_compacted(summary: &str, core: &str, kept: usize, pre_tokens: Option<i64>, post_tokens: Option<i64>) {
    {
        let mut guard = RECORDER.lock().expect("record lock");
        let Some(recorder) = guard.as_mut() else { return };
        let copies = context::kept_copies(&context::for_send(&recorder.entries, true), kept);
        let body = Body::EmergencyCompaction { summary: summary_text(summary), core: core.into(), pre_tokens, post_tokens };
        if append_emergency(recorder, &Entry::now(&body), true).is_some() {
            for copy in &copies {
                append_emergency(recorder, copy, false);
            }
        }
    }
    flush_pending();
}

/// the emergency context was cleared: an `emergency_clear` entry; the main context is left as it was
pub fn emergency_cleared(reason: &str) -> Option<Entry> {
    let mut guard = RECORDER.lock().expect("record lock");
    let recorder = guard.as_mut()?;
    append_emergency(recorder, &Entry::now(&Body::EmergencyClear { reason: reason.into() }), true)
}

/// the opening of the lead-in Claude Code puts before its compaction summary
const LEAD_IN: &str = "This session is being continued from a previous conversation";
const REMINDER_OPEN: &str = "<system-reminder>";
const REMINDER_CLOSE: &str = "</system-reminder>";

/// a compaction summary as recorded: the summary's own markdown, without the
/// `<system-reminder>` blocks and the "This session is being continued..."
/// lead-in that may come before it (in any order); the rest, reminder blocks
/// inside it included, stays as it is
pub fn summary_text(summary: &str) -> String {
    let mut rest = summary;
    loop {
        let trimmed = rest.trim_start();
        if let Some(after) = trimmed.strip_prefix(REMINDER_OPEN) {
            match after.find(REMINDER_CLOSE) {
                Some(end) => rest = &after[end + REMINDER_CLOSE.len()..],
                None => {
                    rest = trimmed; // unclosed: not a wrapper, keep it
                    break;
                }
            }
        } else if trimmed.starts_with(LEAD_IN) {
            rest = trimmed.split_once('\n').map_or("", |(_, after)| after);
        } else {
            rest = trimmed;
            break;
        }
    }
    rest.to_string()
}

/// fsync the segment: the end of a turn, after a `$`/`$$` run
pub fn sync() {
    flush_pending();
    if let Some(recorder) = RECORDER.lock().expect("record lock").as_ref() {
        if let Err(e) = recorder.writer.sync() {
            failed("sync", &recorder.conversation, &e);
        }
    }
}

#[cfg(test)]
mod tests;

/// the toolbox call being served (empty between calls)
pub fn set_call_id(id: &str) {
    *CALL_ID.lock().expect("call lock") = id.to_string();
}

/// the human answered a gate
pub fn approval(subject: &str, answer: &str, approved: bool) {
    approval_granting(subject, answer, approved, None);
}

/// the human answered a gate with choices: [`approval`], and the audit entry names the `choice` (its id)
pub fn approval_choice(subject: &str, choice: &str, approved: bool) {
    let call_id = CALL_ID.lock().expect("call lock").clone();
    record(&Body::Approval { call_id, subject: subject.into(), answer: choice.into(), approved });
    crate::audit::approval_choice(subject, approved, choice);
}

/// the human answered a gate, and the answer opened `grant`'s pass
pub fn approval_granting(subject: &str, answer: &str, approved: bool, grant: Option<crate::audit::Grant>) {
    let call_id = CALL_ID.lock().expect("call lock").clone();
    record(&Body::Approval { call_id, subject: subject.into(), answer: answer.into(), approved });
    crate::audit::approval_granting(subject, approved, grant); // the audit log's own entry, when no macro harness writes it
}

