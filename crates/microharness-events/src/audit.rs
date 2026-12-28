//! The audit log, this program's side (fx-microprotocol's `docs/audit-log.md`): what the agent
//! writes of its own, a `tool-call` at the end of every tool call and an `approval` when no
//! macro harness hosts it. Every write is `microprotocol_util::audit::append`.
//!
//! - **Off until a session turns it on** (`enable`): a test that runs tool calls never touches
//!   the real `$(user-state)/audit/`; a test that wants the log points it at a temporary
//!   directory (`use_dir`, which turns it on)
//! - **Best effort:** a write that fails never breaks the call: it goes to stderr and the session log
//! - **Approvals are written once:** under the macro harness (it says so with its `harness`
//!   line: `set_hosted`) maha writes the ones a client answered, so only a five-minute pass,
//!   which no client sees, is written here; with no harness the agent writes them all

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use microprotocol_util::audit::{self, Stamp, Who};
use microprotocol_util::{pyfmt, sessionlog};
use serde_json::{json, Map, Value};

/// the longest subject an approval entry keeps, when the call's tool is not known
const SUBJECT_MAX: usize = 120;

/// how an approval was given, for the entry's `via`
const VIA_TERMINAL: &str = "terminal";
const VIA_PASS: &str = "pass";

#[derive(Default)]
struct State {
    on: bool,
    who: Option<Who>,
    /// a test's directory, in place of `$(user-state)/audit/`
    dir: Option<PathBuf>,
    /// the toolbox call being served, for its approval entry: (tool, call id)
    serving: Option<(String, String)>,
}

static STATE: Mutex<State> = Mutex::new(State { on: false, who: None, dir: None, serving: None });
static HOSTED: AtomicBool = AtomicBool::new(false);

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// the session writes the log from here on
pub fn enable() {
    state().on = true;
}

/// write to `dir` instead (a test's), and turn the log on; None puts both back
pub fn use_dir(dir: Option<PathBuf>) {
    let mut state = state();
    state.on = dir.is_some();
    state.dir = dir;
}

/// who is writing: the agent's address, conversation and microspace; set at every start, switch
/// and rename of the conversation
pub fn set_who(who: Who) {
    state().who = Some(who);
}

/// a macro harness spawned this agent (it has sent its `harness` line), or no longer does
pub fn set_hosted(hosted: bool) {
    HOSTED.store(hosted, Ordering::SeqCst);
}

pub fn hosted() -> bool {
    HOSTED.load(Ordering::SeqCst)
}

/// the toolbox call being served (a gated call is served alone), named for its approval entry
pub fn serving(tool: &str, call_id: &str) {
    state().serving = Some((tool.to_string(), call_id.to_string()));
}

/// the id of the toolbox call being served, for the approval gate to carry (`approve`'s `call_id`): None when no
/// call is being served, or the core gave it no id
pub fn serving_call_id() -> Option<String> {
    state().serving.as_ref().map(|(_, call_id)| call_id.clone()).filter(|id| !id.is_empty())
}

/// the call being served is done
pub fn served() {
    state().serving = None;
}

/// add an entry: nothing when the log is off; a failure is reported and never returned
pub fn write(kind: &str, fields: Map<String, Value>) {
    write_as(None, kind, fields);
}

/// [`write`], naming `who` in place of the session's own: an entry about another agent (a deletion)
pub fn write_as(who: Option<Who>, kind: &str, fields: Map<String, Value>) {
    let (who, dir) = {
        let state = state();
        if !state.on {
            return;
        }
        (who.or_else(|| state.who.clone()).unwrap_or_default(), state.dir.clone())
    };
    let done = match dir {
        Some(dir) => audit::append_to(&dir, &Stamp::now(), &who, kind, fields, false),
        None => audit::append(&who, kind, fields),
    };
    if let Err(e) = done {
        eprintln!("fx-microharness: warning: the audit log was not written ({kind}): {e}");
        tracing::error!(target: "audit", "the audit log was not written ({kind}): {e}");
        sessionlog::log_at(sessionlog::Level::Error, "audit-failed", json!({"kind": kind, "error": e.to_string()}));
    }
}

/// a `tool-call` entry
pub fn tool_call(fields: Map<String, Value>) {
    write("tool-call", fields);
}

// ---- the sandbox's denials (fx-microprotocol 6.9.0, `sandbox` `denied`) -----------------------

/// what the sandbox refused, as it is noted until the call it belongs to ends
#[derive(Debug, Clone, PartialEq, Eq)]
struct Denial {
    /// `denied`, or (since fx-microprotocol 7.6.0) `reported`: an unlisted web read the proxy let through
    event: &'static str,
    /// `network` or `file`
    op: &'static str,
    /// the wire id of the call it belongs to
    call: String,
    host: Option<String>,
    port: Option<u16>,
    /// a file denial's line, capped
    detail: Option<String>,
    unsandboxed: bool,
    fence: bool,
    /// a `reported` entry in `[toolbox] web-reads` `notify` mode: the macro harness pushes it
    notify: bool,
    count: u64,
}

/// the longest denial line an entry keeps, in characters
const DETAIL_MAX: usize = 240;

static DENIALS: Mutex<Vec<Denial>> = Mutex::new(Vec::new());

fn denials() -> std::sync::MutexGuard<'static, Vec<Denial>> {
    DENIALS.lock().unwrap_or_else(|e| e.into_inner())
}

/// the proxy refused a connection: noted until the call `call` (a wire id; empty for a core's own
/// traffic) ends, then one entry for the host and port with how many times
pub fn denied_network(call: &str, host: Option<&str>, port: Option<u16>, unsandboxed: bool) {
    capped_network(call, host, port, unsandboxed, None);
}

/// [`denied_network`] with the entry's `detail` (since fx-microprotocol 7.6.0): the proxy's cap that refused it, `read-cap`,
/// `read-cap-again` or `send-cap`; None for an ordinary denial
pub fn capped_network(call: &str, host: Option<&str>, port: Option<u16>, unsandboxed: bool, detail: Option<&str>) {
    denied(Denial { event: "denied", op: "network", call: call.into(), host: host.map(str::to_string), port,
                    detail: detail.map(str::to_string), unsandboxed, fence: false, notify: false, count: 1 });
}

/// the proxy let a connection to a host no rule names go ahead (`[toolbox] web-reads` `report` or `notify`; fx-microprotocol
/// 7.6.0): noted as a denial is, then one `sandbox` `reported` entry for the host and port with how many times, carrying
/// `notify` in `notify` mode
pub fn reported_network(call: &str, host: Option<&str>, port: Option<u16>, unsandboxed: bool, notify: bool) {
    denied(Denial { event: "reported", op: "network", call: call.into(), host: host.map(str::to_string), port, detail: None,
                    unsandboxed, fence: false, notify, count: 1 });
}

/// the toolbox's reply listed a kernel denial line for the call being served; `fence` says the target is
/// under the audit directory
pub fn denied_file(call: &str, line: &str, fence: bool) {
    denied(Denial { event: "denied", op: "file", call: call.into(), host: None, port: None,
                    detail: Some(pyfmt::take_chars(line, DETAIL_MAX).to_string()), unsandboxed: false, fence, notify: false, count: 1 });
}

fn denied(denial: Denial) {
    if denial.call.is_empty() || !crate::events::call_active(&denial.call) {
        write_denial(&denial, &denial.call); // no call to wait for: a core's own, or one that has ended
        return;
    }
    let mut noted = denials();
    match noted.iter_mut().find(|d| Denial { count: 1, ..(*d).clone() } == denial) {
        Some(same) => same.count += 1,
        None => noted.push(denial),
    }
}

/// the call `call` has ended: write the denials noted for it (`call_id` is the id its `tool-call` entry
/// has, which is empty when the core gave none)
pub fn flush_denials(call: &str, call_id: &str) {
    let ours: Vec<Denial> = {
        let mut noted = denials();
        let (ours, rest) = noted.drain(..).partition(|d| d.call == call);
        *noted = rest;
        ours
    };
    for denial in &ours {
        write_denial(denial, call_id);
    }
}

/// the session is ending: write every denial still noted, each under its own call's id (a call cut short
/// by a quit, a restart or a hang-up has no end to flush it)
pub fn flush_all_denials() {
    let all: Vec<Denial> = std::mem::take(&mut *denials());
    for denial in &all {
        write_denial(denial, &denial.call);
    }
}

fn write_denial(denial: &Denial, call_id: &str) {
    let mut fields = Map::new();
    fields.insert("event".into(), json!(denial.event));
    fields.insert("op".into(), json!(denial.op));
    if !call_id.is_empty() && !call_id.starts_with("mica-") {
        fields.insert("call_id".into(), json!(call_id));
    }
    if let Some(host) = &denial.host {
        fields.insert("target_host".into(), json!(host)); // never `host`: that is the entry's own key, the machine
    }
    if let Some(port) = denial.port {
        fields.insert("target_port".into(), json!(port));
    }
    if let Some(detail) = &denial.detail {
        fields.insert("detail".into(), json!(detail));
    }
    fields.insert("count".into(), json!(denial.count));
    if denial.op == "network" {
        fields.insert("unsandboxed".into(), json!(denial.unsandboxed));
    }
    if denial.fence {
        fields.insert("fence".into(), json!(true));
    }
    if denial.notify {
        fields.insert("notify".into(), json!(true));
    }
    write("sandbox", fields);
}

/// the human answered a gate here. Under a macro harness the harness writes it, so nothing is
/// written; with no harness this is the terminal's answer
pub fn approval(command: &str, approved: bool) {
    approval_granting(command, approved, None);
}

/// the pass an approval opened (since fx-microprotocol 6.9.0: the entry's `grants`, and for a read
/// pass its `pass_host`)
pub struct Grant {
    /// `five-minutes` or `read-pass`
    pub kind: &'static str,
    /// the host a read pass covers; none for the five-minute pass and for `chrome-tabs`
    pub host: Option<String>,
}

/// [`approval`], with the pass the answer opened, when it opened one
pub fn approval_granting(command: &str, approved: bool, grant: Option<Grant>) {
    if hosted() {
        return;
    }
    approval_entry(command, approved, VIA_TERMINAL, grant, None);
}

/// [`approval`] at a gate with choices: the entry also names the `choice` made (its id, never the text after it);
/// `approved` is false only for the gate's decline, so a No reads as approved, with its `choice` saying which
pub fn approval_choice(command: &str, approved: bool, choice: &str) {
    if hosted() {
        return;
    }
    approval_entry(command, approved, VIA_TERMINAL, None, Some(choice));
}

/// a call ran with no question asked, on the strength of the five-minute pass: no client saw it,
/// so it is written here, harness or none
pub fn pass_approval(command: &str) {
    approval_entry(command, true, VIA_PASS, None, None);
}

fn approval_entry(command: &str, approved: bool, via: &str, grant: Option<Grant>, choice: Option<&str>) {
    let (tool, call_id) = state().serving.clone().unwrap_or_default();
    let subject = if tool.is_empty() { pyfmt::take_chars(command, SUBJECT_MAX).to_string() } else { tool };
    let mut fields = Map::new();
    fields.insert("subject".into(), json!(subject));
    fields.insert("answer".into(), json!(if approved { "approved" } else { "declined" }));
    fields.insert("via".into(), json!(via));
    if !call_id.is_empty() {
        fields.insert("call_id".into(), json!(call_id));
    }
    if let Some(grant) = grant.filter(|_| approved) {
        fields.insert("grants".into(), json!(grant.kind));
        if let Some(host) = grant.host.filter(|h| !h.is_empty()) {
            fields.insert("pass_host".into(), json!(host)); // never `host`: that is the entry's own key, the machine
        }
    }
    if let Some(choice) = choice {
        fields.insert("choice".into(), json!(choice));
    }
    write("approval", fields);
}

#[cfg(test)]
mod tests;
