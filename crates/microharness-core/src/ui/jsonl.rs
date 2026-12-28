//! The core's front end: every event and gate request is one JSON line
//! (docs/protocol.md), and every gate's answer comes back as one. The lines
//! go over the link to the client on stdio (the core's one session shape) or
//! to nobody (an unpinned process) --- the core has no other way out.

use std::sync::mpsc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use microprotocol::ui_events::{GateReply as WireGateReply, GateRequest as WireRequest};

use microharness_events::events::{self, Event, Frontend};
use microharness_events::gates::{GateEnd, Prompted};

/// the loopback's core-side half: a JSON line per event (and per gate
/// request), in order, and the blocked gate's answer back from the shim.
/// The shim takes the bare other halves from `Link::channel` --- holding a
/// whole Link would keep an events sender alive on the far side, and the
/// shim's drain loop would never see the channel close.
pub struct Link {
    /// a JSON line per event (and per gate request), in order
    pub events: mpsc::Sender<String>,
    /// the blocked gate's answer, from the shim (the wire type: what crossed
    /// the link is what phase 3's client sends)
    pub replies: Mutex<mpsc::Receiver<WireGateReply>>,
    /// a gate is blocked this moment (the JSONL mode's reader routes an inbound
    /// interrupt by it: at a gate it wakes the gate, mid-turn it sets the
    /// abort flag). Cloned out for the reader --- never the whole Link.
    pub at_gate: Arc<AtomicBool>,
    /// the client hung up: every gate reads EOF without asking
    pub hung_up: Arc<AtomicBool>,
    /// a drained answer (one that crossed before the hang-up) is getting its
    /// turn: the hang-up must not abort it --- it arrived too late to mean
    /// "stop this"
    pub drained: Arc<AtomicBool>,
    /// an interrupt is cutting the running turn or escape short; it has
    /// landed once the core reaches a gate (which clears it)
    pub interrupting: Arc<AtomicBool>,
}

impl Link {
    /// a connected pair: (the core's link, the shim's halves --- the event
    /// lines to draw, and the reply sender for its answerer). More than one
    /// answerer would race for the gate's reply.
    pub fn channel() -> (Arc<Self>, (mpsc::Receiver<String>, mpsc::Sender<WireGateReply>)) {
        let (event_tx, event_rx) = mpsc::channel::<String>();
        let (reply_tx, reply_rx) = mpsc::channel::<WireGateReply>();
        (Arc::new(Self {
            events: event_tx,
            replies: Mutex::new(reply_rx),
            at_gate: Arc::new(AtomicBool::new(false)),
            hung_up: Arc::new(AtomicBool::new(false)),
            drained: Arc::new(AtomicBool::new(false)),
            interrupting: Arc::new(AtomicBool::new(false)),
        }), (event_rx, reply_tx))
    }
}

/// the core's one front end: every event becomes a JSON line, and a gate
/// request becomes a line too and then BLOCKS on its reply --- on a real pipe
/// that is exactly the human thinking. Where the lines go is the transport:
/// a client over the link (`--jsonl`), or nobody (an unpinned process).
pub struct Jsonl {
    wire: Wire,
}

enum Wire {
    /// a client on the other end of the link: the escape crosses as the
    /// `shell` gate (the client runs it --- or answers EOF, and nothing
    /// runs: see `shell` below)
    Link(Arc<Link>),
}

/// held for each outbound line, and for a whole run (`Frontend::events`): a
/// replay answered on the reader's thread never interleaves with the live
/// events of a running turn
static SENDING: Mutex<()> = Mutex::new(());

impl Jsonl {
    /// the front end over a loopback link (pinned with `events::set_frontend`)
    pub fn over(link: Arc<Link>) -> Self {
        Self { wire: Wire::Link(link) }
    }

    /// pin this front end for the process's remaining life (set-once; JSONL mode
    /// calls this once at startup, before the REPL loop runs)
    pub fn pin(self) {
        let pinned: &'static dyn Frontend = Box::leak(Box::new(self));
        events::set_frontend(pinned);
    }

    fn send_line(&self, line: String) {
        let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        self.send_unlocked(line);
    }

    fn send_unlocked(&self, line: String) {
        match &self.wire {
            // the client's hang-up surfaces at the next gate (EOF), so a lost
            // event line needs no handling here
            Wire::Link(link) => {
                let _ = link.events.send(line);
            }
        }
    }

    /// send the gate request and block on its answer; with a `deadline`,
    /// `Prompted::Idle` once it passes unanswered (the gate goes down, and a
    /// later answer waits for the next gate)
    fn ask(&self, request: WireRequest, deadline: Option<Instant>) -> Result<Prompted, GateEnd> {
        let line = serde_json::to_string(&request).expect("gate request serialises");
        let Wire::Link(link) = &self.wire;
        if link.hung_up.load(Ordering::SeqCst) {
            // the client hung up --- but an answer sent before the hang-up is
            // still queued for the next gate (docs/protocol.md: "a reply sent
            // while no gate is up waits for the next gate, and answers it
            // whatever it is"): drain it before honoring the EOF. The abort
            // the hang-up raised for the not-yet-running turn is cleared with
            // it: the answer gets its turn, then every later gate reads EOF.
            let reply = link.replies.lock().expect("reply link").try_recv();
            link.drained.store(true, Ordering::SeqCst);
            microprotocol_util::take_abort();
            if let Ok(reply) = reply {
                link.at_gate.store(true, Ordering::SeqCst);
                link.at_gate.store(false, Ordering::SeqCst);
                return prompted_from_wire(reply);
            }
            return Err(GateEnd::Eof); // nobody left to ask (an approval reads as a decline)
        }
        link.interrupting.store(false, Ordering::SeqCst); // the core stopped: it has landed
        self.send_line(line);
        link.at_gate.store(true, Ordering::SeqCst);
        // a `prepare-cold` that came while the loop was on its way here is held and woke nobody (the reader looked at
        // `at_gate` before this store): the prompt loop makes it, so the prompt goes down at once (`unpause` is the
        // loop's "ask again"); the order of the two flags (each stored before the other is read) loses neither
        if matches!(request, WireRequest::Prompt { .. }) && crate::cores::prepare_cold::pending() {
            link.at_gate.store(false, Ordering::SeqCst);
            return Ok(Prompted::Unpause);
        }
        let replies = link.replies.lock().expect("reply link");
        let reply = match deadline {
            None => replies.recv().ok(),
            Some(at) => match replies.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(reply) => Some(reply),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    link.at_gate.store(false, Ordering::SeqCst);
                    return Ok(Prompted::Idle);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
            },
        };
        drop(replies);
        link.at_gate.store(false, Ordering::SeqCst);
        match reply {
            Some(reply) => prompted_from_wire(reply),
            None => Err(GateEnd::Eof), // the reader is gone: the gate reads EOF
        }
    }
}

/// the wire reply (what crossed the link) as the local gate result
pub fn prompted_from_wire(reply: WireGateReply) -> Result<Prompted, GateEnd> {
    match reply {
        WireGateReply::Line { text, editor_context, origin, reminder, by, mail_ids, .. } => {
            // the ids of the mail a nudge carries, read into the turn it starts (114030 miha-1); only a mail line's count
            crate::mail_prompt::arrived(if origin.as_deref() == Some(microprotocol::ui_events::ORIGIN_MAIL) { mail_ids } else { Vec::new() });
            crate::editor_context::arrived(editor_context); // held for the message the line makes
            crate::agent_command::arrived(by); // and who sent it, when another agent did (`send-command`)
            super::gates::line_origin(origin); // and its origin, for the entry it files
            crate::tools::reminders::arrived(reminder); // and the reminder it is, marked ran at its turn's start
            Ok(Prompted::Line(text))
        }
        WireGateReply::Pause => Ok(Prompted::Pause),
        WireGateReply::Unpause => Ok(Prompted::Unpause),
        WireGateReply::Quit => Ok(Prompted::Quit),
        WireGateReply::Decision { answer } => Ok(Prompted::Decision(answer)),
        WireGateReply::Answer { text } => Ok(Prompted::Answer(text)),
        WireGateReply::Shell { command, output, code, cwd, cwd_outside } => {
            Ok(Prompted::ShellOut(events::ShellOut { command, output, code: code as i32, cwd, cwd_outside }))
        }
        WireGateReply::Interrupted => Err(GateEnd::Interrupted),
        WireGateReply::Eof => Err(GateEnd::Eof),
    }
}

impl Frontend for Jsonl {
    fn event(&self, event: Event) {
        self.send_line(events::to_wire_line(&event));
    }

    fn events(&self, run: Vec<Event>) {
        let lines: Vec<String> = run.iter().map(events::to_wire_line).collect();
        let _sending = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        for line in lines {
            self.send_unlocked(line);
        }
    }

    fn prompt(&self, percent: i64, conversation: &str, provider: &str, deadline: Option<Instant>) -> Result<Prompted, GateEnd> {
        // before a real figure: the estimate, flagged, so a front end attaching late draws it too (175628)
        let (percent, tokens, estimate) = crate::cores::context_size::frame_figures(percent);
        match self.ask(WireRequest::Prompt {
            percent,
            provider: provider.to_string(),
            conversation: conversation.to_string(),
            cache_expires_at: crate::cores::idle::cache_expires_at(), // the countdown (mitp 1.92.0)
            tokens, // the last request's size and the recommended maximum (075216)
            max_tokens: crate::cores::context_size::max_tokens(),
            estimate,
        }, deadline) {
            Ok(Prompted::Line(text)) | Ok(Prompted::Answer(text)) => Ok(Prompted::Line(text)),
            other => other,
        }
    }

    fn approve(&self, command: &str, detail: &str, read_pass_host: Option<&str>, five_minutes: bool) -> Result<String, GateEnd> {
        self.approve_with(command, detail, read_pass_host, five_minutes, Vec::new(), None)
    }

    fn approve_choices(&self, command: &str, detail: &str, choices: &[microprotocol::limits::Choice], default: &str) -> Result<String, GateEnd> {
        self.approve_with(command, detail, None, false, choices.to_vec(), Some(default.to_string()))
    }

    fn reply(&self, request: &str) -> Result<String, GateEnd> {
        match self.ask(WireRequest::Reply { request: request.to_string(), ask: None }, None) {
            Ok(Prompted::Answer(text)) => Ok(text),
            Ok(_) => Err(GateEnd::Eof),
            Err(e) => Err(e),
        }
    }

    /// the escape crosses as the `shell` gate: the front end that answers
    /// runs it. Answered EOF --- a client that can't run it (a
    /// script), or one that hung up --- nothing runs: the core never runs an
    /// escape itself, it says so instead (a bare `$` gets the usage)
    fn shell(&self, command: &str, shared: bool) -> Result<events::ShellOut, GateEnd> {
        match self.shell_gate(command, shared) {
            Ok(out) => Ok(out),
            Err(GateEnd::Eof) if command.is_empty() => {
                events::emit(Event::Notice {
                    text: microharness_events::shell_escape::USAGE.into(),
                    voice: events::Voice::Harness, blank_after: false, separate: true, severity: events::Severity::Info,
                });
                Ok(events::ShellOut::default())
            }
            Err(GateEnd::Eof) => {
                events::emit(Event::Notice {
                    text: microharness_events::shell_escape::CANNOT_RUN.into(),
                    voice: events::Voice::Harness, blank_after: false, separate: true, severity: events::Severity::Warning,
                });
                Err(GateEnd::Eof)
            }
            Err(e) => Err(e),
        }
    }
}

impl Jsonl {
    /// an approval, with the choices it offers (none: the plain y/N), and whether a `5` opens the five-minute pass
    fn approve_with(&self, command: &str, detail: &str, read_pass_host: Option<&str>, five_minutes: bool,
                    choices: Vec<microprotocol::limits::Choice>, default: Option<String>) -> Result<String, GateEnd> {
        match self.ask(WireRequest::Approve {
            choices,
            default,
            command: command.to_string(),
            detail: detail.to_string(),
            ask: None, // the harness that forwards the gate stamps it
            source: events::current_source(),
            read_pass_host: read_pass_host.map(str::to_string), // offers `r`: absent offers none, empty has no host to name
            // the call being gated, by the id its `tool-call` audit entry carries (mitp 5.19.0): a harness copies it onto
            // the `approval` it logs, so a view joins the two exactly; none when no call is being served
            call_id: microharness_events::audit::serving_call_id(),
            // whether a `5` opens the pass, on every gate (mitp-1, 110858): the macro harness and the apps read it
            // in place of their own copies of the rule
            five_minutes: Some(five_minutes),
        }, None) {
            Ok(Prompted::Decision(answer)) => Ok(answer),
            Ok(_) => Err(GateEnd::Eof),
            Err(e) => Err(e),
        }
    }

    /// the escape crosses as the `shell` gate: whoever answers owns the tty
    /// that runs it (the in-process terminal UI, or the launcher's pump) ---
    /// shared ($$) files its captured output, bare ($) draws it live. It runs
    /// in the conversation's working directory, and its `cd` moves it
    fn shell_gate(&self, command: &str, shared: bool) -> Result<events::ShellOut, GateEnd> {
        let cwd = crate::workdir::current();
        let started = cwd.clone();
        match self.ask(WireRequest::Shell { command: command.to_string(), shared, cwd }, None) {
            Ok(Prompted::ShellOut(out)) => {
                crate::workdir::take_shell(out.cwd.as_deref(), out.cwd_outside.as_deref(), Some(&started));
                Ok(out)
            }
            Ok(_) => Err(GateEnd::Eof),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests;
