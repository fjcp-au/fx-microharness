//! The chrome prompt's answers and the read pass's state (each test in its own process under nextest).

use super::*;

#[test]
fn the_chrome_answers_y_and_5_approve_and_never_open_a_pass() {
    for offered in [false, true] {
        for raw in ["y", "Y", " y ", "5", "y: go on"] {
            let answer = chrome_verdict(raw, offered);
            assert!(answer.approved && !answer.read_pass, "{raw:?}");
        }
    }
    assert_eq!(chrome_verdict("y: go on", true).comment, "go on");
}

#[test]
fn the_chrome_answer_r_approves_and_opens_the_read_pass_only_where_offered() {
    let offered = chrome_verdict("R", true);
    assert!(offered.approved && offered.read_pass);
    let not_offered = chrome_verdict("r", false);
    assert!(!not_offered.approved && !not_offered.read_pass);
}

#[test]
fn any_other_chrome_answer_declines_with_its_comment() {
    for raw in ["", "n", "no", "yes", "x", "s", "55", "n: not that site"] {
        let answer = chrome_verdict(raw, true);
        assert!(!answer.approved && !answer.read_pass, "{raw:?}");
    }
    assert_eq!(chrome_verdict("n: not that site", true).comment, "not that site");
}

#[test]
fn a_read_pass_covers_exactly_the_hosts_granted_until_the_session_ends() {
    assert!(!chrome_read_pass_live(Some("example.com")) && !chrome_read_pass_live(None));
    grant_chrome_read_pass(Some("example.com"));
    grant_chrome_read_pass(Some("example.com"));
    assert!(chrome_read_pass_live(Some("example.com")));
    assert!(!chrome_read_pass_live(Some("www.example.com")) && !chrome_read_pass_live(Some("com")) && !chrome_read_pass_live(Some("EXAMPLE.com")));
    assert!(chrome_read_pass_live(None), "the tabs list is covered once any host is");
    end_chrome_session();
    assert!(!chrome_read_pass_live(Some("example.com")) && !chrome_read_pass_live(None));
}

#[test]
fn the_tabs_list_alone_covers_no_host_and_a_reset_ends_every_pass() {
    grant_chrome_read_pass(None);
    assert!(chrome_read_pass_live(None) && !chrome_read_pass_live(Some("example.com")));
    open_unsandboxed_pass();
    grant_chrome_read_pass(Some("example.com"));
    assert!(unsandboxed_pass_live());
    reset();
    assert!(!unsandboxed_pass_live() && !chrome_read_pass_live(None) && !chrome_read_pass_live(Some("example.com")));
}

// --- approvals with choices ------------------------------------------------------------------------

use std::collections::VecDeque;
use std::time::Instant;

use microprotocol::limits::{cold_resume_choices, COLD_CANCEL, COLD_CLEAR, COLD_COMPACT, COLD_SEND};

/// a front end that answers each approval from a queue (an `Err` is a hang-up or a ^C); `choices` says whether it
/// knows choices, else it shows the plain y/N through `approve`
struct Answering {
    answers: Mutex<VecDeque<Result<String, GateEnd>>>,
    choices: bool,
    asked: Mutex<Vec<(String, usize)>>,
}

impl Answering {
    fn next(&self) -> Result<String, GateEnd> {
        self.answers.lock().unwrap().pop_front().unwrap_or(Err(GateEnd::Eof))
    }
}

impl events::Frontend for Answering {
    fn event(&self, _event: events::Event) {}

    fn prompt(&self, _p: i64, _c: &str, _pr: &str, _d: Option<Instant>) -> Result<Prompted, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve(&self, command: &str, _detail: &str, _host: Option<&str>, _five_minutes: bool) -> Result<String, GateEnd> {
        self.asked.lock().unwrap().push((command.to_string(), 0));
        self.next()
    }

    fn approve_choices(&self, command: &str, detail: &str, choices: &[microprotocol::limits::Choice], default: &str) -> Result<String, GateEnd> {
        if !self.choices {
            return self.approve(command, detail, None, false);
        }
        assert_eq!(default, COLD_SEND);
        self.asked.lock().unwrap().push((command.to_string(), choices.len()));
        self.next()
    }

    fn reply(&self, _request: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn shell(&self, _command: &str, _shared: bool) -> Result<events::ShellOut, GateEnd> {
        Err(GateEnd::Eof)
    }
}

fn answering(answers: &[Result<&str, GateEnd>], choices: bool) -> &'static Answering {
    let front: &'static Answering = Box::leak(Box::new(Answering {
        answers: Mutex::new(answers.iter().map(|a| a.map(str::to_string)).collect()),
        choices,
        asked: Mutex::new(Vec::new()),
    }));
    events::set_frontend(front);
    front
}

fn choose() -> Result<(String, String), GateEnd> {
    approve_choice("resume on a cold cache", "detail", &cold_resume_choices(), COLD_SEND, COLD_CANCEL)
}

#[test]
fn a_choice_answers_with_its_id_and_a_comment_rides_it() {
    let front = answering(&[Ok("send"), Ok("compact"), Ok("clear"), Ok("cancel"), Ok(" Compact : not now "), Ok("CLEAR")], true);
    let ids: Vec<String> = (0..6).map(|_| choose().unwrap().0).collect();
    assert_eq!(ids, [COLD_SEND, COLD_COMPACT, COLD_CLEAR, COLD_CANCEL, COLD_COMPACT, COLD_CLEAR]);
    assert_eq!(front.asked.lock().unwrap()[0], ("resume on a cold cache".to_string(), 4), "the four choices were offered");
}

#[test]
fn a_comment_comes_back_with_the_id() {
    answering(&[Ok("compact: not now")], true);
    assert_eq!(choose().unwrap(), (COLD_COMPACT.to_string(), "not now".to_string()));
}

#[test]
fn a_front_end_without_choices_shows_y_n_where_y_is_the_default_and_a_decline_cancels() {
    let front = answering(&[Ok("y"), Ok("Y: go"), Ok("n"), Ok(""), Err(GateEnd::Eof)], false);
    let ids: Vec<String> = (0..5).map(|_| choose().unwrap().0).collect();
    assert_eq!(ids, [COLD_SEND, COLD_SEND, COLD_CANCEL, COLD_CANCEL, COLD_CANCEL]);
    assert!(front.asked.lock().unwrap().iter().all(|(_, n)| *n == 0), "it was asked as the plain approval");
}

#[test]
fn nothing_but_an_id_or_a_plain_y_chooses_and_a_five_opens_no_pass() {
    answering(&[Ok("5"), Ok("yes"), Ok("show"), Ok("r"), Ok("2"), Ok("sendit")], true);
    for _ in 0..6 {
        assert_eq!(choose().unwrap().0, COLD_CANCEL);
    }
    assert!(!unsandboxed_pass_live(), "a 5 at a choice gate opens no five-minute pass");
}

#[test]
fn a_hang_up_cancels_and_a_ctrl_c_ends_the_gate() {
    answering(&[Err(GateEnd::Eof), Err(GateEnd::Interrupted)], true);
    assert_eq!(choose().unwrap().0, COLD_CANCEL);
    assert_eq!(choose(), Err(GateEnd::Interrupted));
}
