//! The harness side of the long-lived toolbox (`fx-microtoolbox --serve`).
//!
//! One per session, started when the conversation's core needs it. The
//! toolbox serves MCP to the core on a Unix socket in a private run dir and
//! forwards every call here, over its stdio (the control link). This side
//! answers with the harness's own tool layer --- banners, gates, credentials
//! --- whose one executor spawn becomes an `exec` request back to the
//! toolbox: the toolbox still spawns every tool process. The session proxy is
//! its sibling (tools::netproxy), whose ports it gets as spawn parameters.
//! The wire is specified in fx-microtoolbox's crates/microtoolbox/src/serve.rs
//! (its own repository, checked out in fx-agents/).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use microprotocol as tp;
use microprotocol_util::pyfmt::dumps;
use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use super::output;
use microharness_events::events::{self, OutputStream};
use tp::tool_ask::{AskKind, ToolsDown, ToolsUp};
use microharness_config::{config, exe};

/// what the toolbox's reader hands the session's loop
pub enum FromToolbox {
    /// a `call` or `cancel` for the session loop to answer
    Message(Value),
    /// the toolbox exited
    Gone,
}

struct Host {
    child: Child,
    stdin: ChildStdin,
    run_dir: PathBuf,
    socket: PathBuf,
    token: String,
    /// the conversation its tools' environment names
    conversation: String,
    /// its `ready` line's protocol: how much of a request's `cwd` it honours
    protocol: u64,
    /// the last `shells_identity` line sent it (protocol 11 and up), so an unchanged one isn't sent again
    identity: Option<String>,
    /// the last `commands` line sent it (protocol 12 and up), so an unchanged one isn't sent again
    commands: Option<String>,
}

/// the control protocol from which a toolbox takes `shells_identity` lines (and the shell link)
const SHELLS_PROTOCOL: u64 = tp::shell_link::TOOLBOX_SHELLS_PROTOCOL as u64;

/// the control protocol from which a toolbox's built-ins ask (`ask`, `answer`) and it takes the `commands` table
const TOOLS_PROTOCOL: u64 = tp::tool_ask::TOOLBOX_TOOLS_PROTOCOL as u64;

static HOST: Mutex<Option<Host>> = Mutex::new(None);
/// the reply slot of each executor request in flight
static EXECS: Mutex<Option<HashMap<u64, mpsc::Sender<Value>>>> = Mutex::new(None);
static NEXT_EXEC: AtomicU64 = AtomicU64::new(1);
/// the answer slot of each `busy_shells` question in flight, by its id
static BUSY: Mutex<Option<HashMap<String, mpsc::Sender<Vec<tp::shell_link::BusyShell>>>>> = Mutex::new(None);
static NEXT_BUSY: AtomicU64 = AtomicU64::new(1);
/// how long the agent's own restart waits for the toolbox's `busy_shells` answer
const BUSY_WAIT: Duration = Duration::from_secs(5);
/// the control ids of the calls the session is running now --- the reader
/// turns the toolbox's `cancel` for any of them into an abort. Read-only calls
/// run beside each other, so there can be several
static ACTIVE_CALLS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// the ask slot of each call an exec serves now, by its control id (`AskSlot`): a built-in's ask goes to its call's
/// exec, which answers it
static ASKS: Mutex<Vec<(u64, AskSender)>> = Mutex::new(Vec::new());

/// where a call's asks go: each ask's kind and body
type AskSender = mpsc::Sender<(AskKind, Value)>;

thread_local! {
    /// the control id of the call this thread is serving (0: none)
    static THIS_CALL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// how an executor request ended without a reply
pub enum ExecEnd {
    Aborted,
    TimedOut,
    Gone,
}

pub fn running() -> bool {
    HOST.lock().expect("toolhost lock").is_some()
}

/// the socket the core connects to, and the token its first line must carry
pub fn endpoint() -> Option<(PathBuf, String)> {
    HOST.lock().expect("toolhost lock").as_ref().map(|h| (h.socket.clone(), h.token.clone()))
}

/// the conversation the running toolbox was started for
pub fn conversation() -> Option<String> {
    HOST.lock().expect("toolhost lock").as_ref().map(|h| h.conversation.clone())
}

/// the running toolbox's control protocol (None: not running)
pub fn protocol() -> Option<u64> {
    HOST.lock().expect("toolhost lock").as_ref().map(|h| h.protocol)
}

/// the private run dir: the socket, the core's MCP config and its prompt file
pub fn run_dir() -> Option<PathBuf> {
    HOST.lock().expect("toolhost lock").as_ref().map(|h| h.run_dir.clone())
}

/// a fresh 0700 dir under the temp dir: Unix socket paths are short (104
/// bytes on macOS), so not under the microspace
fn private_dir() -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;
    let base = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    for _ in 0..20 {
        let dir = base.join(format!("mica-{}-{}", std::process::id(), &uuid::Uuid::new_v4().simple().to_string()[..8]));
        if std::fs::DirBuilder::new().mode(0o700).create(&dir).is_ok() {
            return Ok(dir);
        }
    }
    Err("cannot create a private run dir".into())
}

/// the toolbox's control-wire `log` message (a refused MCP connection, from
/// fx-microtoolbox 1.70.1): one session-log line, the toolbox's own words
fn log_line(message: &Value) {
    let text = message["message"].as_str().unwrap_or_default();
    sessionlog::log("toolbox-log", json!({"toolbox": tp::TOOLBOX_BIN, "text": text}));
}

/// the reply to a `call` that could not be handed to the session loop (nobody holds the receiver)
fn undeliverable_reply(id: &Value) -> Value {
    let text = "error: the harness's tool channel is closed, so this call was not run; interrupt the turn and try again";
    json!({"type": "result", "id": id, "content": [{"type": "text", "text": text}], "attachments": [], "is_error": true})
}

/// hand a toolbox message to the session loop. A `call` it cannot hand over (the receiver is gone) would vanish
/// and leave the core waiting for ever: the toolbox (the one of process `pid`, the reader's own) is answered with an
/// error instead, and the session log says so
fn forward(tx: &mpsc::Sender<FromToolbox>, pid: u32, message: Value) {
    let call = (message["type"] == "call").then(|| message["id"].clone());
    if tx.send(FromToolbox::Message(message)).is_ok() {
        return;
    }
    if let Some(id) = call {
        sessionlog::log_at(sessionlog::Level::Warning, "toolbox-undeliverable", json!({"toolbox": tp::TOOLBOX_BIN, "id": id}));
        send_to(pid, &undeliverable_reply(&id));
    }
}

/// one control line to the toolbox of process `pid`, if it is still the current one (an old toolbox's reader
/// draining after a new one started must not write into the new one, whose control ids start again)
fn send_to(pid: u32, message: &Value) -> bool {
    let mut host = HOST.lock().expect("toolhost lock");
    let Some(host) = host.as_mut().filter(|h| h.child.id() == pid) else { return false };
    writeln!(host.stdin, "{}", dumps(message)).and_then(|_| host.stdin.flush()).is_ok()
}

/// spawn the toolbox with the session's frozen policy; its reader feeds `tx`
pub fn start(tx: mpsc::Sender<FromToolbox>) -> Result<(), String> {
    if running() {
        return Ok(());
    }
    // the sibling binary, or a test's stub (`tests::stub`)
    let toolbox = crate::tools::toolbox_path().ok_or(format!("{} is not installed --- broken install", tp::TOOLBOX_BIN))?;
    let run_dir = private_dir()?;
    let socket = run_dir.join("toolbox.sock");
    let token = uuid::Uuid::new_v4().simple().to_string();
    let policy = crate::tools::session_argv(&toolbox.to_string_lossy());
    let mut env = config::environ();
    env.extend(config::cfg().toolbox.env.iter().map(|(k, e)| (k.clone(), e.value.clone())));
    env.insert(tp::TOOLBOX_TOKEN_ENV.into(), token.clone());
    // the toolbox's children inherit its environment: every tool and script
    let conversation = crate::conversation::env_id();
    env.extend(crate::conversation::env_vars().into_iter().map(|(k, v)| (k.to_string(), v)));
    // its log's level and agent: never ones the harness inherited
    env.remove(crate::logging::AGENT_ENV);
    env.extend(crate::logging::child_env().into_iter().map(|(k, v)| (k.to_string(), v)));
    let mut command = Command::new(&policy[0]);
    // the shell link, to a toolbox that takes it (`shell_link`): named in its environment, and kept open across its exec
    if let Some(fd) = crate::shell_link::fd() {
        use std::os::unix::process::CommandExt;
        env.insert(tp::shell_link::SHELLS_FD_ENV.into(), fd.to_string());
        // SAFETY: the closure only calls fcntl, which is async-signal-safe
        unsafe { command.pre_exec(move || crate::shell_link::keep_across_exec(fd)) };
    }
    let mut child = exe::own_process_group(&mut command)
        .args(["--serve", "--socket", &socket.to_string_lossy()])
        .args(&policy[1..])
        .env_clear().envs(&env)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| {
            let _ = std::fs::remove_dir_all(&run_dir); // a start that fails leaves no run dir behind
            format!("could not start {}: {e}", tp::TOOLBOX_BIN)
        })?;
    // not the harness's own stderr: the toolbox and its runners would hold a copy of
    // the pipe a supervisor reads, and outlive a harness that was killed
    if let Some(stderr) = child.stderr.take() {
        exe::relay_stderr(stderr, "toolbox");
    }
    let stdin = child.stdin.take().ok_or("toolbox stdin")?;
    let mut lines = BufReader::new(child.stdout.take().ok_or("toolbox stdout")?).lines();
    let ready = lines.next().and_then(Result::ok).and_then(|l| serde_json::from_str::<Value>(&l).ok());
    let protocol = ready.as_ref().and_then(|r| r["protocol"].as_u64()).unwrap_or(0);
    let refused = if !ready.as_ref().is_some_and(|r| r["type"] == "ready") {
        Some(format!("{} did not start", tp::TOOLBOX_BIN))
    } else {
        protocol_refusal(protocol)
    };
    if let Some(refusal) = refused {
        exe::kill_group(&mut child);
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&run_dir);
        return Err(refusal);
    }
    *EXECS.lock().expect("execs lock") = Some(HashMap::new());
    let pid = child.id();
    tracing::info!(target: "toolbox", "{} started, pid {pid}, protocol {protocol}", tp::TOOLBOX_BIN);
    std::thread::Builder::new().name("fx-toolhost-reader".into()).spawn(move || {
        for line in lines.map_while(Result::ok) {
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            let id = message["id"].as_u64().unwrap_or(0);
            match message["type"].as_str().unwrap_or("") {
                // a running exec's output (control protocol 7), for display only
                "exec_output" => {
                    let stream = if message["stream"] == "stderr" { OutputStream::Stderr } else { OutputStream::Stdout };
                    output::frame(id, stream, message["text"].as_str().unwrap_or_default(), message["dropped"].as_u64().unwrap_or(0));
                }
                "exec_result" => {
                    if let Some(slot) = EXECS.lock().expect("execs lock").as_mut().and_then(|e| e.remove(&id)) {
                        let _ = slot.send(message["response"].clone());
                    }
                }
                "cancel" if id != 0 && ACTIVE_CALLS.lock().expect("calls lock").contains(&id) => microprotocol_util::request_abort(),
                // answered here, not by the session loop: the core lists its
                // tools as it starts, and an idle session (no turn pumping the
                // channel) would leave it to time out --- a session with no tools
                "list_tools" => {
                    send(&tools_reply(&message["id"]));
                }
                // logged here too, so a refusal while the session idles lands at once
                "log" => log_line(&message),
                // a built-in's ask (control protocol 12): to the exec serving its call, or refused at once
                "ask" => {
                    if let Err((call_id, why)) = route_ask(message) {
                        send_to(pid, &answer_line(call_id, false, json!(why)));
                    }
                }
                // the MCP servers' lines (control protocol 9), likewise heard while idle
                "mcp_status" | "mcp_tools" | "mcp_result" => {
                    crate::mcp::handle(&message);
                }
                // the shells lines up (control protocol 11), heard while idle too
                "busy_shells" | "shells_resumed" => shells_up(message),
                _ => forward(&tx, pid, message),
            }
        }
        if ended_holding(pid) {
            crate::tools::shells::held::lost();
        }
        crate::mcp::toolbox_gone();
        let _ = tx.send(FromToolbox::Gone);
    }).map_err(|e| e.to_string())?;
    *HOST.lock().expect("toolhost lock") =
        Some(Host { child, stdin, run_dir, socket, token, conversation, protocol, identity: None, commands: None });
    sync_identity();
    sync_commands();
    Ok(())
}

/// whether the harness offers `agent-shells` and the shell link is there: a toolbox of protocol 11 and up then holds
/// the agent's shells
fn agent_shells_offered() -> bool {
    #[cfg(test)]
    if tests::AGENT_SHELLS.load(Ordering::SeqCst) {
        return true; // a test's stand-in for the link and the harness's offer
    }
    crate::shell_link::fd().is_some() && crate::ui::viewer::harness_offers(tp::ui_events::HARNESS_FEATURE_AGENT_SHELLS)
}

/// whether the running toolbox holds the agent's shells (`agent-shells`): the shell tools go to it
pub fn holds_shells() -> bool {
    protocol().is_some_and(|p| p >= SHELLS_PROTOCOL) && agent_shells_offered()
}

/// whether the running toolbox runs the harness's moved tools as built-ins that ask it (protocol 12 and up): their
/// calls go to it (`tools::moved`)
pub fn holds_tools() -> bool {
    protocol().is_some_and(|p| p >= TOOLS_PROTOCOL)
}

/// whether the toolbox `pid` ended on its own while it held the agent's shells: a stop takes the host first, so a
/// host still there with its pid is a crash
fn ended_holding(pid: u32) -> bool {
    let held = HOST.lock().expect("toolhost lock").as_ref().is_some_and(|h| h.child.id() == pid && h.protocol >= SHELLS_PROTOCOL);
    held && agent_shells_offered()
}

/// a shells line up: a `busy_shells` answer goes to its question, the shells the toolbox reran at its start to the
/// next turn's `[shells resumed: ...]` line; one it can't read goes to the session log (`toolbox-unreadable`)
fn shells_up(message: Value) {
    match serde_json::from_value(message.clone()) {
        Ok(tp::shell_link::ShellsUp::BusyShells { id, shells }) => {
            if let Some(slot) = BUSY.lock().expect("busy lock").as_mut().and_then(|b| b.remove(&id)) {
                let _ = slot.send(shells);
            }
        }
        Ok(tp::shell_link::ShellsUp::ShellsResumed { shells }) => crate::tools::shells::resumed::heard(shells),
        Ok(tp::shell_link::ShellsUp::Unknown) => {} // a newer toolbox's line: this build has no use for it
        Err(e) => unreadable(&message, &e),
    }
}

/// log a toolbox line this build can't read: its type and size, never its contents (an ask carries a command)
fn unreadable(message: &Value, e: &serde_json::Error) {
    sessionlog::log_at(sessionlog::Level::Warning, "toolbox-unreadable", json!({"toolbox": tp::TOOLBOX_BIN, "type": message["type"],
        "bytes": message.to_string().len(), "error": e.to_string()}));
}

/// tell the toolbox (protocol 12 and up) the slash commands it may offer as tools (`slash_tools::commands`), when they
/// have changed since the last line: at its start, and with each tool list pushed. The latest line replaces the earlier
pub fn sync_commands() {
    if !protocol().is_some_and(|p| p >= TOOLS_PROTOCOL) {
        return;
    }
    let commands = crate::tools::slash_tools::commands();
    let count = commands.len();
    let line = dumps(&serde_json::to_value(ToolsDown::Commands { commands }).unwrap_or_default());
    let mut host = HOST.lock().expect("toolhost lock");
    let Some(host) = host.as_mut() else { return };
    if host.commands.as_deref() == Some(line.as_str()) {
        return;
    }
    if writeln!(host.stdin, "{line}").and_then(|_| host.stdin.flush()).is_ok() {
        sessionlog::log("toolbox-commands", json!({"commands": count}));
        host.commands = Some(line);
    }
}

/// the `answer` line for a built-in's ask
fn answer_line(call_id: u64, ok: bool, body: Value) -> Value {
    serde_json::to_value(ToolsDown::Answer { call_id, ok, body }).unwrap_or_default()
}

/// hand a built-in's ask to the exec serving its call. The call's id and why not, when no exec serving a call of that
/// id takes it (the call ended, or never was), or the line can't be read: the toolbox is answered at once
fn route_ask(message: Value) -> Result<(), (u64, String)> {
    let call_id = message["call_id"].as_u64().unwrap_or(0);
    let (kind, body) = match serde_json::from_value::<ToolsUp>(message.clone()) {
        Ok(ToolsUp::Ask { kind, body, .. }) => (kind, body),
        Ok(ToolsUp::Unknown) => return Err((call_id, "refused: an ask this harness can't read".into())),
        Err(e) => {
            unreadable(&message, &e);
            return Err((call_id, "refused: an ask this harness can't read".into()));
        }
    };
    let slot = ASKS.lock().expect("asks lock").iter().find(|(call, _)| *call == call_id).map(|(_, to)| to.clone());
    match slot {
        Some(to) if to.send((kind, body)).is_ok() => Ok(()),
        _ => Err((call_id, format!("refused: no call in flight has the id {call_id}"))),
    }
}

/// the ask slot of the call an exec serves, given up when the exec ends: an ask that comes later is refused
struct AskSlot {
    call: u64,
    asks: mpsc::Receiver<(AskKind, Value)>,
}

impl AskSlot {
    /// the slot for control call `call` (None for 0: an exec serving no model's call, which nothing may ask through)
    fn open(call: u64) -> Option<AskSlot> {
        if call == 0 {
            return None;
        }
        let (to, asks) = mpsc::channel();
        ASKS.lock().expect("asks lock").push((call, to));
        Some(AskSlot { call, asks })
    }

    /// answer each ask waiting, on this thread (the call's own): the time they took is added to the exec's deadline,
    /// since a built-in that asks has no call timeout (`ask-human` can wait for hours). One that comes after the call
    /// was cancelled is refused: the built-in is being stopped
    /// `session` is the session when the call lends it: a command asked for runs on it
    fn answer_waiting(&self, cancelled: bool, deadline: &mut Instant, mut session: Option<&mut crate::cores::Session>) {
        while let Ok((kind, body)) = self.asks.try_recv() {
            let began = Instant::now();
            let (ok, answer) = if cancelled {
                (false, json!("refused: the call was cancelled"))
            } else {
                crate::tools::tool_asks::answer(&events::current_tool(), kind, body, session.as_deref_mut())
            };
            send(&answer_line(self.call, ok, answer));
            *deadline += began.elapsed();
        }
    }
}

/// the toolbox's shells that run a command (`busy_shells`): None when it holds no shells, is gone, or gave no answer
/// within `BUSY_WAIT`
pub fn busy_shells() -> Option<Vec<tp::shell_link::BusyShell>> {
    if !holds_shells() {
        return None;
    }
    let id = format!("busy-{}", NEXT_BUSY.fetch_add(1, Ordering::SeqCst));
    let (slot, answer) = mpsc::channel();
    BUSY.lock().expect("busy lock").get_or_insert_with(HashMap::new).insert(id.clone(), slot);
    let question = serde_json::to_value(tp::shell_link::ShellsDown::BusyShells { id: id.clone() }).unwrap_or_default();
    let shells = if send(&question) { answer.recv_timeout(BUSY_WAIT).ok() } else { None };
    BUSY.lock().expect("busy lock").as_mut().map(|b| b.remove(&id));
    shells
}

impl Drop for AskSlot {
    /// every slot of the call goes: one exec serves a call at a time, so two execs of one call never hold slots at once
    fn drop(&mut self) {
        ASKS.lock().expect("asks lock").retain(|(call, _)| *call != self.call);
    }
}

/// the `shells_identity` line for the agent as it is now: its name, home, tmp folder and package, and whether the
/// harness offers `agent-shells` (fx-microprotocol's `docs/agent-shells.md`)
fn identity_line() -> String {
    let path = crate::conversation::current_path();
    let text = |p: Option<&Path>| p.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let identity = tp::shell_link::ShellsDown::ShellsIdentity {
        agent: crate::conversation::env_id(),
        home: crate::workdir::home_path().to_string_lossy().into_owned(),
        tmp: text(crate::conversation::tmp_dir().as_deref()),
        package: text(crate::conversation::names::package_of(&path)),
        agent_shells: agent_shells_offered(),
    };
    serde_json::to_string(&identity).unwrap_or_default()
}

/// tell the toolbox (protocol 11 and up) the agent's identity when it has changed since the last line: at its start,
/// and after a rename, a package move or a `harness` line. Its tools and shells take the latest
pub fn sync_identity() {
    if !protocol().is_some_and(|p| p >= SHELLS_PROTOCOL) {
        return;
    }
    let line = identity_line(); // before the toolbox's lock: it reads the conversation, the home and the harness line
    let mut host = HOST.lock().expect("toolhost lock");
    let Some(host) = host.as_mut() else { return };
    if host.identity.as_deref() == Some(line.as_str()) {
        return;
    }
    if writeln!(host.stdin, "{line}").and_then(|_| host.stdin.flush()).is_ok() {
        sessionlog::log("toolbox-identity", json!({"line": line}));
        host.identity = Some(line);
    }
}

/// whether a toolbox started for agent `old` serves it as `new` too: only a rename (the same stamp) to a toolbox that
/// takes identity lines, under `agent-shells`, where the toolbox holds the shells and a restart would end them
fn serves_renamed(old: &str, new: &str, protocol: u64, agent_shells: bool) -> bool {
    let stamp = |name: &str| crate::conversation::names::stamp_of(Path::new(name));
    agent_shells && protocol >= SHELLS_PROTOCOL && stamp(old).is_some() && stamp(old) == stamp(new)
}

/// keep the running toolbox for the agent renamed `new`, when it can serve it (`serves_renamed`): it gets the new
/// identity and nothing restarts. False when it must make way for a new toolbox
pub fn follow_rename(new: &str) -> bool {
    let agent_shells = agent_shells_offered();
    {
        let mut host = HOST.lock().expect("toolhost lock");
        let Some(host) = host.as_mut() else { return false };
        if !serves_renamed(&host.conversation, new, host.protocol, agent_shells) {
            return false;
        }
        host.conversation = new.to_string();
    }
    sync_identity();
    true
}

/// one control line to the toolbox; false when it is gone
pub fn send(message: &Value) -> bool {
    let mut host = HOST.lock().expect("toolhost lock");
    let Some(host) = host.as_mut() else { return false };
    writeln!(host.stdin, "{}", dumps(message)).and_then(|_| host.stdin.flush()).is_ok()
}

/// the control id of the call this thread is serving (0: none)
pub fn current_control_call() -> u64 {
    THIS_CALL.with(|c| c.get())
}

/// mark the call this thread is running (0 when done)
pub fn set_current_call(id: u64) {
    let mut active = ACTIVE_CALLS.lock().expect("calls lock");
    let before = THIS_CALL.with(|c| c.replace(id));
    if before != 0 {
        active.retain(|c| *c != before);
    }
    if id != 0 {
        active.push(id);
    }
}

/// the executor requests still waiting that ^C has not cut short
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// one request's place among `WAITING`, given up when it is cut short or ends
struct Waiter(bool);

impl Waiter {
    fn new() -> Waiter {
        WAITING.fetch_add(1, Ordering::SeqCst);
        Waiter(true)
    }

    fn leave(&mut self) {
        if std::mem::replace(&mut self.0, false) {
            WAITING.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.leave();
    }
}

/// the `exec` message: with `stream` (and the toolbox's control id of the
/// call it serves, for its MCP heartbeat) when a model's call is being
/// served to show the output under; and the agent's directory name as it is now
/// (`agent`, when it has one), which a toolbox may take for the runner's
/// `MICA_AGENT` and `MICA_CONVERSATION` in place of its spawn environment's: a rename
/// changes the name, and the toolbox is spawned once; and the agent's home as an absolute path as it is now (`home`),
/// which a toolbox may take for the runner's `MICA_HOME` the same way: moving the agent's package changes it
fn exec_message(id: u64, request: &Value, call: &str, control_call: u64, agent: &str, home: &str) -> Value {
    let mut message = json!({"type": "exec", "id": id, "request": request});
    if !agent.is_empty() {
        message["agent"] = json!(agent);
    }
    if !home.is_empty() {
        message["home"] = json!(home);
    }
    if !call.is_empty() {
        message["stream"] = json!(true);
        if control_call != 0 {
            message["call"] = json!(control_call);
        }
    }
    message
}

/// one executor request through the toolbox, the one-shot runner's reply
/// shape back. ^C (the abort flag) cancels it. Its live output goes to the
/// front ends meanwhile (`output`)
pub fn exec(request: &Value, timeout: Duration) -> Result<Value, ExecEnd> {
    exec_lending(request, timeout, None)
}

/// `exec`, lending the session to the asks of the built-in it starts: they are answered on this thread, the call's own,
/// so a command one asks for runs on the session as the tool's own call ran it. None for a call that doesn't hold it
pub fn exec_lending(request: &Value, timeout: Duration, session: Option<&mut crate::cores::Session>) -> Result<Value, ExecEnd> {
    let id = NEXT_EXEC.fetch_add(1, Ordering::SeqCst);
    let call = events::current_call();
    let message = exec_message(id, request, &call, THIS_CALL.with(|c| c.get()), &crate::conversation::env_id(),
                                &crate::workdir::home_path().to_string_lossy());
    if message["stream"] == true {
        output::begin(id, &call);
    }
    let result = exec_waiting(id, &message, timeout, session);
    output::end(id);
    result
}

fn exec_waiting(id: u64, message: &Value, timeout: Duration, mut session: Option<&mut crate::cores::Session>) -> Result<Value, ExecEnd> {
    let (slot, reply) = mpsc::channel();
    EXECS.lock().expect("execs lock").get_or_insert_with(HashMap::new).insert(id, slot);
    // the asks of the built-in it starts, by the call's control id (the `call` the message carries)
    let asks = message["call"].as_u64().and_then(AskSlot::open);
    if !send(message) {
        return Err(ExecEnd::Gone);
    }
    let mut deadline = Instant::now() + timeout;
    let mut waiter = Waiter::new();
    let mut cancelled: Option<ExecEnd> = None;
    loop {
        match reply.recv_timeout(Duration::from_millis(20)) {
            Ok(response) => {
                if let Some(end) = cancelled {
                    return Err(end);
                }
                return Ok(response);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(ExecEnd::Gone),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                output::pump(id);
                if let Some(asks) = &asks {
                    asks.answer_waiting(cancelled.is_some(), &mut deadline, session.as_deref_mut());
                }
            }
        }
        if cancelled.is_none() {
            if microprotocol_util::take_abort() {
                waiter.leave();
                if WAITING.load(Ordering::SeqCst) > 0 {
                    microprotocol_util::request_abort(); // ^C stops every call in flight: the next one to look takes it
                }
                cancelled = Some(ExecEnd::Aborted);
            } else if Instant::now() >= deadline {
                waiter.leave();
                cancelled = Some(ExecEnd::TimedOut);
            }
            if cancelled.is_some() {
                // the toolbox kills the child and still answers: wait for that
                send(&json!({"type": "exec_cancel", "id": id}));
            }
        }
        if cancelled.is_some() && Instant::now() >= deadline + Duration::from_secs(microprotocol_util::KILL_GRACE + 5) {
            return Err(cancelled.unwrap_or(ExecEnd::Gone));
        }
    }
}

/// how long a toolbox has to end after its stdin closes, when it holds no shells
const TOOLBOX_STOP_WAIT: Duration = Duration::from_secs(2);

/// how long the toolbox has to end: under `agent-shells` it stops the shells and writes what it stopped
/// (`stopped.json`) first, so it gets the core's wait
fn stop_wait(holds: bool) -> Duration {
    if holds { super::STOP_GRACE } else { TOOLBOX_STOP_WAIT }
}

/// end the toolbox: closing its stdin is the shutdown
pub fn stop() {
    let wait = stop_wait(holds_shells()); // before the stop takes the host
    let Some((child, run_dir)) = begin_stop() else { return };
    for ended in exe::reap_together(vec![child], wait) {
        super::link::log_stopped(tp::TOOLBOX_BIN, &ended, true);
    }
    let _ = std::fs::remove_dir_all(run_dir);
}

/// the first half of `stop`: the toolbox told to end (its stdin closed), not yet
/// waited for, so a caller can stop several together (`cores::stop`). The child
/// and its run directory, which goes once the child has.
pub fn begin_stop() -> Option<(std::process::Child, std::path::PathBuf)> {
    let host = HOST.lock().expect("toolhost lock").take()?;
    tracing::info!(target: "toolbox", "{} stopping, pid {}", tp::TOOLBOX_BIN, host.child.id());
    crate::mcp::reset();
    drop(host.stdin);
    Some((host.child, host.run_dir))
}

/// the earliest toolbox control protocol this harness runs on: every tool
/// honours a request's `cwd`, the tool list goes unasked (and the toolbox
/// tells the core, `notifications/tools/list_changed`, when it changes), a
/// request carries `injected` credentials, an exec streams its output, and
/// a file session's `--file`, `file_mode` and `file_moved` work
/// (`file_session::TOOLBOX_FILE_MODE_PROTOCOL`)
pub const TOOLBOX_PROTOCOL: u64 = microprotocol::file_session::TOOLBOX_FILE_MODE_PROTOCOL as u64;

/// a toolbox older than `TOOLBOX_PROTOCOL` is refused at `ready`, as a core
/// on another protocol is, rather than run on a wire it may not speak
fn protocol_refusal(protocol: u64) -> Option<String> {
    (protocol < TOOLBOX_PROTOCOL).then(|| format!(
        "{bin} speaks control protocol {protocol}, and this harness needs {TOOLBOX_PROTOCOL} or later --- reinstall {bin} \
         from its repo (its install-binaries script), or this harness from its own, so the two match",
        bin = tp::TOOLBOX_BIN))
}

/// the answer to the toolbox's `list_tools`: the model's tools, in MCP's shape
pub fn tools_reply(id: &Value) -> Value {
    json!({"type": "tools", "id": id, "tools": mcp_tools()})
}

/// the same list unasked, with no `id`: the toolbox answers nothing
pub fn tools_push() -> Value {
    json!({"type": "tools", "tools": mcp_tools()})
}

/// at the start of every turn, the tool list as it stands (the scripts' part
/// as the agent started: `dispatch::script_definitions`): the toolbox compares it
/// byte for byte with the last, and only a change (an MCP server's tools, say)
/// makes Claude Code re-fetch. Byte-for-byte stable across turns and builds for the same
/// scripts (sorted directories, insertion-ordered maps, no per-call fields), or
/// every turn would rewrite Claude's cache. False: nothing sent
pub fn push_tools() -> bool {
    crate::mcp::apply_pending();
    sync_commands();
    running() && send(&tools_push())
}

pub(crate) fn mcp_tools() -> Vec<Value> {
    crate::tools::dispatch::model_tools().iter().map(mcp_tool).collect()
}

/// the tools that change nothing and never prompt: Claude Code runs an MCP tool
/// alongside others only when it carries `readOnlyHint`. every other tool (the
/// writers, the runners, a call with `unsandboxed` and the unsandboxed-only tools
/// (`render-web-page`) that ask the human, the curated scripts)
/// stays serial, so a new tool is serial unless it is added here. `set-progress` is pinned too: it
/// changes nothing but its own key in the conversation's meta.json, and no one waits on it
pub const READ_ONLY_TOOLS: [&str; 5] = ["read-file", "read-binary", "fetch-url", "web-search", crate::progress::TOOL];

/// the tools that are not read-only but run beside each other all the same, when the harness
/// offers them its shells: a sandboxed `run-shell` runs in a shell of its own, and needs no
/// approval. They carry the hint too, for the cores to run them side by side; the harness's
/// schedule (`link::next_step`) keeps them apart from the reads and from every other call.
/// The hint must come off `run-shell` if a plan mode is ever passed through to Claude Code
pub const OVERLAPPING_TOOLS: [&str; 1] = ["run-shell"];

/// whether a core may run this tool beside others (it carries `readOnlyHint`)
fn overlaps(name: &str) -> bool {
    READ_ONLY_TOOLS.contains(&name) || (OVERLAPPING_TOOLS.contains(&name) && crate::tools::shells::offered())
}

/// a tool definition as MCP lists it (the harness keeps OpenAI's function shape)
pub fn mcp_tool(definition: &Value) -> Value {
    let function = &definition["function"];
    let mut tool = json!({
        "name": function["name"],
        "description": function["description"],
        "inputSchema": if function["parameters"].is_object() { function["parameters"].clone() } else { json!({"type": "object"}) },
    });
    if function["name"].as_str().is_some_and(overlaps) {
        tool["annotations"] = json!({"readOnlyHint": true});
    }
    // tool search: a deferred tool says so in `_meta`; a tool that stays loaded gets no `_meta` at all
    let (defer, when) = tp::mcp::search_fields_of(definition);
    tp::mcp::put_search_meta(&mut tool, defer, &when);
    tool
}

/// an attachment as MCP content: images inline, anything else named in text
pub fn attachment_content(dir: &Path, name: &str) -> Value {
    use base64::Engine;
    let mime = match Path::new(name).extension().and_then(|e| e.to_str()).map(str::to_lowercase).as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    };
    match (mime, microharness_convos::confined::read_file(&dir.join(name))) {
        (Some(mime), Ok(bytes)) => json!({"type": "image", "mimeType": mime,
                                          "data": base64::engine::general_purpose::STANDARD.encode(bytes)}),
        _ => json!({"type": "text", "text": format!("(attachment {name} is not an image the model can be shown)")}),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// stands in for the shell link and the harness's `agent-shells` offer (`agent_shells_offered`)
    pub(crate) static AGENT_SHELLS: AtomicBool = AtomicBool::new(false);

    /// a stub toolbox serving the control link at `protocol`, started as the session's: it appends each line it
    /// reads to `control` in its folder and answers an `exec` with `{"ok": true, "result": "ran"}`; `arms` are
    /// more bash `case` arms on `$line`, tried first, for the answers a test needs. The folder, and the session loop's
    /// receiver
    pub(crate) fn stub(c: &crate::tools::tests::Ctx, protocol: u64, arms: &str) -> (PathBuf, mpsc::Receiver<FromToolbox>) {
        const SCRIPT: &str = r#"#!/bin/bash
echo '{"type": "ready", "protocol": PROTOCOL}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> 'DIR/control'
  case "$line" in
ARMS
    *'"type": "exec"'*|*'"type":"exec"'*)
      id=$(grep -o '"id": *[0-9]*' <<<"$line" | head -1 | grep -o '[0-9]*$')
      echo "{\"type\": \"exec_result\", \"id\": $id, \"response\": {\"ok\": true, \"result\": \"ran\"}}";;
  esac
done
"#;
        let dir = c.env.root.join("stub-toolbox");
        std::fs::create_dir_all(&dir).unwrap();
        let script = SCRIPT.replace("ARMS", arms).replace("PROTOCOL", &protocol.to_string()).replace("DIR", &dir.to_string_lossy());
        let path = dir.join(tp::TOOLBOX_BIN);
        std::fs::write(&path, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        *crate::tools::hooks::TOOLBOX.lock().unwrap() = Some(path);
        let (tx, rx) = mpsc::channel();
        start(tx).expect("the stub starts");
        (dir, rx)
    }

    /// this process's run dirs (`private_dir`) under the temp dir
    fn own_run_dirs() -> Vec<PathBuf> {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        let prefix = format!("mica-{}-", std::process::id());
        std::fs::read_dir(base).map(|d| d.flatten().map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))).collect()).unwrap_or_default()
    }

    #[test]
    fn a_toolbox_that_does_not_start_leaves_no_run_dir() {
        let c = crate::tools::tests::ctx();
        for script in ["#!/bin/bash\nexit 0\n", "#!/bin/bash\necho '{\"type\": \"ready\", \"protocol\": 1}'\ncat\n"] {
            let dir = c.env.root.join("dead-toolbox");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(tp::TOOLBOX_BIN);
            std::fs::write(&path, script).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            *crate::tools::hooks::TOOLBOX.lock().unwrap() = Some(path);
            let (tx, _rx) = mpsc::channel();
            assert!(start(tx).is_err(), "{script}");
            assert_eq!(own_run_dirs(), Vec::<PathBuf>::new(), "{script}");
        }
    }

    #[test]
    fn a_test_s_ctx_stops_a_running_toolbox_and_its_run_dir_goes() {
        let c = crate::tools::tests::ctx();
        let _ = stub(&c, TOOLBOX_PROTOCOL, "");
        let run = run_dir().expect("running");
        assert!(run.is_dir());
        drop(c);
        assert!(!running() && !run.exists(), "{}", run.display());
    }

    /// the lines the stub has read so far
    pub(crate) fn control(dir: &Path) -> Vec<Value> {
        let text = std::fs::read_to_string(dir.join("control")).unwrap_or_default();
        text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
    }

    /// wait for the stub's reader to end (`Gone`), skipping what it forwards
    fn gone(rx: &mpsc::Receiver<FromToolbox>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Ok(FromToolbox::Gone) = rx.recv_timeout(left) {
                return;
            }
        }
        panic!("the stub's reader never ended");
    }

    #[test]
    fn a_run_shell_goes_to_a_toolbox_holding_the_shells_as_an_exec_with_the_shell_s_id() {
        let c = crate::tools::tests::ctx();
        AGENT_SHELLS.store(true, Ordering::SeqCst);
        let (dir, _rx) = stub(&c, SHELLS_PROTOCOL, "");
        assert!(holds_shells());
        let options = crate::tools::shells::RunOptions::default();
        let result = crate::tools::shells::run("ls", Some("sandboxed-2".into()), None, 5, true, options);
        stop();
        AGENT_SHELLS.store(false, Ordering::SeqCst);
        assert_eq!(result.ok().map(|r| r.text()).as_deref(), Some("ran"));
        let execs: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").collect();
        assert_eq!(execs.len(), 1, "one exec, and no shell-run line: {execs:?}");
        let request = &execs[0]["request"];
        assert_eq!((request["tool"].as_str(), request["sandboxed"].as_bool()), (Some("run-shell"), Some(true)));
        assert_eq!(request["args"]["shell"], "2", "a shown name goes as its id: {request}");
    }

    /// stub arms: the exec serving control call 77 asks with another call's id and with its own, reads the two
    /// answers and ends; a `late` line (sent once that exec has returned, so its slot is gone) asks once more
    const ASK_ARM: &str = r#"    *'"call": 77'*)
      echo '{"type": "ask", "call_id": 78, "kind": "line", "body": {"type": "list-agents"}}'
      echo '{"type": "ask", "call_id": 77, "kind": "line", "body": {"type": "list-agents"}}'
      read -r a; printf '%s\n' "$a" >> 'DIR/control'
      read -r b; printf '%s\n' "$b" >> 'DIR/control'
      id=$(grep -o '"id": *[0-9]*' <<<"$line" | head -1 | grep -o '[0-9]*$')
      echo "{\"type\": \"exec_result\", \"id\": $id, \"response\": {\"ok\": true, \"result\": \"asked\"}}";;
    *'"type": "late"'*)
      echo '{"type": "ask", "call_id": 77, "kind": "line", "body": {"type": "list-agents"}}';;"#;

    #[test]
    fn a_built_in_s_ask_is_answered_only_for_its_own_call_while_it_runs() {
        let c = crate::tools::tests::ctx();
        crate::tools::macro_lines::test_harness::set(|line| {
            vec![json!({"type": "tool-answer", "req": line["req"], "line": line["type"], "ok": true, "detail": "listed"})]
        });
        let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, ASK_ARM);
        set_current_call(77);
        let result = events::with_call("toolu_e2e", "list-agents", &serde_json::Map::new(), true, || {
            exec(&json!({"tool": "list-agents"}), Duration::from_secs(10))
        });
        set_current_call(0);
        assert!(send(&json!({"type": "late"})));
        // the late ask's refusal is the last line the stub reads
        let answers = |dir: &Path| control(dir).into_iter().filter(|l| l["type"] == "answer").collect::<Vec<Value>>();
        let until = Instant::now() + Duration::from_secs(10);
        while answers(&dir).len() < 3 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        stop();
        crate::tools::macro_lines::test_harness::clear();
        assert_eq!(result.ok(), Some(json!({"ok": true, "result": "asked"})));
        let answers = answers(&dir);
        assert_eq!(answers.len(), 3, "{answers:?}");
        let of = |call: u64, ok: bool| answers.iter().filter(|a| a["call_id"] == call && a["ok"] == ok).collect::<Vec<_>>();
        // another call's id: refused at once
        assert_eq!(of(78, false).len(), 1, "{answers:?}");
        // its own: relayed to the harness, and the harness's answer whole
        let own = of(77, true);
        assert_eq!(own.len(), 1, "{answers:?}");
        assert_eq!((own[0]["body"]["line"].as_str(), own[0]["body"]["detail"].as_str()), (Some("list-agents"), Some("listed")));
        // after the call ended: refused
        let late = of(77, false);
        assert!(late.len() == 1 && late[0]["body"].as_str().is_some_and(|w| w.contains("no call in flight")), "{answers:?}");
        // the commands table went at the start, without the macro commands
        let tables: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "commands").collect();
        assert_eq!(tables.len(), 1);
        let names: Vec<&str> = tables[0]["commands"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
        assert!(names.contains(&"agent-rename") && !names.contains(&"agent-sleep"), "{names:?}");
    }

    /// stub arm: the exec serving control call 79 asks for the `version` command, reads the answer and ends
    const COMMAND_ARM: &str = r#"    *'"call": 79'*)
      echo '{"type": "ask", "call_id": 79, "kind": "command", "body": {"command": "version", "arguments": {}}}'
      read -r a; printf '%s\n' "$a" >> 'DIR/control'
      id=$(grep -o '"id": *[0-9]*' <<<"$line" | head -1 | grep -o '[0-9]*$')
      echo "{\"type\": \"exec_result\", \"id\": $id, \"response\": {\"ok\": true, \"result\": \"asked\"}}";;"#;

    #[test]
    fn a_command_asked_for_runs_on_the_session_the_call_lends_and_is_refused_without_it() {
        let c = crate::tools::tests::ctx();
        crate::tools::set_slash_live(true);
        c.gate(true);
        let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, COMMAND_ARM);
        set_current_call(79);
        let request = json!({"tool": "version"});
        let lent = events::with_call("toolu_cmd", "version", &serde_json::Map::new(), true, || {
            exec_lending(&request, Duration::from_secs(10), Some(&mut crate::cores::Session::default()))
        });
        let unlent = events::with_call("toolu_cmd2", "version", &serde_json::Map::new(), true, || {
            exec(&request, Duration::from_secs(10))
        });
        set_current_call(0);
        stop();
        crate::tools::set_slash_live(false);
        assert_eq!(lent.ok(), Some(json!({"ok": true, "result": "asked"})));
        assert!(unlent.is_ok());
        let answers: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "answer").collect();
        assert_eq!(answers.len(), 2, "{answers:?}");
        let said = |a: &Value| a["body"].as_str().unwrap_or_default().to_string();
        assert!(answers[0]["ok"] == true && said(&answers[0]).starts_with("fx-microharness v"), "{answers:?}");
        assert!(answers[1]["ok"] == false && said(&answers[1]).contains("needs the session"), "{answers:?}");
    }

    #[test]
    fn a_toolbox_dying_with_the_shells_is_a_loss_and_a_stop_is_not() {
        let c = crate::tools::tests::ctx();
        AGENT_SHELLS.store(true, Ordering::SeqCst);
        let (_dir, rx) = stub(&c, SHELLS_PROTOCOL, "");
        stop();
        gone(&rx);
        assert_eq!(crate::tools::shells::held::lost_line(), None, "a stop is no loss");
        let (_dir, rx) = stub(&c, SHELLS_PROTOCOL, "");
        let pid = HOST.lock().unwrap().as_ref().map(|h| h.child.id()).expect("running");
        // SAFETY: a signal to the stub, this test's own child
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        gone(&rx);
        let lost = crate::tools::shells::held::lost_line();
        stop();
        AGENT_SHELLS.store(false, Ordering::SeqCst);
        assert_eq!(lost.as_deref(), Some(crate::tools::shells::held::LOST_LINE));
        assert_eq!(crate::tools::shells::held::lost_line(), None, "said once");
    }

    #[test]
    fn a_rename_keeps_the_toolbox_only_under_agent_shells_at_level_11() {
        let old = "2026-12-03-140112+0800-notes";
        let renamed = "2026-12-03-140112+0800-reading-news";
        assert!(serves_renamed(old, renamed, SHELLS_PROTOCOL, true));
        assert!(serves_renamed(old, renamed, SHELLS_PROTOCOL + 1, true));
        // no agent-shells, or a toolbox that takes no identity line: its environment names the old agent
        assert!(!serves_renamed(old, renamed, SHELLS_PROTOCOL, false));
        assert!(!serves_renamed(old, renamed, SHELLS_PROTOCOL - 1, true));
        // another agent (another stamp), or a name with no stamp: a new toolbox
        assert!(!serves_renamed(old, "2026-12-03-140113+0800-notes", SHELLS_PROTOCOL, true));
        assert!(!serves_renamed("notes", "reading-news", SHELLS_PROTOCOL, true));
    }

    #[test]
    fn a_busy_shells_answer_reaches_its_question_and_no_other() {
        let (slot, answer) = mpsc::channel();
        BUSY.lock().unwrap().get_or_insert_with(HashMap::new).insert("busy-test-1".into(), slot);
        shells_up(json!({"type": "busy_shells", "id": "busy-test-9", "shells": []}));
        assert!(answer.try_recv().is_err(), "another question's answer");
        shells_up(json!({"type": "busy_shells", "id": "busy-test-1",
                         "shells": [{"shell": "2", "command": "cargo test"}, {"shell": "1", "label": "dev", "command": "npm run dev", "resume": true}]}));
        let shells = answer.try_recv().unwrap();
        assert_eq!((shells.len(), shells[0].resume, shells[1].resume, shells[1].label.as_deref()), (2, false, true, Some("dev")));
        assert!(BUSY.lock().unwrap().as_ref().is_none_or(|b| !b.contains_key("busy-test-1")), "answered once");
    }

    #[test]
    fn a_shells_line_it_cannot_read_lands_in_the_session_log() {
        let _c = crate::tools::tests::ctx();
        let ((), log) = crate::test_log::logged(|| shells_up(json!({"type": "busy_shells", "shells": "not a list"})));
        assert!(log.contains(" warning pid ") && log.contains("event: toolbox-unreadable")
                && log.contains(r#""type":"busy_shells""#), "{log}");
    }

    /// a stub arm answering each `busy_shells` question: `cargo test` runs in shell 2, without `resume`
    const BUSY_ARM: &str = r#"    *'"type": "busy_shells"'*|*'"type":"busy_shells"'*)
      id=$(grep -o '"busy-[0-9]*"' <<<"$line" | head -1)
      echo "{\"type\": \"busy_shells\", \"id\": $id, \"shells\": [{\"shell\": \"2\", \"command\": \"cargo test\"}]}";;"#;

    fn questions(dir: &Path) -> usize {
        control(dir).iter().filter(|l| l["type"] == "busy_shells").count()
    }

    #[test]
    fn the_agent_restart_tool_is_refused_while_a_command_runs() {
        let c = crate::tools::tests::ctx();
        AGENT_SHELLS.store(true, Ordering::SeqCst);
        let (dir, _rx) = stub(&c, SHELLS_PROTOCOL, BUSY_ARM);
        let checked = crate::tools::slash_tools::checked("agent-restart", "/agent-restart new release");
        stop();
        AGENT_SHELLS.store(false, Ordering::SeqCst);
        assert_eq!(checked, Err("error: restart refused: a command still runs in `sandboxed-2` (`cargo test`) --- \
                                 `shell-wait` for it or `shell-interrupt` it first".into()));
        assert_eq!(questions(&dir), 1);
    }

    #[test]
    fn a_queued_restart_is_refused_while_a_command_runs_and_a_typed_one_goes_ahead_naming_it() {
        let c = crate::tools::tests::ctx();
        crate::restart::reset();
        let conversation = crate::conversation::agents_dir().join("2026-11-20-090000+1100");
        std::fs::create_dir_all(&conversation).unwrap();
        crate::conversation::set_current_path(conversation);
        AGENT_SHELLS.store(true, Ordering::SeqCst);
        let (dir, _rx) = stub(&c, SHELLS_PROTOCOL, BUSY_ARM);
        crate::restart::in_turn(true); // as `run_deferred` runs what a tool queued
        let ((), queued) = events::intercept(|| crate::restart::request("new release"));
        crate::restart::in_turn(false);
        let queued_pending = crate::restart::pending();
        let after_queued = questions(&dir);
        let ((), typed) = events::intercept(|| crate::restart::request("new release"));
        let typed_pending = crate::restart::pending();
        stop();
        AGENT_SHELLS.store(false, Ordering::SeqCst);
        crate::restart::reset();
        assert!(queued.contains("[restart refused: a command still runs in `sandboxed-2` (`cargo test`)"), "{queued}");
        assert!(!queued_pending);
        assert!(typed.contains("[restarting: it stops what still runs in `sandboxed-2` (`cargo test`)]"), "{typed}");
        assert!(typed_pending, "the user's typed restart goes ahead");
        assert_eq!((after_queued, questions(&dir)), (1, 2), "the toolbox asked once per restart");
    }

    #[test]
    fn the_shells_the_toolbox_reran_make_the_next_turn_s_resumed_line() {
        let _c = crate::tools::tests::ctx();
        let _ = crate::tools::shells::resumed::turn_line();
        shells_up(json!({"type": "shells_resumed", "shells": [{"label": "dev-server", "command": "npm run dev"}]}));
        assert_eq!(crate::tools::shells::resumed::turn_line().as_deref(), Some("[shells resumed: dev-server (npm run dev)]"));
        assert_eq!(crate::tools::shells::resumed::turn_line(), None);
    }

    #[test]
    fn the_busy_shells_question_is_its_control_line() {
        let line = serde_json::to_value(tp::shell_link::ShellsDown::BusyShells { id: "busy-1".into() }).unwrap();
        assert_eq!(line, json!({"type": "busy_shells", "id": "busy-1"}));
        assert_eq!(busy_shells(), None, "no toolbox holds the shells");
    }

    #[test]
    fn a_toolbox_holding_shells_gets_the_core_s_stop_wait() {
        assert_eq!(stop_wait(true), crate::cores::STOP_GRACE);
        assert_eq!(stop_wait(false), TOOLBOX_STOP_WAIT);
        // with no toolbox running, nothing is held, and no end of one is a loss
        assert!(!holds_shells());
        assert!(!ended_holding(std::process::id()));
    }

    #[test]
    fn the_identity_line_is_the_wire_s_shells_identity() {
        let line = serde_json::to_value(tp::shell_link::ShellsDown::ShellsIdentity {
            agent: "a".into(), home: "/h".into(), tmp: "/t".into(), package: "/p".into(), agent_shells: true,
        }).unwrap();
        assert_eq!(line, json!({"type": "shells_identity", "agent": "a", "home": "/h", "tmp": "/t", "package": "/p",
                                "agent_shells": true}));
        assert_eq!(SHELLS_PROTOCOL, 11);
    }

    #[test]
    fn an_ask_reaches_only_the_exec_of_its_own_call_while_it_runs() {
        let ask = |call: u64| json!({"type": "ask", "call_id": call, "kind": "line", "body": {"type": "list-agents"}});
        let slot = AskSlot::open(900_001).expect("a slot for a model's call");
        assert!(route_ask(ask(900_001)).is_ok());
        let (kind, body) = slot.asks.try_recv().expect("the ask reached its call's exec");
        assert!(matches!(kind, AskKind::Line));
        assert_eq!(body, json!({"type": "list-agents"}));
        // another call's id: refused at once, and nothing reaches this exec
        let (call, why) = route_ask(ask(900_002)).unwrap_err();
        assert_eq!(call, 900_002);
        assert!(why.starts_with("refused"), "{why}");
        assert!(slot.asks.try_recv().is_err());
        // an unreadable ask is refused, by the id it carries
        let (call, _) = route_ask(json!({"type": "ask", "call_id": 900_001, "kind": 5, "body": {}})).unwrap_err();
        assert_eq!(call, 900_001);
        assert!(slot.asks.try_recv().is_err());
        // the exec ended: its slot is gone, and a late ask is refused
        drop(slot);
        assert!(route_ask(ask(900_001)).is_err());
        // an exec serving no model's call opens none
        assert!(AskSlot::open(0).is_none());
    }

    #[test]
    fn the_answer_line_is_the_wire_s_answer() {
        assert_eq!(answer_line(5, true, json!("done")), json!({"type": "answer", "call_id": 5, "ok": true, "body": "done"}));
        assert_eq!(TOOLS_PROTOCOL, 12);
    }

    #[test]
    fn tools_in_mcp_shape() {
        let definition = json!({"type": "function", "function": {"name": "read-file", "description": "Read a file",
                                                                 "parameters": {"type": "object", "properties": {}}}});
        assert_eq!(mcp_tool(&definition), json!({"name": "read-file", "description": "Read a file",
                                                 "inputSchema": {"type": "object", "properties": {}},
                                                 "annotations": {"readOnlyHint": true}}));
        let bare = json!({"function": {"name": "x", "description": "d"}});
        assert_eq!(mcp_tool(&bare)["inputSchema"], json!({"type": "object"}));
    }

    #[test]
    fn a_deferred_tool_carries_its_search_facts_in_meta_and_a_loaded_one_none() {
        let mut deferred = json!({"type": "function", "function": {"name": "x", "description": "d", "parameters": {"type": "object"}}});
        tp::mcp::put_search_fields(&mut deferred, true, "to do x");
        assert_eq!(mcp_tool(&deferred)["_meta"], json!({"mica/defer": true, "mica/when": "to do x"}));
        let loaded = json!({"function": {"name": "x", "description": "d"}});
        assert!(mcp_tool(&loaded).get("_meta").is_none());
    }

    #[test]
    fn only_the_pinned_read_only_tools_carry_the_hint() {
        let _c = crate::tools::tests::ctx();
        let listed = mcp_tools();
        let hinted: Vec<&str> = listed.iter().filter(|t| t["annotations"]["readOnlyHint"] == json!(true))
            .map(|t| t["name"].as_str().unwrap()).collect();
        let mut want = READ_ONLY_TOOLS.to_vec();
        want.sort();
        let mut got = hinted.clone();
        got.sort();
        assert_eq!(got, want, "every pinned tool must exist, and no other may carry the hint");
        assert!(listed.iter().all(|t| t.get("annotations").is_some() == hinted.contains(&t["name"].as_str().unwrap())));
        // the runners, the writers and the tools that ask the human change things: all serial
        for serial in ["run-shell", "edit-file", "write-file", "run-safe-script", "render-web-page", "provider"] {
            assert!(!hinted.contains(&serial), "{serial}");
        }
        // the Chrome tool is listed to the claude core too, under its bare name alone, and no twin is
        let names: Vec<&str> = listed.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"render-web-page") && !names.iter().any(|n| n.ends_with("-unsandboxed")), "{names:?}");
    }

    /// run-shell carries the hint only while the toolbox holds the agent's shells: without them it is
    /// a one-shot spawn of the toolbox, and serial. The unsandboxed twin asks the human: serial always
    #[test]
    fn run_shell_carries_the_hint_only_when_the_toolbox_holds_the_shells() {
        use std::sync::atomic::Ordering;
        let _c = crate::tools::tests::ctx();
        let hinted = || mcp_tools().iter().filter(|t| t["annotations"]["readOnlyHint"] == json!(true))
            .map(|t| t["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert!(!hinted().contains(&"run-shell".to_string()));
        crate::tools::shells::held::HOLDING.store(true, Ordering::SeqCst);
        let with_shells = hinted();
        crate::tools::shells::held::HOLDING.store(false, Ordering::SeqCst);
        assert!(with_shells.contains(&"run-shell".to_string()), "{with_shells:?}");
        for serial in ["shell-wait", "shell-interrupt", "edit-file"] {
            assert!(!with_shells.contains(&serial.to_string()), "{serial}");
        }
        assert!(READ_ONLY_TOOLS.iter().all(|t| with_shells.contains(&t.to_string())));
    }

    #[test]
    fn the_unasked_tool_list_is_byte_for_byte_stable_and_carries_no_id() {
        let c = crate::tools::tests::ctx();
        c.env.write("ms/.microspace/safe-scripts/ship.py",
                    "# ---\n# description: ships\n# args:\n#   - name: version\n#     description: v\n#   - name: message\n#     description: m\n# stdout: the tag\n# ---\n");
        c.env.write("ms/.microspace/unsafe-scripts/align.py", "# ---\n# description: aligns\n# args: []\n# stdin: markdown\n# ---\n");
        let (first, second) = (dumps(&tools_push()), dumps(&tools_push()));
        assert_eq!(first, second);
        let push = tools_push();
        assert!(push.get("id").is_none());
        assert_eq!(push["tools"], tools_reply(&json!(7))["tools"]); // the list_tools answer, built by the same code
        let names: Vec<&str> = push["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"ship") && names.contains(&"align") && !names.contains(&"align-unsandboxed"), "{names:?}");
    }

    #[test]
    fn no_toolbox_running_no_tool_list_sent() {
        assert!(!push_tools());
    }

    #[test]
    fn a_toolbox_before_this_protocol_is_refused_by_name() {
        assert_eq!(protocol_refusal(TOOLBOX_PROTOCOL), None);
        assert_eq!(protocol_refusal(TOOLBOX_PROTOCOL + 1), None);
        let old = protocol_refusal(TOOLBOX_PROTOCOL - 1).unwrap();
        assert!(old.starts_with(&format!("{} speaks control protocol {}, and this harness needs {TOOLBOX_PROTOCOL} or later",
                                         tp::TOOLBOX_BIN, TOOLBOX_PROTOCOL - 1)), "{old}");
        assert!(protocol_refusal(0).unwrap().contains("reinstall")); // a ready with no protocol at all
    }

    #[test]
    fn an_exec_streams_only_under_a_model_s_call() {
        let request = json!({"tool": "run-shell"});
        let plain = json!({"type": "exec", "id": 4, "request": request});
        assert_eq!(exec_message(4, &request, "", 9, "", ""), plain, "no call to show it under");
        assert_eq!(exec_message(4, &request, "toolu_1", 9, "", ""),
                   json!({"type": "exec", "id": 4, "request": request, "stream": true, "call": 9}));
        assert_eq!(exec_message(4, &request, "toolu_1", 0, "", ""),
                   json!({"type": "exec", "id": 4, "request": request, "stream": true}), "no control call: no heartbeat link");
    }

    #[test]
    fn an_exec_names_the_agent_by_its_directory_name_as_it_is_now() {
        let request = json!({"tool": "run-shell"});
        assert_eq!(exec_message(4, &request, "", 0, "2026-11-22-125933+0800-scratch", ""),
                   json!({"type": "exec", "id": 4, "request": request, "agent": "2026-11-22-125933+0800-scratch"}));
        assert_eq!(exec_message(5, &request, "toolu_1", 9, "2026-11-22-125933+0800", ""),
                   json!({"type": "exec", "id": 5, "request": request, "stream": true, "call": 9, "agent": "2026-11-22-125933+0800"}));
    }

    #[test]
    fn an_exec_names_the_home_as_it_is_now() {
        let request = json!({"tool": "run-shell"});
        assert_eq!(exec_message(6, &request, "", 0, "", "/ms/docs"),
                   json!({"type": "exec", "id": 6, "request": request, "home": "/ms/docs"}));
    }

    #[test]
    fn a_log_message_lands_in_the_session_log() {
        let _c = crate::tools::tests::ctx();
        let ((), log) = crate::test_log::logged(|| {
            log_line(&json!({"type": "log", "message": "fx-microtoolbox: refused MCP connection 3: wrong token"}))
        });
        assert!(log.contains("event: toolbox-log") && log.contains(r#""toolbox":"fx-microtoolbox""#)
                && log.contains("refused MCP connection 3: wrong token"), "{log}");
    }

    #[test]
    fn a_call_with_no_receiver_is_answered_with_an_error_and_logged() {
        let _c = crate::tools::tests::ctx();
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let ((), log) = crate::test_log::logged(|| forward(&tx, 1, json!({"type": "call", "id": 7, "name": "read-file"})));
        assert!(log.contains("event: toolbox-undeliverable") && log.contains(r#""id":7"#), "{log}");
        let reply = undeliverable_reply(&json!(7));
        assert_eq!((reply["type"].as_str(), reply["id"].as_u64(), reply["is_error"].as_bool()), (Some("result"), Some(7), Some(true)));
        assert!(reply["content"][0]["text"].as_str().is_some_and(|t| t.contains("not run")), "{reply}");
    }

    #[test]
    fn a_message_that_is_no_call_is_dropped_quietly_and_a_delivered_call_is_not_answered() {
        let _c = crate::tools::tests::ctx();
        let (tx, rx) = mpsc::channel();
        let ((), log) = crate::test_log::logged(|| {
            forward(&tx, 1, json!({"type": "call", "id": 1}));
            assert!(matches!(rx.try_recv(), Ok(FromToolbox::Message(m)) if m["id"] == 1));
            drop(rx);
            forward(&tx, 1, json!({"type": "cancel", "id": 2}));
        });
        assert!(!log.contains("toolbox-undeliverable"), "{log}");
    }

    #[test]
    fn a_reader_writes_nothing_when_its_toolbox_is_not_the_current_one() {
        // no toolbox is current here, so no process is the current one
        assert!(!send_to(std::process::id(), &json!({"type": "result", "id": 1})));
    }

    #[test]
    fn attachments_as_content() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.path().join("b.pdf"), b"%PDF").unwrap();
        let image = attachment_content(dir.path(), "a.png");
        assert_eq!((image["type"].as_str(), image["mimeType"].as_str()), (Some("image"), Some("image/png")));
        assert_eq!(attachment_content(dir.path(), "b.pdf")["type"], "text");
    }
}
