//! The link to the running core: spawn it for the current conversation (a
//! switch or a rename restarts it), configure it, and run its turns ---
//! forwarding its UI events to the front end and answering the toolbox's
//! calls with the harness's tool layer, in the order the core made them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use microprotocol as tp;
use microprotocol::core_wire::{CoreConfig, Load, Ready, Record, Status, Submit, CORE_PROTOCOL};
use microprotocol::entry::Body;
use microprotocol_util::pyfmt::dumps;
use microprotocol_util::sessionlog;
use microprotocol::ui_events::Event as WireEvent;
use serde_json::{json, Map, Value};

use super::cage;
use super::{cold, direct, harness_note, idle, limited, limits, spend, urgent};
use super::toolhost::{self, FromToolbox};
use super::{Core, Session, TurnEnd};
use crate::conversation::{self, rules, system_prompt};
use crate::audit::Outcome;
use crate::tools::is_declined;
use microharness_events::record;
use crate::tools::dispatch::{self, Fail};
use crate::tools::{netproxy, ToolOutput};
use microharness_events::events::{self, Event, Severity, Voice};
use crate::ui::slash_commands;
use microharness_config::{config, exe};

/// the hosts the claude core reaches, through the session proxy: the API. The
/// [toolbox] rules must allow it (the shipped global config does), and must
/// never allow platform.claude.com: a login refresh in the cage revokes the
/// login (fx-microclaude refreshes it outside)
const CLAUDE_HOSTS: [&str; 1] = ["api.anthropic.com"];
/// the model the claude core runs: the bound claude-code provider's `model`
pub(crate) fn claude_model() -> String {
    config::inference::provider().model
}

/// what a running core was started with, which only a restart changes: the
/// claude core's model and effort go on its command line, so a switch to
/// another claude-code provider replaces it; the micro core is configured
/// live. The emergency provider's switch is in it too: a core holds the context it was loaded with, and the two
/// contexts differ (docs/emergency-provider.md), so a switch either way starts it again. The claude core takes its
/// system prompt only at its start, so its agent's role is in its key too: a new role (the `role` command) starts it
/// again, with the role's prompt (135630); the micro core takes a new prompt in `configure`
fn run_key(core: Core) -> String {
    match core {
        Core::Micro => config::inference::emergency_active().unwrap_or_default(),
        Core::Claude => {
            let p = config::inference::provider();
            let role = crate::roles::current().map(|r| format!("|role {r}")).unwrap_or_default();
            format!("{}|{}{role}", p.model, p.anthropic_effort.unwrap_or_default())
        }
    }
}

/// how long a toolbox call waits for its core's `tool_use` before it is
/// served anyway (a core that never announces one must not stall)
const ORDER_GRACE: Duration = Duration::from_millis(500);

enum FromCore {
    Event(Value),
    Gone,
}

struct Link {
    child: Child,
    stdin: ChildStdin,
    conversation: PathBuf,
    core: Core,
    events: mpsc::Receiver<FromCore>,
    /// `run_key` when it started
    key: String,
    /// its `ready` claims `compact-account` (133819): a `compact` may name the account to compact under
    compact_account: bool,
}

static LINK: Mutex<Option<Link>> = Mutex::new(None);
/// the provider changed while a turn held the link: configure once it ends
static RECONFIGURE: AtomicBool = AtomicBool::new(false);
/// the `status` replies owed to a `configure` sent after `ready` (a core that did not claim `deferred-tools`, 113149): the
/// reply answers nobody's request, so it must not end a `Wait::Status` that waits for another request's reply
static OWED_STATUS: AtomicU64 = AtomicU64::new(0);
/// a turn holds the link (its tool calls run slash commands)
static TURNING: AtomicBool = AtomicBool::new(false);

/// the tool calls the running turn has announced (the beacon says how far a cut turn got)
static TURN_TOOL_CALLS: AtomicU64 = AtomicU64::new(0);
/// the toolbox's calls; it outlives any one core
static TOOLBOX: Mutex<Option<mpsc::Receiver<FromToolbox>>> = Mutex::new(None);

fn notice(text: String) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Error, });
}

/// a core's error notice that reads like a provider refusing an image's size
/// earns a hint: which stored attachments look to blame, and `/attachments`
fn refusal_hint(event: &Event) -> Option<String> {
    match event {
        Event::Notice { text, severity: Severity::Error, .. } => conversation::attachments::refusal_hint(text),
        _ => None,
    }
}

/// the core's compaction threshold: its provider's own compact-at-tokens,
/// if the table sets one, else the global one (either core)
pub(crate) fn compact_at(_core: Core) -> i64 {
    config::inference::provider_compact_at().unwrap_or(config::cfg().conversation.compact_at)
}

/// the front ends get the estimate that stands: its percent and size, flagged (175628)
fn emit_estimate() {
    if let Some((percent, tokens)) = super::context_size::estimate() {
        events::emit(Event::ContextStatus { percent, cache_expires_at: idle::cache_expires_at(), tokens: Some(tokens), max_tokens: None, estimate: true });
    }
}

/// the core is ready: what its context holds is estimated before any request is made (175628)
/// - a conversation with a `cache.json`: the input of its last request
/// - one without it: the sum of what every request opens with, and its entries since the last compaction or clear
/// - a new one: the sum
fn open_estimate(link: &Link, status: &Status, messages: usize) {
    use super::context_size;
    context_size::set_overhead(status.overhead_tokens.unwrap_or(0));
    context_size::set_compacts_at(context_size::compacts_at_of(status.compacts_at, compact_at(link.core)));
    let cache = if messages > 0 { cold::read(&link.conversation).map(|l| l.input) } else { None };
    let chars: usize = if messages > 0 && cache.is_none() { record::entries().iter().map(|e| e.to_line().chars().count()).sum() } else { 0 };
    let entries = super::instructions::tokens_of(chars) as i64;
    // a real figure already standing (a core restarted mid-session) is kept
    let Some((tokens, source)) = context_size::opening(status.percent, messages, cache, super::instructions::starting_estimate(), entries) else {
        if status.percent > 0 {
            context_size::real_percent(); // the core's own figure is real: no estimate beside it
        }
        return;
    };
    context_size::set_estimate(tokens, source);
    emit_estimate();
}

/// what the core is told about the session: it reads no config of its own
fn core_config(core: Core) -> CoreConfig {
    let conversation = &config::cfg().conversation;
    let compact_at = compact_at(core);
    // a core that reads no `<instructions>` blocks is given the files in its prompt, as before
    let folds = !super::instructions::reads_blocks();
    let (provider, system) = match core {
        Core::Micro if folds => (Some(config::inference::provider()), super::instructions::folded(rules::build_system_prompt(&config::cfg().system_prompt))),
        Core::Micro => (Some(config::inference::provider()), system_prompt::system()),
        Core::Claude => {
            let base = &config::cfg().system_prompt;
            let mut system = if folds { super::instructions::folded(rules::build_system_prompt(base)) } else { rules::stable_prompt(base) };
            system.push_str("\n\nYour tools come from the MCP server `mica`: a tool these instructions call `read-file` \
                             is `mcp__mica__read-file` to you.\n");
            (None, system)
        }
    };
    // the agent as the `[agent: ...]` line names it, for the core's usage log rows
    // the first `configure` says the `deferred-tools` piece will come (113149); a core that does not claim it in `ready` is sent
    // `configure` again without (`instructions::ready_seen`)
    CoreConfig { provider, system_prompt: system, compact_at, keep_recent: conversation.keep_recent, agent: Some(conversation::env_id()),
                 deferred_tools: super::instructions::says_deferred(core), cache_points: config::inference::tuning().cache_points,
                 compact_instructions: Some(conversation.compact_instructions.clone()).filter(|text| !text.is_empty()) }
}

/// the system prompt last sent to the running core in `configure`: the core keeps it until the next
static SENT_PROMPT: Mutex<Option<String>> = Mutex::new(None);

/// the `configure` message for the core, its system prompt kept for `preamble_hash`
fn configure_message(core: Core) -> Value {
    let config = core_config(core);
    *SENT_PROMPT.lock().expect("prompt lock") = Some(config.system_prompt.clone());
    json!({"type": "configure", "config": config})
}

/// the hash of what opens the core's next request (`cold::hash_preamble`): the prompt the running core was sent, or the
/// one a core started now would be, and the tool list
pub(crate) fn preamble_hash(core: Core) -> String {
    let (prompt, tools) = preamble_parts(core);
    cold::hash_preamble(&prompt, &tools)
}

/// the system prompt and the tool list that open the core's next request (see `preamble_hash`)
pub(crate) fn preamble_parts(core: Core) -> (String, Vec<Value>) {
    // the turn's `push_tools` would apply it: applied first, the hash is of the list the turn sends (the push sends the
    // whole list either way)
    crate::mcp::apply_pending();
    let running = LINK.lock().expect("link lock").as_ref().is_some_and(|l| l.core == core && l.key == run_key(core));
    let sent = running.then(|| SENT_PROMPT.lock().expect("prompt lock").clone()).flatten();
    (sent.unwrap_or_else(|| core_config(core).system_prompt), toolhost::mcp_tools())
}

/// the core's command line: the protocol's common flags, then its own
fn core_command(core: Core, path: &Path, socket: &Path, token: &str) -> Result<Command, String> {
    let bin = exe::sibling(core.bin()).ok_or(format!("{} is not installed beside {} --- install the {} core", core.bin(),
                                                     tp::AGENT_BIN, core.name()))?;
    let mut cmd = match core {
        Core::Micro => micro_command(&bin, path, socket)?,
        // fx-microclaude cages Claude Code itself
        Core::Claude => Command::new(&bin),
    };
    exe::own_process_group(&mut cmd).args(["--conversation", &path.to_string_lossy(), "--socket", &socket.to_string_lossy()])
        .env(tp::TOOLBOX_TOKEN_ENV, token)
        .envs(conversation::env_vars());
    crate::logging::apply(&mut cmd); // its log's level and agent (and the relay's, which fx-microclaude passes on)
    if core == Core::Claude {
        // Claude's only network is the session proxy's core listener, whose rules are the providers' hosts and [harness] rules
        let port = netproxy::cores_port().ok_or(format!(
            "no session proxy is running --- the claude core's only network is the session proxy, which reaches {}",
            CLAUDE_HOSTS[0]))?;
        for host in CLAUDE_HOSTS {
            netproxy::quiet_host(host, None); // one report per API request would drown out the tools'
        }
        let relay = exe::sibling(tp::NANOMCP_BIN).ok_or(format!("{} is not installed --- install the claude core",
                                                                 tp::NANOMCP_BIN))?;
        // Claude's working dir lives with the microspace, empty: no CLAUDE.md to pick up
        let cwd = microharness_config::config::cfg().microspace_dotdir.join("claude").join("work");
        std::fs::create_dir_all(&cwd).map_err(|e| format!("cannot create {}: {e}", cwd.display()))?;
        cmd.args(["--relay", &relay.to_string_lossy(), "--proxy-port", &port.to_string(), "--cwd", &cwd.to_string_lossy()]);
        cmd.args(["--model", &claude_model()]);
        let provider = config::inference::provider();
        let effort = provider.anthropic_effort
            .ok_or(format!("the provider {} has no effort --- set effort in its [inference.providers] table", provider.name))?;
        cmd.args(["--effort", &effort]);
    }
    Ok(cmd)
}

/// the micro core in its seatbelt, as Claude Code runs in fx-microclaude's:
/// its only network is the session proxy's core listener, so it is refused
/// without a proxy. A provider host the core listener's rules lack (an
/// api-url of a provider added since the session began, say) is the proxy's
/// to refuse, naming the list to change (the core reports it as an api
/// error), as for Claude
fn micro_command(bin: &Path, path: &Path, socket: &Path) -> Result<Command, String> {
    let provider = config::inference::provider();
    if cage::is_unix_endpoint(&provider) {
        return cage::unix_endpoint_command(bin, &provider); // no host, no proxy: the tests' fake model on a socket
    }
    let host = follow_provider()?;
    let port = netproxy::cores_port().ok_or(format!(
        "no session proxy is running --- the micro core's only network is the session proxy, which reaches {host}"))?;
    let profile = cage::profile(bin, socket, path, port)?;
    Ok(cage::command(bin, &profile, port))
}

/// the micro core's provider host, its reports quieted as the claude core's
/// API host is
fn follow_provider() -> Result<String, String> {
    let provider = config::inference::provider();
    if cage::is_unix_endpoint(&provider) {
        return Ok(provider.api_url); // a socket has no host to quiet
    }
    let (host, port) = cage::provider_endpoint(&provider)?;
    netproxy::quiet_host(&host, Some(port));
    Ok(host)
}

/// make sure a core runs for the current conversation, with the toolbox it
/// needs. Some(N) when it started one: the conversation's resumed messages
pub fn ensure(session: &mut Session) -> Result<Option<usize>, String> {
    let path = conversation::current_path();
    let core = super::current();
    {
        let mut link = LINK.lock().expect("link lock");
        if link.as_ref().is_some_and(|l| l.conversation == path && l.core == core && l.key == run_key(core)) {
            return Ok(None);
        }
        if let Some(old) = link.take() {
            let started_at = old.conversation.clone();
            close(old);
            // a rename moved the conversation under a running core, which wrote its session file back at the old name
            // when its turn ended: with the core gone, that directory is a ghost
            conversation::remove_ghost(&started_at);
        }
    }
    let agent = conversation::env_id();
    if toolhost::running() && toolhost::conversation().as_deref() != Some(agent.as_str()) && !toolhost::follow_rename(&agent) {
        crate::tools::chrome::end_session(); // the Chrome session belongs to the conversation
        toolhost::stop(); // its tools' environment names the conversation: a new one gets a new toolbox
    }
    if !toolhost::running() {
        let (tx, rx) = mpsc::channel();
        toolhost::start(tx)?;
        *TOOLBOX.lock().expect("toolbox lock") = Some(rx);
        // the MCP servers (when [mcp] has any): sent once, waited for, so the first tool list has them
        crate::mcp::connect(toolhost::protocol().unwrap_or(0), crate::mcp::CONNECT_WAIT);
    }
    let (socket, token) = toolhost::endpoint().ok_or("the toolbox is not running")?;
    let mut child = core_command(core, &path, &socket, &token)?
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("could not start {}: {e}", core.bin()))?;
    let stdin = child.stdin.take().ok_or("core stdin")?;
    let stdout = child.stdout.take().ok_or("core stdout")?;
    let stderr = child.stderr.take().ok_or("core stderr")?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("fx-core-reader".into()).spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<Value>(&line) {
                if tx.send(FromCore::Event(event)).is_err() {
                    return;
                }
            }
        }
        let _ = tx.send(FromCore::Gone);
    }).map_err(|e| e.to_string())?;
    let name = core.bin();
    std::thread::spawn(move || {
        // to its end, whatever the bytes: a reader that stopped at a line that is not UTF-8
        // would close the pipe on a core that lives, and its next write would fail with EPIPE
        exe::read_lines_raw(BufReader::new(stderr), |line| {
            let text = String::from_utf8_lossy(line);
            let text = text.trim_end_matches(['\n', '\r']);
            sessionlog::log("core-stderr", json!({"core": name, "text": clipped(text, STDERR_LOG_BYTES), "bytes": text.len()}));
        });
    });
    super::instructions::core_starting();
    let mut link = Link { child, stdin, conversation: path, core, events: rx, key: run_key(core), compact_account: false };
    let load = serde_json::to_value(Load { entries: record::entries_for_send(config::inference::emergency_active().is_some()) }).map_err(|e| e.to_string())?;
    if !send(&mut link, &load) || !send(&mut link, &configure_message(core)) {
        tracing::error!(target: "core", "{name} exited at startup{}", exit_status(&mut link));
        close(link);
        return Err(format!("{name} exited at startup"));
    }
    match pump(&mut link, session, Wait::Ready) {
        Pumped::Ready(messages) => {
            sessionlog::log_at(sessionlog::Level::Info, "core", json!({"core": core.name(), "conversation": conversation::file_name(&link.conversation)}));
            tracing::info!(target: "core", "{name} started, pid {}", link.child.id());
            conversation::in_context::core_started();
            cold::core_started();
            conversation::reread::core_started();
            *LINK.lock().expect("link lock") = Some(link);
            Ok(Some(messages))
        }
        Pumped::Gone(e) => {
            close(link);
            Err(e)
        }
        _ => {
            close(link);
            Err(format!("{name} did not start"))
        }
    }
}

/// the most of a core's stderr line the log keeps: a traceback can run long
const STDERR_LOG_BYTES: usize = 2048;

/// the start of `text`, at most `max` bytes, cut on a character boundary
pub(crate) fn clipped(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// how a core that is gone ended, for its error line: ` (exit status 1)`, or nothing while it is still being reaped
fn exit_status(link: &mut Link) -> String {
    match link.child.try_wait() {
        Ok(Some(status)) => format!(" ({status})"),
        _ => String::new(),
    }
}

/// a core that went without being asked: an error line, then `Pumped::Gone`
fn gone(link: &mut Link) -> Pumped {
    let bin = link.core.bin();
    tracing::error!(target: "core", "{bin} exited unexpectedly, pid {}{}", link.child.id(), exit_status(link));
    Pumped::Gone(format!("{bin} exited"))
}

fn close(link: Link) {
    let Link { child, stdin, .. } = link;
    tracing::info!(target: "core", "core stopping, pid {}", child.id());
    drop(stdin); // EOF: the core exits
    // not planned: a core that failed to start, or went (`gone` has logged the error)
    for ended in exe::reap_together(vec![child], Duration::from_secs(5)) {
        log_stopped("core", &ended, false);
    }
}

pub fn stop() {
    if let Some(child) = begin_stop() {
        for ended in exe::reap_together(vec![child], Duration::from_secs(5)) {
            log_stopped("core", &ended, true);
        }
    }
}

/// the line for a child the harness stopped (`what`: `core`, `fx-microtoolbox`, `fx-microproxy`): how it ended, and,
/// when it did not end cleanly, why: killed after the wait, or (`planned`: the harness meant to stop it) a non-zero
/// status that is expected, with where its reason is
pub(crate) fn stopped_line(what: &str, ended: &exe::Ended, planned: bool) -> String {
    let clean = !ended.killed && ended.status.is_some_and(|s| s.success());
    let after = if clean || !(ended.killed || planned) { "" }
                else if ended.killed { ": it did not end within the wait after its input closed" }
                else { ": after a planned stop (its input closed), so expected; its own log says why" };
    format!("{what} stopped, pid {}, {ended}{after}", ended.pid)
}

/// log a stopped child under its own target: info, or a warning when it had to be killed
pub(crate) fn log_stopped(what: &str, ended: &exe::Ended, planned: bool) {
    let line = stopped_line(what, ended, planned);
    match (what, ended.killed) {
        ("fx-microtoolbox", true) => tracing::warn!(target: "toolbox", "{line}"),
        ("fx-microtoolbox", false) => tracing::info!(target: "toolbox", "{line}"),
        ("fx-microproxy", true) => tracing::warn!(target: "proxy", "{line}"),
        ("fx-microproxy", false) => tracing::info!(target: "proxy", "{line}"),
        (_, true) => tracing::warn!(target: "core", "{line}"),
        (_, false) => tracing::info!(target: "core", "{line}"),
    }
}

/// the first half of `stop`: the core told to end (its stdin closed), not yet
/// waited for, so a caller can stop several together (`cores::stop`). The toolbox's receiver is kept: the
/// toolbox outlives the core (a cold Clear restarts the core in the same conversation), and `ensure` replaces
/// the receiver whenever it starts a toolbox of its own
pub fn begin_stop() -> Option<std::process::Child> {
    let link = LINK.lock().expect("link lock").take();
    let Link { child, stdin, .. } = link?;
    tracing::info!(target: "core", "core stopping, pid {}", child.id());
    drop(stdin);
    Some(child)
}

fn send(link: &mut Link, message: &Value) -> bool {
    writeln!(link.stdin, "{}", dumps(message)).and_then(|_| link.stdin.flush()).is_ok()
}

/// what `pump` waits for
#[derive(PartialEq, Eq)]
enum Wait {
    Ready,
    Status,
    /// a turn (or a compaction): ^C interrupts it
    TurnEnd,
}

enum Pumped {
    Ready(usize),
    Status,
    /// the outcome, and the usage limit that stopped the turn (`turn_end.limit`), if one did
    TurnEnd(String, Option<tp::limits::Limit>),
    Gone(String),
}

/// how long an announced `tool_use` may wait for its `call` before the pump says so: a call that never
/// arrives leaves the core waiting for ever (the toolbox has no timeout)
const CALL_STALL: Duration = Duration::from_secs(20);

/// the `tool_use` ids announced whose `call` has not come yet, by when each was announced
#[derive(Default)]
struct Waiting {
    announced: HashMap<String, Instant>,
    /// calls made already (one can arrive before its `tool_use`)
    called: HashSet<String>,
}

impl Waiting {
    fn announced(&mut self, id: &str, at: Instant) {
        if !id.is_empty() && !self.called.contains(id) {
            self.announced.insert(id.to_string(), at);
        }
    }

    /// a call came; with no id (the core could not name its tool use) it answers the one waiting longest
    fn called(&mut self, id: &str) {
        if id.is_empty() {
            let oldest = self.announced.iter().min_by_key(|(_, at)| **at).map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.announced.remove(&oldest);
            }
            return;
        }
        self.announced.remove(id);
        self.called.insert(id.to_string());
    }

    /// the ids that have waited `limit` or more, taken out so each is reported once. While `busy` (calls
    /// queued or running, which the core may be waiting on before it makes the next) nothing is late, and the
    /// clocks start again
    fn stalled(&mut self, now: Instant, busy: bool, limit: Duration) -> Vec<String> {
        if busy {
            self.announced.values_mut().for_each(|at| *at = now);
            return Vec::new();
        }
        let mut late: Vec<String> = self.announced.iter().filter(|(_, at)| now.duration_since(**at) >= limit).map(|(id, _)| id.clone()).collect();
        late.sort();
        late.iter().for_each(|id| {
            self.announced.remove(id);
        });
        late
    }
}

/// whether a core's `tool_use` of this name is served through the toolbox: the API core names its tools plainly
/// (`read-file`), the claude core `mcp__mica__...`; the tools Claude Code serves itself (`ToolSearch`) and other
/// MCP servers' tools never make a toolbox call, so waiting for one would be a false alarm
fn through_toolbox(name: &str) -> bool {
    name.is_empty() || name.starts_with("mcp__mica__") || name.starts_with(|c: char| c.is_ascii_lowercase()) && !name.starts_with("mcp__")
}

/// say that these announced tool calls never reached the harness
fn report_stalled(ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    sessionlog::log_at(sessionlog::Level::Warning, "tool-call-stalled", json!({"tool_use": ids, "after_secs": CALL_STALL.as_secs()}));
    events::emit(Event::Notice {
        text: format!("[a tool call has not reached MICA in {} s ({}): the toolbox's channel may be broken; ^C ends the turn]",
                      CALL_STALL.as_secs(), ids.join(", ")),
        voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning,
    });
}

/// serve the core until `wait` arrives: its UI events go to the front end,
/// the toolbox's calls through the tool layer, ^C to the core
fn pump(link: &mut Link, session: &mut Session, wait: Wait) -> Pumped {
    let toolbox = TOOLBOX.lock().expect("toolbox lock").take();
    let pumped = pump_with(link, session, &wait, toolbox.as_ref());
    super::compacting::end(); // a compaction whose close was missed ends with its request
    if let Some(toolbox) = toolbox {
        *TOOLBOX.lock().expect("toolbox lock") = Some(toolbox);
    }
    pumped
}

/// the log line of a compaction: the tokens before and after, as plain numbers (`?` for one the core did not report)
pub(crate) fn compacted_line(pre_tokens: Option<i64>, post_tokens: Option<i64>, kept: usize) -> String {
    let tokens = |n: Option<i64>| n.map_or("?".to_string(), |n| n.to_string());
    format!("compacted: {} to {} tokens, {kept} kept", tokens(pre_tokens), tokens(post_tokens))
}

/// the session log's record of a compaction the core reported: its tokens
/// before and after, and whether the model had already answered in the
/// running turn (`mid_turn`), so the cost of long turns can be measured; and the usage of the request that
/// wrote the summary (`usage`, the usage event's field names), when the core reported it
pub(crate) fn compacted_fields(core: &str, mid_turn: bool, kept: usize, pre_tokens: Option<i64>, post_tokens: Option<i64>,
                               usage: Option<&tp::core_wire::CompactionUsage>) -> Value {
    let mut fields = json!({"core": core, "mid_turn": mid_turn, "kept": kept, "pre_tokens": pre_tokens, "post_tokens": post_tokens});
    if let Some(usage) = usage.and_then(|u| serde_json::to_value(u).ok()) {
        fields["usage"] = usage;
    }
    fields
}

/// the figures of a `usage` event as the object an `assistant` entry carries (`usage`): the fields the
/// provider reported, named as on the wire, and None for an event that is no usage or reported nothing
pub(crate) fn usage_object(event: &Event) -> Option<Value> {
    let Event::Usage { input, cache_read, cache_created, cached, output, reasoning, latency_ms, ttft_ms } = event else { return None };
    let fields = [("input", input), ("cache_read", cache_read), ("cache_created", cache_created), ("cached", cached),
                  ("output", output), ("reasoning", reasoning), ("latency_ms", latency_ms), ("ttft_ms", ttft_ms)];
    let object: serde_json::Map<String, Value> = fields.into_iter().filter_map(|(k, v)| v.map(|v| (k.to_string(), json!(v)))).collect();
    (!object.is_empty()).then_some(Value::Object(object))
}

/// the entry as the record keeps it: an `assistant` reply carries the usage of the request that made it (the
/// core sends the `usage` event just before it files the reply), so a replay can show it as the live turn did
pub(crate) fn with_usage(mut entry: tp::entry::Entry, usage: Option<Value>) -> tp::entry::Entry {
    if let (Some(usage), true) = (usage, entry.kind() == tp::entry::KIND_ASSISTANT) {
        entry.0.insert("usage".into(), usage);
    }
    entry
}

/// a `tool_call` entry marked with where its call runs (`sandboxed`), from the `normalise` that serves the
/// call: a call it refuses ran nowhere, so `true`; any other entry as it came
fn with_where_it_runs(entry: tp::entry::Entry) -> tp::entry::Entry {
    match entry.body() {
        Body::ToolCall { tool, arguments, .. } => {
            let sandboxed = dispatch::normalise(&tool, &arguments).map_or(true, |n| n.sandboxed());
            entry.with_sandboxed(sandboxed)
        }
        _ => entry,
    }
}

fn pump_with(link: &mut Link, session: &mut Session, wait: &Wait, toolbox: Option<&mpsc::Receiver<FromToolbox>>) -> Pumped {
    let mut interrupting = false;
    // the latest request's usage, until the reply it made is filed
    let mut usage: Option<Value> = None;
    // the model has answered (a reply, a tool call or a result is in) in this pump: a compaction now is mid-turn
    let mut replied = false;
    let mut announced: HashSet<String> = HashSet::new();
    let mut waiting = Waiting::default();
    let mut queued: VecDeque<(Value, Instant)> = VecDeque::new();
    loop {
        // a ^C while shell calls run is theirs: each stops its command and answers that it was
        // interrupted, as a call served here alone would (they leave the flag for each other)
        if *wait == Wait::TurnEnd && !interrupting && !shell_calls_in_flight() && microprotocol_util::take_abort() {
            interrupting = send(link, &json!({"type": "interrupt"}));
        }
        // a stop pending that the model ignores (a second refused call): the turn is cut, once no call is in flight
        if *wait == Wait::TurnEnd && !interrupting && !calls_in_flight() && super::stop_pending::backstop() {
            interrupting = send(link, &json!({"type": "interrupt"}));
        }
        while let Some(message) = toolbox.and_then(|t| t.try_recv().ok()) {
            match message {
                FromToolbox::Message(m) => match m["type"].as_str().unwrap_or("") {
                    "call" => {
                        waiting.called(m["call_id"].as_str().unwrap_or(""));
                        queued.push_back((m, Instant::now()));
                    }
                    "cancel" => queued.retain(|(q, _)| q["id"] != m["id"]),
                    _ => {}
                },
                FromToolbox::Gone => {
                    tracing::error!(target: "toolbox", "{} exited unexpectedly: tools are unavailable", tp::TOOLBOX_BIN);
                    notice(format!("[{} exited --- tools are unavailable]", tp::TOOLBOX_BIN));
                }
            }
        }
        // the calls in the order the core made them: each waits for its tool_use
        while let Some((call, since)) = queued.front() {
            let id = call["call_id"].as_str().unwrap_or("");
            if !(id.is_empty() || announced.contains(id) || since.elapsed() >= ORDER_GRACE) {
                break;
            }
            let kind = OneCall::kind(call, crate::tools::shells::offered());
            let next = next_step(&kind, &FLIGHT.lock().unwrap_or_else(|e| e.into_inner()));
            if next == Step::Wait {
                break;
            }
            let (call, _) = queued.pop_front().expect("front exists");
            match (next, kind) {
                (Step::Spawn, Kind::Shell(shell)) => spawn_beside(&call, Slot::Shell(shell)),
                (Step::Spawn, _) => spawn_beside(&call, Slot::Read),
                _ => serve_call(link, session, &call),
            }
        }
        report_stalled(&waiting.stalled(Instant::now(), !queued.is_empty() || calls_in_flight(), CALL_STALL));
        let event = match link.events.recv_timeout(Duration::from_millis(20)) {
            Ok(FromCore::Event(event)) => event,
            Ok(FromCore::Gone) | Err(mpsc::RecvTimeoutError::Disconnected) => return gone(link),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        if let Some(message) = Record::from_line(&event) {
            match message {
                Record::Entry { entry } => {
                    replied |= matches!(entry.kind(), tp::entry::KIND_ASSISTANT | tp::entry::KIND_TOOL_CALL | tp::entry::KIND_TOOL_RESULT);
                    let taken = if entry.kind() == tp::entry::KIND_ASSISTANT { usage.take() } else { None };
                    if entry.kind() == tp::entry::KIND_TOOL_RESULT {
                        super::instructions::on_tool_result(&entry); // did a re-sent set reach the model?
                    }
                    // a direct call's result gets its card and `direct`, and queues its copy for the next turn
                    if let Some(written) = record::append(direct::on_entry(with_usage(with_where_it_runs(entry), taken))) {
                        direct::filed(&written);
                    }
                }
                Record::Retract { kind, reason } => {
                    if kind == microprotocol::entry::KIND_USER {
                        resend_session_line(); // it may have gone with the message
                        crate::place::forget_shown(); // and so may the place's line
                        direct::withdrawn(); // the copies it carried wait for the next turn again
                    }
                    conversation::replay::retract(&kind, &reason);
                }
                Record::Compacted { summary, kept, pre_tokens, post_tokens, usage: compaction_usage } => {
                    sessionlog::log_at(sessionlog::Level::Info, "compacted", compacted_fields(link.core.name(), replied && *wait == Wait::TurnEnd, kept, pre_tokens, post_tokens, compaction_usage.as_ref()));
                    tracing::info!(target: "core", "{}", compacted_line(pre_tokens, post_tokens, kept));
                    super::usage_line::on_compaction(&link.conversation, compaction_usage.as_ref()); // the summarising call's `usage` line; the next call is after-compaction
                    direct::keep(); // the copies waiting for the next turn outlive the old segment
                    if replied && *wait == Wait::TurnEnd && super::instructions::reads_blocks() {
                        super::instructions::compacted_mid_turn(); // the summary replaced the blocks: the next result re-sends them
                    }
                    record::compacted_with_usage(&summary, link.core.name(), kept, pre_tokens, post_tokens, compaction_usage.clone());
                    // the compacted context is new: its size is the core's `post_tokens`, else the opening sum and the summary (175628)
                    let (guess, source) = super::context_size::compacted(post_tokens.as_ref().copied(), super::instructions::starting_estimate(),
                                                                        super::instructions::tokens_of(summary.chars().count()) as i64);
                    super::context_size::set_estimate(guess, source);
                    emit_estimate();
                    if record::on_emergency_provider() {
                        idle::forget(&link.conversation); // the emergency context is new too: no cache.json of the old
                    }
                    crate::place::forget_shown(); // the earlier place line went into the summary
                    super::compacting::end();
                }
            }
            continue;
        }
        let status = |event: &Value| serde_json::from_value::<Status>(event["status"].clone()).ok();
        match event["type"].as_str().unwrap_or("") {
            "ui" => {
                let mut wire = serde_json::from_value::<WireEvent>(event["event"].clone()).ok();
                if let Some(WireEvent::UsageLimits(limits)) = &mut wire {
                    let Some(kept) = limits::seen(limits) else {
                        continue; // older than the figures kept: already superseded
                    };
                    *limits = kept; // as it went into the file: a windows-only figure carries a status still in force
                    idle::usage_limits(limits);
                }
                if let Some(WireEvent::UsageSpend(spend)) = &wire {
                    if !spend::seen(spend) {
                        continue; // older than the figures kept: already superseded
                    }
                }
                if let Some(mut event) = wire.and_then(events::from_wire) {
                    super::compacting::observe(&mut event); // a compaction in a turn: the title's step
                    if let Event::Usage { input, cache_read, cache_created, output, latency_ms, .. } = &event {
                        super::prompt_frame::on_usage(*input); // the first call after the whole set went out: the `prompt-frame` line
                        // the call's own `usage` line, with its cause: before `cold::usage` rewrites cache.json (112327)
                        super::usage_line::on_usage(&link.conversation, link.core, *input, *cache_read, *cache_created, *output, *latency_ms);
                        // before `usage`, which rewrites cache.json: the start's gap is read from the old one
                        cold::start_usage(&link.conversation, link.core, *input, *cache_read, *cache_created);
                        cold::usage(&link.conversation, *input, *cache_read, *cache_created); // kept in cache.json, checked against the guess
                    }
                    if matches!(event, Event::Usage { .. }) {
                        idle::request_seen(&link.conversation); // an API request: the cache is warm again
                        usage = usage_object(&event);
                    }
                    let hint = refusal_hint(&event);
                    // the request's whole input: the context's size for the warning (075216)
                    let sized = if let Event::Usage { input: Some(input), .. } = &event { Some(*input) } else { None };
                    events::emit(event);
                    if let Some(input) = sized {
                        super::context_size::record(input);
                        events::emit(Event::ContextStatus { percent: None, cache_expires_at: None, tokens: super::context_size::tokens(), max_tokens: super::context_size::max_tokens(), estimate: false });
                    }
                    if let Some(text) = hint {
                        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false,
                                                     severity: Severity::Warning });
                    }
                }
            }
            "tool_use" => {
                TURN_TOOL_CALLS.fetch_add(1, Ordering::SeqCst);
                let id = event["id"].as_str().unwrap_or("");
                if through_toolbox(event["name"].as_str().unwrap_or("")) {
                    waiting.announced(id, Instant::now());
                }
                announced.insert(id.to_string());
            }
            "ready" => {
                if let Some(refusal) = protocol_refusal(link.core.bin(), &event) {
                    return Pumped::Gone(refusal);
                }
                link.compact_account = Ready::from_line(&event).is_some_and(|r| r.claims(microprotocol::core_wire::FEATURE_COMPACT_ACCOUNT));
                if super::instructions::ready_seen(link.core, &event) {
                    // the core does not read blocks: it has the stable prompt, so it is sent the whole one, folded; or it does
                    // not claim `deferred-tools`, and is told no piece is coming
                    // (its `status` reply arrives later, and is taken by whichever pump runs next)
                    let _ = send(link, &configure_message(link.core));
                    // the micro core answers a configure after its ready with a `status`
                    if link.core == Core::Micro {
                        OWED_STATUS.store(1, Ordering::SeqCst);
                    }
                } else {
                    OWED_STATUS.store(0, Ordering::SeqCst);
                }
                session.status = status(&event).unwrap_or_default();
                open_estimate(link, &session.status, event["messages"].as_u64().unwrap_or(0) as usize);
                if *wait == Wait::Ready {
                    return Pumped::Ready(event["messages"].as_u64().unwrap_or(0) as usize);
                }
            }
            "status" => {
                // the reply to the configure sent after `ready` (a core without `deferred-tools`): the `ready` line's status
                // stands, and the reply is no report and no answer to a request that waits
                if OWED_STATUS.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                    continue;
                }
                session.status = status(&event).unwrap_or_default();
                // the percentage moves mid-turn (fx-microprotocol 1.103.0): once per report
                if let Some(at) = session.status.compacts_at {
                    super::context_size::set_compacts_at(at);
                }
                // a core's 0% before any call (it answers every configure and append) leaves the estimate standing (175628)
                if session.status.percent == 0 && super::context_size::estimate().is_some() {
                    emit_estimate();
                } else {
                    super::context_size::real_percent();
                    events::emit(Event::ContextStatus { percent: Some(session.status.percent), cache_expires_at: idle::cache_expires_at(), tokens: None, max_tokens: None, estimate: false });
                }
                if *wait == Wait::Status {
                    return Pumped::Status;
                }
            }
            "turn_end" => {
                session.status = status(&event).unwrap_or_default();
                if session.status.percent > 0 {
                    super::context_size::real_percent(); // a real figure ends the estimate (175628)
                }
                if *wait == Wait::TurnEnd {
                    let limit = event.get("limit").and_then(|l| serde_json::from_value::<tp::limits::Limit>(l.clone()).ok());
                    let outcome = event["outcome"].as_str().unwrap_or("failed").to_string();
                    if outcome == "failed" && limit.is_none() {
                        // the request's own error is the core's to log, and the session log's
                        tracing::warn!(target: "core", "{} ended a turn as failed", link.core.bin());
                    }
                    return Pumped::TurnEnd(outcome, limit);
                }
            }
            "fatal" => {
                let error = event["error"].as_str().unwrap_or("the core failed").to_string();
                tracing::error!(target: "core", "{} failed: {error}", link.core.bin());
                return Pumped::Gone(error);
            }
            _ => {}
        }
    }
}

/// a core whose `ready` names another core protocol, or does not read as a
/// `ready` at all (one without `protocol`), is refused rather than run on a
/// wire it may not speak
pub fn protocol_refusal(bin: &str, ready: &Value) -> Option<String> {
    let ready = Ready::from_line(ready);
    if ready.as_ref().is_some_and(|r| r.speaks_this_protocol()) {
        return None;
    }
    let theirs = ready.as_ref().map_or("no core protocol this harness can read".to_string(), |r| format!("core protocol {}", r.protocol));
    Some(format!("{bin} speaks {theirs}, and this harness speaks {CORE_PROTOCOL} --- reinstall {bin} from its repo \
                  (its install-binaries script), or this harness from its own, so the two match"))
}

/// one toolbox call through the harness's tool layer (banners, gates,
/// credentials); the result goes back as MCP content, with the attachment
/// names for the micro core and the images inline for the claude core
fn serve_call(link: &mut Link, session: &mut Session, call: &Value) {
    let one = OneCall::logged(call);
    toolhost::set_current_call(one.id);
    record::set_call_id(one.call_id.as_str().unwrap_or(""));
    microharness_events::audit::serving(&one.name, one.call_id.as_str().unwrap_or(""));
    /// the call's marks come off when it is done, even by a panic in the tool: a stale id must never ride on
    /// another call's approval
    struct Serving;
    impl Drop for Serving {
        fn drop(&mut self) {
            toolhost::set_current_call(0);
            record::set_call_id("");
            microharness_events::audit::served();
        }
    }
    let serving = Serving;
    let result = events::with_call(&one.wire_call, &one.name, &one.args, one.sandboxed, || one.run(Some(session)));
    drop(serving);
    let content = one.finish(result);
    if slash_commands::has_deferred() {
        // the conversation changes once the turn's results are in; the yield goes BEFORE the
        // result, or the core can take the result, start its next request, and only then read it
        send(link, &json!({"type": "yield"}));
    }
    toolhost::send(&content);
}

/// the most read-only calls served at once
const MAX_WORKERS: usize = 4;

/// the calls running on worker threads now: a call of neither kind waits for both to reach
/// zero (the barrier), so a write never overlaps a read or a shell command
static FLIGHT: Mutex<Flight> = Mutex::new(Flight { reads: 0, shells: Vec::new() });

#[derive(Debug, Default)]
struct Flight {
    /// the read-only calls
    reads:  usize,
    /// the sandboxed `run-shell` calls, each with the shell it names (none: the harness chooses)
    shells: Vec<Option<String>>,
}

fn shell_calls_in_flight() -> bool {
    !FLIGHT.lock().unwrap_or_else(|e| e.into_inner()).shells.is_empty()
}

/// a call is running on a worker thread
fn calls_in_flight() -> bool {
    let flight = FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
    flight.reads > 0 || !flight.shells.is_empty()
}

/// what a call is to the schedule
#[derive(Debug, PartialEq)]
enum Kind {
    /// a call of `toolhost::READ_ONLY_TOOLS`: runs beside the reads
    Read,
    /// a sandboxed `run-shell`, when the harness runs the shells: runs beside others of its kind,
    /// each in a shell of its own, and never beside a read
    Shell(Option<String>),
    /// anything else: alone
    Barrier,
}

/// a worker's place in `FLIGHT`
enum Slot {
    Read,
    Shell(Option<String>),
}

/// what to do with the call at the front of the queue
#[derive(Debug, PartialEq)]
enum Step {
    /// on a worker thread, beside the reads already running
    Spawn,
    /// here, alone
    Serve,
    /// not yet
    Wait,
}

/// the schedule: a read-only call runs beside the other reads, up to `MAX_WORKERS`; a sandboxed
/// `run-shell` beside the other shell calls, up to the harness's sandboxed shells, none of them
/// naming a shell another names; any other call waits until none is in flight (the barrier), then
/// runs alone, so a write never overlaps a read or a shell command, and a read waits for the
/// shell calls in flight. The queue is in order, so a call behind a waiting one waits too
fn next_step(kind: &Kind, flight: &Flight) -> Step {
    match kind {
        Kind::Read if flight.shells.is_empty() && flight.reads < MAX_WORKERS => Step::Spawn,
        Kind::Shell(shell) if flight.reads == 0 && flight.shells.len() < tp::shell::MAX_SANDBOXED
            && !shell.as_ref().is_some_and(|s| flight.shells.iter().flatten().any(|f| f == s)) => Step::Spawn,
        Kind::Barrier if flight.reads == 0 && flight.shells.is_empty() => Step::Serve,
        _ => Step::Wait,
    }
}

/// a toolbox call, with its fields read out
#[derive(Clone)]
struct OneCall {
    id:        u64,
    /// the tool it runs, by its base name (`dispatch::normalise`): an old twin name resolved
    name:      String,
    /// its arguments, `unsandboxed` taken out
    args:      Map<String, Value>,
    /// whether it runs on the host: the one value the gate, the audit, the banner and the rest read (false for
    /// a refused call, which ran nowhere)
    unsandboxed: bool,
    /// where it runs, for the audit and the banner (`Normal::sandboxed`: a moved tool runs outside the sandbox without
    /// `unsandboxed`); true for a refused call
    sandboxed: bool,
    /// the call's result when it could not be made plain (a bad `unsandboxed`): nothing runs
    refused:   Option<String>,
    call_id:   Value,
    wire_call: String,
    /// when the call was read off the wire, for the audit entry's `duration_ms`
    started:   crate::wall_instant::WallInstant,
    /// the call asked for direct output: the human gets its card, the model a note (cores::direct)
    direct:    bool,
    /// a pending stop refused the call (`cores::stop_pending`): its result is that text, with no stop note after it
    stopped:   std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl OneCall {
    /// read the call out and log it
    fn logged(call: &Value) -> OneCall {
        let call_id = call["call_id"].clone();
        let called = call["tool"].as_str().unwrap_or("").to_string();
        let given = call["args"].as_object().cloned().unwrap_or_default();
        // its size, never its arguments: they carry what the agent wrote
        sessionlog::log("tool-call", json!({"tool": called, "call_id": call_id, "bytes": Value::Object(given.clone()).to_string().len()}));
        let (name, args, unsandboxed, sandboxed, refused) = match dispatch::normalise(&called, &given) {
            Ok(n) => {
                let sandboxed = n.sandboxed();
                (n.tool, n.args, n.unsandboxed, sandboxed, None)
            }
            Err(refusal) => (called, given, false, true, Some(refusal)),
        };
        OneCall {
            id: call["id"].as_u64().unwrap_or(0),
            name,
            args,
            unsandboxed,
            sandboxed,
            refused,
            wire_call: super::output::call_id(call_id.as_str().unwrap_or("")),
            call_id,
            started: crate::wall_instant::WallInstant::now(),
            direct: call["direct"].as_bool().unwrap_or(false),
            stopped: Default::default(),
        }
    }

    /// run the call (made plain), or give its refusal
    fn run(&self, session: Option<&mut Session>) -> Result<ToolOutput, Fail> {
        let _direct = direct::mark(self.direct); // the runner request and an MCP call say so
        // a stop is pending and this call has not started: refused, so the agent reports the stop (`cores::stop_pending`)
        if let Some(stopped) = super::stop_pending::refusal() {
            self.stopped.store(true, Ordering::SeqCst);
            return Ok(ToolOutput::Text(stopped));
        }
        match &self.refused {
            Some(refusal) => Ok(ToolOutput::Text(refusal.clone())),
            None => dispatch::run_normal(session, &dispatch::Normal { tool: self.name.clone(), unsandboxed: self.unsandboxed,
                                                                       args: self.args.clone() }),
        }
    }

    /// what the call is to the schedule: the pinned read-only tools run beside each other, a
    /// sandboxed `run-shell` beside others of its kind (when the harness has shells: else it is
    /// a spawn of the toolbox, one at a time)
    fn kind(call: &Value, shells: bool) -> Kind {
        let tool = call["tool"].as_str().unwrap_or("");
        // only a tool that may overlap is made plain here: any other is a barrier whatever its arguments
        if !toolhost::READ_ONLY_TOOLS.contains(&tool) && tool != "run-shell" {
            return Kind::Barrier;
        }
        // a call that saves its result writes a file: never beside another
        if call["args"].get(crate::mcp::SAVE_TO).is_some_and(|v| !v.is_null()) {
            return Kind::Barrier;
        }
        // an unsandboxed call asks the human: never beside another
        let args = call["args"].as_object().cloned().unwrap_or_default();
        match dispatch::normalise(tool, &args) {
            Ok(n) if n.unsandboxed => Kind::Barrier,
            Err(_) => Kind::Barrier,
            Ok(_) if toolhost::READ_ONLY_TOOLS.contains(&tool) => Kind::Read,
            Ok(_) if shells => {
                let named = call["args"].get("shell").filter(|v| microprotocol_util::pyfmt::truthy(v));
                Kind::Shell(named.map(microprotocol_util::pyfmt::py_str))
            }
            Ok(_) => Kind::Barrier,
        }
    }

    /// the `result` message for a finished call; the result is shown and logged
    fn finish(&self, result: Result<ToolOutput, Fail>) -> Value {
        let interrupted = matches!(result, Err(Fail::Interrupted));
        let (output, failed) = match result {
            Ok(output) => (output, false),
            // the human's ^C, or the harness's own stop (the client hung up): the model is told which
            Err(Fail::Interrupted) => (ToolOutput::Text(crate::resume::interrupted_text(crate::ui::jsonl_mode::hung_up())), true),
            Err(Fail::BadArgument(e)) => (ToolOutput::Text(format!("error: bad argument: {e}")), true),
        };
        // the card a direct call's tool shaped itself (read-file's)
        let shown = match &output {
            ToolOutput::Shown { show, .. } => Some(show.clone()),
            _ => None,
        };
        let (text, names) = promote_attachments(output);
        let (name, args) = (&self.name, &self.args);
        let (ok, summary) = result_summary(name, &text);
        // a declined call is an error to the model, as an interrupted one is: both cores say the same
        let declined = is_declined(&text);
        let is_error = failed || declined;
        let exit_code = crate::audit::exit_code_for(name, &text);
        // a direct call that succeeded: the human gets its card, the model a note in place of the result; a failed
        // one gives the whole result, as any call does
        let show = (self.direct && ok && !failed && !declined).then(|| direct::card(name, &text, shown)).flatten();
        let text = match (&show, ok && !failed) {
            // the note: no re-read check (the model never saw the text), no editor note or rule text
            (Some(card), _) => direct::note(name, &text, card),
            // a direct shell call's output was left uncut for a card it didn't get: cut as any result is
            (None, _) if self.direct && direct::shell_shaped(name) => microprotocol_util::truncate_result(&text),
            // an unchanged re-read: a stub, with no editor note or rule text to repeat
            (None, true) => conversation::reread::stub(name, args, &text).unwrap_or_else(|| {
                conversation::in_context::attach(name, args, crate::ui::viewer::editor_note(name, args, text))
            }),
            (None, false) => text,
        };
        if let Some(card) = &show {
            direct::remember(self.call_id.as_str().unwrap_or(""), card); // until the core files its `tool_result`
        }
        // an urgent-mail line waiting rides on this result, whether it ok'd or failed
        // a tool result cannot forge an `<instructions>` block (read-file's text is left as it is); a re-send after a
        // compaction in this turn follows the escape, as the harness's own text
        // (an error or an attachment result can't carry it: the set waits for the next result)
        let not_carried = if is_error { Some("error") } else if !names.is_empty() { Some("attachment") } else { None };
        let text = super::instructions::attach_resend(super::instructions::escape_result(name, &text).into_owned(), name, self.call_id.as_str().unwrap_or(""), not_carried);
        let (text, urgent_ids) = urgent::attach(text);
        // and a harness note kept since the last result (a quit under way, say)
        let text = harness_note::attach(text);
        // and the note of a stop pending, so the model sees it before its next call
        let text = if self.stopped.load(Ordering::SeqCst) { text } else { super::stop_pending::attach(text) };
        // the text the model got, cut as a replay cuts it, for the client's details pane
        let (output, output_bytes) = events::tool_result_output(&text, config::cfg().conversation.replay_field_bytes);
        events::emit(Event::ToolResult { tool: name.clone(), ok: ok && !failed, summary, call: self.wire_call.clone(), output, output_bytes,
                                         show: show.clone() });
        if let Some(ids) = urgent_ids {
            urgent::shown(&ids, name); // after the result it rides on
        }
        // an attachment by its name (the harness made it: no contents), so the log can tie a file to its call
        let mut fields = json!({"tool": name, "call_id": self.call_id, "bytes": text.len()});
        if !names.is_empty() {
            fields["attachments"] = json!(names);
        }
        sessionlog::log("tool-result", fields);
        let outcome = match (interrupted, declined, ok && !failed) {
            (true, _, _) => Outcome::Interrupted,
            (_, true, _) => Outcome::Declined,
            (_, _, true) => Outcome::Ok,
            _ => Outcome::Error,
        };
        let ran = crate::audit::Ran { outcome, started: self.started, exit_code, direct: self.direct };
        crate::audit::record_tool_call(name, &self.call_id, args, self.sandboxed, ran);
        microharness_events::audit::flush_denials(&self.wire_call, self.call_id.as_str().unwrap_or("")); // what the sandbox refused in it
        let attachments = conversation::attachments_dir();
        let mut content = vec![json!({"type": "text", "text": text})];
        content.extend(names.iter().map(|n| toolhost::attachment_content(&attachments, n)));
        let mut result = json!({"type": "result", "id": self.id, "content": content, "attachments": names, "is_error": is_error});
        // the core copies it into the conversation's `tool_result` entry, so a replay shows it again (and
        // `direct::on_entry` puts it there for a core that doesn't)
        if let Some(show) = show {
            result["show"] = serde_json::to_value(show).unwrap_or(Value::Null);
        }
        result
    }
}

/// serve a call that runs beside others (a read, a sandboxed `run-shell`) on a worker thread,
/// and send its result when it is ready, whatever the other calls are doing
fn spawn_beside(call: &Value, slot: Slot) {
    let one = OneCall::logged(call);
    let slot = Counted::enter(slot);
    let for_worker = one.clone();
    let name = if matches!(slot.0, Slot::Read) { "fx-read-only-call" } else { "fx-shell-call" };
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let _count = slot;
        run_beside_call(&for_worker);
    });
    if spawned.is_err() {
        // no thread to run it on: serve it here, and the core waits on its result (the closure,
        // dropped with the error, gave up its place in the flight)
        run_beside_call(&one);
    }
}

/// run a call with no session and send its result (the worker's body)
fn run_beside_call(one: &OneCall) {
    toolhost::set_current_call(one.id);
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        events::with_call(&one.wire_call, &one.name, &one.args, one.sandboxed, || one.run(None))
    }));
    toolhost::set_current_call(0);
    let result = ran.unwrap_or_else(|_| Ok(ToolOutput::Text(format!("error: {} failed inside the harness", one.name))));
    toolhost::send(&one.finish(result));
}

/// a worker's place in `FLIGHT`, given up when it ends, however it ends
struct Counted(Slot);

impl Counted {
    fn enter(slot: Slot) -> Counted {
        let mut flight = FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        match &slot {
            Slot::Read => flight.reads += 1,
            Slot::Shell(shell) => flight.shells.push(shell.clone()),
        }
        Counted(slot)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut flight = FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        match &self.0 {
            Slot::Read => flight.reads = flight.reads.saturating_sub(1),
            Slot::Shell(shell) => {
                if let Some(at) = flight.shells.iter().position(|s| s == shell) {
                    flight.shells.remove(at);
                }
            }
        }
    }
}

/// longest `tool-result` summary, in characters
const SUMMARY_CHARS: usize = 120;

/// a tool result's `ok` and one-line summary, from the text the model gets:
/// a runner's `exit code: N` line when there is one (run-shell, the scripts),
/// else the first non-empty line. An `error...` or a declined call is not ok
fn result_summary(tool: &str, text: &str) -> (bool, String) {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let exit = lines.iter().take(3).find_map(|l| l.strip_prefix("exit code:").map(str::trim));
    // a held shell's bare reply ends `exit status N` when N is not 0
    let status = direct::shell_shaped(tool).then(|| crate::tools::shells::held::exit_status(text)).flatten();
    let first = lines.first().copied().unwrap_or("");
    let lower = first.to_lowercase();
    let ok = !(lower.starts_with("error") || lower.starts_with("user declined") || lower.starts_with("aborted by user"))
        && exit.is_none_or(|code| code == "0") && status.is_none();
    let line = match (exit, status) {
        (Some(code), _) => format!("exit code {code}"),
        (None, Some(status)) => format!("exit status {status}"),
        (None, None) => first.to_string(),
    };
    let summary = if line.chars().count() > SUMMARY_CHARS {
        format!("{}…", line.chars().take(SUMMARY_CHARS - 1).collect::<String>())
    } else {
        line
    };
    (ok, summary)
}

/// move a result's attached files out of the transfer dir into THIS
/// conversation's attachments dir: a regular file only (lstat), never a link. Both folders are reached through
/// handles opened with no link followed (the transfer folder's from start-up, the attachments folder from the
/// agent's own), and the move is one `renameat` between them: a name with a `/` is refused. A PNG or JPEG over 2000 px
/// is then fitted to it, the original kept (`attachments::shrink_on_store`), before either core reads the file; if that
/// fails, the original is sent, with a warning
fn promote_attachments(result: ToolOutput) -> (String, Vec<String>) {
    let ToolOutput::Attached { text, names } = result else { return (result.text(), Vec::new()) };
    let _ = conversation::make_dirs_in_agent(&conversation::attachments_dir());
    let attachments = microharness_convos::confined::open_root(&conversation::current_path())
        .and_then(|agent| agent.open_dir(std::ffi::OsStr::new("attachments")));
    if let Ok(attachments) = attachments {
        for name in &names {
            if crate::transfer::promote(name, &attachments) {
                if let Err(why) = conversation::attachments::shrink_on_store(name) {
                    events::emit(Event::Notice { text: format!("[{why}: the image is sent at its full size]"), voice: Voice::Harness,
                                                 blank_after: false, separate: false, severity: Severity::Warning });
                }
            }
        }
    }
    (text, names)
}

/// run `f` against the live link, the core started first if need be
fn with_link<T>(session: &mut Session, f: impl FnOnce(&mut Link, &mut Session) -> T) -> Result<T, String> {
    ensure(session)?;
    let mut link = LINK.lock().expect("link lock").take().ok_or("no core is running")?;
    let out = f(&mut link, session);
    *LINK.lock().expect("link lock") = Some(link);
    Ok(out)
}

/// one turn: the request, then the core's events until it ends
fn turn(session: &mut Session, request: Value, mail: &[tp::entry::Mail]) -> TurnEnd {
    microprotocol_util::take_abort(); // a stale ^C must not cancel this turn
    urgent::clear(); // nor a stale urgent-mail line ride on this turn's first result
    super::stop_pending::new_turn(); // the refusals of the turn before are forgotten, the stop is not
    super::instructions::clear(); // nor a stale re-send of the instructions
    conversation::follow_package_at_turn_start(); // a package moved while the agent was idle, before the turn writes
    crate::tools::reminders::turn_started(); // a reminder's turn marks it ran, in the package where it is now
    conversation::touch(&conversation::current_path());
    config::inference::refresh_account(); // an account switched since the last turn goes out with this turn's provider-changed
    limited::turn_started(); // and a limit held on the account it left goes now, not at the turn's end
    crate::workdir::turn_started(); // where the turn found the working directory: only a move the turn makes is undone at its end
    cold::predict(session); // what the clock says of the cache, checked against the first request's usage
    TURN_TOOL_CALLS.store(0, Ordering::SeqCst);
    let pumped = with_link(session, |link, session| {
        // before the request: a script added since the last turn reaches the
        // core as its own tool for this one (the toolbox stays quiet when
        // nothing changed)
        toolhost::push_tools();
        if !send(link, &request) {
            return gone(link);
        }
        TURNING.store(true, Ordering::SeqCst);
        let pumped = pump(link, session, Wait::TurnEnd);
        TURNING.store(false, Ordering::SeqCst);
        pumped
    });
    cold::flush(); // the first request's cold-check, now the turn is over
    record::sync(); // the end of a turn, however it ended
    urgent::clear(); // a line still waiting: its mail is unread, and the end-of-turn nudge carries it
    super::stop_pending::new_turn();
    super::instructions::clear(); // the next turn dumps the whole set after a compaction, so a re-send still waiting is dropped
    crate::progress::at_turn_end(); // a finished bar doesn't linger once the reply is given
    crate::conversation::follow_package(); // a package moved during the turn is found again by its stamp, before the home is read
    crate::workdir::return_home(); // however the turn ended, the agent is back at its home (`[harness] return-home`)
    if RECONFIGURE.swap(false, Ordering::SeqCst) {
        switch(session); // a switch the turn's own tool made: its compaction waited for the turn's end
    }
    let end = match pumped {
        Ok(Pumped::TurnEnd(outcome, limit)) => {
            // a usage limit puts the agent in the limited state (its beacon, its held lines); an answer lifts it
            limited::turn_ended(&outcome, limit, TURN_TOOL_CALLS.load(Ordering::SeqCst));
            match outcome.as_str() {
                "answered" | "yielded" => TurnEnd::Answered,
                "interrupted" => TurnEnd::Interrupted,
                _ => TurnEnd::Failed,
            }
        }
        Ok(Pumped::Gone(e)) | Err(e) => {
            if let Some(link) = LINK.lock().expect("link lock").take() {
                close(link);
            }
            notice(format!("[core: {e}]"));
            TurnEnd::Failed
        }
        Ok(_) => TurnEnd::Failed,
    };
    if !matches!(end, TurnEnd::Answered) && crate::ui::jsonl_mode::hung_up() {
        crate::resume::note_hung_mid_turn(); // the shutdown closes the turn as cut off
    }
    close_turn(session, end, mail)
}

/// the last of a turn: settle its mail, then run the commands its tools queued. The mail goes first: a queued `/clear` or
/// `/compact` makes the turn `Repointed`, which would skip the archive and leave the nudge's mail in the inbox (020010)
fn close_turn(session: &mut Session, end: TurnEnd, mail: &[tp::entry::Mail]) -> TurnEnd {
    settle_mail(end, mail);
    if slash_commands::run_deferred(session) {
        return TurnEnd::Repointed;
    }
    end
}

/// the end of a turn that carried `mail`: archive it (but what the agent kept) when the turn was answered, else log that it stays
fn settle_mail(end: TurnEnd, mail: &[tp::entry::Mail]) {
    if mail.is_empty() {
        return;
    }
    if end == TurnEnd::Answered {
        crate::mail_prompt::finish(mail);
    } else {
        let ids: Vec<&str> = mail.iter().map(|m| m.id.as_str()).collect();
        sessionlog::log_at(sessionlog::Level::Info, "mail-left", json!({"turn_end": format!("{end:?}"), "ids": ids}));
    }
}

/// a user message: recorded first, then the turn. The human's words are the
/// entry's `text` alone; the harness's lines for the turn (`turn_context`: the
/// last says where the AI is working, every turn, and the session line before
/// it what runs it, when that is news --- never the system prompt, which stays
/// fixed and cached) are its `context`, which the core also gets on `submit` and
/// shows the model as a `<turn-context>` block after the text
pub fn submit(user: &str, session: &mut Session) -> TurnEnd {
    submit_from(user, None, session)
}

/// as `submit`, the line marked on its `user` entry as the harness's own
/// when it came with an `origin` (`ui_events::ORIGIN_MAIL`)
pub fn submit_from(user: &str, origin: Option<&str>, session: &mut Session) -> TurnEnd {
    if keyless() {
        return TurnEnd::Failed;
    }
    follow_config(session);
    if is_human_line(user, origin) {
        conversation::touch_human(&conversation::current_path());
    }
    let context = turn_context();
    // the direct output of the last turn's calls rides on this one, on its entry and on the submit
    let copies = direct::take();
    // the instruction files this turn carries: the whole set, or what changed (cores/instructions.rs)
    let files = super::instructions::for_turn();
    // the mail a nudge carried, read here and shown in the turn (114030 miha-1); a line of any other origin carries the
    // low mail waiting, which no nudge brings (074753)
    let mail = match origin {
        Some(microprotocol::ui_events::ORIGIN_MAIL) => {
            let ids = crate::mail_prompt::take();
            super::usage_line::mail_ids(&ids); // the usage line's `trigger_id`, before `read` drops any it can't read
            crate::mail_prompt::read(&ids)
        }
        _ => {
            crate::mail_prompt::take();
            crate::mail_prompt::read(&crate::mail_check::low_waiting())
        }
    };
    let entry = microprotocol::entry::Entry::now(&Body::User { text: user.into() }).with_context(&context).with_origin(origin.unwrap_or_default())
        .with_direct_output(&copies).with_instructions(&files).with_mail(&mail);
    conversation::replay::live(record::append(entry));
    // the origin goes to the core too: it builds the model's message with mitp's `user_content`, which gives a
    // line of the harness's own (`mail`, `harness`) as one `[harness: ...]` block, never as the human's words
    // `turn` archives the mail when the turn is answered, before any queued command runs
    turn(session, submit_message_with_mail(user, &context, origin, copies, files, mail.clone()), &mail)
}

/// a line a human typed or said: it has some words and no origin. Mail, an agent's task (`start-agent`) and the
/// harness's own notes (a restart, a resume) each come with an origin, and an answer to `ask-human` is a tool result,
/// not a turn. A blank or whitespace-only line is no one speaking: maha's Pause sends an empty one to put the agent away
pub(crate) fn is_human_line(user: &str, origin: Option<&str>) -> bool {
    origin.is_none_or(str::is_empty) && !user.trim().is_empty()
}

/// the `submit` line for a turn: the text, the harness's lines, where the line came from and the direct output
/// it repeats (the turn itself goes through `submit_message_with_mail`)
#[cfg(test)]
pub(crate) fn submit_message(user: &str, context: &str, origin: Option<&str>, copies: Vec<tp::entry::DirectOutput>, files: Vec<tp::entry::Instructions>) -> serde_json::Value {
    submit_message_with_mail(user, context, origin, copies, files, Vec::new())
}

/// `submit_message` with the mail a nudge carried (`mail` on the `submit`; left out when none)
pub(crate) fn submit_message_with_mail(user: &str, context: &str, origin: Option<&str>, copies: Vec<tp::entry::DirectOutput>, files: Vec<tp::entry::Instructions>,
                                       mail: Vec<tp::entry::Mail>) -> serde_json::Value {
    serde_json::to_value(Submit::new(user, context).with_origin(origin.unwrap_or_default()).with_direct_output(copies).with_instructions(files).with_mail(mail))
        .expect("a submit is JSON")
}

/// the harness's lines for a turn, apart from the human's text: the `[harness: ...]` notes kept since the last
/// tool result (first: they say why the last turn was cut), the restart
/// note and the `[resumed: ...]` line of a cut-off turn when there are such, the session line when it is news, the editor's or
/// file's line, `[now: ...]` and `[cwd: $/docs/]`, one per line
pub fn turn_context() -> String {
    let lines = context_lines(&session_line(super::current()));
    let mut notes = harness_note::take_lines();
    notes.extend([crate::restart::take_note(), crate::resume::take_note()].into_iter().flatten());
    match notes.is_empty() {
        true => lines,
        false => format!("{}\n{lines}", notes.join("\n")),
    }
}

/// the conversation and the session line it last got: a new session, another
/// conversation, a provider change or a retracted message sends it again
static SESSION_SENT: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// what runs the session: the harness build, the provider and its model. It
/// changes with every release and every provider switch, so it rides on the
/// human's message, never in the cached system prompt
pub fn session_line(_core: Core) -> String {
    let p = config::inference::provider();
    let (provider, model) = (p.name, p.model);
    format!("[session: fx-microharness v{} ({}/{}), provider {provider} ({model})]", microharness_config::VERSION, std::env::consts::OS,
            std::env::consts::ARCH)
}

/// `[started by: arch, role: review]`: who started an agent another one started, and the role it gave it, from
/// the agent's `agent.json` (its `starter` shows as its code, when it is a CODE/STAMP); None for an agent a human opened
pub fn started_line(starter: Option<&str>, role: Option<&str>) -> Option<String> {
    let starter = starter.map(|s| s.split('/').next().unwrap_or(s));
    let parts: Vec<String> = starter.map(|s| format!("started by: {s}")).into_iter()
        .chain(role.map(|r| format!("role: {r}"))).collect();
    (!parts.is_empty()).then(|| format!("[{}]", parts.join(", ")))
}

/// `[agent: 2026-11-21-112916+1100-reading-news, address arch/reading-news]`: the agent's own name, its
/// directory's, and its macromail address (`CODE/NAME`; left out in a microspace without mail). It lets
/// an agent say which one it is, for `/rename-agent` or a message to itself, whichever shell it runs in
pub fn agent_line(conversation: &Path, address: Option<&str>) -> Option<String> {
    let name = conversation::file_name(conversation);
    if name.is_empty() {
        return None;
    }
    Some(match address {
        Some(address) => format!("[agent: {name}, address {address}]"),
        None => format!("[agent: {name}]"),
    })
}

pub(crate) fn context_lines(session: &str) -> String {
    // the human's editor, when the line came with one, else a file session's file; then `[place: …]` when it is
    // news (docs/place.md); then `[shells lost: …]` once after the toolbox holding the shells crashed; then
    // `[shells stopped by the restart: …]` once after a clean stop ended commands; then
    // `[shells resumed: …]` once after a relaunch brought shells back; then `[now: …]`;
    // `[cwd: …]` last
    let mut lines: Vec<String> = crate::editor_context::take_lines().or_else(crate::file_mode::context_line).into_iter().collect();
    lines.extend(crate::place::turn_line());
    lines.extend(crate::tools::shells::held::lost_line());
    lines.extend(crate::tools::shells::held::stopped_line());
    lines.extend(crate::tools::shells::resumed::turn_line());
    lines.extend(crate::workdir::now_line());
    lines.push(crate::workdir::turn_line());
    let cwd = lines.join("\n");
    let key = (conversation::current_path(), session.to_string());
    let mut sent = SESSION_SENT.lock().expect("session line lock");
    if sent.as_ref() == Some(&key) {
        return cwd;
    }
    let agent = agent_line(&key.0, crate::audit::current_address(&key.0).as_deref());
    let field = |name| microharness_convos::store::agent_field(&key.0, name);
    let started = started_line(field("starter").as_deref(), field("role").as_deref());
    *sent = Some(key);
    // the session line, then who this agent is and who started it, with the lines every turn has
    let head: Vec<String> = [Some(session.to_string()), agent, started].into_iter().flatten().collect();
    format!("{}\n{cwd}", head.join("\n"))
}

/// the next message carries the session line again
pub fn resend_session_line() {
    *SESSION_SENT.lock().expect("session line lock") = None;
}

/// a bare Enter: the conversation as it stands goes to the model
pub fn resend(session: &mut Session) -> TurnEnd {
    if keyless() {
        return TurnEnd::Failed;
    }
    follow_config(session);
    turn(session, json!({"type": "resend"}), &[])
}

/// a turn is about to start (every turn begins in `submit_from` or `resend`: a typed line, a mail nudge, a restart's
/// carry-on and a JSONL client's line all come through the one `submit_from`, on either core): a config file that moved
/// since the last look is read again, and an agent that follows it is re-resolved, the core following before the turn
fn follow_config(session: &mut Session) {
    if crate::conversation::providers::refresh_at_turn_start() {
        switch(session);
    }
}

/// a micro-core turn needs its provider's API key: without one it fails at
/// once with the notice, before anything is recorded or sent, and the
/// session lives on (so `/provider` can switch away)
fn keyless() -> bool {
    if super::current() != Core::Micro {
        return false;
    }
    let Some(text) = config::inference::missing_key_notice() else { return false };
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Error });
    true
}

/// wait for the core's `status` after a request that ends in one
fn request_status(session: &mut Session, request: Value, wait: Wait) {
    let result = with_link(session, |link, session| {
        if send(link, &request) {
            pump(link, session, wait);
        }
    });
    if let Err(e) = result {
        notice(format!("[core: {e}]"));
    }
}

/// a user message that goes with the next turn (a `$$` transcript)
pub fn append(text: &str, session: &mut Session) {
    request_status(session, json!({"type": "append", "text": text}), Wait::Status);
}

/// compact the conversation now; its new context is not cached yet, so its
/// idle timer waits for the next request
pub fn compact(session: &mut Session) {
    compact_under(session, None);
}

/// whether the running core takes a `compact` that names the account (it claims `compact-account` in its `ready`)
pub(crate) fn compact_account_offered() -> bool {
    LINK.lock().expect("link lock").as_ref().is_some_and(|l| l.compact_account)
}

/// compact, naming the Claude `account` to compact under (the one the warm cache belongs to, when the account has just
/// switched); only to a core that claims it, else as `compact`
pub fn compact_under(session: &mut Session, account: Option<&str>) {
    microprotocol_util::take_abort();
    super::compacting::begin();
    let account = account.filter(|_| compact_account_offered());
    let request = match account {
        Some(name) => serde_json::to_value(microprotocol::core_wire::Compact::with_account(name)).unwrap_or_else(|_| json!({"type": "compact"})),
        None => json!({"type": "compact"}),
    };
    request_status(session, request, Wait::Status);
    super::compacting::end();
    record::sync();
    idle::forget(&conversation::current_path());
}

/// the core process now running, if one is
pub(crate) fn running_core() -> Option<Core> {
    LINK.lock().expect("link lock").as_ref().map(|l| l.core)
}

/// the provider, model or tier moved (typed, sent by another agent, or found at a turn's start; 133819): while the
/// running core still holds the old settings, compact what is warm and large, then move the core. A switch made
/// mid-turn waits: the turn's end calls this again. The emergency switch calls `reconfigure` alone, never this
pub fn switch(session: &mut Session) {
    if !TURNING.load(Ordering::SeqCst) {
        cold::before_switch(session);
    }
    reconfigure(session);
}

/// the provider changed: the running core follows (a core not yet started
/// gets the new config when it starts)
pub fn reconfigure(session: &mut Session) {
    if TURNING.load(Ordering::SeqCst) {
        RECONFIGURE.store(true, Ordering::SeqCst); // a /provider from the `provider` tool
        return;
    }
    let running = LINK.lock().expect("link lock").as_ref().map(|l| (l.core, l.key.clone()));
    // a move to the other core, or to a claude-code provider with another model
    // or effort: the next prompt's ensure replaces the running one
    if let Some(core) = running.filter(|(core, key)| *core == super::current() && *key == run_key(*core)).map(|(core, _)| core) {
        if core == Core::Micro {
            // the running core keeps its cage and its proxy: only the quiet host follows
            if let Err(e) = follow_provider() {
                events::emit(Event::Notice { text: format!("[core: {e}]"), voice: Voice::Harness, blank_after: false, separate: true,
                                             severity: Severity::Warning });
            }
        }
        request_status(session, configure_message(core), Wait::Status);
    }
}

#[cfg(test)]
mod tests;
