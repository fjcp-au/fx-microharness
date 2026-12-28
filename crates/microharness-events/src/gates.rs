//! The human gates, core-side: the context-fill prompt, the approval
//! (y/N/show/5) and the ask-human block. What an answer means --- the
//! verdict, the five-minute pass, the EOF decline, the session log --- lives
//! here; asking is the front end's, through `events::Frontend` (the terminal
//! UI's side is fx-microscope's `gates`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;

use microprotocol_util::sessionlog;
use crate::audit::Grant;
use crate::events;

/// how a gate ended without an answer
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateEnd {
    /// ctrl-C
    Interrupted,
    /// stdin closed
    Eof,
}

/// the prompt gate's results: a line, or the session quit (ctrl-D). The
/// Decision/Answer carries a non-prompt gate's raw answer across the trait
/// (the loopback's one wire type for all three gates' answers).
pub enum Prompted {
    Line(String),
    Quit,
    /// the approval gate's raw typed answer
    Decision(String),
    /// the ask-human gate's multiline answer
    Answer(String),
    /// the shell gate's transcript (the terminal UI ran the escape)
    ShellOut(events::ShellOut),
    /// the prompt's deadline passed with nothing sent: time for an idle
    /// compaction (cores::idle)
    Idle,
    /// a front end's `pause` reply: go away, as a blank Enter past the
    /// threshold does (fx-microprotocol's docs/pause.md)
    Pause,
    /// a front end's `unpause` reply: come back from `away` to idle, starting
    /// no turn (docs/pause.md)
    Unpause,
}

/// where the last prompt line came from (`origin` on the wire's `line`): None
/// when the human typed it
static ORIGIN: Mutex<Option<String>> = Mutex::new(None);

/// the prompt line that just arrived came from `origin` (None: typed); every
/// line replaces it
pub fn line_origin(origin: Option<String>) {
    *ORIGIN.lock().unwrap_or_else(|e| e.into_inner()) = origin;
}

/// the origin of the line last prompted, left in place
pub fn peek_origin() -> Option<String> {
    ORIGIN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// the origin of the line last prompted, taken
pub fn take_origin() -> Option<String> {
    ORIGIN.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// the prompt gate: the front end draws the configured [agent] prompt
/// template from the context fill, the conversation's ID and the provider.
/// ctrl-D is the quit; ctrl-C propagates. With a `deadline`, `Idle` once it
/// passes with nothing sent.
pub fn prompt(percent: i64, conversation: &str, provider: &str, deadline: Option<Instant>) -> Result<Prompted, GateEnd> {
    events::frontend().prompt(percent, conversation, provider, deadline)
}

/// the gate for a call that opens no five-minute pass (`set-pacing`): y or 5 is a plain yes, and neither opens the
/// pass. The phone's offer of a timed pass for such a prompt is answered as a plain yes too
pub fn approve_no_pass(command: &str, detail: &str) -> Result<(bool, String), GateEnd> {
    ask(command, detail, None, false, (false, String::new()), |answer| {
        let verdict = approve_plain_verdict(answer);
        (verdict.0, verdict)
    }, |_| None)
}

/// the verdict of a plain gate that opens no pass: y and 5 approve, anything else declines; a comment rides as in
/// `approve_verdict`
pub fn approve_plain_verdict(answer: &str) -> (bool, String) {
    let (head, comment) = answer_parts(answer);
    (head == "y" || head == "5", comment)
}

/// the gate for anything that would run outside the sandbox: true only on an
/// explicit yes (or a live five-minute pass). `show` prints the call's full
/// arguments and asks again. returns (approved, comment): any text after the
/// first colon rides to the AI with the decision.
pub fn approve(command: &str, detail: &str) -> Result<(bool, String), GateEnd> {
    ask(command, detail, None, true, (false, String::new()), |answer| {
        let verdict = approve_verdict(answer);
        (verdict.0, verdict)
    }, |answer| {
        opens_pass(answer).then_some(Grant { kind: "five-minutes", host: None })
    })
}

/// an approval that offers `choices` (the cold-resume gate): returns the chosen id and the comment that rode the
/// answer. A plain `y` (a front end without choices) is the `default`; every other answer, and a hang-up, is
/// `declined`. It never opens the five-minute pass and no pass answers it: a `5` is no choice, so a declined one.
/// The audit record keeps the id as the decision
pub fn approve_choice(command: &str, detail: &str, choices: &[microprotocol::limits::Choice], default: &str, declined: &str)
                      -> Result<(String, String), GateEnd> {
    let outcome = events::frontend().approve_choices(command, detail, choices, default);
    let raw = match &outcome {
        Ok(answer) => answer.clone(),
        Err(GateEnd::Eof) => "(eof)".to_string(),
        Err(e) => return Err(*e),
    };
    sessionlog::log("human-decision", decision("approve", command, &raw));
    let (head, comment) = raw.split_once(':').unwrap_or((&raw, ""));
    let head = head.trim().to_lowercase();
    let id = match choices.iter().find(|c| c.id == head) {
        Some(choice) => choice.id.clone(),
        None if head == "y" => default.to_string(),
        None => declined.to_string(),
    };
    log_verdict(command, &raw, id != declined, None);
    if outcome.is_err() {
        events::emit(events::Event::ApprovalDeclined { command: command.to_string() });
    }
    crate::record::approval_choice(command, &id, id != declined);
    Ok((id, comment.trim().to_string()))
}

/// the approval gate for a `chrome-…` call: y approves this call alone; `5` approves it too, but opens
/// no five-minute pass (the pass never covers Chrome); with a `read_pass_host` (the host the pass would
/// cover, or empty for `chrome-tabs`, which has none), the front end is told `r` is offered, and `r` approves
/// the call and opens the read pass (see `grant_chrome_read_pass`; the caller does that on `read_pass`).
/// Any other answer declines. Case-blind, a comment through the first colon, as `approve`.
pub fn approve_chrome(command: &str, detail: &str, read_pass_host: Option<&str>) -> Result<ChromeAnswer, GateEnd> {
    ask(command, detail, read_pass_host, false, ChromeAnswer::default(), |answer| {
        let verdict = chrome_verdict(answer, read_pass_host.is_some());
        (verdict.approved, verdict)
    }, |answer| {
        let read_pass = chrome_verdict(answer, read_pass_host.is_some()).read_pass;
        read_pass.then(|| Grant { kind: "read-pass", host: read_pass_host.map(str::to_string) })
    })
}

/// what an answer at a `chrome-…` prompt decided
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChromeAnswer {
    pub approved: bool,
    pub comment: String,
    /// the answer was `r` at a prompt that offered the read pass
    pub read_pass: bool,
}

/// a chrome prompt's raw answer, read: never opens the five-minute pass
pub fn chrome_verdict(answer: &str, read_pass_offered: bool) -> ChromeAnswer {
    let (head, comment) = answer.split_once(':').unwrap_or((answer, ""));
    let (head, comment) = (head.trim().to_lowercase(), comment.trim().to_string());
    let read_pass = head == "r" && read_pass_offered;
    ChromeAnswer { approved: matches!(head.as_str(), "y" | "5") || read_pass, comment, read_pass }
}

/// one approval asked and its answer logged: `decide` reads the raw answer into (approved, result), and
/// `grant` the pass the answer opened, for the audit entry;
/// `declined` is the result when the client hung up with the question unanswered; `five_minutes` tells the front end
/// whether a `5` here opens the five-minute pass (false: it approves the call alone)
fn ask<T>(command: &str, detail: &str, read_pass_host: Option<&str>, five_minutes: bool, declined: T,
          decide: impl FnOnce(&str) -> (bool, T), grant: impl FnOnce(&str) -> Option<Grant>) -> Result<T, GateEnd> {
    let outcome = events::frontend().approve(command, detail, read_pass_host, five_minutes);
    match outcome {
        Ok(answer) => {
            sessionlog::log("human-decision", decision("approve", command, &answer));
            let (approved, result) = decide(&answer);
            let grant = grant(&answer);
            log_verdict(command, &answer, approved, grant.as_ref());
            crate::record::approval_granting(command, &answer, approved, grant);
            Ok(result)
        }
        Err(GateEnd::Eof) => {
            // declined without asking: the client hung up (or had no stdin to
            // answer with) --- say so, as the no-terminal decline does; the
            // session log gets the same "(eof)" verdict either way
            events::emit(events::Event::ApprovalDeclined { command: command.to_string() });
            sessionlog::log("human-decision", decision("approve", command, "(eof)"));
            log_verdict(command, "(eof)", false, None);
            crate::record::approval(command, "(eof)", false);
            Ok(declined)
        }
        Err(e) => Err(e),
    }
}

/// an approval's session-log fields: the command and the answer's head; a comment, the human's own words, by its size
/// alone (the audit and the conversation keep it). A head that is no known answer (`y`, `n`, `5`, a choice id,
/// `(eof)`: one short word) is free text, so it is `other`, by its size too
fn decision(gate: &str, command: &str, answer: &str) -> serde_json::Value {
    let (head, comment) = answer.split_once(':').unwrap_or((answer, ""));
    let head = head.trim();
    if known_head(head) {
        json!({"gate": gate, "subject": command, "answer": head, "comment_bytes": comment.trim().len()})
    } else {
        json!({"gate": gate, "subject": command, "answer": "other", "answer_bytes": answer.trim().len()})
    }
}

/// whether an answer's head is a known answer (`y`, `n`, `5`, a choice id, `(eof)`: one short word), not free text
fn known_head(head: &str) -> bool {
    head == "(eof)" || (!head.is_empty() && head.len() <= 16 && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

/// the subject's length in the verdict's log line, as the audit's
const LOGGED_SUBJECT_MAX: usize = 120;

/// the verdict applied, at info in `current.log` (110858): the gated call's id (`-` when none), the subject, the
/// answer's head (free text as `other`: the human's words stay out, as a comment's do), where it came from (`decide`
/// through a macro harness, `terminal` otherwise), and the pass it opened
fn log_verdict(command: &str, answer: &str, approved: bool, grant: Option<&Grant>) {
    let call = crate::audit::serving_call_id().unwrap_or_else(|| "-".to_string());
    let subject = microprotocol_util::pyfmt::take_chars(command, LOGGED_SUBJECT_MAX);
    let head = answer.split_once(':').map_or(answer, |(head, _)| head).trim();
    let head = if known_head(head) { head } else { "other" };
    let via = if crate::audit::hosted() { "decide" } else { "terminal" };
    let verdict = if approved { "approved" } else { "declined" };
    let pass = match grant.map(|g| g.kind) {
        Some("five-minutes") => ", five-minute pass opened",
        Some("read-pass") => ", read pass opened",
        _ => "",
    };
    tracing::info!(target: "gate", "approve {call} {subject:?} answered {head} via {via}: {verdict}{pass}");
}

/// an answer's head (trimmed, lower case) and its comment: the text after the first colon
fn answer_parts(answer: &str) -> (String, String) {
    let (head, comment) = answer.split_once(':').unwrap_or((answer, ""));
    (head.trim().to_lowercase(), comment.trim().to_string())
}

/// whether an answer to the plain gate opens the five-minute pass (the one parse `approve_verdict` and the
/// audit entry's `grants` share)
fn opens_pass(answer: &str) -> bool {
    answer_parts(answer).0 == "5"
}

/// y means yes; `5` means yes TOO and opens the five-minute pass; a comment
/// rides the answer through the first colon. Case-blind: the terminal's read
/// lowercases, a wire client's answer arrives as typed
pub fn approve_verdict(answer: &str) -> (bool, String) {
    let (head, comment) = answer_parts(answer);
    if head == "5" {
        open_unsandboxed_pass();
        return (true, comment);
    }
    (head == "y", comment)
}

/// the '5' answer: every unsandboxed call in the next five minutes runs ungated
const PASS: Duration = Duration::from_secs(300);
pub static PASS_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn open_unsandboxed_pass() {
    *PASS_UNTIL.lock().expect("pass lock") = Some(Instant::now() + PASS);
}

/// true while the five-minute pass from a `5` answer is open
pub fn unsandboxed_pass_live() -> bool {
    PASS_UNTIL
        .lock()
        .expect("pass lock")
        .is_some_and(|until| Instant::now() < until)
}

/// the Chrome read pass: the hosts whose read-only calls the human approved for the Chrome
/// session, and whether `chrome-tabs` (which has no host) was
#[derive(Default)]
struct ReadPass {
    hosts: Vec<String>,
    tabs: bool,
}

static CHROME_READ_PASS: Mutex<ReadPass> = Mutex::new(ReadPass { hosts: Vec::new(), tabs: false });

/// the human's `r` at a chrome prompt: read-only calls on `host` (exactly, no subdomains) are
/// approved until `end_chrome_session`; with no host (`chrome-tabs`), the tabs list is
pub fn grant_chrome_read_pass(host: Option<&str>) {
    let mut pass = CHROME_READ_PASS.lock().unwrap_or_else(|e| e.into_inner());
    match host {
        Some(host) => {
            if !pass.hosts.iter().any(|h| h == host) {
                pass.hosts.push(host.to_string());
            }
        }
        None => pass.tabs = true,
    }
}

/// whether a read pass covers a call on `host` (None: `chrome-tabs`, covered once any read pass is
/// granted, since every tab was opened by an approved `chrome-open`)
pub fn chrome_read_pass_live(host: Option<&str>) -> bool {
    let pass = CHROME_READ_PASS.lock().unwrap_or_else(|e| e.into_inner());
    match host {
        Some(host) => pass.hosts.iter().any(|h| h == host),
        None => pass.tabs || !pass.hosts.is_empty(),
    }
}

/// the Chrome session is over: its read pass goes with it
pub fn end_chrome_session() {
    *CHROME_READ_PASS.lock().unwrap_or_else(|e| e.into_inner()) = ReadPass::default();
}

/// every gate's state back to rest: a fresh session starts with the pass
/// closed
pub fn reset() {
    *PASS_UNTIL.lock().expect("pass lock") = None;
    end_chrome_session();
}

/// the ask-human gate: EOF-terminated lines
pub fn reply(request: &str) -> Result<String, GateEnd> {
    let result = events::frontend().reply(request);
    if let Ok(answer) = &result {
        // the question and its answer are the conversation's: the log has their sizes
        sessionlog::log("human-decision", json!({"gate": "question", "bytes": request.len(), "answer_bytes": answer.len()}));
    }
    result
}

/// the `$`/`$$` passthrough: the front end runs the command on the human's
/// own terminal and returns the transcript; the core never runs it (a front
/// end that can't gets a notice saying so, and Err(Eof))
pub fn shell(command: &str, shared: bool) -> Result<events::ShellOut, GateEnd> {
    events::frontend().shell(command, shared)
}

#[cfg(test)]
mod tests;

