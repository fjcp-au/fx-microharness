//! The JSONL session: the agent speaks the phase-2 JSONL protocol on a byte
//! socket --- stdio in a real process, an in-memory pair in the tests. One
//! JSON object per line both ways: events and gate requests out (the
//! `Jsonl` front end, pinned, its shim half wired here), gate answers in.
//! The REPL's loop is untouched: it runs against the pinned front end, and
//! this module plays the shim --- outbound lines go to the client; inbound
//! lines answer the blocked gate, or cut a running turn short, or ask for a
//! replay (answered at once, mid-turn too), or are skipped (additive-first
//! cuts both ways). The first line out is the
//! `hello`; a client hang-up --- or any EOF on stdin --- ends the session
//! promptly, mid-turn too. The wire is specified in docs/protocol.md.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use microprotocol::ui_events::{Event as WireEvent, GateReply as WireReply, Request as WireRequest};

use crate::ui::jsonl::{self, Link};

/// the socket's read half: one inbound line, without its newline; None when
/// the client hangs up
pub trait ReadHalf: Send + 'static {
    fn read_line(&mut self) -> Option<String>;
}

/// the socket's write half: one outbound line (the newline is added here),
/// and the hang-up
pub trait WriteHalf: Send + 'static {
    fn write_line(&mut self, line: &str);

    fn shutdown(&mut self);
}

/// the stdio client's halves (one struct, both traits)
pub struct Stdio;

impl ReadHalf for Stdio {
    fn read_line(&mut self) -> Option<String> {
        let mut line = String::new();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_string()),
        }
    }
}

impl WriteHalf for Stdio {
    fn write_line(&mut self, line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn shutdown(&mut self) {}
}

/// one inbound client line, parsed against the inbound vocabulary
#[allow(clippy::large_enum_variant)] // one short-lived value per line; `Request` grew with the workers (mitp 6.13.0)
enum Inbound {
    /// the blocked gate's answer, as the wire spells it
    Reply(WireReply),
    /// ctrl-C: cut a running turn or escape short, or wake a blocked gate
    Interrupt,
    /// `replay` or `replay-more`: no gate's answer, answered at once
    Request(WireRequest),
    /// a macro harness's `tool-answer` to an agent line
    /// (`tools::macro_lines`): mitp has no type for it
    ToolAnswer(serde_json::Value),
    /// unparseable; skipped with a note on stderr. The protocol is
    /// additive-first both ways: a NEWER client's unknown verb is skipped,
    /// not fatal --- the mirror of the shim's unknown-event rule.
    Skipped,
}

fn parse_inbound(line: &str) -> Inbound {
    // `{"type": "interrupt"}` first: it is no gate reply, and must not queue
    // as one (`interrupted` is the gate's own ctrl-C answer)
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(line) {
        if value["type"] == "interrupt" {
            return Inbound::Interrupt;
        }
        if value["type"] == "tool-answer" {
            return Inbound::ToolAnswer(value);
        }
    }
    // the replay requests next: they answer no gate either
    if let Ok(request) = serde_json::from_str::<WireRequest>(line) {
        return Inbound::Request(request);
    }
    match serde_json::from_str::<WireReply>(line) {
        Ok(reply) => Inbound::Reply(reply),
        // a `place` line that does not parse is skipped without its text: a place is never written to stderr
        Err(_) if is_place_line(line) => Inbound::Skipped,
        Err(_) => {
            eprintln!("fx-microharness: skipped unparseable client line: {line}");
            // the line may hold the user's words: its text only at debug
            tracing::warn!(target: "jsonl", "skipped an unparseable client line, {} bytes", line.len());
            tracing::debug!(target: "jsonl", "the skipped line: {line}");
            Inbound::Skipped
        }
    }
}

/// whether `line` is a `place` request (parsed or not): the one inbound line whose text never goes to stderr
fn is_place_line(line: &str) -> bool {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(v) => v["type"] == "place",
        // not even JSON (a cut line): it may still carry a place
        Err(_) => line.contains("\"place\""),
    }
}

/// the hello's line. An anonymous session adds `"anonymous": true` and its
/// `dotdir` (where its conversations and state live: `<dotdir>/agents/`), so
/// a client can show it as a plain folder and find its conversations; any
/// other session omits both
fn hello_line(hello: &WireEvent) -> String {
    hello_value(hello).to_string()
}

fn hello_value(hello: &WireEvent) -> serde_json::Value {
    let mut line = serde_json::to_value(hello).expect("hello serialises");
    if microharness_config::anonymous::active() {
        line["anonymous"] = serde_json::Value::Bool(true);
        line["dotdir"] = microharness_config::config::cfg().microspace_dotdir.to_string_lossy().into_owned().into();
    }
    line
}

/// the `hello` as it stands now: `fenced_links` names the path-only entries this process's sandboxed processes fence,
/// none until the toolbox has said it fences them (`config::links::self_fenced`)
fn hello() -> WireEvent {
    let fenced_links = if microharness_config::config::is_loaded() {
        microharness_config::config::links::self_fenced(&microharness_config::config::cfg().toolbox.links)
    } else {
        Vec::new()
    };
    WireEvent::Hello {
        protocol: microprotocol::ui_events::PROTOCOL,
        version: microharness_config::VERSION.to_string(),
        features: hello_features(crate::shell_link::usable()),
        // the settings handover: the client on stdio draws on this host's
        // terminal (the only shape a real client has --- it may ignore the
        // field; its `$`/`$$` still crosses as the `shell` gate, which it
        // runs itself or answers EOF: then nothing runs)
        // with each command's first-argument values, as MICA knows them now (`slash_completions`)
        ui: Some(microprotocol::ui_events::UiSettings { arguments: crate::ui::slash_completions::arguments(),
                                                        ..microharness_config::config::tui_settings() }),
        // the session proxy's ports, for the harness's shells (started before
        // this line: `netproxy::launch`)
        proxy: crate::tools::netproxy::ports(),
        fenced_links,
    }
}

/// the `hello` line's features; `agent-shells` only when the toolbox takes the shell link (`shell_link::usable`)
fn hello_features(agent_shells: bool) -> Vec<String> {
    let mut features = vec![
        microprotocol::ui_events::HELLO_FEATURE_EDITOR_CONTEXT.to_string(),
        microprotocol::ui_events::HELLO_FEATURE_PAUSE.to_string(),
        microprotocol::ui_events::HELLO_FEATURE_UNPAUSE.to_string(),
        microprotocol::ui_events::HELLO_FEATURE_RENAME_AGENT.to_string(),
        microprotocol::ui_events::HELLO_FEATURE_STAY_AWAKE.to_string(),
        microprotocol::cold::HELLO_FEATURE_PREPARE_COLD.to_string(),
        microprotocol::place::HELLO_FEATURE_PLACE.to_string(),
        // no `shell-sandboxed` and no `shells-resumed`: MICA sends no `shell-run` line, and the toolbox tells it of
        // the shells it brought back (item 105914)
        // MICA reads `harness-event` and puts its note in the next turn's context (`cores::harness_note`)
        microprotocol::ui_events::HELLO_FEATURE_HARNESS_EVENT.to_string(),
        // MICA reads `stop-pending` and refuses the calls that have not started (`cores::stop_pending`)
        microprotocol::ui_events::HELLO_FEATURE_STOP_PENDING.to_string(),
        // a line another agent sent (`by` on a `harness` line) runs as typed, past the limit's hold (`agent_command`)
        microprotocol::agents::HARNESS_FEATURE_AGENT_COMMAND_TARGET.to_string(),
        // MICA reads a mail nudge's `mail_ids` itself and shows the mail in the turn (`mail_prompt`, 114030 miha-1)
        crate::mail_prompt::HELLO_FEATURE_MAIL_IN_PROMPT.to_string(),
    ];
    if agent_shells {
        // the toolbox holds this agent's shells, over the shell link (`shell_link`)
        features.push(microprotocol::ui_events::HELLO_FEATURE_AGENT_SHELLS.to_string());
    }
    features
}

/// say `hello` again, once the toolbox has said it fences the path-only entries (the first went out before it was
/// asked): the harness counts them as fenced from this line on (fx-microprotocol's `docs/nofollow.md`)
pub(crate) fn hello_again() {
    microharness_events::events::emit(microharness_events::events::Event::HarnessLine { line: hello_value(&hello()) });
}

/// the client hung up (its stdin ended): process-wide, for what the hang-up cuts short to say so
static HUNG_UP: AtomicBool = AtomicBool::new(false);

/// whether the client has hung up
pub fn hung_up() -> bool {
    HUNG_UP.load(Ordering::SeqCst)
}

/// the JSONL session: construct with the client's halves, `start` it before
/// the startup work (so nothing but protocol lines reach the client), then
/// `finish` it with the REPL's code --- or `run` both around the REPL
pub struct JsonlSession<R: ReadHalf, W: WriteHalf> {
    reader: R,
    writer: W,
}

/// a started session: the writer thread to drain at the end, and the flag
/// that stops the aborter
pub struct Running {
    writer_closed: Arc<AtomicBool>,
    writer_thread: std::thread::JoinHandle<()>,
    over: Arc<AtomicBool>,
}

impl<R: ReadHalf, W: WriteHalf> JsonlSession<R, W> {
    pub fn new(reader: R, writer: W) -> Self {
        Self { reader, writer }
    }

    /// one whole session: start, the REPL's loop, finish
    pub fn run(self) -> i32 {
        let running = self.start();
        running.finish(crate::entry::repl_jsonl())
    }

    /// connect the loopback, send the hello, pin the Jsonl front end (set-once
    /// for the process's remaining life): every event from here on is a line
    /// to the client
    pub fn start(self) -> Running {
        let Self { mut reader, mut writer } = self;
        HUNG_UP.store(false, Ordering::SeqCst);
        let (link, (event_rx, reply_tx)) = Link::channel();
        let _ = link.events.send(hello_line(&hello()));
        // the writer: outbound lines to the client in send order. The pinned
        // front end holds the link's sender for the process's life, so the
        // channel never disconnects --- the closed flag ends the loop, after
        // what is already queued has gone out
        let writer_closed = Arc::new(AtomicBool::new(false));
        let writer_flag = Arc::clone(&writer_closed);
        let writer_thread = std::thread::spawn(move || {
            loop {
                let closing = writer_flag.load(Ordering::SeqCst);
                match event_rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(line) => writer.write_line(&line),
                    Err(mpsc::RecvTimeoutError::Timeout) if closing => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            writer.shutdown();
        });
        // the reader: inbound lines --- gate answers through the reply
        // sender; an interrupt wakes a blocked gate, or else is left to the
        // aborter below
        let reader_link = Arc::clone(&link);
        std::thread::spawn(move || {
            while let Some(line) = reader.read_line() {
                match parse_inbound(&line) {
                    Inbound::Reply(reply) => {
                        let _ = reply_tx.send(reply);
                    }
                    Inbound::Interrupt => {
                        if reader_link.at_gate.load(Ordering::SeqCst) {
                            let _ = reply_tx.send(WireReply::Interrupted);
                        } else {
                            reader_link.interrupting.store(true, Ordering::SeqCst);
                        }
                    }
                    // `prepare-cold` (133819): the compaction is made at the prompt, so a prompt that waits is woken by a
                    // synthetic `unpause` (the prompt loop looks at `prepare_cold::pending` before it takes one for real);
                    // a prompt not yet up sees the request held (`jsonl::ask` looks once more as it goes up)
                    Inbound::Request(WireRequest::PrepareCold { hashes }) => {
                        if crate::cores::prepare_cold::heard(&hashes)
                            && crate::cores::prepare_cold::at_prompt()
                            && reader_link.at_gate.load(Ordering::SeqCst)
                        {
                            let _ = reply_tx.send(WireReply::Unpause);
                        }
                    }
                    Inbound::Request(request) => crate::conversation::replay::answer(request),
                    // a line a toolbox built-in asked to send first (`tool_asks`), then the macro commands' own
                    Inbound::ToolAnswer(answer) => {
                        if !crate::tools::tool_asks::heard(&answer) {
                            crate::tools::macro_lines::heard(answer);
                        }
                    }
                    Inbound::Skipped => {}
                }
            }
            // the client hung up: every gate from now on reads EOF (a blocked
            // one is woken), and whatever runs is cut short for good
            reader_link.hung_up.store(true, Ordering::SeqCst);
            HUNG_UP.store(true, Ordering::SeqCst);
            let _ = reply_tx.send(WireReply::Eof);
        });
        // the aborter: an interrupt (or the hang-up) cuts the running turn or
        // escape short --- the abort flag is held up until the core reaches a
        // gate, because each request and tool call clears a stale abort as
        // it starts, and an interrupt landing just before one would be lost
        let aborter_link = Arc::clone(&link);
        let over = Arc::new(AtomicBool::new(false));
        let aborter_over = Arc::clone(&over);
        std::thread::spawn(move || {
            while !aborter_over.load(Ordering::SeqCst) {
                // a hang-up cuts only what is already running: a drained
                // answer (it crossed before the hang-up) runs to its end
                let cut = (aborter_link.interrupting.load(Ordering::SeqCst)
                    || aborter_link.hung_up.load(Ordering::SeqCst))
                    && !aborter_link.drained.load(Ordering::SeqCst);
                if cut && !aborter_link.at_gate.load(Ordering::SeqCst) {
                    microprotocol_util::request_abort();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        jsonl::Jsonl::over(link).pin();
        Running { writer_closed, writer_thread, over }
    }
}

impl Running {
    /// the session is over: the writer drains what is queued and closes; the
    /// reader is detached --- after a quit the client may keep the pipe open,
    /// and Stdio's read would block past the process's end
    pub fn finish(self, code: i32) -> i32 {
        crate::fenced_record::drop_record(); // a lone MICA's record goes with it
        self.over.store(true, Ordering::SeqCst);
        microprotocol_util::take_abort(); // the aborter's last abort is nobody's
        self.writer_closed.store(true, Ordering::SeqCst);
        let _ = self.writer_thread.join();
        code
    }
}

/// the session's transport: the agent speaks the protocol on stdin/stdout,
/// from before the startup work on
pub fn start() -> Running {
    JsonlSession::new(Stdio, Stdio).start()
}

#[cfg(test)]
mod tests;
