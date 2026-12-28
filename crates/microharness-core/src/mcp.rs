//! The harness's side of the MCP client (fx-microtoolbox's `docs/mcp-client-design.md`).
//!
//! The toolbox hosts the connections; the harness owns what the user means by
//! them: the `[mcp]` config and its tier rule (`config.mcp`, frozen), the
//! credentials, the tool list (the servers' tools named and folded in last),
//! the gates, and what the banners say.
//!
//! - `connect` sends the servers once, when the toolbox starts, and waits (a
//!   bounded time) for each to connect or fail, so the first tool list has them
//! - `handle` takes the toolbox's `mcp_status`, `mcp_tools` and `mcp_result`
//!   lines (on the reader thread, so an idle session hears them too)
//! - `apply_pending` makes the latest lists the ones the model sees, at a turn
//!   start only: the tool list is byte-stable within a turn
//! - `fold` puts the applied tools last in the model's list; `lookup` finds a
//!   listed name's server and tool again
//! - `call` sends one gated call and waits for its result
//! - `oauth` relays the sign-ins of the servers marked `auth = "oauth"`

pub mod oauth;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use microprotocol::mcp::{self, McpDown, McpSaved, McpServerSpec, McpState, McpTool, McpTransportSpec, McpUp, ToolSource};
use microprotocol_sandbox::mcp_config::{McpLoad, McpServer, McpTransport};
use microprotocol_util::mcp_names::{self, Naming};
use microprotocol_util::mcp_policy::{Approval, Trust};
use serde_json::{json, Map, Value};

use crate::cores::toolhost;
use microharness_config::config;
use microharness_events::events::{self, Event, Severity, Voice};

/// the control protocol MCP needs of the toolbox
const MCP_PROTOCOL: u64 = mcp::TOOLBOX_MCP_PROTOCOL as u64;

/// the longest the first tool list waits for the servers to connect: the
/// toolbox gives each its own timeout, so this only bounds a toolbox that
/// never answers
pub const CONNECT_WAIT: Duration = Duration::from_secs(120);

/// the argument that sends a tool's result to a file (fx-microprotocol's
/// tool-surface.md, "The `save_to` parameter")
pub const SAVE_TO: &str = "save_to";

/// the `save_to` property the harness adds to every MCP tool that has none
fn save_to_property() -> Value {
    json!({"type": "string",
           "description": "a large result: save_to a path, e.g. $(tmp)/ (a folder: the tool names the file); \
                           you get back a short note (the path, its size and lines, the first lines), \
                           not the result; a relative path is under your working directory"})
}

/// how long a cancelled call waits for the toolbox's `aborted` result
const CANCEL_GRACE: Duration = Duration::from_secs(microprotocol_util::KILL_GRACE + 5);

struct State {
    /// the servers sent to this toolbox, by name: whether each carries a `tools` list
    sent: BTreeMap<String, bool>,
    /// the servers that failed or went down, and why
    failed: BTreeMap<String, String>,
    /// the servers whose tools have been listed at least once
    listed: BTreeSet<String>,
    /// the OAuth servers waiting for a sign-in (`needs_sign_in`): settled, with no tools yet
    signed_out: BTreeSet<String>,
    /// the toolbox's newest list of each server's tools
    latest: BTreeMap<String, Vec<McpTool>>,
    /// what the model's list shows: `latest` as of the last turn start
    applied: BTreeMap<String, Vec<McpTool>>,
    /// listed name -> (server, the tool's own name), as of the last fold
    folded: BTreeMap<String, (String, String)>,
    /// banners said once already (a dropped tool, a changed hash)
    told: BTreeSet<String>,
    /// the reply slot of each call in flight, by its serial
    pending: BTreeMap<u64, mpsc::Sender<McpUp>>,
    next_id: u64,
}

impl State {
    const fn new() -> State {
        State { sent: BTreeMap::new(), failed: BTreeMap::new(), listed: BTreeSet::new(), signed_out: BTreeSet::new(), latest: BTreeMap::new(),
                applied: BTreeMap::new(), folded: BTreeMap::new(), told: BTreeSet::new(), pending: BTreeMap::new(), next_id: 1 }
    }

    fn settled(&self, server: &str) -> bool {
        self.failed.contains_key(server) || self.listed.contains(server) || self.signed_out.contains(server)
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());
/// signalled whenever a server's state changes
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// the toolbox is starting afresh (or gone): nothing of the last one stands
pub fn reset() {
    *state() = State::new();
    oauth::reset();
    CHANGED.notify_all();
}

/// the toolbox exited: every call waiting on it is answered "down"
pub fn toolbox_gone() {
    state().pending.clear(); // the senders drop: each waiter wakes to a disconnect
    CHANGED.notify_all();
}

// --- the banners ------------------------------------------------------------------------------

fn say(text: String, severity: Severity) {
    let text = if severity == Severity::Warning { format!("[WARNING: {text}]") } else { format!("[{text}]") };
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

fn warn(text: String) {
    say(text, Severity::Warning);
}

// --- the specs --------------------------------------------------------------------------------

/// a server's name for the banners that say how it runs
fn host_banner(name: &str) -> String {
    format!("MCP server {name} runs on the host, outside the sandbox (trust = \"host\")")
}

/// one server as the toolbox takes it: the credentials it names injected, its
/// extra sandbox rules resolved. Err: why it is left out
fn spec_of(server: &McpServer, credential: &dyn Fn(&str) -> Option<String>) -> Result<McpServerSpec, String> {
    let secret = |what: &str, name: &str, table: &str| {
        credential(table).ok_or_else(|| format!("MCP server {} is left out: its {what} {name} names the credentials table [{table}], \
                                                 which has no api-key in credentials.toml", server.name))
    };
    let transport = match &server.transport {
        McpTransport::Stdio { command, args, cwd, env, env_from } => {
            let mut env = env.clone();
            for (var, table) in env_from {
                env.insert(var.clone(), secret("env-from", var, table)?);
            }
            McpTransportSpec::Stdio { command: command.clone(), args: args.clone(), cwd: cwd.clone(), env }
        }
        McpTransport::Http { url, headers, headers_from } => {
            let mut headers = headers.clone();
            for (header, table) in headers_from {
                headers.insert(header.clone(), secret("headers-from", header, table)?);
            }
            McpTransportSpec::Http { url: url.clone(), headers }
        }
    };
    // an HTTP server has no process and a host-run one no sandbox: neither takes rules
    let rules = if transport.is_http() || server.trust == Trust::Host {
        Vec::new()
    } else {
        microprotocol_sandbox::toolbox_config::resolve_rules(server.rules.clone())
            .map_err(|e| format!("MCP server {} is left out: {e}", server.name))?
            .iter().filter_map(|r| serde_json::to_value(r).ok()).collect()
    };
    Ok(McpServerSpec { name: server.name.clone(), transport, trust: server.trust, approval: server.approval,
                       tools: server.tools.clone(), rules, always: server.always, defer: server.defer, auth: oauth::auth_of(server) })
}

/// the specs of the enabled servers, in name order, and a message for each
/// one left out
pub fn specs(load: &McpLoad, credential: &dyn Fn(&str) -> Option<String>) -> (Vec<McpServerSpec>, Vec<String>) {
    let mut specs = Vec::new();
    let mut left_out = Vec::new();
    for server in load.enabled() {
        match spec_of(server, credential) {
            Ok(spec) => specs.push(spec),
            Err(why) => left_out.push(why),
        }
    }
    (specs, left_out)
}

// --- connecting -------------------------------------------------------------------------------

/// send one control line (a test may catch it instead)
fn transmit(message: &Value) -> bool {
    #[cfg(test)]
    if let Some(sent) = hooks::SENT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        sent.push(message.clone());
        return true;
    }
    toolhost::send(message)
}

/// the toolbox has just started: send it the servers, then wait for each to
/// connect or fail (or `wait` to pass), and apply what they listed. A
/// toolbox that speaks too old a protocol is told nothing, and the banner
/// says so
pub fn connect(protocol: u64, wait: Duration) {
    reset();
    let cfg = config::cfg();
    let (specs, left_out) = specs(&cfg.mcp, &config::credential);
    for why in left_out {
        warn(why);
    }
    if specs.is_empty() {
        return;
    }
    if protocol < MCP_PROTOCOL {
        warn(format!("{bin} speaks control protocol {protocol}, and MCP needs {MCP_PROTOCOL} or later: no MCP server runs this session --- \
                      reinstall {bin} from its repo", bin = microprotocol::TOOLBOX_BIN));
        return;
    }
    let (specs, too_old) = oauth::usable(specs, protocol);
    for why in too_old {
        warn(why);
    }
    if specs.is_empty() {
        return;
    }
    for spec in &specs {
        if spec.trust == Trust::Host && !spec.transport.is_http() {
            warn(host_banner(&spec.name));
        }
    }
    {
        let mut state = state();
        state.sent = specs.iter().map(|s| (s.name.clone(), s.tools.is_some())).collect();
    }
    let line = serde_json::to_value(McpDown::McpServers { servers: specs.clone() }).unwrap_or(Value::Null);
    if !transmit(&line) {
        warn("the toolbox is gone: no MCP server runs".into());
        return;
    }
    oauth::sent(&specs);
    let silent = wait_settled(wait);
    for why in oauth::settled_without_harness() {
        warn(why);
    }
    for name in &silent {
        warn(format!("MCP server {name} has not connected after {} s: its tools join the list when it does", wait.as_secs()));
    }
    apply_pending();
}

/// wait until every server sent has connected or failed, `wait` has passed
/// or ^C: the servers that have not
fn wait_settled(wait: Duration) -> Vec<String> {
    let deadline = Instant::now() + wait;
    let mut state = state();
    loop {
        let unsettled: Vec<String> = state.sent.keys().filter(|s| !state.settled(s)).cloned().collect();
        if unsettled.is_empty() {
            return unsettled;
        }
        if microprotocol_util::take_abort() {
            microprotocol_util::request_abort(); // the turn that follows takes it
            return unsettled;
        }
        let now = Instant::now();
        if now >= deadline {
            return unsettled;
        }
        let slice = (deadline - now).min(Duration::from_millis(100));
        state = CHANGED.wait_timeout(state, slice).unwrap_or_else(|e| e.into_inner()).0;
    }
}

// --- the toolbox's lines ----------------------------------------------------------------------

/// the toolbox's `mcp_status`, `mcp_tools` and `mcp_result` lines: true when
/// `message` was one (and is handled), false for any other line
pub fn handle(message: &Value) -> bool {
    let Some(banners) = absorb(message) else { return false };
    for (text, severity) in banners {
        say(text, severity);
    }
    true
}

/// `handle` without the saying: the banners the line earns, or None when it
/// is not an MCP line
fn absorb(message: &Value) -> Option<Vec<(String, Severity)>> {
    if !matches!(message["type"].as_str(), Some("mcp_status" | "mcp_tools" | "mcp_result")) {
        return None;
    }
    let Ok(up) = serde_json::from_value::<McpUp>(message.clone()) else { return Some(Vec::new()) };
    let mut banners: Vec<(String, Severity)> = Vec::new();
    // the token requests a status earns, made once the state is unlocked
    let mut asks: Vec<(String, McpState, Option<String>)> = Vec::new();
    {
        let mut state = state();
        match up {
            McpUp::McpStatus { server, state: what, detail, stderr, scope, .. } => {
                let detail = detail.unwrap_or_default();
                let tail = stderr.filter(|s| !s.trim().is_empty()).map(|s| format!("\n{}", s.trim_end())).unwrap_or_default();
                match what {
                    McpState::Started => {
                        state.failed.remove(&server);
                        state.signed_out.remove(&server);
                    }
                    McpState::Restarted => {
                        state.failed.remove(&server);
                        banners.push((format!("MCP server {server} restarted{}", suffix(&detail)), Severity::Info));
                    }
                    McpState::Failed => {
                        banners.push((format!("MCP server {server} did not start{}{tail}", suffix(&detail)), Severity::Warning));
                        state.failed.insert(server, detail);
                    }
                    McpState::Down => {
                        banners.push((format!("MCP server {server} is down; calls to it fail until the session restarts{}{tail}",
                                              suffix(&detail)), Severity::Warning));
                        state.failed.insert(server, detail);
                    }
                    // signed out: settled, and its tools leave the list at the next turn start; a server that
                    // had connected lost its sign-in, which the user alone can give back (an OAuth server's token
                    // banner has said so already: one banner, not two)
                    McpState::NeedsSignIn => {
                        let first = state.signed_out.insert(server.clone());
                        if first && state.listed.contains(&server) && !oauth::is_sent(&server) {
                            banners.push((format!("MCP server {server} is signed out; the user must sign in again (FXMacroscope, MCP Servers)"),
                                          Severity::Warning));
                        }
                        state.latest.remove(&server);
                    }
                    McpState::Unauthorized | McpState::InsufficientScope => asks.push((server, what, scope)),
                    McpState::Unknown => {}
                }
            }
            McpUp::McpTools { server, tools, offered, hash, previous_hash } => {
                let first = state.listed.insert(server.clone());
                if first && state.sent.get(&server) == Some(&false) {
                    let count = if offered > 0 { offered as usize } else { tools.len() };
                    banners.push((format!("MCP server {server}: {count} tool{} listed (no `tools` list narrows it)",
                                          if count == 1 { "" } else { "s" }), Severity::Info));
                }
                if let (Some(now), Some(before)) = (hash, previous_hash) {
                    if now != before && state.told.insert(format!("hash {server} {now}")) {
                        banners.push((format!("MCP server {server}: its tools changed since the last session"), Severity::Warning));
                    }
                }
                state.latest.insert(server, tools);
            }
            result @ McpUp::McpResult { id, .. } => {
                if let Some(slot) = state.pending.remove(&id) {
                    let _ = slot.send(result);
                }
            }
            McpUp::Unknown => {}
        }
    }
    for (server, what, scope) in asks {
        banners.extend(oauth::status(&server, what, scope));
    }
    CHANGED.notify_all();
    Some(banners)
}

fn suffix(detail: &str) -> String {
    if detail.is_empty() { String::new() } else { format!(": {detail}") }
}

// --- the tool list ----------------------------------------------------------------------------

/// make the newest lists the model's: at a turn start, never within a turn.
/// True when the model's list changed
pub fn apply_pending() -> bool {
    let mut state = state();
    if state.applied == state.latest {
        return false;
    }
    state.applied = state.latest.clone();
    true
}

/// `base` (the builtins, the scripts) with the applied MCP tools after it, in
/// the harness's own tool shape. A tool a builtin or script has the name of,
/// or one no name can be made for, is left out, said once
pub fn fold(base: Vec<Value>) -> Vec<Value> {
    let (out, banners) = fold_with_banners(base);
    for text in banners {
        warn(text);
    }
    out
}

/// `fold` without the saying: the list, and the banners it earns
fn fold_with_banners(mut base: Vec<Value>) -> (Vec<Value>, Vec<String>) {
    let (naming, definitions, mut banners) = {
        let state = state();
        if state.applied.is_empty() {
            return (base, Vec::new());
        }
        let taken: BTreeSet<&str> = base.iter().filter_map(|t| t["function"]["name"].as_str()).collect();
        let servers: BTreeMap<String, Vec<String>> =
            state.applied.iter().map(|(s, tools)| (s.clone(), tools.iter().map(|t| t.name.clone()).collect())).collect();
        let naming: Naming = mcp_names::name_tools(&servers, |name| taken.contains(name));
        let mut own = Vec::new();
        let definitions: Vec<Value> = naming.named.iter().filter_map(|n| {
            let tool = state.applied.get(&n.server)?.iter().find(|t| t.name == n.tool)?;
            if has_own_save_to(tool) {
                own.push(format!("MCP server {}: tool {} has its own `save_to`, so its results can't be saved to a file",
                                 n.server, n.tool));
            }
            Some(definition(tool, &n.name, &n.server))
        }).collect();
        (naming, definitions, own)
    };
    {
        let mut state = state();
        state.folded = naming.named.iter().map(|n| (n.name.clone(), (n.server.clone(), n.tool.clone()))).collect();
        let own = std::mem::take(&mut banners);
        for text in naming.dropped.iter().map(|d| d.message()).chain(own) {
            if state.told.insert(text.clone()) {
                banners.push(text);
            }
        }
    }
    base.extend(definitions);
    (base, banners)
}

/// one MCP tool as the model's list carries it: the harness's function shape,
/// with the server it came from. The server's own hints stay out of it (they
/// are display only, and the gate shows them)
fn definition(tool: &McpTool, listed: &str, server: &str) -> Value {
    let description = tool.description.clone().or_else(|| tool.title.clone()).unwrap_or_default();
    let mut parameters = if tool.input_schema.is_object() { tool.input_schema.clone() } else { json!({"type": "object"}) };
    if !has_own_save_to(tool) {
        if !parameters["properties"].is_object() {
            parameters["properties"] = json!({});
        }
        parameters["properties"][SAVE_TO] = save_to_property();
    }
    let mut out = json!({"type": "function", "function": {"name": listed, "description": description, "parameters": parameters}});
    ToolSource::Mcp { server: server.into() }.put_on(&mut out);
    out
}

/// whether a server's tool has a `save_to` of its own: it keeps its meaning,
/// and the harness adds none
fn has_own_save_to(tool: &McpTool) -> bool {
    tool.input_schema.get("properties").and_then(|p| p.get(SAVE_TO)).is_some()
}

/// a call's arguments split into what goes to the server and the `save_to`
/// the toolbox acts on. A tool with a `save_to` of its own gets it as an
/// argument, untouched; otherwise a `save_to` must be a non-empty path
pub fn split_save_to(server: &str, tool: &str, arguments: &Map<String, Value>)
                     -> Result<(Map<String, Value>, Option<String>), String> {
    let own = state().applied.get(server).and_then(|tools| tools.iter().find(|t| t.name == tool)).is_some_and(has_own_save_to);
    let mut rest = arguments.clone();
    if own {
        return Ok((rest, None));
    }
    match rest.remove(SAVE_TO) {
        None | Some(Value::Null) => Ok((rest, None)),
        Some(Value::String(path)) if !path.trim().is_empty() => Ok((rest, Some(absolute_save_to(path)))),
        Some(_) => Err("`save_to` must be a path (a folder ends `/`)".into()),
    }
}

/// a `save_to` as the toolbox must get it: a relative path made absolute from
/// the agent's working directory, as the built-ins and `write-file` resolve
/// one (the toolbox's own directory is not the agent's). An absolute path,
/// and one from a root (`~/`, `$/`, `$(tmp)/`), go as given: the toolbox
/// expands those. A folder's trailing `/` is kept
fn absolute_save_to(path: String) -> String {
    if path.starts_with(['/', '~', '$']) {
        return path;
    }
    let root = std::path::PathBuf::from(microprotocol_util::locations::microspace_root());
    let base = microprotocol_util::workdir::resolve(&root, &crate::workdir::current());
    format!("{}/{}", base.to_string_lossy().trim_end_matches('/'), path)
}

/// the note for a saved result when the toolbox sent no text of its own
pub fn saved_note(saved: &McpSaved) -> String {
    let mut note = format!("saved to {}: {} bytes, {} lines", saved.path, saved.bytes, saved.lines);
    if !saved.files.is_empty() {
        note.push_str(&format!("; files: {}", saved.files.join(", ")));
    }
    note
}

/// the server and tool of a name in the model's list, when it is an MCP tool's
pub fn lookup(listed: &str) -> Option<(String, String)> {
    state().folded.get(listed).cloned()
}

/// the server's own hints for a tool (`readOnlyHint`, ...), as the gate shows them
pub fn annotations(server: &str, tool: &str) -> Option<Value> {
    state().latest.get(server)?.iter().find(|t| t.name == tool)?.annotations.clone()
}

/// whether a call to the server asks the human
pub fn approval(server: &str) -> Approval {
    config::cfg().mcp.servers.get(server).map(|s| s.approval).unwrap_or(Approval::PerCall)
}

/// the gate's lines about the server's hints: display only, a server's
/// annotations are not a boundary
pub fn hints_text(annotations: Option<&Value>) -> String {
    let Some(Value::Object(map)) = annotations else { return String::new() };
    let hints: Vec<String> = ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"].iter()
        .filter_map(|k| map.get(*k).and_then(Value::as_bool).map(|b| format!("{k}={b}"))).collect();
    if hints.is_empty() {
        String::new()
    } else {
        format!("the server's hints (unverified): {}", hints.join(", "))
    }
}

// --- calling ----------------------------------------------------------------------------------

/// the toolbox's answer to a call, or why there is none
pub fn call(server: &str, tool: &str, arguments: &Map<String, Value>, save_to: Option<String>) -> McpUp {
    let (id, slot) = {
        let mut state = state();
        let id = state.next_id;
        state.next_id += 1;
        let (slot, reply) = mpsc::channel();
        state.pending.insert(id, slot);
        (id, reply)
    };
    let control = toolhost::current_control_call();
    let line = serde_json::to_value(McpDown::McpCall { id, server: server.into(), tool: tool.into(),
                                                       arguments: Value::Object(arguments.clone()), call: (control != 0).then_some(control),
                                                       save_to, direct: crate::cores::direct::current() })
        .unwrap_or(Value::Null);
    if !transmit(&line) {
        state().pending.remove(&id);
        return mcp::server_down_result(id, server, "the toolbox is gone");
    }
    let mut cancelled_at: Option<Instant> = None;
    loop {
        match slot_wait(&slot) {
            Wait::Result(result) => return result,
            Wait::Gone => return mcp::server_down_result(id, server, "the toolbox is gone"),
            Wait::Idle => {}
        }
        match cancelled_at {
            None if microprotocol_util::take_abort() => {
                cancelled_at = Some(Instant::now());
                transmit(&serde_json::to_value(McpDown::McpCancel { id }).unwrap_or(Value::Null));
            }
            Some(at) if at.elapsed() >= CANCEL_GRACE => {
                state().pending.remove(&id);
                return McpUp::McpResult { id, content: Vec::new(), is_error: false, aborted: true, truncated: false, saved: None };
            }
            _ => {}
        }
    }
}

enum Wait {
    Result(McpUp),
    Gone,
    Idle,
}

fn slot_wait(slot: &mpsc::Receiver<McpUp>) -> Wait {
    match slot.recv_timeout(Duration::from_millis(20)) {
        Ok(result) => Wait::Result(result),
        Err(mpsc::RecvTimeoutError::Disconnected) => Wait::Gone,
        Err(mpsc::RecvTimeoutError::Timeout) => Wait::Idle,
    }
}

#[cfg(test)]
pub(crate) mod hooks {
    use super::*;

    /// when Some, the lines sent to the toolbox land here
    pub static SENT: Mutex<Option<Vec<Value>>> = Mutex::new(None);
}

#[cfg(test)]
pub(crate) mod tests;
