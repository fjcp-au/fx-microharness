//! Tool implementations: banners, approval gates, and dispatch to the executor.
//!
//! This module compiles no profiles and spawns no sandboxed children itself:
//! every sandboxed or scripted effect goes through ONE executor spawn ---
//! `fx-microtoolbox`, with the session's frozen policy as spawn parameters.
//! The toolbox is the sandbox authority; this side owns the human surfaces
//! (banners, approval gates, activity-feed logs), argument validation, and the
//! injected-argument merge (credentials the AI never sees, merged into the
//! request before dispatch). There is no in-process policy check on any path.

pub mod agents;
pub mod chrome;
pub mod dispatch;
mod links;
pub mod macro_lines;
pub mod mcp_call;
pub mod moved;
pub mod netproxy;
pub mod pacing;
pub mod reminders;
pub mod search;
pub mod shells;
pub mod slash_tools;
pub mod tool_asks;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use microprotocol as tp;
use microprotocol_util::pyfmt::{dumps, dumps_indent_unicode, repr, repr_str, take_chars, truthy};
use microprotocol_util::SpawnError;
use microprotocol_sandbox::scripts::TrustedScript;
use serde_json::{json, Map, Value};

use microharness_events::gates::{self, GateEnd};
use microharness_events::events::{self, Event};
use microharness_events::events::Attention;
use microharness_config::{config, exe};

const TOOL_RUNNER_PROTOCOL: i64 = 1;
/// the runner gets this beyond its child's budget, so its own timeout reply wins
const TOOL_RUNNER_MARGIN: u64 = 60;

/// the bracketed name: bright bold blue
pub const BANNER_COLOR: &str = "\x1b[1;38;5;75m";
/// the banner's argument text, same hue without the bold
pub const ARG_COLOR: &str = "\x1b[38;5;75m";
/// unsandboxed run-shell's command: plain truecolor red (the approved thing)
pub const RUN_ARG_COLOR: &str = "\x1b[38;2;200;40;40m";
/// sandboxed calls
pub const ICON_INFO: &str = "ℹ️";
/// trusted curation, no sandbox: run-safe-script
pub const ICON_WARN: &str = "⚠️";
/// human-approved, no sandbox
pub const ICON_STOP: &str = "🛑";
pub const RESET: &str = "\x1b[0m";

/// Ctrl-C cut the call short
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

/// a tool's result: text, text plus attached file NAMES (read-binary), or text plus the card the runner shaped for a
/// direct call (read-file's `show`: cores::direct)
#[derive(Debug, Clone, PartialEq)]
pub enum ToolOutput {
    Text(String),
    Attached { text: String, names: Vec<String> },
    Shown { text: String, show: tp::ui_events::Show },
}

impl ToolOutput {
    pub fn text(self) -> String {
        match self {
            ToolOutput::Text(t) | ToolOutput::Attached { text: t, .. } | ToolOutput::Shown { text: t, .. } => t,
        }
    }
}

impl From<String> for ToolOutput {
    fn from(t: String) -> Self {
        ToolOutput::Text(t)
    }
}

pub type ToolResult = Result<ToolOutput, Interrupted>;

fn gate(command: &str, detail: &str) -> Result<(bool, String), Interrupted> {
    gate_through(command, detail, gates::approve)
}

/// the gate for a call that opens no five-minute pass (a slash tool's or a macro command's own y/N, `set-pacing`):
/// a `5` is a plain yes
fn gate_no_pass(command: &str, detail: &str) -> Result<(bool, String), Interrupted> {
    gate_through(command, detail, gates::approve_no_pass)
}

/// an approval prompt: the plain gate, or the one that opens no pass
type Ask = fn(&str, &str) -> Result<(bool, String), GateEnd>;

/// one approval asked through `ask`
fn gate_through(command: &str, detail: &str, ask: Ask) -> Result<(bool, String), Interrupted> {
    // a `reminder-run` has no screen to ask on: the ask is declined, and the run ends as "needs a session"
    if let Some(answer) = reminders::call::refuse_ask() {
        return Ok(answer);
    }
    #[cfg(test)]
    if let Some(answer) = hooks::GATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        return answer(command, detail);
    }
    match ask(command, detail) {
        // declined without a word because the client hung up: it was never asked, and the call never ran
        Ok((false, comment)) if comment.is_empty() && crate::ui::jsonl_mode::hung_up() => {
            crate::resume::mark_unrun();
            Err(Interrupted)
        }
        Ok(verdict) => Ok(verdict),
        Err(end) => Err(gate_ended(end)),
    }
}

/// the gate ended without a verdict. When the input closed while the call waited, it was never approved,
/// so it never ran
fn gate_ended(end: GateEnd) -> Interrupted {
    if matches!(end, GateEnd::Eof) {
        crate::resume::mark_unrun();
    }
    Interrupted
}

/// said just above every unsandboxed approval while the proxy's open listener runs
pub const UNSANDBOXED_NETWORK: &str =
    "[network: through the session proxy --- visible in its reports, not restricted]";

/// the approval gate for an unsandboxed call: its network route said first
fn gate_unsandboxed(command: &str, detail: &str) -> Result<(bool, String), Interrupted> {
    say_network_route();
    crate::audit::warn_if_touched(&[command, detail]);
    gate(command, detail)
}

/// the network route of an unsandboxed call, said while the proxy's open listener runs
fn say_network_route() {
    if netproxy::open_port().is_some() {
        events::emit(Event::Notice { text: UNSANDBOXED_NETWORK.into(), voice: events::Voice::Harness, blank_after: false,
                                     separate: false, severity: events::Severity::Info });
    }
}

/// how the text of a call the human declined begins: `declined` builds it, `is_declined` checks it
const DECLINED_PREFIX: &str = "user declined to run this ";

fn declined(what: &str, comment: &str) -> String {
    if comment.is_empty() { format!("{DECLINED_PREFIX}{what}") } else { format!("{DECLINED_PREFIX}{what}: {comment}") }
}

/// whether a result is the text of a call the human declined (what `declined` builds), bare or as a toolbox
/// built-in returns it, behind `error: ` (a moved tool whose ask the human declined)
pub(crate) fn is_declined(text: &str) -> bool {
    text.strip_prefix("error: ").unwrap_or(text).starts_with(DECLINED_PREFIX)
}

// --- the executor spawn ---------------------------------------------------------------

/// the spawn parameters every executor call carries: the session's FROZEN
/// policy, and the session proxy's ports while it runs (none: network allows
/// compile to nothing, and unsandboxed children go direct).
pub(crate) fn session_argv(toolbox: &str) -> Vec<String> {
    let cfg = config::cfg();
    let env: Map<String, Value> = cfg.toolbox.env.iter().map(|(k, e)| (k.clone(), json!(e.value))).collect();
    let mut argv = vec![toolbox.to_string(), "--rules".into(), microprotocol_sandbox::policy::rules_to_json(&cfg.toolbox.rules), "--env".into(),
                        dumps(&Value::Object(env)), "--shell".into(), cfg.toolbox.shell.clone(), "--microspace".into(),
                        cfg.microspace.clone()];
    if let Some(python) = crate::startup::script_python() {
        argv.extend(["--python".to_string(), python]);
    }
    for (flag, port) in [("--proxy-port", netproxy::port()), ("--open-proxy-port", netproxy::open_port())] {
        if let Some(port) = port {
            argv.extend([flag.to_string(), port.to_string()]);
        }
    }
    // a file session's files: the toolbox writes those alone
    argv.extend(crate::file_mode::toolbox_args());
    let takes = TAKES_LINKS.get().copied().unwrap_or_default();
    // a path-only entry only while the latest `fenced_links` names it, judged per call
    argv.extend(links_argv(takes.links, &cfg.toolbox.links.to_wire(takes.within, takes.path_only)));
    let takes_env_lists = TAKES_ENV_LISTS.get().copied().unwrap_or(false);
    argv.extend(env_lists_argv(takes_env_lists, &cfg.toolbox.env_lists));
    argv.extend(transfer_dir_argv(takes_env_lists, &cfg.toolbox.transfer_dir));
    argv
}

/// the transfer dir for the toolbox's read-binary, as an option rather than its old `MICA_TRANSFER_DIR` row (052737):
/// sent to a toolbox that reports `env-lists` (1.140.4 or later), which takes `--transfer-dir` (since 1.140.0); never
/// to an older one (it fails an unknown flag), which reads the row as before
pub(crate) fn transfer_dir_argv(takes: bool, dir: &std::path::Path) -> Vec<String> {
    if !takes {
        return Vec::new();
    }
    vec!["--transfer-dir".into(), dir.to_string_lossy().into_owned()]
}

/// whether the toolbox takes `--env-lists` (it reports `env-lists`): asked once, at start (`startup::require_toolbox_features`)
static TAKES_ENV_LISTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(crate) fn set_takes_env_lists(takes: bool) {
    let _ = TAKES_ENV_LISTS.set(takes);
}

/// the env lists for the toolbox (which of the parent's variables a sandboxed child inherits): always sent to a toolbox that
/// reports `env-lists`, even empty (an empty list passes nothing); never to one that does not (it fails an unknown flag)
pub(crate) fn env_lists_argv(takes: bool, lists: &config::toolbox::EnvLists) -> Vec<String> {
    if !takes {
        return Vec::new();
    }
    vec!["--env-lists".into(), microprotocol_sandbox::env_lists::lists_to_json(lists)]
}

/// what of the declared links the toolbox takes: asked once, at start (`startup::require_toolbox_features`)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TakesLinks {
    /// `--links` at all: it reports `declared-links`
    pub links: bool,
    /// a `within` entry too: it also reports `within-links` (an older one would take it for a path-only entry)
    pub within: bool,
    /// it also fences wow's `current`: it reports `installer-links-fenced` too (`within_verdict` says what start-up says)
    pub installer_fenced: bool,
    /// a path-only entry too, once fenced: it also reports `path-only-links` (an older one refuses an entry with no target)
    pub path_only: bool,
}

static TAKES_LINKS: std::sync::OnceLock<TakesLinks> = std::sync::OnceLock::new();

pub(crate) fn set_takes_links(takes: TakesLinks) {
    let _ = TAKES_LINKS.set(takes);
}

/// the declared links for the toolbox: none for a toolbox that does not report `declared-links` (an old one fails an
/// unknown flag), nor when there are none
pub(crate) fn links_argv(takes_links: bool, links: &[microprotocol_sandbox::links::DeclaredLink]) -> Vec<String> {
    if !takes_links || links.is_empty() {
        return Vec::new();
    }
    vec!["--links".into(), microprotocol_sandbox::links::links_to_json(links)]
}

/// the sibling toolbox binary (a test may stand in a fake)
pub(crate) fn toolbox_path() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(fake) = hooks::TOOLBOX.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(fake);
    }
    exe::sibling(tp::TOOLBOX_BIN)
}

/// whether the sibling toolbox is there at all (the startup gates refuse a broken install plainly)
pub(crate) fn toolbox_installed() -> bool {
    toolbox_path().is_some()
}

/// how long the toolbox has to answer `--features`
const FEATURES_TIMEOUT: Duration = Duration::from_secs(10);

/// the features the sibling toolbox reports (`fx-microtoolbox --features`), or why it could not say: an old toolbox
/// fails the flag (a JSON error on stdout), and one that is missing, hangs or answers nothing readable has no
/// features to name
pub(crate) fn toolbox_features() -> Result<Vec<String>, String> {
    features_within(FEATURES_TIMEOUT)
}

/// `toolbox_features` with its time to answer given: a toolbox that is still running when it is up is killed
pub(crate) fn features_within(timeout: Duration) -> Result<Vec<String>, String> {
    features_of(toolbox_path(), tp::TOOLBOX_BIN, timeout)
}

/// the features the sibling proxy reports (`fx-microproxy --features`), or why it could not say (as `toolbox_features`)
pub(crate) fn proxy_features() -> Result<Vec<String>, String> {
    features_of(exe::sibling(tp::PROXY_BIN), tp::PROXY_BIN, FEATURES_TIMEOUT)
}

/// what the program at `path` (named `bin`, None when it is not installed) answers to `--features` within `timeout`: a
/// program still running when it is up is killed
fn features_of(path: Option<std::path::PathBuf>, bin: &str, timeout: Duration) -> Result<Vec<String>, String> {
    let path = path.ok_or_else(|| format!("no {bin} beside this program"))?;
    // its level and agent set afresh, as every child's: never the ones this harness inherited
    let out = match output_within(crate::logging::apply(std::process::Command::new(&path).arg("--features")), timeout) {
        Ok(Some(out)) => out,
        Ok(None) => return Err(format!("{} --features gave no answer in {} s", path.display(), timeout.as_secs_f32().ceil())),
        Err(e) => return Err(format!("{} could not run: {e}", path.display())),
    };
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        let said = runner_error(&stdout).unwrap_or_else(|| stderr.trim().to_string());
        return Err(format!("{bin} --features failed: {}", if said.is_empty() { "no message".into() } else { said }));
    }
    Ok(parse_features(&stdout))
}

/// `command`'s output (stdin null) if it ends within `timeout`; None when it doesn't: it is killed, never left
/// running, so a stuck child (or one waiting on a lock) can't hang the caller
pub(crate) fn output_within(command: &mut std::process::Command, timeout: Duration) -> std::io::Result<Option<std::process::Output>> {
    let mut child = command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()).spawn()?;
    let stdout_reader = drain(child.stdout.take());
    let stderr_reader = drain(child.stderr.take());
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            None => {
                // no answer in time: end the child (the readers end with its pipes)
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
        }
    };
    // the readers get what is left of the time (a little at least): a grandchild that kept a pipe open must not hang us
    let left = deadline.saturating_duration_since(std::time::Instant::now()).max(Duration::from_millis(200));
    let stdout = stdout_reader.recv_timeout(left).unwrap_or_default();
    let stderr = stderr_reader.recv_timeout(left).unwrap_or_default();
    Ok(Some(std::process::Output { status, stdout, stderr }))
}

/// a thread that reads a child's pipe to its end and sends what it read
fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

/// the feature names in a toolbox's `--features` answer: one per line, trimmed, and nothing else (no JSON, no commas,
/// no splitting on spaces, so stray text from an old toolbox that exits 0 names no feature but its own lines)
pub(crate) fn parse_features(stdout: &str) -> Vec<String> {
    stdout.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_string).collect()
}

fn runner_error(stdout: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(stdout).ok()?;
    reply.get("error").filter(|e| truthy(e)).map(microprotocol_util::pyfmt::py_str)
}

/// the harness's budget for one runner spawn: the child's plus grace and margin
fn runner_timeout(child_timeout: u64) -> u64 {
    child_timeout + microprotocol_util::KILL_GRACE + TOOL_RUNNER_MARGIN
}

/// whether the human's five-minute pass (his `5`) covers a call of this tool: it is open, and the tool takes one
/// (the `chrome-…` tools take none: each call asks, and an open pass lets none through)
fn pass_covers(tool: &str) -> bool {
    let covered = gates::unsandboxed_pass_live() && microprotocol_sandbox::scripts::takes_pass(tool);
    if covered {
        // asked of a call that would otherwise have asked the human: the audit log says the pass let it through
        microharness_events::audit::pass_approval(&format!("unsandboxed {tool}"));
    }
    covered
}

/// one executor spawn, one request, one response. `gated` (None = the
/// !sandboxed default) decides the approval prompt; callers that gate higher up
/// pass Some(false) so the prompt never doubles.
fn spawn_executor(tool: &str, args: &Map<String, Value>, sandboxed: bool, gated: Option<bool>, child_timeout: u64) -> ToolResult {
    spawn_executor_lending(tool, args, sandboxed, gated, child_timeout, None)
}

/// `spawn_executor`, lending the session to the built-in's asks while the long-lived toolbox runs it: a slash command
/// it asks for runs on the session, as the tool's own call ran it (`tools::moved`)
fn spawn_executor_lending(tool: &str, args: &Map<String, Value>, sandboxed: bool, gated: Option<bool>, child_timeout: u64,
                          session: Option<&mut crate::cores::Session>) -> ToolResult {
    let mut gated = gated.unwrap_or(!sandboxed);
    // a path through a link is said in red, and the five-minute pass never lets such a call through
    let linked = gated && links::say_links(args);
    if gated && !linked && pass_covers(tool) {
        gated = false; // the human's `5` opened a five-minute pass
    }
    if gated {
        let shown = ["command", "path", "url", "query"].iter().filter_map(|k| args.get(*k)).find(|v| truthy(v))
            .map(microprotocol_util::pyfmt::py_str).unwrap_or_default();
        let detail = if args.is_empty() { shown.clone() } else { dumps_indent_unicode(&Value::Object(args.clone()), 2) };
        let (approved, comment) = gate_unsandboxed(format!("unsandboxed {tool}: {shown}").trim(), &detail)?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    }
    let mut request = json!({"protocol": TOOL_RUNNER_PROTOCOL, "tool": tool, "args": args, "sandboxed": sandboxed,
                             "cwd": crate::workdir::current()});
    if crate::cores::direct::current() {
        request["direct"] = Value::Bool(true); // a tool that shapes its own card (read-file) sends it back as `show`
    }
    let timeout = runner_timeout(child_timeout);
    #[cfg(test)]
    let timeout = hooks::budget(timeout);
    if crate::cores::toolhost::running() {
        // the long-lived toolbox runs it: same request, same reply shape
        return match crate::cores::toolhost::exec_lending(&request, Duration::from_secs(timeout), session) {
            Ok(Value::Object(response)) if response.get("aborted").is_some_and(truthy) => Err(Interrupted),
            Ok(Value::Object(response)) => Ok(runner_output(&response)),
            Ok(_) => Ok("error: unparseable tool runner output".to_string().into()),
            Err(crate::cores::toolhost::ExecEnd::Aborted) => Err(Interrupted),
            Err(crate::cores::toolhost::ExecEnd::TimedOut) => Ok(format!("error: tool runner timed out after {timeout}s").into()),
            Err(crate::cores::toolhost::ExecEnd::Gone) => Ok(format!("error: {} exited", tp::TOOLBOX_BIN).into()),
        };
    }
    let Some(toolbox) = toolbox_path() else {
        return Ok(format!("error: {} is not installed --- broken install", tp::TOOLBOX_BIN).into());
    };
    let argv = session_argv(&toolbox.to_string_lossy());
    let request = dumps(&request);
    let mut env: BTreeMap<String, String> = config::environ();
    env.extend(config::cfg().toolbox.env.iter().map(|(k, e)| (k.clone(), e.value.clone())));
    env.extend(crate::conversation::env_vars().into_iter().map(|(k, v)| (k.to_string(), v)));
    microprotocol_util::take_abort(); // a stale ^C must not cut the next call short
    let proc = match microprotocol_util::spawn_child(&argv, Some(&request), Duration::from_secs(timeout), Some(&env)) {
        Ok(p) => p,
        Err(SpawnError::Timeout { .. }) => return Ok(format!("error: tool runner timed out after {timeout}s").into()),
        Err(SpawnError::Aborted) => {
            microprotocol_util::take_abort();
            return Err(Interrupted);
        }
        Err(SpawnError::Io(e)) => return Ok(format!("error: could not spawn tool runner: {e}").into()),
    };
    if proc.code != 0 {
        // the runner reports its own failures as {"ok": false, "error": ...} before exiting 1
        let detail = runner_error(&proc.stdout)
            .unwrap_or_else(|| proc.stderr.trim().lines().last().unwrap_or("(no stderr)").to_string());
        return Ok(format!("error: tool runner failed (exit {}): {detail}", proc.code).into());
    }
    let Ok(Value::Object(response)) = serde_json::from_str::<Value>(&proc.stdout) else {
        return Ok(format!("error: unparseable tool runner output: {}", repr_str(take_chars(&proc.stdout, 200))).into());
    };
    Ok(runner_output(&response))
}

/// a runner reply that parsed: the result (with any attachment names, or the card a direct call's tool shaped), or
/// its error; the working directory takes run-shell's final one
fn runner_output(response: &Map<String, Value>) -> ToolOutput {
    crate::file_mode::took_reply(response); // a file session's files as they are now, and a move
    crate::audit::sandbox_denials(response); // the kernel's refusals the toolbox found, for the audit log
    if response.get("ok").is_some_and(truthy) {
        note_saved(response);
        let result = crate::workdir::take_reply(response, response.get("result").map(microprotocol_util::pyfmt::py_str).unwrap_or_default());
        let names: Vec<String> = response.get("attachments").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|n| n.as_str().map(String::from)).collect()).unwrap_or_default();
        if let Some(show) = response.get("show").and_then(|s| serde_json::from_value::<tp::ui_events::Show>(s.clone()).ok()) {
            return ToolOutput::Shown { text: result, show };
        }
        return if names.is_empty() { ToolOutput::Text(result) } else { ToolOutput::Attached { text: result, names } };
    }
    response.get("error").filter(|e| truthy(e)).map(microprotocol_util::pyfmt::py_str)
        .unwrap_or_else(|| "error: tool runner returned no error message".into()).into()
}

/// the file a `save_to` wrote (the runner's `"saved": {"path", "bytes"}`, sent
/// by `fetch-url`, `render-web-page` and `chrome-read`), for the audit entry;
/// a refused save sends none
fn note_saved(response: &Map<String, Value>) {
    let Some(saved) = response.get("saved") else { return };
    if let (Some(path), Some(bytes)) = (saved.get("path").and_then(Value::as_str), saved.get("bytes").and_then(Value::as_u64)) {
        crate::audit::note_saved(path, bytes);
    }
}

// --- the file/web tools (banners + dispatch; execution is the executor's) ---------------

struct Banner<'a> {
    tool: &'a str,
    banner: &'a str,
    target: String,
    log: String,
}

fn file_tool(call: Banner, args: Map<String, Value>, sandboxed: bool) -> ToolResult {
    events::emit(events::tool_banner(call.banner, call.target.clone(),
                                     if sandboxed { Attention::Plain } else { Attention::Stop }));
    events::emit(Event::Narration {
        text: format!("{}{}", call.log, if sandboxed { "" } else { " (UNSANDBOXED)" }),
    });
    let linked = !sandboxed && links::say_links(&args);
    if !sandboxed && (linked || !pass_covers(call.tool)) {
        let detail = if args.is_empty() { call.target.clone() } else { dumps_indent_unicode(&Value::Object(args.clone()), 2) };
        let (approved, comment) = gate_unsandboxed(format!("unsandboxed {}: {}", call.tool, call.target).trim(), &detail)?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    }
    dispatch_script_tool(call.tool, args, sandboxed)
}

/// the file/web tools are the shipped curated unsafe scripts: resolve, merge the
/// `injected:` parameters silently (web-search's api_key), dispatch by name ---
/// the request object travels on the runner's stdin, never a command line.
fn dispatch_script_tool(tool: &str, args: Map<String, Value>, sandboxed: bool) -> ToolResult {
    let script = match find_script(tool, true) {
        Ok(s) => s,
        Err(message) => return Ok(message.into()),
    };
    let mut merged = args;
    merged.extend(resolve_injected(&script)); // a credential is not AI-overridable
    spawn_executor(tool, &merged, sandboxed, Some(false), script.timeout)
}

fn text(result: ToolResult) -> ToolResult {
    result.map(|o| ToolOutput::Text(o.text()))
}

pub fn read_file(path: &str, offset: i64, limit: i64, sandboxed: bool) -> ToolResult {
    read_file_with(path, offset, limit, Map::new(), sandboxed)
}

/// the arguments of `read-file` that select what is read (`lines`, `pattern`, `context`, `rev`)
pub const READ_FILE_SELECTORS: [&str; 4] = ["lines", "pattern", "context", "rev"];

/// the selectors the model gave (not null, not empty), to pass on to the toolbox as they came: a toolbox that predates
/// them refuses an argument it doesn't know, so none goes as `null` or `""`
pub fn given_selectors(args: &Map<String, Value>) -> Map<String, Value> {
    READ_FILE_SELECTORS.iter()
        .filter_map(|key| args.get(*key).filter(|v| !(v.is_null() || v.as_str().is_some_and(str::is_empty))).map(|v| ((*key).to_string(), v.clone())))
        .collect()
}

/// `read-file` with the selectors the model gave (`given_selectors`), each passed only when given
pub fn read_file_with(path: &str, offset: i64, limit: i64, selectors: Map<String, Value>, sandboxed: bool) -> ToolResult {
    let mut args = json_map(json!({"path": path, "offset": offset, "limit": limit}));
    args.extend(selectors);
    text(file_tool(Banner { tool: "read-file", banner: "READ FILE", target: path.into(), log: format!("reads {path}") }, args, sandboxed))
}

pub fn write_file(path: &str, content: &Value, expected_sha: &Value, append: bool, sandboxed: bool) -> ToolResult {
    text(file_tool(Banner { tool: "write-file", banner: "WRITE FILE", target: path.into(), log: format!("writes {path}") },
                   json_map(json!({"path": path, "content": content, "expected_sha": expected_sha, "append": append})), sandboxed))
}

/// `anchor` (`line_start`, `line_end`, `whole_line`) is the single form's own: it goes to the toolbox only when the
/// model gave one (not null, not empty), since a toolbox that predates it refuses `anchor: ""` on every edit; the
/// per-edit `anchor` inside `edits` goes through as it came
pub fn edit_file(path: &str, old_string: &Value, new_string: &Value, expected_sha: &Value, edits: &Value, anchor: &Value,
                 sandboxed: bool) -> ToolResult {
    let times = match edits.as_array() {
        Some(e) if e.len() > 1 => format!(" ×{}", e.len()),
        _ => String::new(),
    };
    let mut args = json_map(json!({"path": path, "old_string": old_string, "new_string": new_string,
                                   "expected_sha": expected_sha, "edits": edits}));
    if !(anchor.is_null() || anchor.as_str().is_some_and(str::is_empty)) {
        args.insert("anchor".into(), anchor.clone());
    }
    text(file_tool(Banner { tool: "edit-file", banner: "EDIT FILE", target: format!("{path}{times}"), log: format!("edits {path}") },
                   args, sandboxed))
}

/// how much of a page the model gets (`fetch-url`, `render-web-page`): a window of its lines, or
/// the whole of it saved to a file, with a short note back (fx-microprotocol's tool-surface.md,
/// "The `save_to` parameter")
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Lines { offset: i64, limit: i64 },
    SaveTo(String),
}

impl Page {
    /// the toolbox's arguments for it: never `offset` and `limit` beside `save_to`
    fn put_on(&self, args: &mut Map<String, Value>) {
        match self {
            Page::Lines { offset, limit } => {
                args.insert("offset".into(), json!(offset));
                args.insert("limit".into(), json!(limit));
            }
            Page::SaveTo(path) => {
                args.insert(crate::mcp::SAVE_TO.into(), json!(path));
            }
        }
    }
}

pub fn fetch_url(url: &str, format: &Value, page: &Page, sandboxed: bool) -> ToolResult {
    let mut args = json_map(json!({"url": url, "format": format}));
    page.put_on(&mut args);
    text(file_tool(Banner { tool: "fetch-url", banner: "FETCH", target: url.into(), log: format!("fetches {url}") }, args, sandboxed))
}

pub fn web_search(query: &str, num: i64, sandboxed: bool) -> ToolResult {
    text(file_tool(Banner { tool: "web-search", banner: "SEARCH", target: query.into(),
                            log: format!("searches the web for {}", repr_str(query)) },
                   json_map(json!({"query": query, "num": num})), sandboxed))
}

pub fn read_binary(path: &str, meta_only: bool, sandboxed: bool) -> ToolResult {
    file_tool(Banner { tool: "read-binary", banner: "READ BINARY", target: path.into(), log: format!("reads {path} (binary)") },
              json_map(json!({"path": path, "meta_only": meta_only})), sandboxed)
}

/// `render-web-page`: a built-in call to the toolbox under its own name (the way an unsandboxed
/// `fetch-url` goes), never through the script runner, which hides an unsandboxed-only tool. It has no sandboxed form, so it always runs unsandboxed, and the
/// human's y/N is asked whatever the call says (the kind decides, `needs_human_approval`).
pub fn render_web_page(url: &str, page: &Page) -> ToolResult {
    const TOOL: &str = "render-web-page";
    let sandboxed = false;
    let timeout = match microprotocol_sandbox::scripts::script_dirs("unsafe-scripts").map_err(|_| ()).and_then(|dirs| microprotocol_sandbox::scripts::load_scripts(&dirs).map_err(|_| ())) {
        Ok((scripts, _)) => scripts.iter().find(|s| s.name == TOOL).map(|s| s.timeout),
        Err(_) => None,
    };
    let Some(timeout) = timeout else {
        return Ok(format!("error: {} has no {TOOL}: broken install", tp::TOOLBOX_BIN).into());
    };
    events::emit(events::tool_banner("RENDER PAGE", url, Attention::Stop));
    events::emit(Event::Narration { text: format!("renders {url} (UNSANDBOXED)") });
    let mut args = json_map(json!({"url": url}));
    page.put_on(&mut args);
    if microprotocol_sandbox::scripts::needs_human_approval(TOOL, sandboxed) && !pass_covers(TOOL) {
        let detail = dumps_indent_unicode(&Value::Object(args.clone()), 2);
        let (approved, comment) = gate_unsandboxed(&format!("render-web-page {url}"), &detail)?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    }
    text(spawn_executor(TOOL, &args, sandboxed, Some(false), timeout))
}

/// a file session's primitives (`file-rename`, `file-duplicate`,
/// `file-create`): shipped tools, always sandboxed, with no twin
pub fn file_primitive(tool: &str, args: Map<String, Value>) -> ToolResult {
    let path = args.get("path").map(microprotocol_util::pyfmt::py_str).unwrap_or_default();
    let (banner, target, log) = match (tool, args.get("to").map(microprotocol_util::pyfmt::py_str)) {
        ("file-rename", Some(to)) => ("RENAME FILE", format!("{path} → {to}"), format!("renames {path} to {to}")),
        ("file-duplicate", Some(to)) => ("DUPLICATE FILE", format!("{path} → {to}"), format!("copies {path} to {to}")),
        ("file-list", _) => {
            let folder = if path.is_empty() { "$/".to_string() } else { path.clone() };
            ("LIST FILES", folder.clone(), format!("lists {folder}"))
        }
        ("file-search", _) => {
            let pattern = args.get("pattern").map(microprotocol_util::pyfmt::py_str).unwrap_or_default();
            let within = if path.is_empty() { "$/".to_string() } else { path.clone() };
            ("SEARCH FILES", format!("{pattern} in {within}"), format!("searches {within} for {pattern}"))
        }
        _ => ("CREATE FILE", path.clone(), format!("creates {path}")),
    };
    text(file_tool(Banner { tool, banner, target, log }, args, true))
}

fn json_map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

// --- run-shell -------------------------------------------------------------------------

/// a `head` or `tail` argument: a positive whole number (a number or its text);
/// anything else, 0 included, is no limit
pub fn limit_arg(args: &Map<String, Value>, key: &str) -> Option<u64> {
    let v = tp::arg(args, key)?;
    v.as_u64().or_else(|| microprotocol_util::pyfmt::py_str(v).trim().parse().ok()).filter(|n| *n > 0)
}

/// one or more commands (one per line, stopping at the first failure); the
/// banner shows every line --- a multi-line block is approved as what it is.
///
/// `filter`, `head` and `tail` limit what the model gets back, as the harness's
/// shells do: the matching lines (all, with no filter), of those the first
/// `head` and the last `tail`
pub fn run_shell(command: &str, timeout: i64, sandboxed: bool, filter: Option<&str>, head: Option<u64>, tail: Option<u64>) -> ToolResult {
    let re = match filter.map(|f| (regex::Regex::new(f), f)) {
        Some((Err(e), f)) => return Ok(format!("error: bad filter {f:?}: {e}").into()),
        Some((Ok(re), f)) => Some((re, f)),
        None => None,
    };
    let (head, tail) = (head.filter(|n| *n > 0), tail.filter(|n| *n > 0));
    let result = run_shell_unfiltered(command, timeout, sandboxed);
    if re.is_none() && head.is_none() && tail.is_none() {
        return result;
    }
    let all = regex::Regex::new("").expect("the empty regex");
    let (re, source) = re.as_ref().map_or((&all, ""), |(re, source)| (re, *source));
    result.map(|o| ToolOutput::Text(filter_run_output(&o.text(), re, source, head, tail)))
}

/// how the toolbox's hint line for a `$/` in a command starts: it comes
/// last in the result, before the harness's working-directory footer, and a
/// `filter`, `head` or `tail` never drops it
pub(crate) const DOLLAR_SLASH_HINT_START: &str = "(hint: `$/` is the file tools' notation";

/// a `run-shell` result (`cwd:`/`exit code:` lines, then `--- stdout ---` and
/// `--- stderr ---` sections) cut to the lines that match `re`, as the
/// harness's shells give the model: the header, the matching lines, a count
/// of the rest, and the last lines on a failure; `head` and `tail` take the
/// first and last of the matching lines
fn filter_run_output(result: &str, re: &regex::Regex, source: &str, head: Option<u64>, tail: Option<u64>) -> String {
    // the footer is the result's last line; the body starts after the first section line
    let mut lines: Vec<&str> = result.lines().collect();
    let foot: Vec<&str> = lines.pop_if(|l| l.starts_with("working directory is now ")).into_iter().collect();
    let split = lines.iter().position(|l| matches!(*l, "--- stdout ---" | "--- stderr ---" | "--- output ---"));
    let (head_lines, body) = match split {
        Some(at) => (&lines[..at], &lines[at + 1..]),
        None => (&lines[..], &lines[lines.len()..]),
    };
    let (hints, body): (Vec<&str>, Vec<&str>) = body.iter().copied().partition(|l| l.starts_with(DOLLAR_SLASH_HINT_START));
    let failed = head_lines.iter().any(|l| {
        l.strip_prefix("exit code:").is_some_and(|c| c.trim() != "0") || l.to_lowercase().contains("timed out")
    });
    let plain: Vec<String> = body.iter().map(|l| tp::context::strip_ansi(l)).collect();
    let sent: Vec<&str> = body.iter().zip(&plain).filter(|(_, p)| re.is_match(p)).map(|(l, _)| *l).collect();
    let failure_tail: Option<&[&str]> = failed.then(|| &body[body.len().saturating_sub(tp::shell::FAILURE_TAIL_LINES)..]);
    let mut out = head_lines.join("\n");
    let mut filtered = tp::shell::limited_output(&sent, head, tail);
    filtered.push_str(&tp::shell::filtered_output(&[], (body.len() - sent.len()) as u64, source, failure_tail.filter(|t| !t.is_empty())));
    if !filtered.is_empty() {
        out.push_str("\n--- output ---\n");
        out.push_str(filtered.trim_end_matches('\n'));
    }
    for line in hints.into_iter().chain(foot) {
        out.push('\n');
        out.push_str(line);
    }
    out
}

/// a command run by the executor, with no shells of the harness's
fn run_shell_unfiltered(command: &str, timeout: i64, sandboxed: bool) -> ToolResult {
    let attention = if sandboxed { Attention::Plain } else { Attention::Stop };
    events::emit(events::tool_banner("RUN SHELL", command, attention));
    events::emit(Event::Narration { text: format!("runs{}: {command}", if sandboxed { "" } else { " (UNSANDBOXED)" }) });
    let timeout = microprotocol_util::shell_timeout(timeout);
    let args = json_map(json!({"command": command, "timeout": timeout}));
    // a command that starts like a path through a link is said in red, and the five-minute pass never lets it through
    let linked = !sandboxed && links::say_links(&args);
    if !sandboxed && (linked || !pass_covers("run-shell")) {
        let (approved, comment) = gate_unsandboxed(&format!("unsandboxed run-shell: {command}"), &dumps_indent_unicode(&Value::Object(args.clone()), 2))?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    }
    text(spawn_executor("run-shell", &args, sandboxed, Some(false), timeout))
}

// --- run-safe-script / run-unsafe-script ------------------------------------------------

/// the one harness-side lookup of a curated script by name, re-read per call:
/// the script, or the error result the model sees
pub fn find_script(name: &str, unsafe_: bool) -> Result<TrustedScript, String> {
    find_script_for(name, if unsafe_ { "run-unsafe-script" } else { "run-safe-script" })
}

/// `find_script` in the tier the runner `tool` (`run-safe-script`, `run-unsafe-script`, `run-reported-script`) serves
pub fn find_script_for(name: &str, tool: &str) -> Result<TrustedScript, String> {
    let (scripts, warnings) = microprotocol_sandbox::scripts::script_dirs_for(tool).and_then(|dirs| microprotocol_sandbox::scripts::load_scripts(&dirs).map_err(|e| e.0))?;
    for warning in &warnings {
        events::emit(Event::ActivityEvent { text: format!("warning: {warning}") });
    }
    if let Some(script) = scripts.iter().find(|s| s.name == name) {
        return Ok(script.clone());
    }
    let mut names: Vec<&str> = scripts.iter().map(|s| s.name.as_str()).collect();
    names.sort();
    let listed = if names.is_empty() { "(none found)".to_string() } else { names.join(", ") };
    let skipped: String = warnings.iter().map(|w| format!("\n(note: {w})")).collect();
    Err(format!("error: no utility script named {} --- available: {listed}{skipped}", repr_str(name)))
}

/// the script's `injected:` parameters, resolved at call time. A built-in's
/// (web-search's api_key) is merged into its arguments, which reach it only
/// in the request on its stdin; an unresolvable source is "" there (the
/// tool's own missing-key message words it)
fn resolve_injected(script: &TrustedScript) -> Map<String, Value> {
    script.injected.iter().map(|inj| (inj.name.clone(), json!(credential_for(&inj.source).unwrap_or_default()))).collect()
}

/// a curated script's `injected:` values, for the request's own `injected`
/// field (the toolbox writes them on the script's stdin, never its argv). A
/// source that does not resolve is left out: the shared check refuses the
/// call, naming the credential and never a value
fn injected_field(script: &TrustedScript) -> Map<String, Value> {
    script.injected.iter().filter_map(|inj| credential_for(&inj.source).map(|v| (inj.name.clone(), json!(v)))).collect()
}

/// an `injected:` source's value: `credentials/<table>` is the only kind
fn credential_for(source: &str) -> Option<String> {
    match source.split_once('/') {
        Some(("credentials", name)) => config::credential(name),
        _ => None,
    }
}


fn script_name_ok(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// execute a human-curated script: trusted (safe) ones on the host, ungated;
/// untrusted (unsafe) ones inside the sandbox --- or unsandboxed behind an
/// explicit y/N naming the script. `injected:` values go in the request's own
/// field, resolved after validation and display, so they never reach a
/// banner, the gate, the arguments or a log.
pub fn run_script(name: &str, arguments: Option<&Value>, stdin: Option<&Value>, sandboxed: bool, unsafe_: Option<bool>) -> ToolResult {
    let unsafe_ = unsafe_.unwrap_or(sandboxed);
    run_script_via(name, arguments, stdin, sandboxed, if unsafe_ { "run-unsafe-script" } else { "run-safe-script" })
}

/// a reported script: on the host, ungated like a safe one; the toolbox records the run
pub fn run_reported_script(name: &str, arguments: Option<&Value>, stdin: Option<&Value>) -> ToolResult {
    run_script_via(name, arguments, stdin, false, "run-reported-script")
}

/// `run_script` for the runner `tool` that serves the script's tier
fn run_script_via(name: &str, arguments: Option<&Value>, stdin: Option<&Value>, sandboxed: bool, tool: &str) -> ToolResult {
    let unsafe_ = tool == "run-unsafe-script";
    // an unsandboxed-only tool is no script: it runs only as its own tool, never through a runner
    if microprotocol_sandbox::scripts::is_unsandboxed_only(name) {
        return Ok(format!("error: {} is a tool of its own, never a script: call it by its name", repr_str(name)).into());
    }
    // the kind decides the y/N, not the flag alone
    let gated = unsafe_ && microprotocol_sandbox::scripts::needs_human_approval(name, sandboxed);
    script_banner(name, arguments, stdin, tier_word(tool), sandboxed, gated);
    if !script_name_ok(name) {
        return Ok(format!("error: invalid script name {} (letters, digits, dots, dashes, underscores only)", repr_str(name)).into());
    }
    if microprotocol_sandbox::scripts::is_file_primitive(name) {
        return Ok(format!("error: {name} is an attached agent's own tool, never a script").into());
    }
    let parsed = match parsed_script_arguments(arguments) {
        Ok(p) => p,
        Err(e) => return Ok(e.into()),
    };
    let stdin = match stdin {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Ok("error: `stdin` must be a string".to_string().into()),
    };
    let script = match find_script_for(name, tool) {
        Ok(s) => s,
        Err(e) => return Ok(e.into()),
    };
    // the checks the toolbox makes too: an injected name is refused from the
    // model, and so is a call whose credential does not resolve
    let injected = injected_field(&script);
    if let Some(error) = microprotocol_sandbox::scripts::script_call_error(&script, &parsed, stdin.is_some())
        .or_else(|| microprotocol_sandbox::scripts::injected_call_error(&script, &injected)) {
        return Ok(error.into());
    }
    let linked = gated && links::say_links(&parsed);
    // a script whose front matter says `approve: true` asks every call, in any tier, whatever pass is open
    if script.approve || (gated && (linked || !pass_covers(name))) {
        let detail = dumps_indent_unicode(&json!({"name": name, "arguments": parsed, "stdin": stdin}), 2);
        let shown = if parsed.is_empty() { String::new() } else { py_dict(&parsed) };
        let (approved, comment) = if gated {
            gate_unsandboxed(format!("unsandboxed {tool} {name} {shown}").trim(), &detail)?
        } else {
            gate(format!("{tool} {name} {shown}").trim(), &detail)?
        };
        if !approved {
            return Ok(declined("script", &comment).into());
        }
    }
    let mut request = json_map(json!({"name": name, "arguments": parsed, "stdin": stdin}));
    if !script.injected.is_empty() {
        request.insert(microprotocol_sandbox::scripts::INJECTED_FIELD.into(), Value::Object(injected)); // only to a script that declares some
    }
    text(spawn_executor(tool, &request, sandboxed, Some(false), script.timeout))
}

/// Python's str() of a dict --- what the banners show
fn py_dict(map: &Map<String, Value>) -> String {
    repr(&Value::Object(map.clone()))
}

/// the tier word a runner serves: `safe`, `unsafe` or `reported`
fn tier_word(tool: &str) -> &'static str {
    match tool {
        "run-unsafe-script" => "unsafe",
        "run-reported-script" => "reported",
        _ => "safe",
    }
}

fn script_banner(name: &str, arguments: Option<&Value>, stdin: Option<&Value>, tier: &str, sandboxed: bool, gated: bool) {
    let banner = format!("RUN {} SCRIPT", tier.to_uppercase());
    let args_text = match arguments {
        Some(v) if truthy(v) => microprotocol_util::pyfmt::py_str(v),
        _ => String::new(),
    };
    let stdin_mark = if stdin.is_some_and(|s| !s.is_null()) { " <stdin>" } else { "" };
    let banner_args = format!("{args_text}{stdin_mark}").trim().to_string();
    let attention = if gated {
        Attention::Stop
    } else if sandboxed {
        Attention::Plain
    } else {
        Attention::Warn
    };
    let args = if banner_args.is_empty() { name.to_string() } else { format!("{name} {banner_args}") };
    events::emit(events::tool_banner(&banner, args, attention));
    events::emit(Event::Narration {
        text: format!("runs {tier} script{} {} {args_text}",
                      if gated { " (UNSANDBOXED)" } else { "" }, repr_str(name)).trim_end().to_string(),
    });
}

/// the call's `arguments` as a dict, or the error result: absent is {}, and a
/// model-encoded JSON string is accepted
fn parsed_script_arguments(arguments: Option<&Value>) -> Result<Map<String, Value>, String> {
    let parsed;
    let value = match arguments {
        None | Some(Value::Null) => return Ok(Map::new()),
        Some(Value::String(text)) => {
            parsed = serde_json::from_str::<Value>(text).map_err(|e| format!("error: `arguments` is not valid JSON ({})", microprotocol_util::pyjson::json_error(text, e)))?;
            &parsed
        }
        Some(v) => v,
    };
    match value {
        Value::Object(m) => Ok(m.clone()),
        _ => Err("error: `arguments` must be an object mapping argument names to string values".into()),
    }
}

// --- the slash tools' REPL / ask-human ---------------------------------------------------

/// the REPL is live: the slash tools may act on it
static SLASH_LIVE: AtomicBool = AtomicBool::new(false);

pub fn set_slash_live(live: bool) {
    SLASH_LIVE.store(live, Ordering::SeqCst);
}

pub fn ask_human(request: &str) -> ToolResult {
    events::emit(events::tool_banner("ASK", request, Attention::Plain));
    events::emit(Event::Narration { text: format!("asks: {request}") });
    let answer = gates::reply(request).map(ToolOutput::Text).map_err(|_| Interrupted);
    if answer.is_ok() {
        crate::red_alert::human_answered(); // his answer is his own word, which `declare-red-alert` accepts (093434)
    }
    answer
}

/// `ask-yes-no`: the approval gate with the choices yes, no and cancel (item 175819); the answer is the choice's id,
/// then `: TEXT` when the human added text. A plain `y` is yes; a hang-up and any other answer is cancel
pub fn ask_yes_no(question: &str) -> ToolResult {
    use microprotocol::limits::{yes_no_cancel_choices, CANCEL_CHOICE, YES_NO_TOOL};
    events::emit(events::tool_banner("ASK", question, Attention::Plain));
    events::emit(Event::Narration { text: format!("asks: {question}") });
    let (id, comment) = gates::approve_choice(&format!("{YES_NO_TOOL}: {question}"), "", &yes_no_cancel_choices(), "yes",
                                              CANCEL_CHOICE).map_err(|_| Interrupted)?;
    Ok(ToolOutput::Text(if comment.is_empty() { id } else { format!("{id}: {comment}") }))
}

/// the transfer directory names resolve against (for attachment promotion)
pub fn transfer_dir() -> std::path::PathBuf {
    config::cfg().toolbox.transfer_dir.clone()
}

/// test-only stand-ins: the human at the gate, the toolbox binary, and the
/// runner budget (a test cannot wait out the real one)
#[cfg(test)]
pub(crate) mod hooks {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::Interrupted;

    pub type Gate = Box<dyn FnMut(&str, &str) -> Result<(bool, String), Interrupted> + Send>;
    pub static GATE: Mutex<Option<Gate>> = Mutex::new(None);
    /// the human at a `chrome-…` prompt: (command, detail, the read pass host offered: none, a host or
    /// empty for `chrome-tabs`) to the raw answer typed
    pub type ChromeGate = Box<dyn FnMut(&str, &str, Option<&str>) -> Result<String, Interrupted> + Send>;
    pub static CHROME_GATE: Mutex<Option<ChromeGate>> = Mutex::new(None);
    pub static TOOLBOX: Mutex<Option<PathBuf>> = Mutex::new(None);
    /// Some(n): every runner spawn gets n seconds instead of its real budget
    pub static RUNNER_TIMEOUT: Mutex<Option<u64>> = Mutex::new(None);
    /// the real budgets the spawns would have had, in order
    pub static BUDGETS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

    pub fn budget(real: u64) -> u64 {
        BUDGETS.lock().unwrap_or_else(|e| e.into_inner()).push(real);
        RUNNER_TIMEOUT.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or(real)
    }

    pub fn clear() {
        *GATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *CHROME_GATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *TOOLBOX.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *RUNNER_TIMEOUT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        BUDGETS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
pub(crate) mod tests;
