//! The core-to-front-end seam: every observable thing the agent core does is
//! an `Event` (what happened, never how to draw it) delivered to a
//! `Frontend`, and every human gate is a request/response on the same trait.
//! There is one implementation, `ui::jsonl::Jsonl`: every event and gate is a
//! JSON line (docs/protocol.md), carried either to stdout (`--jsonl`) or to
//! the terminal UI (`ui::tui`), which draws it --- one path out of the core.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use microprotocol::ui_events::{
    Activity as WireActivity, Attention as WireAttention, Event as WireEvent, NetReport, UsageLimits, UsageSpend, Voice as WireVoice,
};
use microprotocol::entry::Entry;
pub use microprotocol::mcp::ToolSource;
pub use microprotocol_util::spawn::OutputStream;
pub use microprotocol::ui_events::{ReplayReason, Severity};
use serde_json::{Map, Value};

use crate::gates::{GateEnd, Prompted};

/// what the session is doing, for a tab title or a status light
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Away,
    Working,
    Question,
    Approval,
}

/// one observable thing the core did
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// the model's finished answer, one piece
    Answer {
        text: String,
    },
    /// the next piece of the answer while it streams (a core's; the whole
    /// `Answer` still follows)
    AnswerDelta {
        text: String,
    },
    /// a replay starts (a session start, a switch, an inbound `replay` or
    /// `replay-more`): the conversation's stamp, why, and the request's `tag`
    /// echoed. Only `History` follows, up to `HistoryDone` (`emit_run`)
    HistoryBegin {
        conversation: String,
        reason: ReplayReason,
        tag: String,
    },
    /// one entry of the current segment inside a replay, capped, for a front
    /// end that did not watch it being filed
    History {
        entry: Entry,
    },
    /// the replay is over; `omitted` older entries were left out
    HistoryDone {
        omitted: u64,
    },
    /// an entry just filed that no other event shows (`user`, a `$$`
    /// `shell`, `retract`), capped as `History` is
    Entry {
        entry: Entry,
    },
    /// one harness-voice line: status, warning, error, notice. `voice` says
    /// whether the line is the harness speaking (green) or a plain status
    /// line; `blank_after` carries the trailing blank some callers printed
    Notice {
        text: String,
        voice: Voice,
        blank_after: bool,
        /// the line owes a separator blank above it (console::say's leading
        /// separate, at the split); plain lines and bare harness lines owe none
        separate: bool,
        /// how serious the line is: info (the default), warning or error
        severity: Severity,
    },
    /// one thinking-echo dot (progress, not content)
    ThinkingDot,
    /// the next piece of the model's thinking while it streams (a core's;
    /// live only: never logged, recorded or replayed)
    ThinkingDelta {
        text: String,
    },
    /// a tool call's banner: the bracketed name, the shown arguments, and the
    /// icon's meaning (drawing picks the glyph and the colours); `tool` and
    /// `arguments` are the call itself (the canonical name, the model's own
    /// arguments), and `call` its id, all empty outside a model's call --- see
    /// `tool_banner`
    ToolBanner {
        name: String,
        args: String,
        attention: Attention,
        tool: String,
        arguments: Option<Value>,
        call: String,
        /// where the tool came from (an MCP server); None for the harness's
        /// own tools and scripts --- see `with_source`
        source: Option<ToolSource>,
        /// where the model's call runs, as the audit's `sandboxed` (`false`:
        /// the host); None outside a model's call --- see `with_call`
        sandboxed: Option<bool>,
    },
    /// a running call's output as it arrives, for display only: never in
    /// the model's result, never recorded (cores::output)
    ToolOutput {
        call: String,
        stream: OutputStream,
        text: String,
        dropped: Option<u64>,
        tail: bool,
    },
    /// a tool call ended: whether it worked, and one short line saying how (`summary`);
    /// `call` as on its banner; `output` is the text the model got, cut as a replay's field is (`tool_result_output`), with
    /// `output_bytes` its full length when cut; `show` is a direct call's card, the text the user sees as it is
    ToolResult {
        tool: String,
        ok: bool,
        summary: String,
        call: String,
        output: String,
        output_bytes: Option<u64>,
        show: Option<microprotocol::ui_events::Show>,
    },
    /// an in-progress operation's open line ("Compacting... "): separated,
    /// then left open --- the operation's completion appends on the same line
    Progress {
        text: String,
    },
    /// the open progress line's completion, appended where it left off
    ProgressDone {
        text: String,
        blank_after: bool,
    },
    /// an activity event: the feed-line summary of what a tool call does
    ActivityEvent {
        text: String,
    },
    /// an activity event that only narrates the call its `ToolBanner` just
    /// announced (on the wire: `activity-event` marked `narration`)
    Narration {
        text: String,
    },
    /// a session-proxy report's line (its `Notice` or its `ActivityEvent`)
    /// with the report itself, as `net` beside the line's own fields, for a
    /// client that draws it with the call that made it (`netproxy::relay`)
    WithNet {
        event: Box<Event>,
        net: NetReport,
    },
    /// the tab title's activity (working, idle, a gate waiting), and MICA's
    /// `step` beyond it: `compacting` while a compaction runs, else None
    Title {
        activity: Activity,
        step: Option<String>,
    },
    /// an eager blank line (after the human's submission, before the model)
    BlankLine,
    /// the current conversation changed: its short ID (empty is valid) and
    /// its stamp (YYYY-MM-DD-HHMMSS±HHMM; empty when it has none)
    ConversationChanged {
        id: String,
        stamp: String,
    },
    /// the current conversation's working directory, in
    /// `microprotocol_util::workdir`'s form: after every ConversationChanged, and
    /// on every change, with the agent's home in the same form (the default one too: `.`). The harness's own: one
    /// from a core is dropped
    CwdChanged {
        cwd: String,
        home: String,
    },
    /// the agent's own progress (`set-progress`; fx-microprotocol's docs/agent-progress.md), none when
    /// cleared: after every CwdChanged at a start and a switch, and on every change. The harness's own:
    /// one from a core is dropped; the terminal UI draws nothing
    AgentProgress(Option<microprotocol::agents::AgentProgress>),
    /// the agent's meta, whole every time (fx-microprotocol's docs/star-agents.md): `starred` and `stay_awake`; at every
    /// session start and switch, and on every change. The harness's own: one from a core is dropped; the
    /// terminal UI draws nothing
    MetaChanged {
        starred: bool,
        stay_awake: bool,
    },
    /// the agent's usage limit, or none (fx-microprotocol's docs/limits.md): a last-value event, at every session
    /// start and switch, on every change and after a `replay`. The harness's own: one from a core is dropped;
    /// the terminal UI draws nothing (its notices say it); never recorded
    Limit(Option<microprotocol::limits::LimitNotice>),
    /// a mid-session switch: the front end draws a divider, and the switch's
    /// replay follows (`fresh` for a new conversation)
    ConversationDivider {
        id: String,
        fresh: bool,
    },
    /// the inference provider in use (at startup, and on every change)
    ProviderChanged {
        name: String,
        /// whether the provider reports account usage figures (a
        /// subscription: true; an API key: false); None when not known
        usage_limits: Option<bool>,
        /// the tier the binding's model came from, when it came from one (`large`); None for a provider, shorthand or
        /// model pin, which no tier moves
        tier: Option<String>,
        /// the Claude account the agent runs on, by its name in the record (since v6.17.0); None for another provider,
        /// no account set, or a lone `default` (docs/claude-accounts.md, "In the status line")
        account: Option<String>,
        /// the agent runs on the emergency provider (docs/emergency-provider.md); false when it does not
        emergency: bool,
        /// the emergency provider's name, when `emergency`; None otherwise
        emergency_provider: Option<String>,
        /// the provider's name a person reads ("Claude Code", "Fireworks"): the config's `display-name`, else the
        /// protocol's; None when neither gives one (since mitp v7.17.0)
        display_name: Option<String>,
        /// the model's whole id, as sent to the endpoint (`claude-opus-5-5`); None when not known
        model: Option<String>,
    },
    /// an approval declined without asking: a one-shot run, no terminal
    ApprovalDeclined {
        command: String,
    },
    /// `/open-file-viewer`: show this file to the human in a viewer. The path
    /// is relative to the microspace root; the macro harness reading the
    /// events starts the viewer session (`ui::viewer`). `window`: in a new
    /// window of its own, rather than beside the transcript. The harness's own:
    /// one from a core is dropped
    OpenFileViewer {
        path: String,
        window: bool,
    },
    /// `/open-file-editor`: open this file in an editor, for the human; as
    /// `OpenFileViewer` otherwise
    OpenFileEditor {
        path: String,
    },
    /// file mode only: a frame for the file's view (`view-input`; the
    /// editor tools, `file_mode::view`), the harness's to route
    ViewInput {
        payload: microprotocol::editor::Input,
    },
    /// a folder session's shells (fx-microprotocol's docs/shells.md): the
    /// agent's `shell-run`, `shell-wait` or `shell-interrupt`, for the harness
    /// to run (`tools::shells`); the harness takes it out of the stream
    ShellRequest {
        line: WireEvent,
    },
    /// a macro harness's agent line (FXMacroscope's `microspaces`, `pause`,
    /// `relink` and the rest; `tools::macro_lines`): mitp has no type for
    /// them, so the line goes out as the JSON it is; the harness answers
    /// with a `tool-answer`
    HarnessLine {
        line: serde_json::Value,
    },
    /// file mode only: the session's own `file-rename` moved its file
    /// (`file-moved` out); `about` is written already
    FileMoved {
        from: String,
        to: String,
    },
    /// the current conversation was deleted under a harness that ends the
    /// session for it: MICA's last event (`ui::harness`). The harness's own:
    /// one from a core is dropped
    ConversationDeleted {
        conversation: String,
    },
    /// the answer to an inbound `rename-agent` (docs/rename-agent.md): the harness's own, one from a
    /// core is dropped. `pending` (a rename held for the prompt) and `conversation` (the new directory
    /// name) and `detail` (a refusal's text) are left out of the line when false or empty
    AgentRenamed {
        req: String,
        ok: bool,
        pending: bool,
        conversation: String,
        detail: String,
    },
    /// the answer to an inbound `prepare-cold` (133819, `cores::prepare_cold`): where the compaction before a cold event
    /// is; the harness's own, one from a core is dropped. `reason` (a `SKIPPED_*`) is left out of the line when empty
    PrepareColdResult {
        state: microprotocol::cold::PrepareColdState,
        reason: String,
    },
    /// `/restart` under a harness that relaunches the session: MICA's last event
    /// (the harness's own: one from a core is dropped)
    RestartRequested {
        reason: Option<String>,
        /// the `/restart` came from inside a turn (the model's own tool call); left out of the line when false
        mid_turn: bool,
    },
    /// `/agent X` or `/agent-new` under a container that offers `switch-requested`: MICA's last event, `agent` the stamp
    /// of the agent to start in its place (the harness's own: one from a core is dropped)
    SwitchRequested {
        agent: String,
    },
    /// the tokens of the response just assembled (one per completed pair);
    /// absent provider fields are None --- the front end composes its display
    /// from what is present (the schema is microprotocol::ui_events::Event::Usage)
    Usage {
        input: Option<i64>,
        cache_read: Option<i64>,
        cache_created: Option<i64>,
        cached: Option<i64>,
        output: Option<i64>,
        reasoning: Option<i64>,
        latency_ms: Option<i64>,
        ttft_ms: Option<i64>,
    },
    /// the account's usage limits, as a core saw them, forwarded as they are
    /// (fx-microprotocol's docs/usage-limits.md); a last-value event, kept
    /// and sent again after a `replay` (cores::limits)
    UsageLimits(UsageLimits),
    /// the account's extra usage spend, as a core saw it (fx-microprotocol 6.9.0's
    /// `usage-spend`); a last-value event like `UsageLimits`, kept and sent
    /// again after a `replay` (cores::spend), never part of the conversation
    UsageSpend(UsageSpend),
    /// the context percentage and cache expiry as a core reports a new
    /// status mid-turn (fx-microprotocol 1.103.0, its `docs/context-status.md`);
    /// the harness's own, to its front ends: never replayed, never a core's
    ContextStatus {
        percent: Option<i64>,
        cache_expires_at: Option<String>,
        /// the input size of the last request, and the recommended maximum (075216): sent after a core's `usage`
        tokens: Option<u64>,
        max_tokens: Option<u64>,
        /// `percent` and `tokens` are miha's estimate of the context before a real figure exists (175628)
        estimate: bool,
    },
}

/// the notice's voice: harness lines are green, plain lines are not coloured
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// the harness speaking: status lines, warnings, errors (green)
    Harness,
    /// a plain status line about the model's reply (uncoloured, as before)
    Plain,
}

/// how much the drawing should make a line stand out
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attention {
    /// a sandboxed call: ordinary
    Plain,
    /// an unsandboxed or gated call: stop and look
    Stop,
    /// in between (an ungated unsandboxed runner): noted, not alarming
    Warn,
}

/// the shell passthrough's transcript: the command as given, the interleaved
/// output as a terminal would show it, and the exit code; and where its shell
/// finished, as the front end reported it (`workdir::take_shell`)
#[derive(Default)]
pub struct ShellOut {
    pub command: String,
    pub output: String,
    pub code: i32,
    /// inside the microspace, in `workdir`'s form
    pub cwd: Option<String>,
    /// outside it: the absolute directory, refused
    pub cwd_outside: Option<String>,
}

/// the front end's half of the human gates: the core asks, the front end
/// answers. The `5` pass, the verdict parsing and the no-terminal decline are
/// the core's state (they decide whether to ask), not the front end's.
pub trait Frontend: Send + Sync {
    /// deliver one event
    fn event(&self, event: Event);

    /// deliver a run of events whole: no other event lands between them (a
    /// replay's bracket, which another thread may be sending live events past)
    fn events(&self, run: Vec<Event>) {
        for event in run {
            self.event(event);
        }
    }

    /// the prompt gate: one line, or the session quit (ctrl-D); with a
    /// `deadline`, `Prompted::Idle` once it passes with nothing sent (the
    /// gate is down then: a line sent meanwhile answers the next prompt)
    fn prompt(&self, percent: i64, conversation: &str, provider: &str, deadline: Option<Instant>) -> Result<Prompted, GateEnd>;

    /// the approval gate: the raw typed answer (y/N/show/5, a `: comment`
    /// riding it) --- the verdict, `show` and the five-minute pass are the
    /// core's loop, not the front end's. `read_pass_host` says the prompt offers
    /// the `r` answer (the Chrome read pass): the host it would cover, or empty
    /// for the `chrome-tabs` prompt, which has none; `None` offers no `r`. `five_minutes` says whether a `5` here
    /// opens the five-minute pass (false: it approves this call alone)
    fn approve(&self, command: &str, detail: &str, read_pass_host: Option<&str>, five_minutes: bool) -> Result<String, GateEnd>;

    /// an approval that offers `choices` (the cold-resume gate's): the answer is the chosen id. A front end that
    /// does not know choices shows the plain y/N, and the caller reads `y` as the `default` and anything else
    /// as a decline (`gates::approve_choice` does)
    fn approve_choices(&self, command: &str, detail: &str, _choices: &[microprotocol::limits::Choice], _default: &str)
                       -> Result<String, GateEnd> {
        self.approve(command, detail, None, false)
    }

    /// the ask-human gate: an EOF-terminated multiline answer
    fn reply(&self, request: &str) -> Result<String, GateEnd>;

    /// the `$`/`$$` passthrough: the front end runs the command itself.
    /// `shared` adds the transcript to the conversation (`$$`); plain `$`
    /// only shows it. A front end that can't run it answers EOF, and nothing
    /// runs --- the core never runs it in its place.
    fn shell(&self, command: &str, shared: bool) -> Result<ShellOut, GateEnd>;
}

/// one plain line of module output, through the EVENT layer (so a JSONL
/// session's intercept catches it and a pinned front end draws it): the
/// outln! twin for code that must not bypass the front end
#[macro_export]
macro_rules! outline {
    () => { $crate::events::emit($crate::events::Event::BlankLine) };
    ($($arg:tt)*) => {
        $crate::events::emit($crate::events::Event::Notice {
            text: format!($($arg)*),
            voice: $crate::events::Voice::Plain,
            blank_after: false,
            separate: false,
            severity: $crate::events::Severity::Info,
        })
    };
}

/// a model's tool call: its id, canonical name, arguments, and whether it
/// runs in the sandbox
type Call = (String, String, Map<String, Value>, bool);

thread_local! {
    /// the model's tool call this thread is serving, for the banner its tool
    /// emits (`with_call`): read-only calls run beside each other, each on its
    /// own thread
    static CALL: std::cell::RefCell<Option<Call>> = const { std::cell::RefCell::new(None) };
    /// where the tool call this thread is serving came from (`with_source`)
    static SOURCE: std::cell::RefCell<Option<ToolSource>> = const { std::cell::RefCell::new(None) };
}

/// run `f` as the serving of a call of a tool from `source`: the banners and
/// approval gates emitted inside it carry the source (None: nothing is shown)
pub fn with_source<T>(source: Option<ToolSource>, f: impl FnOnce() -> T) -> T {
    let before = SOURCE.with(|s| s.replace(source));
    let out = f();
    SOURCE.with(|s| *s.borrow_mut() = before);
    out
}

/// the source of the tool call being served, if it has one
pub fn current_source() -> Option<ToolSource> {
    SOURCE.with(|s| s.borrow().clone())
}

/// the ids of the calls being served now, oldest first, for the network
/// reports that arrive on another thread (`report_call`)
static ACTIVE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// run `f` as the serving of one model tool call: banners emitted inside it
/// carry the call's id, name and arguments, and `sandboxed`, where it runs
/// (`false`: the host; a call the harness refuses ran nowhere: `true`)
pub fn with_call<T>(call: &str, tool: &str, arguments: &Map<String, Value>, sandboxed: bool, f: impl FnOnce() -> T) -> T {
    CALL.with(|c| *c.borrow_mut() = Some((call.to_string(), tool.to_string(), arguments.clone(), sandboxed)));
    ACTIVE.lock().expect("active lock").push(call.to_string());
    let out = f();
    let ended = CALL.with(|c| c.borrow_mut().take()).map(|(call, ..)| (call, Instant::now()));
    ACTIVE.lock().expect("active lock").retain(|c| Some(c) != ended.as_ref().map(|(call, _)| call));
    *ENDED.lock().expect("ended lock") = ended;
    out
}

/// the call that ended last, and when
static ENDED: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// how long after its call ends a network report still belongs to it: the
/// proxy's reports come on their own pipe, so the last of a call's can be
/// read just after its result (calls run one at a time, and the next starts
/// only after the model has read that result)
const REPORT_GRACE: Duration = Duration::from_millis(500);

/// the call a network report read now belongs to: the one being served, else
/// the one that ended within `REPORT_GRACE`; empty for none (a core's own
/// traffic, a `$` run)
pub fn report_call() -> String {
    if let Some(current) = ACTIVE.lock().expect("active lock").last() {
        return current.clone();
    }
    ENDED.lock().expect("ended lock").as_ref().filter(|(_, at)| at.elapsed() < REPORT_GRACE)
        .map(|(call, _)| call.clone()).unwrap_or_default()
}

#[cfg(any(test, feature = "test-support"))]
pub fn forget_ended_call() {
    *ENDED.lock().expect("ended lock") = None;
}

/// whether the call with this wire id is being served now
pub fn call_active(call: &str) -> bool {
    ACTIVE.lock().expect("active lock").iter().any(|c| c == call)
}

/// the arguments of the model's call being served (none outside one)
pub fn current_arguments() -> Option<Map<String, Value>> {
    CALL.with(|c| c.borrow().as_ref().map(|(_, _, arguments, _)| arguments.clone()))
}

/// the id of the model's call being served (empty: none)
pub fn current_call() -> String {
    CALL.with(|c| c.borrow().as_ref().map(|(call, ..)| call.clone()).unwrap_or_default())
}

/// the name of the model's tool being served (empty: none)
pub fn current_tool() -> String {
    CALL.with(|c| c.borrow().as_ref().map(|(_, tool, ..)| tool.clone()).unwrap_or_default())
}

/// a tool banner, carrying the model's call when one is being served
pub fn tool_banner(name: impl Into<String>, args: impl Into<String>, attention: Attention) -> Event {
    let (call, tool, arguments, sandboxed) = match CALL.with(|c| c.borrow().clone()) {
        Some((call, tool, arguments, sandboxed)) => (call, tool, Some(Value::Object(arguments)), Some(sandboxed)),
        None => (String::new(), String::new(), None, None),
    };
    Event::ToolBanner { name: name.into(), args: args.into(), attention, tool, arguments, call, source: current_source(), sandboxed }
}

static FRONTEND: Mutex<Option<&'static dyn Frontend>> = Mutex::new(None);

/// pin the process's front end (once; later pins are ignored --- set-once,
/// like every state pin in this codebase)
pub fn set_frontend(frontend: &'static dyn Frontend) {
    *FRONTEND.lock().expect("frontend lock") = Some(frontend);
}

/// the pinned front end, or the unpinned null front end when none is pinned
/// (early startup, an unpinned test)
pub fn frontend() -> &'static dyn Frontend {
    let pinned = *FRONTEND.lock().expect("frontend lock");
    pinned.unwrap_or(&UNPINNED)
}

/// the unpinned front end (early startup, an unpinned test): events vanish,
/// every gate reads EOF, and an escape says it cannot run. Pinned front ends
/// --- the launcher's child, a test's loopback link --- take over from it
pub static UNPINNED: Unpinned = Unpinned;

pub struct Unpinned;

impl Frontend for Unpinned {
    fn event(&self, _event: Event) {}

    fn prompt(&self, _percent: i64, _conversation: &str, _provider: &str, _deadline: Option<Instant>) -> Result<Prompted, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve(&self, _command: &str, _detail: &str, _read_pass_host: Option<&str>, _five_minutes: bool) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn reply(&self, _request: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn shell(&self, command: &str, _shared: bool) -> Result<ShellOut, GateEnd> {
        if command.is_empty() {
            emit(Event::Notice { text: crate::shell_escape::USAGE.into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info });
            return Ok(ShellOut::default());
        }
        emit(Event::Notice { text: crate::shell_escape::CANNOT_RUN.into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning });
        Err(GateEnd::Eof)
    }
}

/// forget a pinned front end --- TESTS ONLY: nextest runs each test in its
/// own process, so only a same-process test runner ever sees this matter
#[cfg(any(test, feature = "test-support"))]
pub fn unset_frontend_for_tests() {
    *FRONTEND.lock().expect("frontend lock") = None;
}

// --- the tests' recorder ----------------------------------------------------------------------------
// the core's stand-in for the TUI's console capture: every emitted event's
// plain text while recording is on, whatever front end is pinned (a test's
// activity-event watcher; capsys for notices)

#[cfg(any(test, feature = "test-support"))]
static TEST_RECORD: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// record every event's plain text from here on
#[cfg(any(test, feature = "test-support"))]
pub fn test_record_on() {
    *TEST_RECORD.lock().expect("record lock") = Some(Vec::new());
    TEST_NETS.lock().expect("nets lock").clear();
}

/// the `net` of each activity line with a report, since `test_record_on`
#[cfg(any(test, feature = "test-support"))]
static TEST_NETS: Mutex<Vec<NetReport>> = Mutex::new(Vec::new());

#[cfg(any(test, feature = "test-support"))]
pub fn test_nets() -> Vec<NetReport> {
    TEST_NETS.lock().expect("nets lock").clone()
}

/// stop recording and drop what was recorded
#[cfg(any(test, feature = "test-support"))]
pub fn test_record_off() {
    *TEST_RECORD.lock().expect("record lock") = None;
}

/// every event recorded since `test_record_on`, newest last
#[cfg(any(test, feature = "test-support"))]
pub fn test_recorded() -> Vec<String> {
    TEST_RECORD.lock().expect("record lock").clone().unwrap_or_default()
}

/// feed the recorder (called from `emit`, ahead of the front end). The feed's
/// contract: ActivityEvent lines only --- plus events
/// with no plain text (state events, banners) as their wire JSON, so a test
/// can read what a client would have seen.
#[cfg(any(test, feature = "test-support"))]
fn test_record(event: &Event) {
    if let Event::WithNet { event, net } = event {
        if matches!(event.as_ref(), Event::ActivityEvent { .. }) {
            TEST_NETS.lock().expect("nets lock").push(net.clone());
        }
        return test_record(event);
    }
    if let Some(lines) = TEST_RECORD.lock().expect("record lock").as_mut() {
        match event {
            Event::ActivityEvent { text } | Event::Narration { text } => lines.push(text.clone()),
            Event::Answer { .. } | Event::AnswerDelta { .. } | Event::Notice { .. } | Event::Progress { .. }
            | Event::ProgressDone { .. } | Event::BlankLine | Event::ThinkingDot | Event::ThinkingDelta { .. } => {},
            _ => lines.push(to_wire_line(event)),
        }
    }
}

/// a `tool-result`'s `output` from the text the model got: cut to its head and tail as a replay's field is
/// (`microprotocol::replay::cut`, `cap` bytes in all, 0 for no cut), with the full length when cut
pub fn tool_result_output(text: &str, cap: usize) -> (String, Option<u64>) {
    match cap > 0 && text.len() > cap {
        true => (microprotocol::replay::cut(text, cap), Some(text.len() as u64)),
        false => (text.to_string(), None),
    }
}

/// emit one event to the front end --- the core's one output verb. A held
/// run of repeated lines (`emit_repeatable`) is told first: anything shown
/// ends it
pub fn emit(event: Event) {
    flush_repeats();
    emit_now(event);
}

// --- repeated lines ---------------------------------------------------------------------------
// a line shown again and again (the session proxy's `net:` reports) is shown
// once; its repeats are held and counted, and the run ends with one count
// line (`<line> × N`, N the run's total) as soon as anything else is about to
// be shown, or at `flush_repeats`. The wire is never rewritten: the count line
// is an ordinary notice and activity line, so every client draws it. Each
// line carries its report as `net` (`Event::WithNet`): a run is one call's
// (`net.call`), and the count line's `net.count` is the run's total

/// the line last shown through `emit_repeatable`, while nothing else has
/// been shown since: its text, severity, report, and how many times it came
struct Repeat {
    line: String,
    severity: Severity,
    net: NetReport,
    count: u32,
}

static REPEAT: Mutex<Option<Repeat>> = Mutex::new(None);

/// show `line` as a harness notice (`[line]`) and an activity line, each with
/// the report `net`, unless it is the line shown last for the same call with
/// nothing in between: then it is only counted
pub fn emit_repeatable(line: String, severity: Severity, net: NetReport) {
    {
        let mut held = REPEAT.lock().expect("repeat lock");
        if let Some(run) = held.as_mut().filter(|r| r.line == line && r.severity == severity && r.net.call == net.call) {
            run.count += 1;
            return;
        }
    }
    flush_repeats();
    emit_net_line(&line, severity, &net);
    *REPEAT.lock().expect("repeat lock") = Some(Repeat { line, severity, net, count: 1 });
}

/// end the held run: its count line when it repeated, nothing when it did not
pub fn flush_repeats() {
    let Some(mut run) = REPEAT.lock().expect("repeat lock").take() else { return };
    if run.count > 1 {
        run.net.count = Some(run.count);
        emit_net_line(&format!("{} \u{d7} {}", run.line, run.count), run.severity, &run.net);
    }
}

/// one report's notice and activity line, each carrying the report
fn emit_net_line(line: &str, severity: Severity, net: &NetReport) {
    let notice = Event::Notice { text: format!("[{line}]"), voice: Voice::Harness, blank_after: false, separate: true, severity };
    emit_now(Event::WithNet { event: Box::new(notice), net: net.clone() });
    emit_now(Event::WithNet { event: Box::new(Event::ActivityEvent { text: line.to_string() }), net: net.clone() });
}

fn emit_now(event: Event) {
    #[cfg(any(test, feature = "test-support"))]
    test_record(&event);
    // the intercept captures only DRAWING (what a tool's result quotes back to
    // the model); state events still reach the front end --- a conversation
    // switch inside a captured command must still sync the tab title
    let (drawn, net) = match &event {
        Event::WithNet { event, net } => (event.as_ref(), Some(net)),
        event => (event, None),
    };
    let intercepting = INTERCEPT.lock().expect("intercept lock").is_some()
        && matches!(drawn, Event::Answer { .. } | Event::AnswerDelta { .. } | Event::Notice { .. } | Event::ActivityEvent { .. } | Event::Narration { .. }
                              | Event::Progress { .. } | Event::ProgressDone { .. } | Event::BlankLine
                              | Event::ThinkingDot | Event::ThinkingDelta { .. } | Event::ToolBanner { .. });
    if intercepting {
        if let Some(buffer) = INTERCEPT.lock().expect("intercept lock").as_mut() {
            if !matches!(drawn, Event::AnswerDelta { .. } | Event::ThinkingDelta { .. }) {
                buffer.push(rendered(drawn)); // an answer delta repeats what the Answer brings whole; thinking is live only
            }
        }
        return;
    }
    // a captured notice is the tool's result, recorded as that instead
    if let Event::Notice { text, voice, .. } = drawn {
        crate::record::notice_with(text, match voice { Voice::Harness => "harness", Voice::Plain => "plain" }, net);
    }
    frontend().event(event);
}

/// emit a run of state events whole (a replay): never intercepted --- like a
/// switch's other state events, a replay inside a captured command still
/// reaches the front end --- and never recorded as notices
pub fn emit_run(run: Vec<Event>) {
    flush_repeats();
    #[cfg(any(test, feature = "test-support"))]
    run.iter().for_each(test_record);
    frontend().events(run);
}

/// while set, `emit` routes events HERE instead of the front end --- the
/// slash tools' capture, one layer up from console bytes so it
/// works under any pinned front end
static INTERCEPT: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// run `f` with events intercepted instead of drawn; returns (its value, what
/// it would have printed, de-coloured by construction --- events carry text,
/// not ANSI)
pub fn intercept<T>(f: impl FnOnce() -> T) -> (T, String) {
    *INTERCEPT.lock().expect("intercept lock") = Some(Vec::new());
    let out = f();
    let lines = INTERCEPT.lock().expect("intercept lock").take().unwrap_or_default();
    (out, lines.join("\n"))
}

/// the event's plain text, for the intercept buffer. State events render
/// empty: their visible form is drawing the front end never shows here.
fn rendered(event: &Event) -> String {
    match event {
        Event::Answer { text } | Event::Notice { text, .. } | Event::ActivityEvent { text } | Event::Narration { text } => format!("{text}\n"),
        Event::Progress { text } | Event::ProgressDone { text, .. } => format!("{text}\n"),
        Event::BlankLine => "\n".into(),
        Event::ThinkingDot => ".".into(),
        _ => String::new(),
    }
}

/// a wire event as the agent's own --- a core's UI events arrive this way,
/// to be emitted as if the agent had made them. None for the ones a core has
/// no business sending (hello) and for unknown types.
pub fn from_wire(wire: WireEvent) -> Option<Event> {
    Some(match wire {
        WireEvent::Answer { text } => Event::Answer { text },
        WireEvent::AnswerDelta { text } => Event::AnswerDelta { text },
        // the harness's own: it sends every replay whole and files every
        // entry, so a core's would land outside a bracket
        WireEvent::HistoryBegin { .. } | WireEvent::History { .. } | WireEvent::HistoryDone { .. }
        | WireEvent::Entry { .. } => return None,
        // agent starting (docs/agent-starting.md) is the harness's own to answer, once it offers it; no core sends these before then
        WireEvent::StartAgent { .. } | WireEvent::ListAgents { .. } => return None,
        // agent states (mitp 7.1.0): a call's asks to the harness to stop an agent after its turn, or let it carry on; never a core's own
        WireEvent::StopAfterTurn { .. } | WireEvent::CarryOn { .. } => return None,
        // a Red Alert declared by an agent's tool (093434): the call's own ask to the harness
        WireEvent::RedAlert { .. } => return None,
        // pacing (docs/pacing.md): the harness's pacer state, and the call's own line to the harness; no core shows them as its own
        WireEvent::Pacing(_) | WireEvent::PacingSet { .. } => return None,
        // emergency provider (mitp docs/emergency-provider.md): a core's own asks to the harness, and maha's accounts figures
        WireEvent::EmergencyOn { .. } | WireEvent::EmergencyOff { .. } | WireEvent::ClaudeAccounts(_) => return None,
        // a sent command (mitp docs/agent-command.md): the asker's own line to the harness
        WireEvent::AgentCommand { .. } => return None,
        WireEvent::Notice { text, voice, blank_after, separate, severity, net } => with_net(Event::Notice {
            text,
            voice: match voice {
                WireVoice::Harness => Voice::Harness,
                WireVoice::Plain => Voice::Plain,
            },
            blank_after,
            separate,
            severity,
        }, net),
        WireEvent::ThinkingDot => Event::ThinkingDot,
        WireEvent::ThinkingDelta { text } => Event::ThinkingDelta { text },
        // the harness's own: it relays the toolbox's live output itself
        // (cores::output); a core's banners and results keep their ids
        WireEvent::ToolOutput { .. } => return None,
        WireEvent::ToolBanner { name, args, attention, tool, arguments, call, source, sandboxed } => Event::ToolBanner {
            name,
            args,
            attention: match attention {
                WireAttention::Plain => Attention::Plain,
                WireAttention::Stop => Attention::Stop,
                WireAttention::Warn => Attention::Warn,
            },
            tool,
            arguments,
            call,
            source,
            sandboxed,
        },
        WireEvent::ToolResult { tool, ok, summary, call, output, output_bytes, show } => {
            Event::ToolResult { tool, ok, summary, call, output, output_bytes, show }
        }
        WireEvent::Progress { text } => Event::Progress { text },
        WireEvent::ProgressDone { text, blank_after } => Event::ProgressDone { text, blank_after },
        WireEvent::ActivityEvent { text, narration: false, net } => with_net(Event::ActivityEvent { text }, net),
        WireEvent::ActivityEvent { text, narration: true, .. } => Event::Narration { text },
        WireEvent::Title { activity, step } => Event::Title {
            step,
            activity: match activity {
                WireActivity::Idle => Activity::Idle,
                WireActivity::Away => Activity::Away,
                WireActivity::Working => Activity::Working,
                WireActivity::Question => Activity::Question,
                WireActivity::Approval => Activity::Approval,
            },
        },
        WireEvent::BlankLine => Event::BlankLine,
        WireEvent::ConversationChanged { id, stamp } => Event::ConversationChanged { id, stamp },
        WireEvent::ConversationDivider { id, fresh } => Event::ConversationDivider { id, fresh },
        WireEvent::ProviderChanged { name, usage_limits, tier, account, emergency, emergency_provider, display_name, model } => {
            Event::ProviderChanged { name, usage_limits, tier, account, emergency, emergency_provider, display_name, model }
        }
        WireEvent::ApprovalDeclined { command } => Event::ApprovalDeclined { command },
        WireEvent::Usage { input, cache_read, cache_created, cached, output, reasoning, latency_ms, ttft_ms } => {
            Event::Usage { input, cache_read, cache_created, cached, output, reasoning, latency_ms, ttft_ms }
        }
        // the harness's own, to its front ends: a core never sends them (a
        // viewer or an editor opens only through its slash command, which checks the path)
        WireEvent::CwdChanged { .. } | WireEvent::AgentProgress { .. } | WireEvent::MetaChanged { .. }
        | WireEvent::OpenFileViewer { .. } | WireEvent::OpenFileEditor { .. }
        | WireEvent::ConversationDeleted { .. }
        | WireEvent::AgentRenamed { .. }
        | WireEvent::PrepareColdResult { .. }
        | WireEvent::RestartRequested { .. }
        | WireEvent::SwitchRequested { .. }
        | WireEvent::ContextStatus { .. }
        | WireEvent::Limit { .. } => return None,
        // workers (v6.13.0): the harness's to its clients (MICA sends none); never a core's
        #[allow(deprecated)] // mitp 7.15.0: matched only to be dropped
        WireEvent::Worker(_) | WireEvent::WorkerSchedule { .. } | WireEvent::WorkerCancel { .. }
        | WireEvent::HarnessWorkers { .. } => return None,
        // file mode's, to a file session's front end (fx-microprotocol 1.94.0): never a core's
        WireEvent::ViewInput { .. }
        | WireEvent::FileMoved { .. }
        | WireEvent::ShellRun { .. }
        | WireEvent::ShellWait { .. }
        | WireEvent::ShellInterrupt { .. } => return None,
        WireEvent::UsageLimits(limits) => Event::UsageLimits(limits),
        WireEvent::UsageSpend(spend) => Event::UsageSpend(spend),
        // the scheduled prompts' requests and list (fx-microprotocol 7.18.0): the session's, never a core's
        WireEvent::PromptSchedule { .. } | WireEvent::PromptCancel { .. } | WireEvent::ScheduledPrompts { .. } => return None,
        // reminders and MCP sign-ins (fx-microprotocol 8.10.0): the session's own asks to the harness, never a core's
        WireEvent::RemindersChanged {} | WireEvent::McpTokenWanted { .. } | WireEvent::McpLogin { .. }
        | WireEvent::McpLogout { .. } => return None,
        WireEvent::Hello { .. } | WireEvent::Unknown => return None,
    })
}

/// a line with a network report is a `WithNet`
fn with_net(event: Event, net: Option<NetReport>) -> Event {
    match net {
        Some(net) => Event::WithNet { event: Box::new(event), net },
        None => event,
    }
}

/// the event as its wire form: one JSON line, no trailing newline
/// (microprotocol::ui_events owns the schema; this is the conversion)
pub fn to_wire_line(event: &Event) -> String {
    if let Event::HarnessLine { line } = event {
        return line.to_string();
    }
    serde_json::to_string(&to_wire(event)).expect("event serialises")
}

fn to_wire(event: &Event) -> WireEvent {
    match event {
        Event::Answer { text } => WireEvent::Answer { text: text.clone() },
        Event::AnswerDelta { text } => WireEvent::AnswerDelta { text: text.clone() },
        Event::HistoryBegin { conversation, reason, tag } => {
            WireEvent::HistoryBegin { conversation: conversation.clone(), reason: *reason, tag: tag.clone() }
        }
        Event::History { entry } => WireEvent::History { entry: entry.clone() },
        Event::HistoryDone { omitted } => WireEvent::HistoryDone { omitted: *omitted },
        Event::Entry { entry } => WireEvent::Entry { entry: entry.clone() },
        Event::Notice { text, voice, blank_after, separate, severity } => WireEvent::Notice {
            text: text.clone(),
            voice: match voice {
                Voice::Harness => WireVoice::Harness,
                Voice::Plain => WireVoice::Plain,
            },
            blank_after: *blank_after,
            separate: *separate,
            severity: *severity,
            net: None,
        },
        Event::ThinkingDot => WireEvent::ThinkingDot,
        Event::ThinkingDelta { text } => WireEvent::ThinkingDelta { text: text.clone() },
        Event::ToolBanner { name, args, attention, tool, arguments, call, source, sandboxed } => WireEvent::ToolBanner {
            name: name.clone(),
            args: args.clone(),
            attention: match attention {
                Attention::Plain => WireAttention::Plain,
                Attention::Stop => WireAttention::Stop,
                Attention::Warn => WireAttention::Warn,
            },
            tool: tool.clone(),
            arguments: arguments.clone(),
            call: call.clone(), // omitted on the wire when empty: pair by order
            source: source.clone(),
            sandboxed: *sandboxed,
        },
        Event::ToolOutput { call, stream, text, dropped, tail } => WireEvent::ToolOutput {
            call: call.clone(),
            stream: *stream,
            text: text.clone(),
            dropped: *dropped,
            tail: *tail,
        },
        Event::ToolResult { tool, ok, summary, call, output, output_bytes, show } => WireEvent::ToolResult {
            tool: tool.clone(), ok: *ok, summary: summary.clone(), call: call.clone(), output: output.clone(), output_bytes: *output_bytes,
            show: show.clone(),
        },
        Event::Progress { text } => WireEvent::Progress { text: text.clone() },
        Event::ProgressDone { text, blank_after } => {
            WireEvent::ProgressDone { text: text.clone(), blank_after: *blank_after }
        }
        Event::ActivityEvent { text } => WireEvent::ActivityEvent { text: text.clone(), narration: false, net: None },
        Event::Narration { text } => WireEvent::ActivityEvent { text: text.clone(), narration: true, net: None },
        Event::Title { activity, step } => WireEvent::Title {
            step: step.clone(),
            activity: match activity {
                Activity::Idle => WireActivity::Idle,
                Activity::Away => WireActivity::Away,
                Activity::Working => WireActivity::Working,
                Activity::Question => WireActivity::Question,
                Activity::Approval => WireActivity::Approval,
            },
        },
        Event::BlankLine => WireEvent::BlankLine,
        Event::ConversationChanged { id, stamp } => WireEvent::ConversationChanged { id: id.clone(), stamp: stamp.clone() },
        Event::ConversationDivider { id, fresh } => WireEvent::ConversationDivider { id: id.clone(), fresh: *fresh },
        Event::CwdChanged { cwd, home } => WireEvent::CwdChanged { cwd: cwd.clone(), home: Some(home.clone()) },
        Event::AgentProgress(progress) => WireEvent::AgentProgress { progress: progress.clone() },
        Event::MetaChanged { starred, stay_awake } => {
            WireEvent::MetaChanged { starred: Some(*starred), stay_awake: Some(*stay_awake) }
        }
        Event::Limit(limit) => WireEvent::Limit { limit: limit.clone() },
        Event::ProviderChanged { name, usage_limits, tier, account, emergency, emergency_provider, display_name, model } => {
            WireEvent::ProviderChanged {
                name: name.clone(),
                usage_limits: *usage_limits,
                tier: tier.clone(),
                account: account.clone(),
                emergency: *emergency,
                emergency_provider: emergency_provider.clone(),
                display_name: display_name.clone(),
                model: model.clone(),
            }
        }
        Event::ApprovalDeclined { command } => WireEvent::ApprovalDeclined { command: command.clone() },
        Event::OpenFileViewer { path, window } => WireEvent::OpenFileViewer { path: path.clone(), window: *window },
        Event::OpenFileEditor { path } => WireEvent::OpenFileEditor { path: path.clone() },
        Event::ViewInput { payload } => WireEvent::ViewInput { payload: payload.clone() },
        Event::FileMoved { from, to } => WireEvent::FileMoved { from: from.clone(), to: to.clone() },
        Event::ShellRequest { line } => line.clone(),
        // written as-is by `to_wire_line`: mitp has no type for it
        Event::HarnessLine { .. } => WireEvent::Unknown,
        Event::ConversationDeleted { conversation } => WireEvent::ConversationDeleted { conversation: conversation.clone() },
        Event::AgentRenamed { req, ok, pending, conversation, detail } => {
            WireEvent::AgentRenamed { req: req.clone(), ok: *ok, pending: *pending, conversation: conversation.clone(), detail: detail.clone() }
        }
        Event::PrepareColdResult { state, reason } => WireEvent::PrepareColdResult { state: *state, reason: reason.clone() },
        Event::RestartRequested { reason, mid_turn } => WireEvent::RestartRequested { reason: reason.clone(), mid_turn: *mid_turn },
        Event::SwitchRequested { agent } => WireEvent::SwitchRequested { agent: agent.clone() },
        Event::Usage { input, cache_read, cache_created, cached, output, reasoning, latency_ms, ttft_ms } => {
            WireEvent::Usage {
                input: *input,
                cache_read: *cache_read,
                cache_created: *cache_created,
                cached: *cached,
                output: *output,
                reasoning: *reasoning,
                latency_ms: *latency_ms,
                ttft_ms: *ttft_ms,
            }
        }
        Event::UsageLimits(limits) => WireEvent::UsageLimits(limits.clone()),
        Event::UsageSpend(spend) => WireEvent::UsageSpend(spend.clone()),
        Event::ContextStatus { percent, cache_expires_at, tokens, max_tokens, estimate } => {
            WireEvent::ContextStatus { percent: *percent, cache_expires_at: cache_expires_at.clone(), tokens: *tokens, max_tokens: *max_tokens, estimate: *estimate }
        }
        // the line's own wire form, carrying the report
        Event::WithNet { event, net } => {
            let mut wire = to_wire(event);
            if let WireEvent::Notice { net: field, .. } | WireEvent::ActivityEvent { net: field, .. } = &mut wire {
                *field = Some(net.clone());
            }
            wire
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_cannot_send_the_harness_s_own_cwd_event() {
        assert!(from_wire(WireEvent::CwdChanged { cwd: "docs".into(), home: None }).is_none());
        assert!(from_wire(WireEvent::AgentProgress { progress: None }).is_none());
        assert!(from_wire(WireEvent::MetaChanged { starred: Some(true), stay_awake: None }).is_none(), "the harness's own: a core's is dropped");
        assert!(matches!(from_wire(WireEvent::BlankLine), Some(Event::BlankLine)));
    }

    #[test]
    fn a_context_status_goes_out_with_its_fields_and_a_core_cannot_send_one() {
        let both = Event::ContextStatus { percent: Some(37), cache_expires_at: Some("2026-11-14T01:00:00Z".into()), tokens: None, max_tokens: None, estimate: false };
        assert_eq!(to_wire_line(&both),
                   r#"{"type":"context-status","percent":37,"cache_expires_at":"2026-11-14T01:00:00Z"}"#);
        let bare = Event::ContextStatus { percent: Some(5), cache_expires_at: None, tokens: None, max_tokens: None, estimate: false };
        assert_eq!(to_wire_line(&bare), r#"{"type":"context-status","percent":5}"#);
        // after a core's usage: the size and the recommended maximum (075216)
        let sized = Event::ContextStatus { percent: None, cache_expires_at: None, tokens: Some(134_000), max_tokens: Some(100_000), estimate: false };
        assert_eq!(to_wire_line(&sized), r#"{"type":"context-status","tokens":134000,"max_tokens":100000}"#);
        // before any real figure: an estimate, flagged (175628)
        let guessed = Event::ContextStatus { percent: Some(38), cache_expires_at: None, tokens: Some(76_000), max_tokens: None, estimate: true };
        assert_eq!(to_wire_line(&guessed), r#"{"type":"context-status","percent":38,"tokens":76000,"estimate":true}"#);
        let wire = WireEvent::ContextStatus { percent: Some(1), cache_expires_at: None, tokens: None, max_tokens: None, estimate: false };
        assert!(from_wire(wire).is_none());
    }

    #[test]
    fn the_limit_event_goes_out_with_its_limit_and_bare_when_there_is_none_and_a_core_cannot_send_one() {
        use microprotocol::limits::{Limit, LimitKind, LimitNotice};
        assert_eq!(to_wire_line(&Event::Limit(None)), r#"{"type":"limit"}"#);
        let limit = Limit { kind: LimitKind::Credit, provider: Some("p".into()), topup: true, ..Default::default() };
        let notice = LimitNotice { limit, since: Some("2027-01-15 07:55:10+00:00".into()), beacon_to: Some("arch/x".into()) };
        let line = to_wire_line(&Event::Limit(Some(notice.clone())));
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!((value["type"].as_str(), value["limit"]["kind"].as_str(), value["limit"]["provider"].as_str()), (Some("limit"), Some("credit"), Some("p")), "{line}");
        assert_eq!((value["limit"]["since"].as_str(), value["limit"]["beacon_to"].as_str()), (Some("2027-01-15 07:55:10+00:00"), Some("arch/x")), "{line}");
        assert!(from_wire(WireEvent::Limit { limit: Some(notice) }).is_none());
        assert!(from_wire(WireEvent::Limit { limit: None }).is_none());
    }

    #[test]
    fn a_core_cannot_open_a_viewer() {
        assert!(from_wire(WireEvent::OpenFileViewer { path: "docs/a.svg".into(), window: true }).is_none());
        assert!(from_wire(WireEvent::OpenFileEditor { path: "docs/a.md".into() }).is_none());
        assert_eq!(to_wire_line(&Event::OpenFileViewer { path: "docs/a.svg".into(), window: false }), r#"{"type":"open-file-viewer","path":"docs/a.svg"}"#);
        assert_eq!(to_wire_line(&Event::OpenFileViewer { path: "docs/a.svg".into(), window: true }),
                   r#"{"type":"open-file-viewer","path":"docs/a.svg","window":true}"#);
        assert_eq!(to_wire_line(&Event::OpenFileEditor { path: "docs/a.md".into() }), r#"{"type":"open-file-editor","path":"docs/a.md"}"#);
    }

    #[test]
    fn a_core_cannot_end_the_session_for_a_deleted_conversation() {
        assert!(from_wire(WireEvent::ConversationDeleted { conversation: "2026-11-11-101500+1100".into() }).is_none());
        assert!(from_wire(WireEvent::RestartRequested { reason: None, mid_turn: false }).is_none());
        assert!(from_wire(WireEvent::SwitchRequested { agent: "2026-12-03-140112+0800".into() }).is_none());
        assert_eq!(to_wire_line(&Event::SwitchRequested { agent: "2026-12-03-140112+0800".into() }),
                   r#"{"type":"switch-requested","agent":"2026-12-03-140112+0800"}"#);
        assert_eq!(to_wire_line(&Event::RestartRequested { reason: Some("x".into()), mid_turn: false }), r#"{"type":"restart-requested","reason":"x"}"#);
        assert_eq!(to_wire_line(&Event::RestartRequested { reason: None, mid_turn: true }), r#"{"type":"restart-requested","mid_turn":true}"#);
        assert_eq!(to_wire_line(&Event::ConversationDeleted { conversation: "2026-11-11-101500+1100-x".into() }),
                   r#"{"type":"conversation-deleted","conversation":"2026-11-11-101500+1100-x"}"#);
    }

    #[test]
    fn the_answer_to_prepare_cold_is_the_harness_own_and_leaves_out_an_empty_reason() {
        use microprotocol::cold::PrepareColdState;
        assert!(from_wire(WireEvent::PrepareColdResult { state: PrepareColdState::Compacted, reason: String::new() }).is_none());
        let line = |state, reason: &str| to_wire_line(&Event::PrepareColdResult { state, reason: reason.into() });
        assert_eq!(line(PrepareColdState::Skipped, "same-prefix"), r#"{"type":"prepare-cold-result","state":"skipped","reason":"same-prefix"}"#);
        assert_eq!(line(PrepareColdState::Compacting, ""), r#"{"type":"prepare-cold-result","state":"compacting"}"#);
    }

    #[test]
    fn the_answer_to_a_rename_is_the_harness_own_and_leaves_out_what_is_empty() {
        assert!(from_wire(WireEvent::AgentRenamed { req: "r1".into(), ok: true, pending: false, conversation: String::new(), detail: String::new() }).is_none());
        let line = |pending, conversation: &str, detail: &str, ok| {
            to_wire_line(&Event::AgentRenamed { req: "r1".into(), ok, pending, conversation: conversation.into(), detail: detail.into() })
        };
        assert_eq!(line(false, "2026-11-22-125933+0800-scratch", "", true),
                   r#"{"type":"agent-renamed","req":"r1","ok":true,"conversation":"2026-11-22-125933+0800-scratch"}"#);
        assert_eq!(line(true, "", "", true), r#"{"type":"agent-renamed","req":"r1","ok":true,"pending":true}"#);
        assert_eq!(line(false, "", "taken", false), r#"{"type":"agent-renamed","req":"r1","ok":false,"detail":"taken"}"#);
    }

    #[test]
    fn usage_limits_go_through_as_they_came() {
        let line = r#"{"type":"usage-limits","source":"claude-subscription","observed_at":1794390000,"status":"allowed","windows":[{"name":"five_hour","utilization":0.24}],"overage":{"in_use":false}}"#;
        let event = from_wire(serde_json::from_str(line).unwrap()).expect("forwarded");
        assert!(matches!(event, Event::UsageLimits(_)));
        assert_eq!(to_wire_line(&event), line);
    }

    #[test]
    fn usage_spend_goes_through_as_it_came() {
        let line = r#"{"type":"usage-spend","source":"claude-subscription","fetched_at":1794390000,"enabled":true,"used":{"amount_minor":541,"currency":"USD","exponent":2}}"#;
        let event = from_wire(serde_json::from_str(line).unwrap()).expect("forwarded");
        assert!(matches!(event, Event::UsageSpend(_)));
        assert_eq!(to_wire_line(&event), line);
    }

    #[test]
    fn a_net_line_carries_its_report_beside_its_own_fields() {
        let net = NetReport { call: "toolu_1".into(), verdict: "allowed".into(), host: Some("api.github.com".into()),
                              port: Some(443), ..NetReport::default() };
        let notice = Event::Notice { text: "[net: allowed api.github.com:443]".into(), voice: Voice::Harness,
                                     blank_after: false, separate: true, severity: Severity::Info };
        assert_eq!(to_wire_line(&Event::WithNet { event: Box::new(notice), net: net.clone() }),
                   r#"{"type":"notice","text":"[net: allowed api.github.com:443]","voice":"harness","blank_after":false,"separate":true,"net":{"call":"toolu_1","verdict":"allowed","host":"api.github.com","port":443}}"#);
        let activity = Event::ActivityEvent { text: "net: allowed api.github.com:443".into() };
        assert_eq!(to_wire_line(&Event::WithNet { event: Box::new(activity), net }),
                   r#"{"type":"activity-event","text":"net: allowed api.github.com:443","net":{"call":"toolu_1","verdict":"allowed","host":"api.github.com","port":443}}"#);
    }

    #[test]
    fn a_net_line_from_the_wire_keeps_its_report() {
        let line = r#"{"type":"activity-event","text":"net: allowed h:1","net":{"verdict":"allowed","host":"h","port":1,"count":2}}"#;
        let event = from_wire(serde_json::from_str(line).unwrap()).expect("forwarded");
        assert!(matches!(&event, Event::WithNet { net, .. } if net.count == Some(2)));
        assert_eq!(to_wire_line(&event), line);
        let plain = r#"{"type":"notice","text":"[x]","voice":"plain","blank_after":false}"#;
        assert!(matches!(from_wire(serde_json::from_str(plain).unwrap()), Some(Event::Notice { .. })));
    }

    #[test]
    fn a_report_belongs_to_the_running_call_then_briefly_to_the_one_that_ended() {
        forget_ended_call();
        assert_eq!(report_call(), "");
        let inside = with_call("toolu_9", "fetch-url", &Map::new(), true, report_call);
        assert_eq!(inside, "toolu_9");
        assert_eq!(report_call(), "toolu_9"); // read just after the call ended
        *ENDED.lock().unwrap() = Some(("toolu_9".into(), Instant::now() - REPORT_GRACE));
        assert_eq!(report_call(), ""); // past the grace: a core's own, or a `$` run's
        forget_ended_call();
    }

    #[test]
    fn the_harness_sends_its_progress_event() {
        let progress = microprotocol::agents::AgentProgress { done: 3, total: Some(7), label: "tests".into(),
                                                              at: "2026-11-22 13:20:00+08:00".into() };
        assert_eq!(to_wire_line(&Event::AgentProgress(Some(progress))),
                   r#"{"type":"agent-progress","progress":{"done":3,"total":7,"label":"tests","at":"2026-11-22 13:20:00+08:00"}}"#);
        assert_eq!(to_wire_line(&Event::AgentProgress(None)), r#"{"type":"agent-progress"}"#);
    }

    #[test]
    fn meta_changed_is_the_whole_state_with_false_written() {
        assert_eq!(to_wire_line(&Event::MetaChanged { starred: true, stay_awake: false }),
                   r#"{"type":"meta-changed","starred":true,"stay_awake":false}"#);
        assert_eq!(to_wire_line(&Event::MetaChanged { starred: false, stay_awake: true }),
                   r#"{"type":"meta-changed","starred":false,"stay_awake":true}"#);
    }

    #[test]
    fn the_events_a_core_may_send_come_back_as_they_went() {
        let notice = |severity| Event::Notice { text: "[x]".into(), voice: Voice::Plain, blank_after: true, separate: false, severity };
        let events = vec![
            Event::Answer { text: "a".into() },
            Event::AnswerDelta { text: "d".into() },
            notice(Severity::Warning),
            Event::ThinkingDot,
            Event::ThinkingDelta { text: "t".into() },
            Event::ToolBanner { name: "n".into(), args: "x".into(), attention: Attention::Plain, tool: "t".into(), arguments: None, call: "c".into(), source: None,
                              sandboxed: Some(false) },
            Event::ToolBanner { name: "n".into(), args: "x".into(), attention: Attention::Stop, tool: String::new(), arguments: None, call: String::new(), source: None,
                              sandboxed: None },
            Event::ToolBanner { name: "n".into(), args: "x".into(), attention: Attention::Warn, tool: String::new(), arguments: None, call: String::new(), source: None,
                              sandboxed: Some(true) },
            Event::ToolResult { tool: "t".into(), ok: false, summary: "s".into(), call: "c".into(), output: String::new(), output_bytes: None, show: None },
            Event::ToolResult { tool: "t".into(), ok: true, summary: "s".into(), call: "c".into(), output: "a\n[... 9 bytes left out ...]\nz".into(),
                                output_bytes: Some(11), show: None },
            Event::ToolResult { tool: "read-file".into(), ok: true, summary: "s".into(), call: "c".into(), output: "o".into(), output_bytes: None,
                                show: Some(microprotocol::ui_events::Show { format: microprotocol::ui_events::ShowFormat::Markdown,
                                                                            text: "# t\n".into(), base: Some("$/docs/".into()) }) },
            Event::Progress { text: "p".into() },
            Event::ProgressDone { text: "q".into(), blank_after: true },
            Event::ActivityEvent { text: "act".into() },
            Event::Narration { text: "nar".into() },
            Event::Title { activity: Activity::Idle, step: None },
            Event::Title { activity: Activity::Away, step: None },
            Event::Title { activity: Activity::Working, step: None },
            Event::Title { activity: Activity::Working, step: Some(microprotocol::ui_events::STEP_COMPACTING.into()) },
            Event::Title { activity: Activity::Question, step: None },
            Event::Title { activity: Activity::Approval, step: None },
            Event::BlankLine,
            Event::ConversationChanged { id: "i".into(), stamp: "s".into() },
            Event::ConversationDivider { id: "i".into(), fresh: true },
            Event::ProviderChanged { name: "p".into(), usage_limits: Some(true), tier: Some("large".into()), account: Some("work".into()), emergency: false, emergency_provider: None,
                                     display_name: Some("Claude Code".into()), model: Some("claude-opus-5-5".into()) },
            Event::ProviderChanged { name: "q".into(), usage_limits: None, tier: None, account: None, emergency: false, emergency_provider: None,
                                     display_name: None, model: None },
            Event::ApprovalDeclined { command: "c".into() },
        ];
        for event in events {
            let line = to_wire_line(&event);
            let wire: WireEvent = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line}: {e}"));
            let back = from_wire(wire).unwrap_or_else(|| panic!("{line} was dropped"));
            assert_eq!(to_wire_line(&back), line);
            if !matches!(event, Event::Notice { .. }) {
                assert_eq!(back, event);
            }
        }
    }

    #[test]
    fn a_tool_result_carries_a_short_output_whole_and_a_long_one_cut_with_its_length() {
        // short: whole, no length, and the wire leaves `output_bytes` out
        let (output, bytes) = tool_result_output("exit code 0\nok\n", 4096);
        assert_eq!((output.as_str(), bytes), ("exit code 0\nok\n", None));
        let event = Event::ToolResult { tool: "run-shell".into(), ok: true, summary: "s".into(), call: "c".into(), output, output_bytes: bytes, show: None };
        let line = to_wire_line(&event);
        assert!(line.contains(r#""output":"exit code 0\nok\n""#) && !line.contains("output_bytes"), "{line}");
        // long: its first and last half-caps, the bytes between named, and its full length
        let long = format!("{}{}{}", "a".repeat(3000), "m".repeat(5000), "z".repeat(3000));
        let (output, bytes) = tool_result_output(&long, 4096);
        assert_eq!(bytes, Some(11_000));
        assert!(output.starts_with(&"a".repeat(2048)) && output.ends_with(&"z".repeat(2048)), "{}", output.len());
        assert!(output.contains("[... 6904 bytes left out ...]"), "{output}");
        let event = Event::ToolResult { tool: "run-shell".into(), ok: true, summary: "s".into(), call: "c".into(), output, output_bytes: bytes, show: None };
        assert!(to_wire_line(&event).contains(r#""output_bytes":11000"#));
        // a cap of 0 cuts nothing; an empty output is left out of the wire
        assert_eq!(tool_result_output(&long, 0), (long.clone(), None));
        let empty = Event::ToolResult { tool: "t".into(), ok: true, summary: "s".into(), call: "c".into(), output: String::new(), output_bytes: None, show: None };
        assert!(!to_wire_line(&empty).contains("output"), "{}", to_wire_line(&empty));
    }

    #[test]
    fn the_harness_s_own_events_and_a_core_s_unknown_ones_are_dropped() {
        let line = to_wire_line(&Event::HistoryDone { omitted: 2 });
        assert!(from_wire(serde_json::from_str(&line).unwrap()).is_none(), "{line}");
        let line = to_wire_line(&Event::ToolOutput { call: "c".into(), stream: OutputStream::Stdout, text: "t".into(), dropped: None, tail: false });
        assert!(from_wire(serde_json::from_str(&line).unwrap()).is_none(), "{line}");
        let future: WireEvent = serde_json::from_str(r#"{"type":"from-the-future"}"#).unwrap();
        assert!(from_wire(future).is_none());
    }

    #[test]
    fn the_intercept_buffer_holds_the_plain_text_of_what_was_shown() {
        let shown = [
            (Event::Answer { text: "a".into() }, "a\n"),
            (Event::Progress { text: "p".into() }, "p\n"),
            (Event::ProgressDone { text: "q".into(), blank_after: false }, "q\n"),
            (Event::Narration { text: "n".into() }, "n\n"),
            (Event::BlankLine, "\n"),
            (Event::ThinkingDot, "."),
            (Event::ThinkingDelta { text: "t".into() }, ""),
            (Event::Title { activity: Activity::Idle, step: None }, ""),
        ];
        for (event, text) in shown {
            assert_eq!(rendered(&event), text, "{event:?}");
        }
    }

    #[test]
    fn an_unpinned_front_end_reads_eof_at_every_gate_and_says_a_shell_cannot_run() {
        assert!(matches!(UNPINNED.prompt(0, "c", "p", None), Err(GateEnd::Eof)));
        assert!(matches!(UNPINNED.approve("cmd", "detail", None, true), Err(GateEnd::Eof)));
        assert!(matches!(UNPINNED.reply("q"), Err(GateEnd::Eof)));
        let choices = [microprotocol::limits::Choice::new("go", "Go")];
        assert!(matches!(UNPINNED.approve_choices("cmd", "detail", &choices, "go"), Err(GateEnd::Eof)),
                "a front end without choices asks the plain approval");
        let (usage, said) = intercept(|| UNPINNED.shell("", false));
        assert!(usage.is_ok());
        assert!(said.contains(crate::shell_escape::USAGE), "{said}");
        let (refused, said) = intercept(|| UNPINNED.shell("ls", true));
        assert!(matches!(refused, Err(GateEnd::Eof)));
        assert!(said.contains(crate::shell_escape::CANNOT_RUN), "{said}");
    }

    #[test]
    fn the_harness_sends_its_cwd_event() {
        assert_eq!(to_wire_line(&Event::CwdChanged { cwd: "docs".into(), home: ".".into() }),
                   r#"{"type":"cwd-changed","cwd":"docs","home":"."}"#);
    }
}
