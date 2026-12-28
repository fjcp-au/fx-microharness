//! The agent's own shells, held by its toolbox (`held`; fx-microprotocol's docs/agent-shells.md): when the toolbox
//! holds them, `run-shell` runs in long-running shells the human watches, rather than in a fresh sandboxed shell per
//! call.
//!
//! - **`run-shell`** runs in one (its `shell` argument names one; omitted, the agent's own); with
//!   `unsandboxed: true` it runs in shell `!`, after the human's approval, as ever
//! - **Names:** `run-shell`'s `name` names (or renames) the shell the command lands in, and `shell` takes a name as
//!   well as a number; a result's `shell:` row reads the name. `!` is never named, so the twin sends no `name`
//! - **Shown names** (the shell names design, 042542; item 141117): a shell with no name is named for its sandbox,
//!   from its id: shell `1` is `sandboxed`, shell `2` is `sandboxed-2`, `!` is `unsandboxed`. `shell` takes these
//!   too, and the old names of the first of each kind, `sandboxed-1` and `unsandboxed-1`; a name of these forms is
//!   refused. The exec carries the id
//! - **A timeout doesn't kill:** the answer comes with the output so far and the command runs on;
//!   **`shell-wait`** collects the rest, and **`shell-interrupt`** sends ^C, then waits as `shell-wait`
//! - **Resuming:** `run-shell`'s `resume` runs the command again in this shell when the macrospace reopens; it
//!   needs `name`, a sandboxed call and one line, and is refused before anything runs otherwise
//! - **Without held shells** (a plain terminal, a direct connection, or a toolbox that lost or never took its shell
//!   link): none of this, `run-shell` is the one-shot
//!   spawn, and a `resume` is refused (it would be dropped silently)
//! - **The harness's own shells are gone** (the `shell-run` lines; item 105914): maha offers `agent-shells` beside
//!   `shells`, so MICA never sends one
//! - **The wire helpers** for MICA's other lines to the harness (`send`, `heard`, `call_id`) live here; the wait for
//!   an answer is `crate::waiter`'s

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

use microprotocol as tp;
use microprotocol_util::pyfmt::dumps_indent_unicode;
use microprotocol::shell;
use microprotocol::ui_events::{Event as WireEvent, Request};
use serde_json::{json, Map, Value};

use super::{declined, gate_unsandboxed, ToolResult};

pub mod held;
pub mod resumed;
use microharness_events::events::{self, Attention, Event};
use microharness_events::gates;

/// the tools a folder session's shells add
pub const TOOLS: [&str; 2] = ["shell-wait", "shell-interrupt"];

/// the shell an unsandboxed `run-shell` runs in
pub const UNSANDBOXED: &str = "!";

/// how much longer than its timeout a call waits for the toolbox's answer
/// (the toolbox answers at the timeout itself, with the output so far)
const ANSWER_MARGIN: Duration = Duration::from_secs(30);

/// whether the agent's commands go to its shells: the toolbox holds them (a file agent has them too, as a folder
/// agent does)
pub fn offered() -> bool {
    held::on()
}

/// how many leading rows of a one-shot run's result are its header (the toolbox's run without its shells): the
/// rows up to its `exit code: N`, when the first is `cwd: `; a quiet run has those rows and no output section.
/// None for any other result, a held shell's bare reply among them
pub fn one_shot_rows(lines: &[&str]) -> Option<usize> {
    if !lines.first()?.starts_with("cwd: ") {
        return None;
    }
    lines.iter().take(3).position(|l| l.starts_with("exit code:")).map(|at| at + 1)
}

/// the model's tools, adjusted for the agent's shells when the toolbox holds them:
/// `run-shell` takes a `shell`, a `name` and `resume`, a timeout no longer kills, and `shell-wait`
/// and `shell-interrupt` follow it
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    if !offered() {
        return all;
    }
    for tool in all.iter_mut() {
        if tool["function"]["name"].as_str() == Some("run-shell") {
            tool["function"]["description"] = json!(format!("{} {UNSANDBOXED_SENTENCE}", RUN_SHELL_NAMED.as_str()));
            let properties = &mut tool["function"]["parameters"]["properties"];
            properties["shell"] = json!({"type": "string", "description": SHELL_ARG});
            properties["name"] = json!({"type": "string", "description": NAME_ARG.as_str()});
            properties["resume"] = json!({"type": "boolean", "description": RESUME_ARG});
            properties["timeout"]["description"] = json!(TIMEOUT_ARG);
            limit_properties(tool);
        }
    }
    let at = all.iter().position(|t| t["function"]["name"] == "run-shell").map_or(all.len(), |i| i + 1);
    all.splice(at..at, definitions());
    all
}

/// `filter`, `head` and `tail` on a run-shell tool definition
fn limit_properties(tool: &mut Value) {
    let properties = &mut tool["function"]["parameters"]["properties"];
    properties["filter"] = json!({"type": "string", "description": FILTER_ARG.as_str()});
    properties["head"] = json!({"type": "integer", "description": HEAD_ARG});
    properties["tail"] = json!({"type": "integer", "description": TAIL_ARG});
}

const HEAD_ARG: &str = "optional positive integer: only the first N of the output lines you would otherwise get (all, or the \
    `filter` matches), with a note where lines are left out. use it instead of piping through head.";

const TAIL_ARG: &str = "optional positive integer: only the last N of the output lines you would otherwise get (all, or the \
    `filter` matches), with a note where lines are left out. use it instead of piping through tail.";

static RUN_SHELL: LazyLock<String> = LazyLock::new(|| format!("run shell commands in this folder session's shared terminal: long-running shells (zsh by default), sandboxed \
    (file writes only where the [toolbox] rules allow, network only through the sandbox's local proxy), that the human \
    watches. a shell keeps its state from command to command (directory, environment, an activated venv). no approval \
    needed --- try this first. `filter`, `head` and `tail` trim only what you get: the human sees every line live, and the \
    exit code stays the command's own. several commands go as separate lines, run in order, stopping at the first failure. stdin is /dev/null: avoid interactive commands. returns the exit code and the output. at the \
    timeout the command is NOT killed: you get the output so far, it runs on, and shell-wait collects the rest \
    (shell-interrupt stops it). run-shell calls in one block run side by side, each in a shell of its own (up to {} at once; two that name the \
    same shell run one after the other): put independent commands in one block, and commands that depend on each other \
    in one call, on separate lines.", shell::MAX_SANDBOXED));

/// `run-shell`'s description: the base, whose shells are yours and named for you, and how to name another
static RUN_SHELL_NAMED: LazyLock<String> = LazyLock::new(|| format!("{} the shells are your own, named for you: a command goes to your \
    own shell, `sandboxed`, unless it's busy, and then to another of yours, `sandboxed-2` and so on. pass `name` to name a shell for a long job, \
    a server or a watch in it (e.g. `cargo-build` or `dev-server`): the human sees the name beside the shell, and shell-wait \
    and shell-interrupt reach it by name.", RUN_SHELL.as_str()));

/// what `run-shell`'s description says of `unsandboxed: true`, the shell it runs in named
const UNSANDBOXED_SENTENCE: &str = "with `unsandboxed: true` the commands run directly on the host with full access, in your own \
    unsandboxed shell, `unsandboxed`, and the human approves each call with y/N (`shell` and `name` are then ignored): only \
    when the sandboxed call failed with 'Operation not permitted' (EPERM), or when you know you need network access or \
    writes outside the current directory.";

static FILTER_ARG: LazyLock<String> = LazyLock::new(|| {
    format!("optional regex: you get only the output lines that match, a count of the rest, and the last {} lines when \
             the command fails. use it for test runs and builds instead of piping through grep.", shell::FAILURE_TAIL_LINES)
});

const SHELL_ARG: &str = "the shell to run in: its name (`sandboxed`, `sandboxed-2`, ..., or one `name` gave it) or its number, '1', '2', ... (a busy one queues the \
    command behind its own); omitted, your own shell, or another of yours when it's busy. name a shell only \
    for a command that must follow the one before it.";


static NAME_ARG: LazyLock<String> = LazyLock::new(|| format!("optional: names (or renames) the shell this command runs in: a slug of lower-case letters, digits and \
    hyphens, up to {} characters, never a bare number, `sandboxed`, `unsandboxed`, `sandboxed-<n>` or `unsandboxed-<n>`; unique among the open shells (a taken name is refused, and nothing \
    runs). omitted, the shell keeps its name.", shell::LABEL_MAX));

const RESUME_ARG: &str = "true: if the macrospace closes while this command runs, it runs again in this shell when the macrospace \
    reopens; for a watcher loop or a server, never a build, a test or a release. it needs `name` and a command of one line, \
    never with `unsandboxed: true`; the result says `resume: yes` when it took.";

/// why a `resume` is refused when the toolbox holds no shells (the one-shot shell is never brought back)
const RESUME_UNOFFERED: &str = "error: nothing ran --- no shell held for this agent can be brought back when the macrospace \
                                reopens: leave `resume` out (the shell won't come back)";

const TIMEOUT_ARG: &str = "seconds to wait for the command (default 60); at the timeout it runs on, and shell-wait collects \
    the rest.";

fn definitions() -> Vec<Value> {
    let which = "the shell the command runs in, as the earlier result named it: its name (`sandboxed`, `sandboxed-2`, \
                 `unsandboxed`, or one `name` gave it), or its number '1', '2', ... or '!'.";
    let shell = json!({"type": "string", "description": which});
    vec![
        json!({"type": "function", "function": {"name": "shell-wait",
            "description": "wait for the rest of a command that outlived its timeout in one of this folder session's \
                            shells, and collect its output since the last result. returns as run-shell does: the exit \
                            code once it ends, or the output so far and that it still runs.",
            "parameters": {"type": "object", "properties": {
                "shell": shell,
                "timeout": {"type": "integer", "description": "seconds to wait (default 60); the command runs on after it."}},
                "required": ["shell"]}}}),
        json!({"type": "function", "function": {"name": "shell-interrupt",
            "description": "stop the command running in one of this folder session's shells: ^C to it, then wait as \
                            shell-wait does, and collect its output since the last result.",
            "parameters": {"type": "object", "properties": {
                "shell": shell,
                "timeout": {"type": "integer",
                            "description": format!("seconds to wait for it to end after the ^C (default {}).",
                                                   shell::INTERRUPT_WAIT_SECS)}},
                "required": ["shell"]}}}),
    ]
}

/// a tool call the shells take: run-shell (and its twin), shell-wait,
/// shell-interrupt. None when it isn't theirs, or the toolbox holds no shells
pub fn run_tool(base: &str, name: &str, args: &Map<String, Value>, sandboxed: bool) -> Option<Result<ToolResult, String>> {
    if !offered() {
        // without the agent's shells the command would run in a shell of its own, which never comes back
        return (base == "run-shell" && tp::flag(args, "resume")).then(|| Ok(Ok(RESUME_UNOFFERED.to_string().into())));
    }
    let int = |key: &str, default: i64| tp::int_arg(args, key, default);
    let text = |key: &str| tp::arg(args, key).filter(|v| microprotocol_util::pyfmt::truthy(v)).map(microprotocol_util::pyfmt::py_str);
    Some(match (base, name) {
        ("run-shell", _) => int("timeout", 60).map(|t| run(&tp::arg_str(args, "command"), text("shell"), text("name"), t, sandboxed, RunOptions {
            filter: text("filter"), head: crate::tools::limit_arg(args, "head"), tail: crate::tools::limit_arg(args, "tail"),
            resume: tp::flag(args, "resume") })),
        (_, "shell-wait") => int("timeout", 60).map(|t| wait(&text("shell").unwrap_or_default(), t)),
        (_, "shell-interrupt") => match tp::arg(args, "timeout") {
            None => Ok(interrupt(&text("shell").unwrap_or_default(), None)),
            Some(_) => int("timeout", 0).map(|t| interrupt(&text("shell").unwrap_or_default(), Some(t))),
        },
        _ => return None,
    })
}

/// the call's options beyond the command and its shell: how much of its output the model gets (`filter`, `head`
/// and `tail`), and whether the shell comes back when the macrospace reopens (`resume`)
#[derive(Default)]
pub struct RunOptions {
    pub filter: Option<String>,
    pub head: Option<u64>,
    pub tail: Option<u64>,
    pub resume: bool,
}

/// why a `resume` can't be kept, before anything runs: the unsandboxed shell (never brought back), no `name` (the
/// agent reaches a resumed shell by it), or more than one line (one command, so nothing runs ahead of the loop on the
/// way back)
fn resume_refusal(command: &str, name: Option<&str>, sandboxed: bool) -> Option<&'static str> {
    if !sandboxed {
        Some("error: nothing ran --- `resume` never goes with `unsandboxed: true`: the unsandboxed shell is never brought back")
    } else if name.is_none_or(str::is_empty) {
        Some("error: nothing ran --- `resume` needs `name`: a resumed shell is reached by its name")
    } else if command.lines().filter(|l| !l.trim().is_empty()).count() > 1 {
        Some("error: nothing ran --- `resume` takes a command of one line: join the steps on one line (`;` or `&&`)")
    } else {
        None
    }
}

/// what the model is told when `run-shell`'s `shell` asks for the unsandboxed shell
const REFUSED_BANG: &str = "error: nothing ran --- `run-shell` never runs in shell `!`, the unsandboxed shell: leave `shell` out or name a \
                            sandboxed one, and pass `unsandboxed: true` (the human approves each call) for a command that needs the host";

/// whether a `shell` argument asks for the unsandboxed shell: a number or a label never holds a `!` (a label is lower-case
/// letters, digits and hyphens), so any `!` is the shell `!` (or the old shown name, `unsandboxed (!)`); its shown name
/// `unsandboxed` (or the old `unsandboxed-1`) is `!` by `id_of`
fn names_the_unsandboxed_shell(shell: &str) -> bool {
    shell.contains(UNSANDBOXED) || id_of(shell).contains(UNSANDBOXED)
}

/// `run-shell` (or the twin, `sandboxed` false: shell `!`, after the approval)
pub fn run(command: &str, shell: Option<String>, name: Option<String>, timeout: i64, sandboxed: bool, options: RunOptions) -> ToolResult {
    // a direct call's output is left uncut: its card caps it, and the model gets a note (cores::direct)
    let whole = crate::cores::direct::current();
    let RunOptions { filter, head, tail, resume } = options;
    // the sandboxed tool never reaches shell `!`: only the twin does, behind the approval
    if sandboxed && shell.as_deref().is_some_and(names_the_unsandboxed_shell) {
        return Ok(REFUSED_BANG.to_string().into());
    }
    // before the approval: a twin's `resume` is refused without asking the human
    if let Some(why) = resume.then(|| resume_refusal(command, name.as_deref(), sandboxed)).flatten() {
        return Ok(why.to_string().into());
    }
    if let Some(Err(e)) = filter.as_deref().map(regex::Regex::new) {
        return Ok(format!("error: bad filter {:?}: {e}", filter.unwrap_or_default()).into());
    }
    // the twin's shell `!` is never named, so it sends no name whatever the call said
    let label = if sandboxed { name } else { None };
    if let Some(label) = &label {
        if !shell::is_valid_label(label) || reserved(label).is_some() {
            return Ok(format!("error: nothing ran --- {}", bad_name(label)).into());
        }
    }
    let shell = if sandboxed { shell } else { Some(UNSANDBOXED.to_string()) };
    let attention = if sandboxed { Attention::Plain } else { Attention::Stop };
    events::emit(events::tool_banner("RUN SHELL", command, attention));
    let place = shell.as_deref().map(|s| format!(" in shell {s}")).unwrap_or_default();
    let place = match &label {
        Some(label) => format!("{place}, naming it {label}"),
        None => place,
    };
    events::emit(Event::Narration { text: format!("runs{}{place}: {command}", if sandboxed { "" } else { " (UNSANDBOXED)" }) });
    let timeout = microprotocol_util::shell_timeout(timeout);
    if !sandboxed && !gates::unsandboxed_pass_live() {
        let detail = dumps_indent_unicode(&json!({"command": command, "timeout": timeout}), 2);
        let (approved, comment) = gate_unsandboxed(&format!("unsandboxed run-shell: {command}"), &detail)?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    } else if !sandboxed {
        // the five-minute pass let it through: the audit log says so
        microharness_events::audit::pass_approval("unsandboxed run-shell");
    }
    // the toolbox picks the unsandboxed shell by `sandboxed`: the `!` is never sent; a shown name goes as its id
    let options = RunOptions { filter, head, tail, resume };
    let id = shell.as_deref().filter(|_| sandboxed).map(id_of);
    let args = held::run_args(command, id.as_deref(), label.as_deref(), timeout, &options, whole);
    held::run(&args, timeout, sandboxed)
}

/// `shell-wait`: the rest of a command a timeout left running
pub fn wait(shell: &str, timeout: i64) -> ToolResult {
    events::emit(events::tool_banner("SHELL WAIT", format!("shell {shell}"), Attention::Plain));
    events::emit(Event::Narration { text: format!("waits for shell {shell}") });
    held::wait(&id_of(shell), microprotocol_util::shell_timeout(timeout))
}

/// `shell-interrupt`: ^C to the shell's command, then a wait
pub fn interrupt(shell: &str, timeout: Option<i64>) -> ToolResult {
    events::emit(events::tool_banner("SHELL INTERRUPT", format!("shell {shell}"), Attention::Plain));
    events::emit(Event::Narration { text: format!("interrupts shell {shell}") });
    held::interrupt(&id_of(shell), timeout.map(microprotocol_util::shell_timeout))
}

/// the shell id a call's `shell` means: a shown name (`sandboxed`, `sandboxed-2`, `unsandboxed`, or an old one) is
/// its shell's id; anything else stands for itself (an id, a name the toolbox knows, or a reserved name of no shell,
/// which the toolbox refuses)
fn id_of(shell: &str) -> String {
    reserved(shell).flatten().unwrap_or_else(|| shell.to_string())
}

/// the shells' ids: `1` to `MAX_SANDBOXED`, then `!`
fn shell_ids() -> impl Iterator<Item = String> {
    (1..=shell::MAX_SANDBOXED).map(|n| n.to_string()).chain([UNSANDBOXED.to_string()])
}

/// the shown name of a sandboxed shell: plain for the first, with `-N` for shell `N` after it
const SANDBOXED_NAME: &str = "sandboxed";
/// the shown name of the unsandboxed shell, `!`
const UNSANDBOXED_NAME: &str = "unsandboxed";

/// the name a shell has without a label, from its id: the first of a kind is plain (item 141117): shell `1` is
/// `sandboxed`, shell `N` after it `sandboxed-N`, `!` is `unsandboxed`
fn derived_name(id: &str) -> Option<String> {
    if id == UNSANDBOXED {
        return Some(UNSANDBOXED_NAME.to_string());
    }
    let n = id.parse::<usize>().ok().filter(|n| (1..=shell::MAX_SANDBOXED).contains(n) && n.to_string() == id)?;
    Some(if n == 1 { SANDBOXED_NAME.to_string() } else { format!("{SANDBOXED_NAME}-{n}") })
}

/// a name of a reserved form, `sandboxed`, `unsandboxed`, `sandboxed-<digits>` or `unsandboxed-<digits>`: the id it
/// names (`None` when it names no shell, e.g. `sandboxed-5` or `sandboxed-02`); `None` outright for any other name.
/// The old shown name of the first of each kind, `sandboxed-1` or `unsandboxed-1`, still names it
fn reserved(name: &str) -> Option<Option<String>> {
    let kind = [SANDBOXED_NAME, UNSANDBOXED_NAME].into_iter().find(|kind| {
        name == *kind
            || name.strip_prefix(kind).and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    })?;
    let name = if name.strip_prefix(kind) == Some("-1") { kind } else { name };
    Some(shell_ids().find(|id| derived_name(id).as_deref() == Some(name)))
}

/// why a name is refused, for the model: what a name may be
fn bad_name(name: &str) -> String {
    format!("{name:?} is not a shell name: use lower-case letters, digits and single hyphens, up to {} characters, \
             starting and ending with a letter or digit, never a bare number, and never `sandboxed`, `unsandboxed`, \
             `sandboxed-<n>` or `unsandboxed-<n>`, the names shells have without one (shell `!` takes none)", shell::LABEL_MAX)
}

/// a shell as a result names it, and as a later call may reach it: its label, else the name its id gives
/// (`sandboxed`, `sandboxed-2`, `unsandboxed` for `!`, which the wire never labels); an id of no shell as it is
fn shown(shell: &str, label: Option<&str>) -> String {
    label.map(str::to_string).or_else(|| derived_name(shell)).unwrap_or_else(|| shell.to_string())
}

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

/// the model's call being served (its `tool-banner`'s), else one of MICA's own
pub(crate) fn call_id() -> String {
    let call = events::current_call();
    if call.is_empty() { format!("mica-shell-{}", NEXT_CALL.fetch_add(1, Ordering::SeqCst)) } else { call }
}

/// an answer from the harness to one of MICA's own lines (the JSONL reader's thread): to the call or command
/// waiting for it
pub fn heard(answer: Request) {
    match answer {
        // the pacer's answer to `set-pacing` (docs/pacing.md)
        Request::PacingAnswer { .. } => super::pacing::heard(answer),
        // the answer to `/emergency-on` or `/emergency-off` with names (docs/emergency-provider.md)
        Request::EmergencyResult { .. } => crate::emergency_provider::remote::heard(answer),
        // the answer to `/send-command` (fx-microprotocol's docs/agent-command.md)
        Request::AgentCommandResult { .. } => crate::agent_command::heard(answer),
        // agent starting's answers (a test's stand-in harness sends them through here)
        _ => super::agents::heard(answer),
    }
}

/// one line to the harness (a test's stand-in answers it at once)
pub(crate) fn send(line: WireEvent) {
    #[cfg(test)]
    let answers = test_harness::answer(&line);
    events::emit(Event::ShellRequest { line });
    #[cfg(test)]
    answers.into_iter().for_each(heard);
}

/// a test's own budget for the harness's answer
#[cfg(test)]
pub(crate) static TEST_BUDGET_MS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn test_budget(budget: Duration) -> Duration {
    #[cfg(test)]
    if let ms @ 1.. = TEST_BUDGET_MS.load(Ordering::SeqCst) {
        return Duration::from_millis(ms);
    }
    budget
}

/// a stand-in harness for tests: what it answers each line with
#[cfg(test)]
pub(crate) mod test_harness {
    use std::sync::Mutex;

    use microprotocol::ui_events::{Event as WireEvent, Request};

    type Answerer = Box<dyn FnMut(&WireEvent) -> Vec<Request> + Send>;

    static ANSWERER: Mutex<Option<Answerer>> = Mutex::new(None);

    pub(crate) fn set(answerer: impl FnMut(&WireEvent) -> Vec<Request> + Send + 'static) {
        *ANSWERER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(answerer));
    }

    pub(crate) fn clear() {
        *ANSWERER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn answer(line: &WireEvent) -> Vec<Request> {
        ANSWERER.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|a| a(line)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
