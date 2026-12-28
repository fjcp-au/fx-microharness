//! the gates' tests, core-side: the approval verdict, the five-minute pass,
//! the EOF decline and the session log. The ASKING side is the front end's
//! since the process split, so the tests pin a scripted loopback front end
//! (the same `Link` a real client speaks). The terminal-side mechanics the
//! seam once exercised here (stale-input draining, the prompt's render, the
//! beep's player) are fx-microscope's own unit tests, and the composed
//! terminal behaviour has the binary-level pty tests.

use microharness_events::gates::*;
use std::time::{Duration, Instant};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::mpsc;

use microharness_events::events;
use crate::ui::jsonl::{self, Link};
use microprotocol::ui_events::GateReply as WireGateReply;
use microprotocol_testkit::Env;

// --- fixtures -------------------------------------------------------------------------------

/// a loaded config in a throwaway environment, and a pinned loopback front
/// end whose gate answers come pre-queued (one wire line per gate, the same
/// JSON a real client writes). The reply sender stays in the fixture: a test
/// queues the next answer before the next gate. Every gate's state back to
/// rest on drop (which also releases the serial lock: only ONE fixture may
/// live at a time --- the second `Env::new` would deadlock on it).
struct Gate {
    _env: Env,
    _entered: microprotocol_testkit::Entered,
    /// the lines the core sent (the loopback has no screen, so nobody draws them)
    lines: mpsc::Receiver<String>,
    _link: Arc<Link>,
    replies: mpsc::Sender<WireGateReply>,
}

impl Gate {
    /// the next approval request the core sent, as JSON (the request is sent before the gate blocks)
    fn approve_request(&self) -> serde_json::Value {
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(5)).expect("an approve request was sent");
            let value: serde_json::Value = serde_json::from_str(&line).expect("a JSON line");
            if value["type"] == "approve" {
                return value;
            }
        }
    }

    /// the client hung up: the reply sender goes, the next gate reads EOF
    fn hang_up(&self) {
        self.link_hang_up()
    }

    fn link_hang_up(&self) {
        self._link.hung_up.store(true, Ordering::SeqCst);
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        *PASS_UNTIL.lock().unwrap() = None;
        events::unset_frontend_for_tests();
    }
}

fn gate_with_replies(replies: &[&str]) -> Gate {
    let env = microharness_config::config::tests::test_env();
    let entered = env.enter();
    crate::reload_config().expect("config loads");
    let (link, (event_rx, reply_tx)) = Link::channel();
    for reply in replies {
        queue(&reply_tx, reply);
    }
    jsonl::Jsonl::over(Arc::clone(&link)).pin();
    // the Env lives in the Gate: dropping it here would delete the temp tree
    // the process cwd points at, and every later spawn (the escape's shell,
    // whichever absolute program) dies with ENOENT reporting 127
    Gate { _env: env, _entered: entered, lines: event_rx, _link: link, replies: reply_tx }
}

fn queue(reply_tx: &mpsc::Sender<WireGateReply>, reply: &str) {
    reply_tx.send(serde_json::from_str(reply).expect("wire reply")).expect("queued");
}

/// one approval gate answered with `answer` (the terminal's typed verdict)
fn gate_with(answer: &str) -> Gate {
    gate_with_replies(&[&format!(r#"{{"type": "decision", "answer": "{answer}"}}"#)])
}

/// a live client with nothing queued: every gate BLOCKS. A test that wants
/// the hang-up shape calls `g.hang_up()` (the sender stays in the fixture).
fn gate() -> Gate {
    gate_with_replies(&[])
}

// --- decisions at the gate ------------------------------------------------------------------

#[test]
fn approve_y_and_n_over_the_loopback() {
    let g = gate_with("y");
    assert!(approve("ls", "").unwrap().0);
    queue(&g.replies, r#"{"type": "decision", "answer": "N"}"#); // the same client's next answer
    assert!(!approve("ls", "").unwrap().0);
}

#[test]
fn comment_rides_the_answer_through_the_first_colon() {
    // "n: <reason>" declines AND hands the reason to the AI; only the FIRST colon splits
    let g = gate();
    for (answer, approved, comment) in [
        ("n: not while prod deploys run", false, "not while prod deploys run"),
        ("N: ask me after 5pm", false, "ask me after 5pm"),
        ("y: fine, but log it", true, "fine, but log it"),
        ("n: url: https://x.test/post", false, "url: https://x.test/post"),
        ("  y :   spaced comment  ", true, "spaced comment"),
        ("n", false, ""),
        ("y", true, ""),
    ] {
        queue(&g.replies, &format!(r#"{{"type": "decision", "answer": {answer_json}}}"#, answer_json = serde_json::to_string(answer).unwrap()));
        assert_eq!(approve("ls", "").unwrap(), (approved, comment.to_string()), "{answer}");
    }
}

#[test]
fn commented_five_still_opens_the_pass() {
    let _g = gate_with("5: unsandboxed for a bit");
    assert_eq!(approve("ls", "").unwrap(), (true, "unsandboxed for a bit".to_string()));
    assert!(unsandboxed_pass_live());
}

#[test]
fn approve_hangup_reads_as_a_decline() {
    // the client hung up at the gate --- declined, not fatal
    let g = gate();
    g.hang_up();
    assert!(!approve("ls", "").unwrap().0);
}

// --- the read pass on the wire ------------------------------------------------------------

#[test]
fn an_approval_that_offers_the_read_pass_names_its_host_and_r_takes_it() {
    let g = gate_with("r");
    let answer = approve_chrome("chrome-read-unsandboxed: https://docs.rs/serde", "{}", Some("docs.rs")).unwrap();
    assert!(answer.approved && answer.read_pass);
    assert_eq!(g.approve_request()["read_pass_host"], "docs.rs");
}

#[test]
fn the_tabs_prompt_offers_the_read_pass_with_an_empty_host() {
    let g = gate_with("r: just the tabs");
    let answer = approve_chrome("chrome-tabs", "{}", Some("")).unwrap();
    assert!(answer.approved && answer.read_pass);
    assert_eq!(answer.comment, "just the tabs");
    let request = g.approve_request();
    assert_eq!(request["read_pass_host"], ""); // present, so `r` is offered, and empty, so no host to name
}

#[test]
fn an_approval_that_does_not_offer_the_read_pass_leaves_the_field_out_and_r_declines() {
    let g = gate_with("r");
    let answer = approve_chrome("chrome-open-unsandboxed: open https://docs.rs/", "{}", None).unwrap();
    assert!(!answer.approved && !answer.read_pass);
    assert!(g.approve_request().get("read_pass_host").is_none());
    // the plain approval offers none either, and its `y` is unchanged
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    assert!(approve("ls", "").unwrap().0);
    assert!(g.approve_request().get("read_pass_host").is_none());
}

#[test]
fn an_approval_carries_the_id_of_the_call_it_gates_and_leaves_the_key_out_when_there_is_none() {
    /// the global `serving` is cleared even when an assert fails, so a later test in this process sees none
    struct Served;
    impl Drop for Served {
        fn drop(&mut self) {
            microharness_events::audit::served();
        }
    }
    let _served = Served;
    let g = gate_with("y");
    // no call being served (a gate outside a tool call): the key is absent, not null
    assert!(approve("ls", "").unwrap().0);
    assert!(g.approve_request().get("call_id").is_none());
    // the call being served: its id, the one its `tool-call` audit entry carries
    microharness_events::audit::serving("run-shell-unsandboxed", "toolu_01b");
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    assert!(approve("run-shell-unsandboxed: ls", "{}").unwrap().0);
    assert_eq!(g.approve_request()["call_id"], "toolu_01b");
    // a core that gave the call no id: none sent
    microharness_events::audit::serving("run-shell-unsandboxed", "");
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    assert!(approve("run-shell-unsandboxed: ls", "{}").unwrap().0);
    assert!(g.approve_request().get("call_id").is_none());
    microharness_events::audit::served();
    // and it is back to none once the call is done
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    assert!(approve("ls", "").unwrap().0);
    assert!(g.approve_request().get("call_id").is_none());
}

// --- the five-minute pass -------------------------------------------------------------------

#[test]
fn five_opens_a_pass_that_expires() {
    let _g = gate_with("5");
    let before = Instant::now();
    assert!(approve("ls", "").unwrap().0);
    let until = PASS_UNTIL.lock().unwrap().unwrap();
    assert!(until >= before + Duration::from_secs(300) && until <= Instant::now() + Duration::from_secs(300));
    assert!(unsandboxed_pass_live()); // inside the five minutes
    *PASS_UNTIL.lock().unwrap() = Some(Instant::now()); // the clock reaches the end
    assert!(!unsandboxed_pass_live()); // past it
}

#[test]
fn pass_skips_the_gate_for_later_calls() {
    // the pass check lives in the TOOLS layer (a live pass skips the ask); an
    // unsandboxed run_script approves on the pass alone. One fixture: the
    // tools ctx's Env holds the serial lock a second Env would wait on.
    let c = crate::tools::tests::ctx();
    c.curate("unsafe-scripts", "greet", "# args: []\n");
    open_unsandboxed_pass();
    c.toolbox_ok("ran");
    c.no_gate(); // the pass must answer: asking would panic
    let result = crate::tools::run_script("greet", None, None, false, Some(true));
    assert_eq!(result.unwrap().text(), "ran");
}

#[test]
fn approve_sessionlog_records_the_five() {
    // a `5` is a decision like any other: it lands in the session log verbatim
    let _g = gate_with("5");
    let (approved, log) = crate::test_log::logged(|| approve("ls", "").unwrap().0);
    assert!(approved);
    assert!(
        log.contains("event: human-decision") && log.contains(r#""gate":"approve""#) && log.contains(r#""subject":"ls""#),
        "{log}"
    );
    assert!(log.contains(r#""answer":"5""#), "{log}");
}

#[test]
fn approve_logs_the_size_of_a_comment_not_the_comment() {
    // the human's words after the answer are content: the log keeps their size alone
    let _g = gate_with("n: not that secret-ish path");
    let (approved, log) = crate::test_log::logged(|| approve("ls", "").unwrap().0);
    assert!(!approved);
    assert!(log.contains(r#""answer":"n""#) && log.contains(r#""comment_bytes":24"#), "{log}");
    assert!(!log.contains("secret-ish"), "{log}");
}

#[test]
fn approve_logs_free_text_as_other_by_its_size() {
    // a decline typed as words, with no colon, is the human's words too: never its text
    let _g = gate_with("no, use the other path");
    let (approved, log) = crate::test_log::logged(|| approve("ls", "").unwrap().0);
    assert!(!approved);
    assert!(log.contains(r#""answer":"other""#) && log.contains(r#""answer_bytes":22"#), "{log}");
    assert!(!log.contains("other path"), "{log}");
}

// --- the EOF decline -------------------------------------------------------------------------

#[test]
fn one_shot_approval_is_declined_at_eof() {
    // the client with no human behind it answers EOF (a script's client, a
    // hung-up pipe): declined without asking, even though a queued `y` waits
    // for the PROMPT gate --- the approve queue is deliberately empty here
    let _g = gate_with_replies(&[]);
    _g.hang_up();
    events::test_record_on();
    let ((result, _), log) = crate::test_log::logged(|| events::intercept(|| approve("rm -rf /tmp/x", "")));
    let recorded = events::test_recorded();
    events::test_record_off();
    assert!(!result.unwrap().0);
    // the decline rides the ApprovalDeclined event: the recorder keeps state
    // events as their wire JSON (the decline's DRAWING --- the red line --- is
    // the front end's)
    assert!(
        recorded.iter().any(|l| l.contains(r#""type":"approval-declined""#)),
        "{recorded:?}"
    );
    assert!(log.contains("(eof)"), "{log}");
}

// --- the ask-human gate ------------------------------------------------------------------------

#[test]
fn reply_returns_the_answer_and_logs_it() {
    let _g = gate_with_replies(&[r#"{"type": "answer", "text": "line one\nline two"}"#]);
    let (answer, log) = crate::test_log::logged(|| reply("which file?").unwrap());
    assert_eq!(answer, "line one\nline two");
    // sizes only: the question and the answer are content
    assert!(log.contains(r#""gate":"question""#) && log.contains(r#""answer_bytes":17"#), "{log}");
    assert!(!log.contains("line one") && !log.contains("which file"), "{log}");
}

#[test]
fn reply_hangup_is_eof() {
    let g = gate();
    g.hang_up();
    assert_eq!(reply("what?"), Err(GateEnd::Eof));
}

// --- the prompt gate -----------------------------------------------------------------------------

#[test]
fn prompt_returns_the_line() {
    let _g = gate_with_replies(&[r#"{"type": "line", "text": "go"}"#]);
    match prompt(0, "", "", None) {
        Ok(Prompted::Line(line)) => assert_eq!(line, "go"),
        _ => panic!("the prompt gate returned something else"),
    }
}

#[test]
fn prompt_eof_is_quit() {
    // the client quit: the wire's `quit` reply is the prompt's ctrl-D
    let _g = gate_with_replies(&[r#"{"type": "quit"}"#]);
    match prompt(0, "", "", None) {
        Ok(Prompted::Quit) => {}
        _ => panic!("the quit reply was not a quit"),
    }
}

#[test]
fn prompt_hangup_is_eof() {
    // an empty queue: the client hung up --- EOF, which the REPL treats as
    // the same quit
    let g = gate();
    g.hang_up();
    assert!(matches!(prompt(0, "", "", None), Err(GateEnd::Eof)));
    // a deadline changes nothing for a client that is gone
    assert!(matches!(prompt(0, "", "", Some(Instant::now() + Duration::from_secs(60))), Err(GateEnd::Eof)));
}

#[test]
fn prompt_past_its_deadline_unanswered_is_idle_and_the_gate_goes_down() {
    let g = gate();
    let started = Instant::now();
    assert!(matches!(prompt(0, "", "", Some(started + Duration::from_millis(50))), Ok(Prompted::Idle)));
    assert!(started.elapsed() >= Duration::from_millis(50));
    assert!(!g._link.at_gate.load(Ordering::SeqCst));
    // a deadline already past: idle at once
    assert!(matches!(prompt(0, "", "", Some(started)), Ok(Prompted::Idle)));
}

#[test]
fn prompt_answered_before_its_deadline_returns_the_line() {
    let _g = gate_with_replies(&[r#"{"type": "line", "text": "go"}"#]);
    match prompt(0, "", "", Some(Instant::now() + Duration::from_secs(60))) {
        Ok(Prompted::Line(line)) => assert_eq!(line, "go"),
        _ => panic!("the prompt gate returned something else"),
    }
}

#[test]
fn a_line_sent_while_the_prompt_is_down_answers_the_next_prompt() {
    // the human types while an idle compaction runs: the line waits for it
    let g = gate();
    assert!(matches!(prompt(0, "", "", Some(Instant::now())), Ok(Prompted::Idle)));
    queue(&g.replies, r#"{"type": "line", "text": "meanwhile"}"#);
    match prompt(0, "", "", Some(Instant::now())) {
        Ok(Prompted::Line(line)) => assert_eq!(line, "meanwhile"),
        _ => panic!("the queued line did not answer the next prompt"),
    }
}

// --- the shell gate ------------------------------------------------------------------------------

#[test]
fn shell_crosses_as_the_gate_and_returns_the_transcript() {
    let _g = gate_with_replies(&[r#"{"type": "shell", "command": "$ ls", "output": "a\nb", "code": 0}"#]);
    let out = shell("ls", false).unwrap();
    assert_eq!((out.command.as_str(), out.output.as_str(), out.code), ("$ ls", "a\nb", 0));
}

#[test]
fn shell_eof_runs_nothing() {
    // EOF at the shell gate --- a client that can't run the line, or one that
    // hung up: the core never runs it itself, so nothing runs and nothing is
    // filed; a bare escape still gets the usage
    let g = gate();
    g.hang_up();
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    assert!(matches!(shell(&format!("touch {}", marker.display()), true), Err(GateEnd::Eof)));
    assert!(!marker.exists(), "the core ran the line");
    let usage = shell("", false).unwrap();
    assert_eq!((usage.command.as_str(), usage.code), ("", 0));
}

// --- the cold-resume gate on the wire -----------------------------------------------------

#[test]
fn a_choice_gate_sends_its_choices_and_default_and_an_id_answers_it() {
    use microprotocol::limits::{cold_resume_choices, COLD_CANCEL, COLD_CLEAR, COLD_COMPACT, COLD_SEND};
    let g = gate_with("compact");
    let (id, _) = approve_choice("resume on a cold cache", "180k tokens", &cold_resume_choices(), COLD_SEND, COLD_CANCEL).unwrap();
    assert_eq!(id, COLD_COMPACT);
    let request = g.approve_request();
    assert_eq!(request["default"], COLD_SEND);
    let ids: Vec<&str> = request["choices"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [COLD_SEND, COLD_COMPACT, COLD_CLEAR, COLD_CANCEL]);
    // a plain y reads as the default, anything else plain declines, and a plain gate carries no choices
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    assert_eq!(approve_choice("c", "d", &cold_resume_choices(), COLD_SEND, COLD_CANCEL).unwrap().0, COLD_SEND);
    queue(&g.replies, r#"{"type": "decision", "answer": "n"}"#);
    assert_eq!(approve_choice("c", "d", &cold_resume_choices(), COLD_SEND, COLD_CANCEL).unwrap().0, COLD_CANCEL);
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    approve("ls", "").unwrap();
    let plain = loop {
        let r = g.approve_request();
        if r["command"] == "ls" {
            break r;
        }
    };
    assert!(plain.get("choices").is_none_or(|c| c.as_array().is_some_and(Vec::is_empty)) && plain["default"].is_null());
}

// --- the ask-yes-no tool's answer (175819) -----------------------------------------------------

#[test]
fn ask_yes_no_answers_the_choice_id_with_any_text_after_it() {
    let g = gate();
    let ask = |answer: &str| {
        queue(&g.replies, &format!(r#"{{"type": "decision", "answer": {}}}"#, serde_json::json!(answer)));
        crate::tools::ask_yes_no("Ship it?").ok().expect("answered").text()
    };
    assert_eq!(ask("yes"), "yes");
    assert_eq!(ask("no: not today: too risky"), "no: not today: too risky", "the text keeps every later colon");
    assert_eq!(ask("y"), "yes", "a plain y is the default");
    assert_eq!(ask("n"), "cancel", "a plain n is no choice");
    assert_eq!(ask("cancel"), "cancel");
    let request = g.approve_request();
    assert_eq!(request["command"], "ask-yes-no: Ship it?");
    let ids: Vec<&str> = request["choices"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["yes", "no", "cancel"]);
    assert_eq!(request["default"], "yes");
}

#[test]
fn ask_yes_no_at_a_hang_up_is_cancel() {
    let g = gate();
    g.hang_up();
    assert_eq!(crate::tools::ask_yes_no("Ship it?").ok().expect("answered").text(), "cancel");
}

// --- whether a five opens the pass, on the wire (110858) ----------------------------------

#[test]
fn every_approval_says_whether_a_five_opens_the_pass() {
    use microprotocol::limits::{cold_resume_choices, COLD_CANCEL, COLD_SEND};
    let g = gate_with("y");
    // the plain gate: a `5` opens the pass
    approve("ls", "").unwrap();
    assert_eq!(g.approve_request()["five_minutes"], true);
    // a tool's own y/N and set-pacing: a `5` approves the call alone, and the field is sent, not left out
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    approve_no_pass("remember --- /remember x", "").unwrap();
    assert_eq!(g.approve_request()["five_minutes"], false);
    // the Chrome gates, with a read pass and without
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    approve_chrome("chrome-read-unsandboxed: https://docs.rs/", "{}", Some("docs.rs")).unwrap();
    assert_eq!(g.approve_request()["five_minutes"], false);
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    approve_chrome("chrome-open-unsandboxed: open https://docs.rs/", "{}", None).unwrap();
    assert_eq!(g.approve_request()["five_minutes"], false);
    // the cold-resume gate opens no pass either
    queue(&g.replies, r#"{"type": "decision", "answer": "y"}"#);
    approve_choice("c", "d", &cold_resume_choices(), COLD_SEND, COLD_CANCEL).unwrap();
    assert_eq!(g.approve_request()["five_minutes"], false);
}

#[test]
fn a_verdict_applied_is_logged_with_the_call_and_whether_the_pass_opened() {
    let g = gate_with("5");
    let (_, log) = crate::test_log::logged(|| approve("ls", "").unwrap());
    assert!(log.contains(r#"gate: approve - "ls" answered 5 via terminal: approved, five-minute pass opened"#), "{log}");
    // a five where no pass opens: a plain approval
    queue(&g.replies, r#"{"type": "decision", "answer": "5"}"#);
    let (_, log) = crate::test_log::logged(|| approve_no_pass("remember --- /remember x", "").unwrap());
    assert!(log.contains(r#"gate: approve - "remember --- /remember x" answered 5 via terminal: approved"#), "{log}");
    assert!(!log.contains("pass opened"), "{log}");
    // a decline, with the call's id; the comment's words stay out
    microharness_events::audit::serving("chrome-open-unsandboxed", "toolu_09");
    queue(&g.replies, r#"{"type": "decision", "answer": "n: not that secret-ish host"}"#);
    let (_, log) = crate::test_log::logged(|| approve_chrome("chrome-open-unsandboxed: open x", "{}", None).unwrap());
    microharness_events::audit::served();
    assert!(log.contains(r#"gate: approve toolu_09 "chrome-open-unsandboxed: open x" answered n via terminal: declined"#), "{log}");
    assert!(!log.contains("secret-ish"), "{log}");
    // the read pass says so too
    queue(&g.replies, r#"{"type": "decision", "answer": "r"}"#);
    let (_, log) = crate::test_log::logged(|| approve_chrome("chrome-tabs", "{}", Some("")).unwrap());
    assert!(log.contains(r#"answered r via terminal: approved, read pass opened"#), "{log}");
    // the cold-resume gate logs on its own path: a `5` there is no choice, so a decline, and opens nothing
    use microprotocol::limits::{cold_resume_choices, COLD_CANCEL, COLD_SEND};
    queue(&g.replies, r#"{"type": "decision", "answer": "5"}"#);
    let (_, log) = crate::test_log::logged(|| approve_choice("resume on a cold cache", "d", &cold_resume_choices(), COLD_SEND, COLD_CANCEL).unwrap());
    assert!(log.contains(r#"gate: approve - "resume on a cold cache" answered 5 via terminal: declined"#), "{log}");
    assert!(!log.contains("pass opened"), "{log}");
    // a hang-up is a verdict applied as well
    g.hang_up();
    let (_, log) = crate::test_log::logged(|| approve("ls", "").unwrap());
    assert!(log.contains(r#"gate: approve - "ls" answered (eof) via terminal: declined"#), "{log}");
}

// --- unit cases ------------------------------------------------------------

use microharness_events::gates::approve_verdict;

#[test]
fn a_wire_answer_is_read_case_blind() {
    assert_eq!(approve_verdict("Y"), (true, String::new()));
    assert_eq!(approve_verdict(" y : Fine, Go"), (true, "Fine, Go".into()));
    assert_eq!(approve_verdict("show"), (false, String::new()), "show is the front end's: here it declines");
    assert_eq!(approve_verdict("yes"), (false, String::new()), "only y");
}

#[test]
fn a_five_at_a_plain_gate_is_a_yes_and_opens_no_pass() {
    use microharness_events::gates::{approve_plain_verdict, PASS_UNTIL};
    assert_eq!(approve_plain_verdict(" 5 : Fine"), (true, "Fine".into()));
    assert_eq!(approve_plain_verdict("y"), (true, String::new()));
    assert_eq!(approve_plain_verdict("no"), (false, String::new()));
    assert!(PASS_UNTIL.lock().unwrap().is_none(), "no pass is opened");
}
