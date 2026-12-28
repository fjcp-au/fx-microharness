//! One agent sends others a slash command, for their harnesses to run (fx-microprotocol's `docs/agent-command.md`;
//! design: fx-agents-arch's `2026-12-06-agent-slash-commands-design.md`). Only `/provider`, `/model` and `/tier`, each
//! with one name, can be sent.
//!
//! - **The asker:** `/send-command AGENT... provider|model|tier NAME` (the tool `send-command`, behind the human's y/N)
//!   sends the macro harness `agent-command` and shows its answer, a line for each agent. It exists only under a
//!   harness that offers `agent-command`
//! - **The target:** the macro harness sends the command as a `harness` line with `by`, the sender's `CODE/STAMP`; the
//!   limit's hold lets it through (`limited::holds_at`), a notice names the sender (`announce`), and it runs as typed,
//!   so with no y/N. A move off a limit's provider lifts the limit (`limited::lift_if_off_provider`)
//! - **A silence or a ^C** stops only the asker's wait: the lines may still be sent, and the notice says so

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use microprotocol::agents::{Command, CommandKind, CommandOutcome, CommandResult, HARNESS_FEATURE_AGENT_COMMAND};
use microprotocol::emergency_provider::ALL_AGENTS;
use microprotocol::ui_events::{Event as WireEvent, Request};
use microprotocol_util::sessionlog;
use serde_json::json;

use crate::conversation::meta::Meta;
use crate::tools::shells::{call_id, send};
use crate::waiter::{Asked, Waiter};
use microharness_convos::store::Store;
use microharness_events::events::{self, Event, Severity, Voice};

/// the command's name, typed and as a tool
pub const COMMAND: &str = "send-command";

/// how long the command waits for the harness's answer
const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// the lines a sent command can be, by their first word
const SENT: [&str; 3] = ["/provider", "/model", "/tier"];

const USAGE: &str = "name the agents, then the command and its name: /send-command AGENT... provider|model|tier NAME";

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

// ---- the asker ------------------------------------------------------------------------------------------------

/// whether the harness this agent runs under takes `agent-command`
pub fn offered() -> bool {
    crate::ui::viewer::harness_offers(HARNESS_FEATURE_AGENT_COMMAND)
}

/// the agents and the command the arguments name: the last two words are the command (with or without its `/`) and
/// its name, and every word before them an agent; `all` is refused (name the agents)
pub fn parse(args: &[&str]) -> Result<(Vec<String>, Command), String> {
    let [agents @ .., word, name] = args else { return Err(USAGE.into()) };
    if agents.is_empty() {
        return Err(USAGE.into());
    }
    if agents.iter().any(|a| a.eq_ignore_ascii_case(ALL_AGENTS)) {
        return Err(format!("'{ALL_AGENTS}' can't be sent a command: name the agents"));
    }
    let kind = match word.trim_start_matches('/').to_lowercase().as_str() {
        "provider" => CommandKind::Provider,
        "model" => CommandKind::Model,
        "tier" => CommandKind::Tier,
        _ => return Err(format!("only provider, model and tier can be sent, not '{word}'")),
    };
    let command = Command { kind, name: (*name).to_string() };
    if command.line().is_none() {
        return Err(format!("'{name}' is not a name: one word of visible characters, or `default`"));
    }
    Ok((agents.iter().map(|a| (*a).to_string()).collect(), command))
}

/// a send that can go: the harness takes it, and the arguments are good (before the y/N)
pub fn check(args: &[&str]) -> Result<(), String> {
    if !offered() {
        return Err(not_offered());
    }
    parse(args).map(|_| ())
}

fn not_offered() -> String {
    format!("/{COMMAND} needs FXMacroscope: open this microspace in an FXMacroscope macrospace window (a plain terminal or \
             a direct connection has none)")
}

/// the typed command (or the tool's, after its y/N)
pub fn slash(args: &[&str]) {
    if !offered() {
        return notice(format!("[ERROR: {}]", not_offered()), Severity::Error);
    }
    let (agents, command) = match parse(args) {
        Ok(parsed) => parsed,
        Err(why) => return notice(format!("[ERROR: /{COMMAND}: {why}]"), Severity::Error),
    };
    let line = command.line().unwrap_or_default();
    let req = call_id();
    match ask(WireEvent::AgentCommand { req: req.clone(), agents, command }, &req, ANSWER_WAIT) {
        Asked::Answer(Request::AgentCommandResult { results, detail, .. }) => {
            let (text, severity) = report(&line, &results, &detail);
            notice(text, severity);
        }
        Asked::Answer(_) => notice("[ERROR: the harness answered with something else --- check the agents in FXMacroscope]".into(),
                                   Severity::Error),
        Asked::Nothing => notice(format!("[ERROR: the harness didn't answer within {}s --- the command may still be sent: check the \
                                          agents in FXMacroscope before sending it again]", ANSWER_WAIT.as_secs()), Severity::Error),
        Asked::Interrupted => notice("[interrupted: the command may still be sent]".into(), Severity::Warning),
    }
}

/// the answer in words, one line for each agent; one not sent makes it a warning
pub fn report(line: &str, results: &[CommandResult], detail: &str) -> (String, Severity) {
    if results.is_empty() {
        let why = if detail.is_empty() { "the harness sent it to no agent" } else { detail };
        return (format!("[ERROR: {line} was not sent: {why}]"), Severity::Error);
    }
    let mut severity = Severity::Info;
    let lines: Vec<String> = results.iter().map(|r| {
        let given = |fallback: &str| if r.detail.is_empty() { fallback.to_string() } else { r.detail.clone() };
        let why = match r.outcome {
            CommandOutcome::Sent => return format!("{}: sent; it runs at the agent's next prompt", r.agent),
            CommandOutcome::NotActive => given("no session runs it"),
            CommandOutcome::NotHere => given("another FXMacroscope holds it"),
            CommandOutcome::TooOld => given("its harness is too old to take a sent command"),
            CommandOutcome::Refused | CommandOutcome::Other => given("no reason given"),
        };
        severity = Severity::Warning;
        format!("{}: not sent: {why}", r.agent)
    }).collect();
    (format!("[{line}:\n  {}]", lines.join("\n  ")), severity)
}

/// the command waiting for its answer (a command's id is its `req`)
static WAITING: Waiter<Request> = Waiter::new();

/// an `agent-command-result` from the harness (the JSONL reader's thread): to the command waiting for it; one for none
/// waiting is dropped
pub fn heard(answer: Request) {
    let Request::AgentCommandResult { req, .. } = &answer else { return };
    let req = req.clone();
    WAITING.heard(&req, answer);
}

/// one line to the harness and its answer; ^C stops only the wait
fn ask(line: WireEvent, req: &str, wait: Duration) -> Asked<Request> {
    WAITING.ask(req, wait, || send(line))
}

// ---- the target -----------------------------------------------------------------------------------------------

/// who sent the prompt line that just arrived (`by` on the wire's `line`, a `CODE/STAMP`): None for any line no
/// agent sent; every line replaces it
static BY: Mutex<Option<String>> = Mutex::new(None);

/// the prompt line that just arrived was sent by `by` (None: by no agent)
pub fn arrived(by: Option<String>) {
    *BY.lock().unwrap_or_else(|e| e.into_inner()) = by;
}

/// who sent the line last prompted, taken
pub fn take_by() -> Option<String> {
    BY.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// whether `line` is one a sent command can be: `/provider`, `/model` or `/tier`, and one name
pub fn is_sent_command(line: &str) -> bool {
    matches!(line.split_whitespace().collect::<Vec<_>>().as_slice(), [word, _] if SENT.contains(word))
}

/// a sent command is about to run: the notice that names its sender, and the session log's line
pub fn announce(line: &str, by: &str) {
    let line = line.trim();
    let sender = sender_name(by);
    sessionlog::log("sent-command", json!({"by": by, "line": line}));
    tracing::info!(target: "commands", "{sender} sent {line}");
    notice(format!("[{sender} sent {line}]"), Severity::Info);
}

/// the sender as the notice names it: `CODE/NAME`, looked up from `by` (`CODE/STAMP`) in the macrospace's
/// microspaces; `by` itself when the agent isn't found or has no name
pub fn sender_name(by: &str) -> String {
    let here = PathBuf::from(microprotocol_util::microspace_root());
    sender_in(by, &crate::default_provider::microspaces(&here))
}

/// the same, among the microspaces at `roots`
pub fn sender_in(by: &str, roots: &[PathBuf]) -> String {
    let Some((code, stamp)) = by.split_once('/') else { return by.to_string() };
    roots.iter().find(|root| code_of(root).as_deref() == Some(code))
         .and_then(|root| Store::for_microspace(root).resolve(stamp).ok())
         .and_then(|path| crate::audit::agent_address(Some(code), &path, Meta::read(&path).name.as_deref()))
         .filter(|address| address.contains('/'))
         .unwrap_or_else(|| by.to_string())
}

/// a microspace's code, as the macro harness names it: its mail address, else its folder's name
fn code_of(root: &Path) -> Option<String> {
    crate::audit::mail_address(&root.join(microprotocol_util::locations::DEFAULT_DOTDIR))
        .or_else(|| root.file_name().map(|name| name.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests;
