//! The editor tools of a file session with an editor view
//! (fx-microprotocol's docs/file-sessions.md, "MICA and the harness"): each
//! is the editor's own frame, sent as `view-input` (`Event::ViewInput`), and
//! answered by the view's frames, which come back as `view-event` (heard on
//! the JSONL reader's thread: `heard`).
//!
//! - **`editor-read`** is `editor-refresh`: the state, the text's chunks,
//!   and the selection while one is set, then `editor-refreshed`, its end
//! - **`editor-edit`** is `editor-edit` against a revision: answered by the
//!   `editor-changes` it made (origin `conversation`), or refused; a stale
//!   one returns the fresh text, to retry against
//! - **`editor-select`** is `editor-selection`: the human sees the span
//!
//! MICA is one more watcher: it hears every change, save and selection, and
//! keeps the text in step with them (the text as last read, and the changes
//! since), so an edit's `old_string` is found in the text the view holds.
//! A view that refuses a frame answers with a `diagnostic`, which is the
//! tool's error; an answer that never comes ends the wait at the timeout,
//! so no turn can hang on the view.
//!
//! An editor may not be open: an agent of kind editor resumed or switched to
//! with no view beside it. The editor counts as open when the agent was
//! launched with `--view editor`, or once any `view-event` is heard (a
//! refusal of a frame too: it is a bad frame, never a closed editor, which
//! ends the session). With none open, the editor tools are refused, and
//! `write-file` and `edit-file` write the file as usual.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use microprotocol::editor::{self, Change, Event as Frame, Input, Origin, Refusal, Span, State};
use serde_json::{json, Map, Value};

use crate::tools::{Interrupted, ToolResult};
use microharness_events::events::{self, Attention, Event};

/// the editor tools, by name
pub const TOOLS: [&str; 3] = ["editor-read", "editor-edit", "editor-select"];

/// how long a view request waits for its answer
const TIMEOUT: Duration = Duration::from_secs(15);

/// the lines a read shows, by default
const READ_PAGE: usize = 2000;

/// the lines an edit's result shows, at most
const CHANGED_LINES_SHOWN: usize = 40;

/// a test's own budget for a view's answer, in milliseconds (0: `TIMEOUT`)
static TIMEOUT_MS: AtomicU64 = AtomicU64::new(0);

fn timeout() -> Duration {
    match TIMEOUT_MS.load(Ordering::SeqCst) {
        0 => TIMEOUT,
        ms => Duration::from_millis(ms),
    }
}

/// the text as MICA knows it: the view's last state, the text at a revision
/// (from a read, kept in step with the changes heard since), the selection
#[derive(Default)]
struct Known {
    state: Option<(State, Value)>,
    text: Option<Text>,
    /// an `editor-content` arriving in chunks: rev, path, the chunks so far, how many
    arriving: Option<(u64, String, Vec<String>, u64)>,
    selection: Option<(u64, Span)>,
}

#[derive(Clone)]
struct Text {
    rev: u64,
    path: String,
    text: String,
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn known<T>(f: impl FnOnce(&mut Known) -> T) -> T {
    let mut guard = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Known::default))
}

/// whether an editor is open on the file: `--view editor` at the launch, or any frame heard from a view since
static EDITOR_OPEN: AtomicBool = AtomicBool::new(false);

/// an editor is open on the file (true), or none is (false)
pub(super) fn set_editor_open(open: bool) {
    EDITOR_OPEN.store(open, Ordering::SeqCst);
}

/// whether an editor is open on the file
pub fn editor_open() -> bool {
    EDITOR_OPEN.load(Ordering::SeqCst)
}

/// the file moved (or file mode ended): what was known of the old view's
/// text is no longer the view's
pub fn forget_text() {
    *KNOWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// the answer a request waits for: its `tag`, or the untagged frame that is it
enum Awaited {
    /// `editor-refresh`: every frame tagged for it
    Refresh,
    /// `editor-edit` against `base_rev`: the `editor-changes` it made
    Edit { base_rev: u64 },
    /// `editor-selection`: the selection set
    Select { span: Span },
}

struct Waiter {
    tag: String,
    awaited: Awaited,
    to: mpsc::Sender<Frame>,
}

static WAITER: Mutex<Option<Waiter>> = Mutex::new(None);
static NEXT_TAG: AtomicU64 = AtomicU64::new(1);

impl Waiter {
    fn wants(&self, frame: &Frame) -> bool {
        match (frame, &self.awaited) {
            (Frame::Changes { base_rev, origin: Origin::Conversation, .. }, Awaited::Edit { base_rev: ours }) => base_rev == ours,
            (Frame::Selection { selection, origin: Origin::Conversation, tag, .. }, Awaited::Select { span }) => {
                selection == span || *tag == self.tag
            }
            _ => tag_of(frame).is_some_and(|t| t == self.tag),
        }
    }
}

fn tag_of(frame: &Frame) -> Option<&str> {
    match frame {
        Frame::State { tag, .. } | Frame::Content { tag, .. } | Frame::Saved { tag, .. } | Frame::Merge { tag, .. }
        | Frame::EditRefused { tag, .. } | Frame::Selection { tag, .. } | Frame::Retargeted { tag, .. }
        | Frame::Diagnostic { tag, .. } | Frame::Refreshed { tag, .. } => Some(tag.as_str()).filter(|t| !t.is_empty()),
        Frame::Changes { .. } | Frame::Role { .. } | Frame::Unknown => None,
    }
}

/// a frame from the view (`view-event` in), on the JSONL reader's thread:
/// what is known of the text follows it, then a request waiting for it gets it
pub fn heard(frame: Frame) {
    set_editor_open(true); // a view is there to answer
    known(|k| learn(k, &frame));
    let guard = WAITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(waiter) = guard.as_ref().filter(|w| w.wants(&frame)) {
        let _ = waiter.to.send(frame);
    }
}

/// what a frame says of the text
fn learn(k: &mut Known, frame: &Frame) {
    match frame {
        Frame::State { state, detail, .. } => k.state = Some((*state, serde_json::to_value(detail).unwrap_or(Value::Null))),
        Frame::Content { rev, path, chunk, chunks, data, .. } => {
            let continues = matches!(&k.arriving, Some((r, p, _, _)) if r == rev && p == path) && *chunk > 0;
            if !continues {
                k.arriving = Some((*rev, path.clone(), Vec::new(), *chunks));
            }
            if let Some((_, _, parts, _)) = k.arriving.as_mut() {
                parts.push(data.clone());
            }
            if k.arriving.as_ref().is_some_and(|(_, _, parts, n)| parts.len() as u64 >= (*n).max(1)) {
                let (rev, path, parts, _) = k.arriving.take().expect("checked");
                k.text = Some(Text { rev, path, text: parts.concat() });
                k.selection = None; // a new text: a selection comes after it, if one is set
            }
        }
        Frame::Changes { rev, base_rev, changes, .. } => {
            k.text = k.text.take().and_then(|t| {
                if t.rev != *base_rev {
                    return None; // a gap: the next edit reads again
                }
                editor::apply_changes(&t.text, changes).ok().map(|text| Text { rev: *rev, text, ..t })
            });
            k.selection = k.selection.map(|(_, s)| (*rev, editor::map_span(s, changes)));
        }
        Frame::Selection { rev, selection, .. } => k.selection = Some((*rev, *selection)),
        Frame::Retargeted { path, .. } => {
            if let Some(t) = k.text.as_mut() {
                t.path = path.clone();
            }
        }
        _ => {}
    }
}

/// the editor's answer didn't come: why the tool stopped waiting
fn no_answer(what: &str) -> String {
    format!("error: the editor didn't answer {what} within {}s --- is its view still open? try again, or ask the human",
            timeout().as_secs_f64())
}

/// send one frame to the view, as `view-input`, its answer awaited
fn ask(input: Input, tag: String, awaited: Awaited) -> mpsc::Receiver<Frame> {
    let (to, from) = mpsc::channel();
    *WAITER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Waiter { tag, awaited, to });
    #[cfg(test)]
    let answers = test_view::answer(&input);
    events::emit(Event::ViewInput { payload: input });
    #[cfg(test)]
    answers.into_iter().for_each(heard);
    from
}

fn done_waiting() {
    *WAITER.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn new_tag() -> String {
    format!("f{}", NEXT_TAG.fetch_add(1, Ordering::SeqCst))
}

/// how a wait for the next frame ended without one
enum NoFrame {
    TimedOut,
    Interrupted,
}

/// the next frame for the waiting request, until `until`; ^C cuts it short
fn next(from: &mpsc::Receiver<Frame>, until: Instant) -> Result<Frame, NoFrame> {
    loop {
        if microprotocol_util::abort_requested() {
            return Err(NoFrame::Interrupted);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NoFrame::TimedOut);
        }
        match from.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(frame) => return Ok(frame),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(NoFrame::TimedOut),
        }
    }
}

/// `editor-refresh`, waited out: the text known after it, or the error the
/// model sees (the view's refusal, no text, no answer)
fn refresh() -> Result<Result<Text, String>, Interrupted> {
    let tag = new_tag();
    let from = ask(Input::Refresh { tag: tag.clone() }, tag, Awaited::Refresh);
    let outcome = refresh_answers(&from);
    done_waiting();
    Ok(match outcome? {
        Ok(()) => snapshot().0.ok_or_else(|| "error: the editor sent no text".to_string()),
        Err(error) => Err(error),
    })
}

/// the frames answering a refresh, up to `editor-refreshed`, which ends it
/// (sent last: after the state, the content, a waiting merge and a set
/// selection). A view that sends none still answers once the text is whole,
/// when the wait runs out
fn refresh_answers(from: &mpsc::Receiver<Frame>) -> Result<Result<(), String>, Interrupted> {
    let until = Instant::now() + timeout();
    let mut text_done = false;
    loop {
        match next(from, until) {
            Ok(Frame::Diagnostic { text, .. }) => return Ok(Err(format!("error: the view refused the read: {text}"))),
            Ok(Frame::State { state, detail, .. })
                if matches!(state, State::Refused | State::NotText | State::TooLarge | State::Error) => {
                let why = serde_json::to_value(&detail).ok().and_then(|d| d["message"].as_str().map(String::from));
                return Ok(Err(format!("error: the editor holds no text of {}: {}{}", file(), state_word(state),
                                      why.map(|w| format!(" ({w})")).unwrap_or_default())));
            }
            Ok(Frame::Content { chunk, chunks, .. }) if chunk + 1 >= chunks.max(1) => text_done = true,
            Ok(Frame::Refreshed { .. }) if text_done => return Ok(Ok(())),
            Ok(Frame::Refreshed { .. }) => return Ok(Err("error: the editor sent no text".into())),
            Ok(_) => {}
            Err(NoFrame::Interrupted) => return Err(Interrupted),
            Err(NoFrame::TimedOut) if text_done => return Ok(Ok(())),
            Err(NoFrame::TimedOut) => return Ok(Err(no_answer("the read"))),
        }
    }
}

fn state_word(state: State) -> &'static str {
    match state {
        State::Ok => "ok",
        State::Missing => "missing",
        State::Refused => "refused",
        State::ReadOnly => "read-only",
        State::NotText => "not text",
        State::TooLarge => "too large",
        State::Merging => "merging",
        State::SaveFailed => "save failed",
        State::Error => "error",
    }
}

/// the text, the state (with its detail) and the selection, as known now
type Snapshot = (Option<Text>, Option<(State, Value)>, Option<(u64, Span)>);

fn snapshot() -> Snapshot {
    known(|k| (k.text.clone(), k.state.clone(), k.selection))
}

/// a position as the editor context gives one: `2:13`
fn at(text: &str, offset: u64) -> String {
    editor::position_at(text, offset).map(|(l, c)| format!("{l}:{c}")).unwrap_or_else(|| format!("@{offset}"))
}

/// the text known now, as a read shows it: a header, the human's selection,
/// the numbered lines from `offset` (1-based), `limit` of them
fn shown(offset: usize, limit: usize) -> String {
    let (text, state, selection) = snapshot();
    let Some(text) = text else { return "error: the editor sent no text".into() };
    let lines: Vec<&str> = text.text.split_inclusive('\n').collect();
    let count = lines.len();
    let mut out = format!("{} --- rev {}", text.path, text.rev);
    if let Some((state, detail)) = state.filter(|(s, _)| *s != State::Ok) {
        out.push_str(&format!(", {}", state_word(state)));
        if let Some(message) = detail["message"].as_str() {
            out.push_str(&format!(" ({message})"));
        }
    }
    out.push_str(&format!(", {count} lines"));
    if let Some((_, span)) = selection.filter(|(rev, _)| *rev == text.rev) {
        if span.from == span.to {
            out.push_str(&format!("\nthe human's cursor: {}", at(&text.text, span.from)));
        } else {
            let selected = editor::byte_index(&text.text, span.from).zip(editor::byte_index(&text.text, span.to))
                .and_then(|(a, b)| text.text.get(a..b)).unwrap_or("");
            out.push_str(&format!("\nthe human's selection: {}–{}\n«{selected}»", at(&text.text, span.from), at(&text.text, span.to)));
        }
    }
    let start = offset.max(1);
    let end = (start - 1).saturating_add(limit).min(count);
    for (n, line) in lines.iter().enumerate().take(end).skip(start - 1) {
        out.push_str(&format!("\n{:>6}\t{}", n + 1, line.trim_end_matches('\n')));
    }
    if end < count {
        out.push_str(&format!("\n[showing lines {start}-{end} of {count} --- call again with offset={}]", end + 1));
    }
    out
}

fn banner(name: &str, target: String, narration: String) {
    events::emit(events::tool_banner(name, target, Attention::Plain));
    events::emit(Event::Narration { text: narration });
}

fn file() -> String {
    super::file().unwrap_or_default()
}

fn arg_number(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).map(Some)
            .ok_or_else(|| format!("error: `{key}` must be a whole number")),
    }
}

/// `editor-read`: the editor's text now, with its revision, numbered
pub fn read(args: &Map<String, Value>) -> ToolResult {
    banner("EDITOR READ", file(), format!("reads {} in its editor", file()));
    let (offset, limit) = match (arg_number(args, "offset"), arg_number(args, "limit")) {
        (Ok(o), Ok(l)) => (o.unwrap_or(1) as usize, (l.unwrap_or(READ_PAGE as u64) as usize).max(1)),
        (Err(e), _) | (_, Err(e)) => return Ok(e.into()),
    };
    Ok(match refresh()? {
        Ok(_) => shown(offset, limit),
        Err(error) => error,
    }.into())
}

/// the text known now, read first when none is
fn known_text() -> Result<Result<Text, String>, Interrupted> {
    match snapshot().0 {
        Some(text) => Ok(Ok(text)),
        None => refresh(),
    }
}

/// a stale edit's error: the text as it is now, to edit against
fn stale(base_rev: u64, rev: u64) -> String {
    format!("error: stale --- the text is at rev {rev} now, not base_rev {base_rev} (it changed since your read); \
             nothing was changed. Here it is: retry against rev {rev}\n\n{}", shown(1, READ_PAGE))
}

/// a change as the model gives it: `old_string`/`new_string`, found once in
/// the text as the earlier changes left it; or the wire's `from`/`to`/`text`
/// (UTF-16 offsets)
fn change_of(text: &str, given: &Value, n: usize) -> Result<Change, String> {
    let s = |key: &str| given.get(key).and_then(Value::as_str);
    if let Some(old) = s("old_string") {
        let new = s("new_string").ok_or_else(|| format!("error: change #{n} has old_string but no new_string"))?;
        if old.is_empty() {
            return Err(format!("error: change #{n}'s old_string is empty: give the text to replace"));
        }
        let found: Vec<usize> = text.match_indices(old).map(|(i, _)| i).collect();
        return match found.as_slice() {
            [at] => {
                let from = editor::utf16_len(&text[..*at]);
                Ok(Change { from, to: from + editor::utf16_len(old), text: new.to_string() })
            }
            [] => Err(format!("error: change #{n}'s old_string isn't in the text; nothing was changed")),
            _ => Err(format!("error: change #{n}'s old_string is in the text {} times: give more of it; nothing was changed",
                             found.len())),
        };
    }
    let offset = |key: &str| given.get(key).and_then(Value::as_u64);
    match (offset("from"), offset("to")) {
        (Some(from), Some(to)) => Ok(Change { from, to, text: s("text").unwrap_or("").to_string() }),
        _ => Err(format!("error: change #{n} needs old_string and new_string")),
    }
}

/// the changes, made offsets into the text as each earlier one left it
fn changes_of(text: &str, given: &[Value]) -> Result<Vec<Change>, String> {
    let mut working = text.to_string();
    let mut out = Vec::new();
    for (n, change) in given.iter().enumerate() {
        let change = change_of(&working, change, n + 1)?;
        working = editor::apply_changes(&working, std::slice::from_ref(&change)).map_err(|e| format!("error: {e}"))?;
        out.push(change);
    }
    Ok(out)
}

/// the lines a step of changes left, numbered: what an edit's result shows
fn changed_lines(text: &str, changes: &[Change]) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut numbers: Vec<usize> = Vec::new();
    for change in changes {
        let first = editor::position_at(text, change.from).map_or(1, |(l, _)| l as usize);
        let last = editor::position_at(text, change.from + editor::utf16_len(&change.text)).map_or(first, |(l, _)| l as usize);
        numbers.extend(first..=last);
    }
    numbers.sort_unstable();
    numbers.dedup();
    let mut out: Vec<String> = numbers.iter().take(CHANGED_LINES_SHOWN)
        .filter_map(|n| lines.get(n - 1).map(|l| format!("{n:>6}\t{l}"))).collect();
    if numbers.len() > CHANGED_LINES_SHOWN {
        out.push(format!("[{} more changed lines: editor-read shows them]", numbers.len() - CHANGED_LINES_SHOWN));
    }
    out.join("\n")
}

fn given_changes(args: &Map<String, Value>) -> Option<Vec<Value>> {
    match args.get("changes") {
        Some(Value::Array(a)) if !a.is_empty() => Some(a.clone()),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Array(a)) if !a.is_empty() => Some(a),
            _ => None,
        },
        _ => None,
    }
}

/// `editor-edit`: changes against the revision read, made by the editor
pub fn edit(args: &Map<String, Value>) -> ToolResult {
    let Some(given) = given_changes(args) else {
        return Ok("error: `changes` must be a non-empty array of {old_string, new_string}".to_string().into());
    };
    let target = if given.len() > 1 { format!("{} ×{}", file(), given.len()) } else { file() };
    banner("EDITOR EDIT", target, format!("edits {} in its editor", file()));
    let base_rev = match arg_number(args, "base_rev") {
        Ok(Some(rev)) => rev,
        Ok(None) => return Ok("error: `base_rev` is required: the rev editor-read gave".to_string().into()),
        Err(e) => return Ok(e.into()),
    };
    let text = match known_text()? {
        Ok(text) if text.rev == base_rev => text,
        Ok(text) => return Ok(stale(base_rev, text.rev).into()),
        Err(error) => return Ok(error.into()),
    };
    let changes = match changes_of(&text.text, &given) {
        Ok(c) => c,
        Err(error) => return Ok(error.into()),
    };
    let tag = new_tag();
    let from = ask(Input::Edit { base_rev, changes: changes.clone(), origin: None, tag: tag.clone() }, tag,
                   Awaited::Edit { base_rev });
    let answer = next(&from, Instant::now() + timeout());
    done_waiting();
    Ok(match answer {
        Ok(Frame::Changes { rev, .. }) => {
            let now = snapshot().0.filter(|t| t.rev == rev).map(|t| t.text)
                .or_else(|| editor::apply_changes(&text.text, &changes).ok()).unwrap_or_default();
            format!("edited {} --- rev {base_rev} → {rev}; the changed lines now:\n{}", text.path, changed_lines(&now, &changes))
        }
        Ok(Frame::EditRefused { reason: Refusal::Stale, rev, .. }) => {
            forget_text();
            match refresh()? {
                Ok(fresh) => stale(base_rev, fresh.rev),
                Err(error) => format!("error: stale --- the text is at rev {rev} now; nothing was changed, and reading it again failed: {error}"),
            }
        }
        Ok(Frame::EditRefused { reason, .. }) => {
            let detail = snapshot().1.and_then(|(s, d)| d["message"].as_str().map(|m| format!(" (the editor is {}: {m})", state_word(s))));
            format!("error: the editor refused the edit: {}{}; nothing was changed", refusal_word(reason), detail.unwrap_or_default())
        }
        Ok(Frame::Diagnostic { text, .. }) => format!("error: the view refused the edit: {text}"),
        Ok(_) => "error: the editor answered the edit with something else".to_string(),
        Err(NoFrame::Interrupted) => return Err(Interrupted),
        Err(NoFrame::TimedOut) => no_answer("the edit"),
    }.into())
}

fn refusal_word(reason: Refusal) -> &'static str {
    match reason {
        Refusal::Stale => "stale",
        Refusal::Invalid => "a change falls outside the text",
        Refusal::NotEditable => "the file can't be edited now",
        Refusal::Error => "an error",
    }
}

/// a position as given: `LINE:COLUMN`, or a bare line (its start; for the
/// end of a span, its end)
fn position(text: &str, given: &Value, end: bool) -> Option<u64> {
    let (line, column) = match given {
        Value::Number(n) => (u32::try_from(n.as_u64()?).ok()?, None),
        Value::String(s) => match s.trim().split_once(':') {
            Some((l, c)) => (l.trim().parse().ok()?, Some(c.trim().parse().ok()?)),
            None => (s.trim().parse().ok()?, None),
        },
        _ => return None,
    };
    editor::offset_at(text, line, column.unwrap_or(if end { u32::MAX } else { 1 }))
}

/// the span `select` was given, in the text: or the error the model sees
fn span_of(text: &str, args: &Map<String, Value>) -> Result<Span, String> {
    if let Some(wanted) = args.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        let found: Vec<usize> = text.match_indices(wanted).map(|(i, _)| i).collect();
        return match found.as_slice() {
            [at] => {
                let from = editor::utf16_len(&text[..*at]);
                Ok(Span { from, to: from + editor::utf16_len(wanted) })
            }
            [] => Err("error: that text isn't in the file".into()),
            _ => Err(format!("error: that text is in the file {} times: give more of it, or from and to", found.len())),
        };
    }
    let from = args.get("from").filter(|v| !v.is_null())
        .ok_or("error: give `text`, or `from` (and `to`) as LINE:COLUMN or a line number")?;
    let from = position(text, from, false).ok_or("error: `from` is past the text's end")?;
    let to = match args.get("to").filter(|v| !v.is_null()) {
        Some(v) => position(text, v, true).ok_or("error: `to` is past the text's end")?,
        None => from,
    };
    Ok(Span { from: from.min(to), to: from.max(to) })
}

/// `editor-select`: show the human a span of the text
pub fn select(args: &Map<String, Value>) -> ToolResult {
    banner("EDITOR SELECT", file(), format!("selects in {}'s editor", file()));
    let text = match known_text()? {
        Ok(text) => text,
        Err(error) => return Ok(error.into()),
    };
    let span = match span_of(&text.text, args) {
        Ok(span) => span,
        Err(error) => return Ok(error.into()),
    };
    let tag = new_tag();
    let from = ask(Input::Selection { rev: text.rev, selection: span, origin: None, tag: tag.clone() }, tag, Awaited::Select { span });
    let answer = next(&from, Instant::now() + timeout());
    done_waiting();
    Ok(match answer {
        Ok(Frame::Selection { .. }) => {
            let shown = if span.from == span.to { format!("the cursor at {}", at(&text.text, span.from)) }
                        else { format!("{}–{}", at(&text.text, span.from), at(&text.text, span.to)) };
            format!("selected {shown} in {} for the human", text.path)
        }
        Ok(Frame::Diagnostic { text, .. }) => format!("error: the view refused the selection: {text}"),
        Ok(_) => "error: the editor answered the selection with something else".to_string(),
        Err(NoFrame::Interrupted) => return Err(Interrupted),
        Err(NoFrame::TimedOut) => no_answer("the selection"),
    }.into())
}

/// the model's definitions of the editor tools
pub fn definitions() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: Value| json!({
        "type": "function",
        "function": {"name": name, "description": description,
                     "parameters": {"type": "object", "properties": properties, "required": required}}
    });
    vec![
        tool("editor-read",
             "read this session's file as its editor holds it now (unsaved edits included): its revision (`rev`, for \
              editor-edit), its state, the human's selection or cursor, and the numbered lines. Paged like read-file.",
             json!({"offset": {"type": "integer", "description": "1-based line to start from (default 1)."},
                    "limit": {"type": "integer", "description": "max lines to show (default 2000)."}}),
             json!([])),
        tool("editor-edit",
             "change this session's file through its editor: the human sees the change at once, as one undo step, and the \
              editor saves it. `changes` apply in order, against the text at `base_rev` (the rev editor-read gave); a stale \
              base_rev is refused with the fresh text, to retry against. Each change is {old_string, new_string}: \
              old_string must appear exactly once in the text as the earlier changes left it.",
             json!({"base_rev": {"type": "integer", "description": "the text's revision the changes are against, from editor-read."},
                    "changes": {"type": "array", "description": "the changes, in order.",
                                "items": {"type": "object", "properties": {
                                    "old_string": {"type": "string", "description": "the exact text to replace."},
                                    "new_string": {"type": "string", "description": "its replacement (empty deletes it)."}},
                                    "required": ["old_string", "new_string"]}}}),
             json!(["base_rev", "changes"])),
        tool("editor-select",
             "select a span of this session's file in its editor, to show the human a place: `text` (found once), or \
              `from` and `to` as LINE:COLUMN (1-based; a bare line number is the line's start, or for `to` its end). \
              `from` alone puts the cursor there.",
             json!({"text": {"type": "string", "description": "the exact text to select (it must appear once)."},
                    "from": {"type": "string", "description": "where the span starts: LINE:COLUMN, or a line."},
                    "to": {"type": "string", "description": "where it ends: LINE:COLUMN, or a line (its end)."}}),
             json!([])),
    ]
}

/// whether `path` (as a file tool is given it) is the session's file
fn is_attached(path: &str) -> bool {
    let Some(file) = super::file() else { return false };
    let expanded = microprotocol_util::roots::expand_tool_path(path).unwrap_or_else(|_| path.to_string());
    super::relative_path(&super::root(), &expanded).is_ok_and(|p| p == file)
}

/// `write-file` or `edit-file` on the attached file, in an editor view: the
/// editor's own edit (origin `conversation`), so it lands in the undo
/// history. None: not such a call (other files, other tools, a viewer view, no editor open), so the file is
/// written as usual
pub fn write_through(name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
    if !matches!(name, "write-file" | "edit-file")
        || super::view() != Some(microprotocol::file_session::View::Editor)
        || !editor_open()
    {
        return None;
    }
    let path = args.get("path").and_then(Value::as_str)?;
    if !is_attached(path) {
        return None;
    }
    Some(write_through_editor(name, args))
}

fn write_through_editor(name: &str, args: &Map<String, Value>) -> ToolResult {
    let text = match refresh()? {
        Ok(text) => text,
        Err(error) => return Ok(error.into()),
    };
    // the caller's sha, as a folder session checks it: a mismatch means the text moved on (the human typed)
    let sha = |text: &str| microprotocol_sandbox::config_tiers::sha256_hex(text)[..12].to_string();
    let given = args.get("expected_sha").and_then(Value::as_str).unwrap_or("");
    if !given.is_empty() && given != sha(&text.text) {
        return Ok(format!("error: sha mismatch on '{}': file is currently sha={}, you passed sha={given} --- re-read the file with \
                           read-file, or take the sha from the latest write/edit receipt, then retry",
                          super::file().unwrap_or_default(), sha(&text.text)).into());
    }
    let changes: Vec<Value> = if name == "write-file" {
        let content = args.get("content").and_then(Value::as_str).unwrap_or("");
        let append = args.get("append").is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_str() == Some("true")));
        let end = editor::utf16_len(&text.text);
        let from = if append { end } else { 0 };
        vec![json!({"from": from, "to": end, "text": content})]
    } else {
        match args.get("edits") {
            Some(Value::Array(a)) if !a.is_empty() => a.clone(),
            Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).unwrap_or_default(),
            _ => vec![json!({"old_string": args.get("old_string").cloned().unwrap_or(Value::Null),
                             "new_string": args.get("new_string").cloned().unwrap_or(Value::Null)})],
        }
    };
    let mut through = Map::new();
    through.insert("base_rev".into(), json!(text.rev));
    through.insert("changes".into(), Value::Array(changes));
    let done = edit(&through)?;
    let receipt = done.text();
    Ok(match snapshot().0 {
        Some(now) if receipt.starts_with("edited ") => format!("{receipt}\nnow {} lines, sha={}", now.text.split_inclusive('\n').count(), sha(&now.text)).into(),
        _ => receipt.into(),
    })
}

/// the editor tools' calls, by name (None: not one of them); refused at once when no editor is open
pub fn run(name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
    if TOOLS.contains(&name) && !editor_open() {
        return Some(Ok(format!("error: no editor is open on {} --- the human hasn't opened it, or has closed it; \
                                read-file, write-file and edit-file work on the file itself",
                               super::file().unwrap_or_default()).into()));
    }
    match name {
        "editor-read" => Some(read(args)),
        "editor-edit" => Some(edit(args)),
        "editor-select" => Some(select(args)),
        _ => None,
    }
}

/// a test's budget for the view's answers
#[cfg(test)]
pub(crate) fn set_timeout_ms(ms: u64) {
    TIMEOUT_MS.store(ms, Ordering::SeqCst);
}

/// a test's stand-in for the view: it answers each frame sent with frames,
/// heard as the JSONL reader's thread would hear them
#[cfg(test)]
pub(crate) mod test_view {
    use std::sync::Mutex;

    use microprotocol::editor::{Event as Frame, Input};

    pub type Answer = Box<dyn FnMut(&Input) -> Vec<Frame> + Send>;
    pub static VIEW: Mutex<Option<Answer>> = Mutex::new(None);

    pub fn answer(input: &Input) -> Vec<Frame> {
        VIEW.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|view| view(input)).unwrap_or_default()
    }

    pub fn set(view: impl FnMut(&Input) -> Vec<Frame> + Send + 'static) {
        *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(view));
    }

    pub fn clear() {
        *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests;
