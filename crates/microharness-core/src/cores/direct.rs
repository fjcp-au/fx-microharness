//! Direct output (docs/tools-design.md, "Direct output"): a call made with `direct_output` sends its output
//! straight to the human, as a card under the call; the model gets a short note now, and a copy of the card
//! with its next turn.
//!
//! - **The flag:** `OneCall::run` marks its thread while a direct call runs (`mark`), so the runner request and
//!   an MCP call carry `direct`
//! - **The card and the note:** `card` shapes what the human sees from the result; `note` is what the model gets
//! - **The queue:** a card waits by call id until its `tool_result` entry is filed (`on_entry`, `filed`), then
//!   waits for the next `user` entry and `submit` (`take`)
//!   - after a restart it is rebuilt from the record: the `direct` results after the last `user` entry that no
//!     retract withdrew; a core's retract of a `user` entry rebuilds it the same way (`withdrawn`)
//!   - a compaction keeps it (`keep`); context-clear drops it (`drop_queue`); another conversation has its own
//!   - **a known gap:** a restart reads the current segment alone, so after a compaction it finds only the copies
//!     whose results the compaction kept; the others are lost (the human saw each card when it ran)

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use microprotocol as tp;
use microprotocol::entry::{Body, DirectOutput, Entry};
use microprotocol::ui_events::{Show, ShowFormat};
use serde_json::Value;
use sha2::{Digest, Sha256};

use microharness_events::record;

use crate::tools::shells::held;

/// the most one card shows, in bytes: beyond it, the head and a marker
pub const CAP: usize = 32 * 1024;

/// the section lines before a command's output in a run-shell result
const SECTIONS: &[&str] = &["--- stdout ---", "--- stderr ---", "--- output ---", "--- output so far ---"];

// --- the flag -----------------------------------------------------------------------------

thread_local! {
    static DIRECT: Cell<bool> = const { Cell::new(false) };
}

/// whether the call this thread runs asked for direct output
pub fn current() -> bool {
    DIRECT.with(Cell::get)
}

/// the thread's flag while a call runs; dropping it puts back what was there
pub struct Marked(bool);

/// mark this thread's call as direct (or not) until the guard drops
pub fn mark(direct: bool) -> Marked {
    Marked(DIRECT.with(|d| d.replace(direct)))
}

impl Drop for Marked {
    fn drop(&mut self) {
        DIRECT.with(|d| d.set(self.0));
    }
}

// --- the card and the note ----------------------------------------------------------------

/// a tool whose result has run-shell's shape: a held shell's bare output, or cwd, shell, exit code, then the output
/// section
pub fn shell_shaped(tool: &str) -> bool {
    matches!(tool, "run-shell" | "shell-wait" | "shell-interrupt")
}

/// the card for a direct call that succeeded: the runner's own (`shown`: read-file's), the output alone
/// of a run-shell (or a shell-wait or shell-interrupt), or any other tool's whole result as text; None when there is nothing to show (the model then
/// gets the whole result, as for a call made without `direct_output`)
pub fn card(tool: &str, result: &str, shown: Option<Show>) -> Option<Show> {
    if let Some(show) = shown {
        return Some(show);
    }
    let text = if shell_shaped(tool) {
        command_parts(result)?.output
    } else {
        let plain = tp::context::strip_ansi(result);
        let plain = plain.trim_end();
        if plain.is_empty() {
            return None;
        }
        cap(plain, CAP)
    };
    Some(Show { format: ShowFormat::Text, text, base: None })
}

/// what the model gets in place of the result: the card's size, then the result's header where the tool has one
/// (a run-shell's cwd and exit code, its hints and its working-directory line; read-file's path, lines and sha)
pub fn note(tool: &str, result: &str, card: &Show) -> String {
    let lines = card.text.lines().count();
    let bytes = card.text.len();
    let mut note = format!("direct output: sent straight to the transcript, {} line{}, {} byte{}; you get a copy with your next turn",
                           thousands(lines), plural(lines), thousands(bytes), plural(bytes));
    let header: Vec<&str> = match tool {
        _ if shell_shaped(tool) => command_parts(result).map(|p| p.header.into_iter().chain(p.rest).collect()).unwrap_or_default(),
        "read-file" => result.lines().next().into_iter().collect(),
        _ => Vec::new(),
    };
    for line in header {
        note.push('\n');
        note.push_str(line);
    }
    note
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// `n` with a comma between each three digits
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// a run-shell result in its parts
struct CommandParts<'a> {
    /// the lines before the output section: cwd, shell, exit code (none in a held shell's bare reply)
    header: Vec<&'a str>,
    /// the output, ANSI colours stripped and capped
    output: String,
    /// the `$/` hints and the working-directory line after it
    rest: Vec<&'a str>,
}

/// a run-shell result split around its output section; a quiet one-shot run is its header rows alone, and a held
/// shell's bare reply is all output. None for a declined call, an error, a run with no output, or a held shell's
/// command that failed or goes on (its last line `exit status N`, `still running ...` or `still queued ...`)
fn command_parts(result: &str) -> Option<CommandParts<'_>> {
    if crate::tools::is_declined(result) || result.trim_start().to_lowercase().starts_with("error") {
        return None;
    }
    let mut lines: Vec<&str> = result.lines().collect();
    let foot: Vec<&str> = lines.pop_if(|l| l.starts_with("working directory is now ") || crate::workdir::is_cd_refusal(l))
        .into_iter().collect();
    let (header, body) = match (lines.iter().position(|l| SECTIONS.contains(l)), crate::tools::shells::one_shot_rows(&lines)) {
        (Some(at), _) => (&lines[..at], &lines[at + 1..]),
        (None, Some(rows)) => (&lines[..rows], &lines[rows..]),
        (None, None) if held::exit_status(result).is_some() || held::still_going(result) => return None,
        (None, None) => (&lines[..0], &lines[..]),
    };
    let (hints, body): (Vec<&str>, Vec<&str>) = body.iter().copied().partition(|l| l.starts_with(crate::tools::DOLLAR_SLASH_HINT_START));
    let plain: Vec<String> = body.iter().map(|l| tp::context::strip_ansi(l)).collect();
    let plain = plain.join("\n");
    let plain = plain.trim_end();
    if plain.is_empty() {
        return None;
    }
    Some(CommandParts { header: header.to_vec(), output: cap(plain, CAP), rest: hints.into_iter().chain(foot).collect() })
}

/// `text` within `cap` bytes: whole, or its head and a marker of the bytes left out
fn cap(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let head = head_of(text, cap);
    with_marker(head, text.len() - head.len())
}

/// the head of `text` within `cap` bytes: on a UTF-8 boundary always, and after the last line end in it when it has one
fn head_of(text: &str, cap: usize) -> &str {
    let mut end = cap.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    match head.rfind('\n') {
        Some(at) => &head[..=at],
        None => head,
    }
}

/// the suite's marker after a head (as `microprotocol::replay` cuts a field)
fn with_marker(head: &str, left: usize) -> String {
    let gap = if head.is_empty() || head.ends_with('\n') { "" } else { "\n" };
    format!("{head}{gap}[... {left} bytes left out ...]")
}

// --- the cards waiting for their entries --------------------------------------------------

/// the cards of direct calls whose `tool_result` entry the core has not filed yet, by call id
static CARDS: LazyLock<Mutex<HashMap<String, Show>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// keep a direct call's card until its `tool_result` entry comes
pub fn remember(call_id: &str, card: &Show) {
    CARDS.lock().expect("direct cards lock").insert(call_id.to_string(), card.clone());
}

/// a core's entry as it is filed: a direct call's `tool_result` gets its card and `direct`
pub fn on_entry(mut entry: Entry) -> Entry {
    if entry.kind() != tp::entry::KIND_TOOL_RESULT {
        return entry;
    }
    let Some(call) = entry.0.get("call_id").and_then(Value::as_str).map(String::from) else { return entry };
    let Some(card) = CARDS.lock().expect("direct cards lock").remove(&call) else { return entry };
    if let Ok(show) = serde_json::to_value(&card) {
        entry.0.insert("show".into(), show);
        entry.0.insert("direct".into(), Value::Bool(true));
    }
    entry
}

// --- the queue for the next turn ----------------------------------------------------------

/// the copies waiting for the next turn, and the conversation they belong to (None: not loaded yet)
static QUEUE: Mutex<Option<(Option<PathBuf>, Vec<DirectOutput>)>> = Mutex::new(None);

/// an entry just written: a direct call's result queues its copy
pub fn filed(written: &Entry) {
    if let Some(copy) = copy_of(written) {
        with_queue(|queue| {
            if !queue.iter().any(|c| c.call == copy.call) {
                queue.push(copy);
            }
        });
    }
}

/// the copies for the turn being submitted, oldest first; the queue is empty after
pub fn take() -> Vec<DirectOutput> {
    with_queue(std::mem::take)
}

/// load the queue before a compaction starts a new segment, so the copies outlive it
pub fn keep() {
    with_queue(|_| ());
}

/// the core withdrew a `user` entry: the copies it carried wait for the next turn again, so the queue is
/// rebuilt from the record when next used
pub fn withdrawn() {
    *QUEUE.lock().expect("direct queue lock") = None;
}

/// context-clear: the copies waiting, and the cards, are dropped
pub fn drop_queue() {
    with_queue(Vec::clear);
    CARDS.lock().expect("direct cards lock").clear();
}

/// the queue of the conversation being recorded, loaded from its record the first time
fn with_queue<T>(f: impl FnOnce(&mut Vec<DirectOutput>) -> T) -> T {
    let conversation = record::conversation();
    let mut queue = QUEUE.lock().expect("direct queue lock");
    if queue.as_ref().is_none_or(|(c, _)| *c != conversation) {
        *queue = Some((conversation, load()));
    }
    let (_, copies) = queue.as_mut().expect("loaded above");
    f(copies)
}

/// the copies the record holds for the next turn: each `direct` result after the last `user` entry that no
/// retract withdrew
fn load() -> Vec<DirectOutput> {
    let entries = record::entries();
    let withdrawn: Vec<u64> = entries.iter().filter(|e| e.kind() == tp::entry::KIND_RETRACT)
        .filter_map(|e| e.get("of").and_then(Value::as_u64)).collect();
    let sent = |e: &Entry| e.kind() == tp::entry::KIND_USER && e.seq().is_none_or(|s| !withdrawn.contains(&s));
    let from = entries.iter().rposition(sent).map_or(0, |at| at + 1);
    entries[from..].iter().filter_map(copy_of).collect()
}

/// a direct call's `tool_result` entry as the copy the next turn repeats; None for any other entry (an old
/// output-show card has a `show` but no `direct`)
fn copy_of(entry: &Entry) -> Option<DirectOutput> {
    match entry.body() {
        Body::ToolResult { call_id, tool, show: Some(show), direct: true, .. } => {
            let id = block_id(&call_id, entry.seq()?);
            Some(DirectOutput { call: call_id, tool, id, text: show.text })
        }
        _ => None,
    }
}

/// a copy's block id: the first 8 hex digits of a hash of the call id and the entry's seq, so a replay renders
/// the same bytes and the output cannot guess its own close tag
pub fn block_id(call: &str, seq: u64) -> String {
    Sha256::digest(format!("{call}\n{seq}").as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
