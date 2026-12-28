//! The limited state: the key, the words, what is held, when MICA's own timer retries, the file, and entering and
//! leaving over a fake front end and a fake `fx-macromail` (no model, no core, no network).

use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

use super::*;
use crate::test_config::micro;
use microharness_config::config::tests::Micro;
use microharness_events::events::Frontend;
use microharness_events::gates::{GateEnd, Prompted};

const T0: i64 = 1_800_000_000; // 2027-01-15 08:00:00 UTC

fn window(resets_at: Option<i64>) -> Limit {
    Limit { kind: LimitKind::Window, source: Some(USAGE_SOURCE_CLAUDE_SUBSCRIPTION.into()), window: Some("five_hour".into()), resets_at,
            ..Default::default() }
}

fn credit() -> Limit {
    Limit { kind: LimitKind::Credit, provider: Some("anthropic-opus".into()), topup: true, ..Default::default() }
}

fn state(limit: Limit) -> State {
    State { key: key(&limit), limit, since: "2027-01-15 07:55:10+00:00".into(), line: "do the thing".into(), origin: Some("mail".into()),
            tool_calls: 3, beacon: true, beacon_to: Some("arch/x".into()) }
}

// --- the key ------------------------------------------------------------------------------------

#[test]
fn a_window_is_keyed_by_source_window_and_reset() {
    assert_eq!(key(&window(Some(T0))), format!("window:claude-subscription:five_hour:{T0}"));
    assert_ne!(key(&window(Some(T0))), key(&window(Some(T0 + 1))), "a new window is a new limit");
    let by_provider = Limit { kind: LimitKind::Window, provider: Some("p".into()), window: Some("seven_day".into()), ..Default::default() };
    assert_eq!(key(&by_provider), "window:p:seven_day:");
}

#[test]
fn credit_and_a_cap_are_keyed_by_kind_and_provider() {
    assert_eq!(key(&credit()), "credit:anthropic-opus");
    let cap = Limit { kind: LimitKind::Cap, provider: Some("p".into()), resets_at: Some(5), ..Default::default() };
    assert_eq!(key(&cap), "cap:p");
    assert_eq!(key(&Limit { kind: LimitKind::Other, source: Some("s".into()), ..Default::default() }), "other:s");
}

// --- the words ---------------------------------------------------------------------------------

#[test]
fn the_windows_are_named_as_the_design_says() {
    assert_eq!(window_name("five_hour"), "5-hour window");
    assert_eq!(window_name("seven_day"), "7-day window");
    assert_eq!(window_name("monthly"), "monthly");
}

#[test]
fn a_limit_reads_as_a_sentence_and_as_a_few_words() {
    assert_eq!(what(&window(None)), "the Claude subscription's 5-hour window");
    assert_eq!(short(&window(None)), "Claude 5-hour window");
    assert_eq!(what(&credit()), "the anthropic-opus provider's credit balance is too low");
    assert_eq!(short(&credit()), "anthropic-opus credit balance too low");
    let cap = Limit { kind: LimitKind::Cap, provider: Some("p".into()), ..Default::default() };
    assert_eq!(what(&cap), "the p provider's spending cap is reached");
    assert_eq!(short(&cap), "p spending cap reached");
    let other = Limit { kind: LimitKind::Window, provider: Some("p".into()), window: Some("daily".into()), ..Default::default() };
    assert_eq!(what(&other), "p's daily");
    assert_eq!(short(&other), "p daily");
}

#[test]
fn a_limit_of_no_known_source_or_of_another_kind_is_still_named() {
    let bare = Limit { kind: LimitKind::Window, ..Default::default() };
    assert_eq!(what(&bare), "the usage window");
    assert_eq!(short(&bare), "usage window");
    let named = Limit { kind: LimitKind::Other, source: Some("proxy".into()), ..Default::default() };
    assert_eq!(what(&named), "a usage limit of proxy");
    assert_eq!(short(&named), "proxy usage limit");
    let nobody = Limit { kind: LimitKind::Other, ..Default::default() };
    assert_eq!(what(&nobody), "a usage limit of the provider");
}

#[test]
fn a_time_is_given_with_its_offset_and_a_date_when_it_is_another_day() {
    std::env::set_var("TZ", "UTC");
    let now = LocalTime::at(UNIX_EPOCH + Duration::from_secs(T0 as u64));
    let later = LocalTime::at(UNIX_EPOCH + Duration::from_secs(T0 as u64 + 1800));
    let tomorrow = LocalTime::at(UNIX_EPOCH + Duration::from_secs(T0 as u64 + 86_400));
    assert_eq!(clock_text(&later, &now), "08:30+00:00");
    assert_eq!(clock_text(&tomorrow, &now), "2027-01-16 08:00+00:00");
    assert_eq!(resets_text(&window(Some(T0 + 1800)), &now).as_deref(), Some("08:30+00:00"));
    assert_eq!(resets_text(&credit(), &now), None);
}

// --- what is held ------------------------------------------------------------------------------

#[test]
fn not_limited_holds_nothing() {
    assert!(!holds_at(None, "nudge", Some("mail"), false, T0));
}

#[test]
fn a_typed_line_is_the_probe_and_goes_through() {
    let s = state(window(Some(T0 + 600)));
    assert!(!holds_at(Some(&s), "hello", None, false, T0));
    assert!(!holds_at(Some(&s), "", Some(""), false, T0));
}

#[test]
fn the_empty_harness_line_is_the_probe_and_goes_through_while_other_harness_lines_wait() {
    let s = state(window(Some(T0 + 600)));
    assert!(!holds_at(Some(&s), "", Some("harness"), false, T0));
    assert!(holds_at(Some(&s), "resume note", Some("harness"), false, T0));
    assert!(holds_at(Some(&s), "your task", Some("agent"), false, T0));
    assert!(holds_at(Some(&s), "", Some("agent"), false, T0), "only the harness's own empty line is the probe");
}

#[test]
fn a_mail_nudge_wakes_a_limited_agent_like_any_other() {
    let s = state(window(Some(T0 + 600)));
    assert!(!holds_at(Some(&s), "Mail for you: 2027-01-15-1", Some("mail"), false, T0));
    assert!(!holds_at(Some(&state(credit())), "Mail for you: 2027-01-15-1", Some("mail"), false, T0), "a limit with no reset is probed by mail too");
}

#[test]
fn a_figure_past_its_reset_counts_as_not_rejected() {
    let s = state(window(Some(T0)));
    assert!(holds_at(Some(&s), "resume note", Some("harness"), false, T0 - 1));
    assert!(!holds_at(Some(&s), "resume note", Some("harness"), false, T0));
    assert!(!holds_at(Some(&s), "resume note", Some("harness"), false, T0 + 5));
    assert!(holds_at(Some(&state(credit())), "resume note", Some("harness"), false, T0 + 5), "credit has no reset to pass");
}

// --- the timer ----------------------------------------------------------------------------------

#[test]
fn the_timer_waits_for_the_reset_and_a_minute() {
    let s = state(window(Some(T0 + 600)));
    assert_eq!(retry_wait(&s, T0, false, None), Some(Duration::from_secs(660)));
    assert_eq!(retry_wait(&s, T0 + 660, false, None), Some(Duration::ZERO));
    assert_eq!(retry_wait(&s, T0 + 9000, false, None), Some(Duration::ZERO), "overdue is due now");
}

#[test]
fn no_timer_with_a_harness_attached_a_retry_made_or_no_reset() {
    let s = state(window(Some(T0 + 600)));
    assert_eq!(retry_wait(&s, T0, true, None), None, "the macro harness owns the resume");
    assert_eq!(retry_wait(&s, T0, false, Some(&s.key)), None, "once per limit");
    assert_eq!(retry_wait(&s, T0, false, Some("another key")), Some(Duration::from_secs(660)));
    assert_eq!(retry_wait(&state(credit()), T0, false, None), None, "a limit with no reset waits for a typed line");
}

// --- the state and its file ---------------------------------------------------------------------

#[test]
fn the_state_round_trips_through_json() {
    let s = state(window(Some(T0 + 600)));
    assert_eq!(State::from_json(&s.to_json()), Some(s.clone()));
    let n = s.notice();
    assert_eq!((n.limit, n.since.as_deref(), n.beacon_to.as_deref()), (s.limit, Some("2027-01-15 07:55:10+00:00"), Some("arch/x")));
}

#[test]
fn only_a_subscription_limit_takes_the_account_and_a_core_s_own_stays() {
    let work = || Some("work".to_string());
    assert_eq!(with_account(window(None), work()).account, work());
    assert_eq!(with_account(window(None), None).account, None, "a lone default account is none");
    assert_eq!(with_account(credit(), work()).account, None, "another source has none");
    let own = Limit { account: Some("core".into()), ..window(None) };
    assert_eq!(with_account(own, work()).account.as_deref(), Some("core"));
    // the account is no part of the key, and rides in the saved state
    let s = state(with_account(window(Some(T0)), work()));
    assert_eq!(s.key, key(&window(Some(T0))));
    assert_eq!(s.to_json()["limit"]["account"], "work");
    assert_eq!(State::from_json(&s.to_json()).unwrap().limit.account, work());
    assert_eq!(state(window(Some(T0))).to_json()["limit"].get("account"), None);
    // a state saved before the field existed reads, with none
    let old = json!({"key": "k", "limit": {"kind": "window", "source": "claude-subscription", "window": "five_hour"}, "since": "s", "line": "l"});
    assert_eq!(State::from_json(&old).unwrap().limit.account, None);
}

#[test]
fn a_state_without_a_key_or_limit_is_not_read() {
    assert_eq!(State::from_json(&json!({"line": "x"})), None);
    assert_eq!(State::from_json(&json!({"key": "k", "limit": 5})), None);
}

#[test]
fn the_file_is_written_read_and_not_made_in_a_directory_that_is_gone() {
    let dir = std::env::temp_dir().join(format!("limited-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(read(&dir), None);
    let s = state(credit());
    write(&dir, &s);
    assert_eq!(read(&dir), Some(s.clone()));
    std::fs::write(dir.join(FILE), "not json").unwrap();
    assert_eq!(read(&dir), None);
    std::fs::remove_dir_all(&dir).unwrap();
    write(&dir, &s);
    assert!(!dir.exists());
}

#[test]
fn past_reset_reads_the_reset() {
    assert!(state(window(Some(T0))).past_reset(T0));
    assert!(!state(window(Some(T0))).past_reset(T0 - 1));
    assert!(!state(credit()).past_reset(T0));
}

// --- entering and leaving -----------------------------------------------------------------------

/// a front end that keeps every event
struct Keeping {
    events: Mutex<Vec<Event>>,
}

impl Frontend for Keeping {
    fn event(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    fn prompt(&self, _p: i64, _c: &str, _pr: &str, _d: Option<Instant>) -> Result<Prompted, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve(&self, _command: &str, _detail: &str, _host: Option<&str>, _five_minutes: bool) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve_choices(&self, _command: &str, _detail: &str, _choices: &[microprotocol::limits::Choice], _default: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn reply(&self, _request: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn shell(&self, _command: &str, _shared: bool) -> Result<events::ShellOut, GateEnd> {
        Err(GateEnd::Eof)
    }
}

impl Keeping {
    /// the `limit` events so far, in order
    fn limits(&self) -> Vec<Option<LimitNotice>> {
        self.events.lock().unwrap().iter().filter_map(|e| if let Event::Limit(l) = e { Some(l.clone()) } else { None }).collect()
    }

    fn notices(&self) -> Vec<String> {
        self.events.lock().unwrap().iter().filter_map(|e| if let Event::Notice { text, .. } = e { Some(text.clone()) } else { None }).collect()
    }
}

struct Fx {
    _m: Micro,
    front: &'static Keeping,
    dir: PathBuf,
    /// what the fake `fx-macromail` was run with, one line each run
    log: PathBuf,
}

impl Fx {
    fn mails(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
    }
}

/// a conversation (started by `starter`), the fake `fx-macromail`, and a front end that keeps what it is told
fn fx(starter: Option<&str>) -> Fx {
    let m = micro();
    reset();
    *TEST_ACTIVE.lock().unwrap() = None; // no record: nothing to compare a limit's account with
    let front: &'static Keeping = Box::leak(Box::new(Keeping { events: Mutex::new(Vec::new()) }));
    events::set_frontend(front);
    let dir = conversation::agents_dir().join("2027-01-15-075000+0000");
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(starter) = starter {
        let mut meta = microharness_convos::Meta::default();
        meta.set_extra(microharness_convos::meta::STARTER_KEY, starter);
        meta.write(&dir).unwrap();
    }
    conversation::set_current_path(dir.clone());
    let bin = m.root.join("fake-macromail");
    std::fs::write(&bin, "#!/bin/sh\necho \"$@\" >> \"$0.log\"\ncat > \"$0.body\"\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    std::env::set_var("TZ", "UTC");
    let log = PathBuf::from(format!("{}.log", bin.display()));
    Fx { _m: m, front, dir, log }
}

#[test]
fn a_limit_puts_the_agent_in_the_state_and_mails_one_beacon() {
    let f = fx(Some("test/2027-01-14-100000+0000"));
    assert!(!is_limited());
    turn_ended("failed", Some(window(Some(T0 + 600))), 2);
    assert!(is_limited());
    let s = read(&f.dir).expect("limited.json is written");
    assert_eq!((s.key.as_str(), s.tool_calls, s.beacon), (format!("window:claude-subscription:five_hour:{}", T0 + 600).as_str(), 2, true));
    assert_eq!(s.beacon_to.as_deref(), Some("test/2027-01-14-100000+0000"));
    assert_eq!(f.mails().len(), 1, "one beacon");
    assert!(f.mails()[0].contains("--address test/2027-01-14-100000+0000") && f.mails()[0].contains("--auto beacon"), "{:?}", f.mails());
    let limits = f.front.limits();
    assert!(limits.len() >= 2 && limits.iter().all(Option::is_some), "the event goes out as the state forms and again with the beacon's address");
    assert_eq!(limits.last().unwrap().as_ref().unwrap().beacon_to.as_deref(), Some("test/2027-01-14-100000+0000"));
    assert!(f.front.notices().iter().any(|n| n.contains("stopped by a usage limit")), "{:?}", f.front.notices());
    let body = std::fs::read_to_string(format!("{}.body", f.log.display().to_string().trim_end_matches(".log"))).unwrap();
    assert!(body.starts_with("# limit: "), "{body}");
}

#[test]
fn a_limit_carries_the_account_the_core_was_last_told_and_the_saved_state_keeps_it() {
    let f = fx(Some("test/abc"));
    inference::set_last_account(Some("work"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert_eq!(current().unwrap().limit.account.as_deref(), Some("work"));
    assert_eq!(read(&f.dir).unwrap().limit.account.as_deref(), Some("work"));
    assert!(f.front.limits().iter().all(|l| l.as_ref().unwrap().limit.account.as_deref() == Some("work")), "the event carries it");
    // another provider's limit: none
    reset();
    turn_ended("failed", Some(credit()), 0);
    assert_eq!(current().unwrap().limit.account, None);
    // a lone default account (the status line names none) is still named on a subscription limit
    reset();
    inference::set_last_account(None);
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert_eq!(current().unwrap().limit.account.as_deref(), Some("default"));
    inference::set_last_account(None); // (the static is the process's: leave it as found)
}

#[test]
fn the_same_limit_again_is_the_same_limit_with_no_second_beacon() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    let announced = f.front.limits().len();
    let (notices, since) = (f.front.notices().len(), current().unwrap().since);
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert_eq!(f.mails().len(), 1);
    assert_eq!(f.front.notices().len(), notices, "no new notice");
    assert_eq!(current().unwrap().since, since, "the state is not rewritten");
    // the repeat is told once more, unchanged, so the harness knows the turn did not end answered (194306)
    let limits = f.front.limits();
    assert_eq!(limits.len(), announced + 1, "the repeat limit is told once");
    let again = limits[announced].as_ref().expect("a limit, not a lift");
    assert_eq!(again.beacon_to.as_deref(), Some("test/abc"), "and it is the same limit, beacon address included");
}

#[test]
fn a_new_window_is_a_new_limit_with_its_own_beacon() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    turn_ended("failed", Some(window(Some(T0 + 18_000))), 0);
    assert_eq!(f.mails().len(), 2);
}

#[test]
fn a_restart_keeps_the_state_and_sends_no_second_beacon() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 4);
    assert_eq!(f.mails().len(), 1);
    // a new session: nothing in memory, the file is what is left
    reset();
    assert!(is_limited(), "read back from limited.json");
    assert_eq!(current().unwrap().tool_calls, 4);
    announce();
    assert_eq!(f.front.limits().last().unwrap().as_ref().unwrap().beacon_to.as_deref(), Some("test/abc"));
    // the probe after the restart is rejected again: the same limit
    reset();
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert_eq!(f.mails().len(), 1);
}

// --- a switch of account ------------------------------------------------------------------------

fn on(account: &str, resets_at: Option<i64>) -> State {
    state(Limit { account: Some(account.into()), ..window(resets_at) })
}

fn active(account: Option<&str>) {
    *TEST_ACTIVE.lock().unwrap() = account.map(str::to_string);
}

#[test]
fn a_limit_has_moved_only_when_its_account_and_the_active_one_are_known_and_differ() {
    assert!(account_moved(&on("anthropic2", None), Some("anthropic1")));
    assert!(!account_moved(&on("anthropic2", None), Some("anthropic2")));
    assert!(!account_moved(&on("anthropic2", None), None), "no record: nothing to compare");
    assert!(!account_moved(&state(credit()), Some("anthropic1")), "another provider's limit has no account");
}

#[test]
fn a_limit_met_on_an_account_already_left_is_lifted_at_once_with_no_notice_and_no_beacon() {
    let f = fx(Some("test/2027-01-14-100000+0000"));
    active(Some("anthropic1")); // the agent was switched; the turn began on anthropic2
    let limit = Limit { account: Some("anthropic2".into()), ..window(Some(T0 + 600)) };
    let conversation = f.dir.join("conversation");
    std::fs::create_dir_all(&conversation).unwrap();
    record::create(&conversation).unwrap();
    record::append(microprotocol::entry::Entry::now(&microprotocol::entry::Body::User { text: "do the thing".into() })).unwrap();
    turn_ended("failed", Some(limit), 1);
    active(None);
    assert!(!is_limited());
    assert_eq!(take_resend().map(|(line, _)| line).as_deref(), Some("do the thing"), "the cut turn is queued for a resend");
    assert!(take_resend().is_none(), "and resent once");
    assert!(read(&f.dir).is_none(), "no state file remains");
    assert!(f.mails().is_empty(), "no beacon");
    assert!(!f.front.notices().iter().any(|n| n.contains("stopped by a usage limit")), "no stop notice");
}

#[test]
fn an_empty_line_resubmits_the_cut_turn_when_it_can_get_through() {
    let cut = || Retry::Submit("do the thing".into(), Some("mail".into()));
    let held = on("a2", Some(T0 + 600));
    assert_eq!(retry_of(Some(&held), false, Some("a1"), T0), cut(), "the account moved");
    assert_eq!(retry_of(Some(&held), false, Some("a2"), T0 + 600), cut(), "the reset passed");
    assert_eq!(retry_of(Some(&state(credit())), false, Some("a2"), T0), cut(), "no reset known: the try is the probe");
    assert_eq!(retry_of(Some(&held), true, Some("a2"), T0), cut(), "a bare Enter is the probe");
    let Retry::Holds(text) = retry_of(Some(&held), false, Some("a2"), T0) else { panic!("the same account's limit holds") };
    assert!(text.contains("still holds on account a2"), "{text}");
    assert_eq!(retry_of(None, false, Some("a1"), T0), Retry::Nothing, "not limited");
    let blank = State { line: String::new(), ..on("a2", None) };
    assert_eq!(retry_of(Some(&blank), false, Some("a1"), T0), Retry::Nothing, "a cut turn with no line");
}

// lim-miha-2: on main a start restored the old account's limit (and the macro harness held the agent on it), so
// this test failed at "the limit was another account's"
#[test]
fn a_start_on_another_account_than_the_limit_s_does_not_restore_it() {
    let f = fx(Some("test/abc"));
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    // a restart on the same account: the limit is restored, as before
    active(Some("anthropic2"));
    reset();
    announce(); // what a start does (sync_id)
    assert!(is_limited() && f.dir.join(FILE).exists(), "the same account: restored");
    // a switch, then a restart: the limit was the old account's, so it is not restored
    active(Some("default"));
    reset();
    announce();
    assert!(!is_limited(), "the limit was another account's");
    assert!(!f.dir.join(FILE).exists(), "limited.json goes");
    assert_eq!(f.front.limits().last(), Some(&None), "the cleared-limit event, so a watcher lets the agent go");
    assert!(f.front.notices().iter().any(|n| n.contains("switched to anthropic1:") && n.contains("account anthropic2 no longer")), "{:?}", f.front.notices());
    // the cut turn is resent once, at the first idle prompt, with no probe from outside
    assert!(deadline().is_some_and(|at| at <= Instant::now() + Duration::from_secs(1)), "due at once");
    assert!(retry_due(), "the first idle prompt resends it");
    assert_eq!(retry(false), Retry::Submit("do the thing".into(), Some("mail".into())), "the cut line, with its origin");
    assert_eq!(retry(false), Retry::Nothing, "once");
    assert_eq!(deadline(), None);
    active(None);
}

#[test]
fn a_line_from_the_prompt_first_wins_over_a_lifted_limit_s_cut_turn() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(Some("default"));
    reset();
    announce();
    assert!(deadline().is_some(), "the cut turn waits to be resent");
    drop_resend(); // the human typed first
    assert_eq!(deadline(), None);
    assert!(!retry_due());
    assert_eq!(retry(false), Retry::Nothing);
    active(None);
    drop(f);
}

#[test]
fn a_lift_as_a_turn_starts_keeps_no_cut_turn_to_resend() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(Some("anthropic2"));
    reset();
    announce();
    active(Some("default"));
    turn_started(); // that turn is the line: nothing more is resent
    assert!(!is_limited());
    assert_eq!(deadline(), None);
    assert_eq!(retry(false), Retry::Nothing);
    active(None);
    drop(f);
}

#[test]
fn a_switch_while_idle_lets_a_held_line_through() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(Some("anthropic2"));
    assert!(holds("do the thing", Some(ORIGIN_HARNESS), false), "the same account: held");
    active(Some("default"));
    assert!(!holds("do the thing", Some(ORIGIN_HARNESS), false), "another account: the line goes, and its turn's start lifts the limit");
    active(None);
    drop(f);
}

#[test]
fn a_switch_while_limited_lets_the_harness_s_empty_line_submit_the_cut_turn() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(Some("anthropic2"));
    assert!(matches!(retry(false), Retry::Holds(_)), "the same account: the try sends nothing, and says so");
    active(Some("anthropic1"));
    assert_eq!(retry(false), Retry::Submit("do the thing".into(), Some("mail".into())), "a switch: the cut turn goes again");
    assert!(is_limited(), "until the turn is answered");
    turn_ended("answered", None, 0);
    assert!(!is_limited() && !f.dir.join(FILE).exists());
    active(None);
}

// on main `turn_started` did not exist; with its body a no-op (main's behaviour: nothing at a turn's start) this test
// fails at "the limit was the old account's"
#[test]
fn a_turn_started_on_another_account_clears_a_limit_held_on_the_old_one() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(Some("anthropic2"));
    announce();
    turn_started();
    assert!(is_limited() && f.dir.join(FILE).exists(), "the same account: a turn starting changes nothing");
    // a switch: the turn that starts on the new account clears it at once, not when (or if) the turn ends
    active(Some("default"));
    turn_started();
    assert!(!is_limited(), "the limit was the old account's");
    assert!(!f.dir.join(FILE).exists(), "limited.json goes");
    assert_eq!(f.front.limits().last(), Some(&None), "the bare event says not limited");
    assert!(f.front.notices().iter().any(|n| n.contains("switched to anthropic1:") && n.contains("account anthropic2 no longer")), "{:?}", f.front.notices());
    // nothing held: nothing more to say
    let before = f.front.limits().len();
    turn_started();
    assert_eq!(f.front.limits().len(), before);
    // the new account limited too: a new limit, held at the new account
    turn_ended("failed", Some(Limit { account: Some("default".into()), ..window(Some(T0 + 600)) }), 0);
    assert_eq!(current().unwrap().limit.account.as_deref(), Some("default"));
    turn_started();
    assert!(is_limited(), "the active account's own limit holds");
    active(None);
}

#[test]
fn an_unknown_account_clears_nothing_at_a_turn_s_start() {
    let f = fx(None);
    write(&f.dir, &on("anthropic2", Some(T0 + 600)));
    active(None);
    turn_started();
    assert!(is_limited() && f.dir.join(FILE).exists(), "no record: nothing to compare");
}

#[test]
fn the_same_limit_on_another_account_is_a_new_one_with_its_own_beacon() {
    let f = fx(Some("test/abc"));
    inference::set_last_account(Some("anthropic2"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    inference::set_last_account(Some("anthropic1"));
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    inference::set_last_account(None);
    assert_eq!(f.mails().len(), 2);
    assert_eq!(current().unwrap().limit.account.as_deref(), Some("anthropic1"), "it holds at the new account");
}

#[test]
fn an_answered_turn_lifts_it() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(credit()), 0);
    assert!(is_limited());
    turn_ended("failed", None, 0);
    assert!(is_limited(), "a failure with no limit changes nothing");
    turn_ended("cancelled", None, 0);
    assert!(is_limited(), "nor does a cancel");
    turn_ended("answered", None, 0);
    assert!(!is_limited());
    assert!(!f.dir.join(FILE).exists());
    assert_eq!(f.front.limits().last(), Some(&None), "the bare event says not limited");
    assert!(f.front.notices().iter().any(|n| n.contains("has lifted")));
    // a limit lifted when there is none is nothing
    let before = f.front.limits().len();
    turn_ended("answered", None, 0);
    assert_eq!(f.front.limits().len(), before);
}

#[test]
fn a_limit_met_on_the_emergency_provider_is_marked_as_its_own() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(credit()), 0);
    assert!(!read(&f.dir).unwrap().limit.emergency, "a limit on the usual provider is not the emergency provider's");
    turn_ended("answered", None, 0);
    microharness_config::config::inference::set_emergency_active(Some("em".into()));
    turn_ended("failed", Some(credit()), 0);
    microharness_config::config::inference::set_emergency_active(None);
    assert!(read(&f.dir).unwrap().limit.emergency);
}

#[test]
fn the_harness_lines_that_switch_to_or_from_the_emergency_provider_pass_the_hold() {
    let s = state(window(Some(T0 + 600)));
    for line in ["/emergency-on", "/emergency-off", "  /emergency-off all", "/emergency-on some-agent"] {
        assert!(!holds_at(Some(&s), line, Some("harness"), false, T0), "{line}");
    }
    assert!(holds_at(Some(&s), "/emergency-on", Some("agent"), false, T0), "only the harness's line passes");
    assert!(holds_at(Some(&s), "/emergency-onward", Some("harness"), false, T0), "another command is not the switch");
    assert!(holds_at(Some(&s), "please /emergency-on", Some("harness"), false, T0));
}

#[test]
fn a_session_that_never_had_a_limit_sends_no_limit_event_and_a_switch_away_from_one_clears_it() {
    let f = fx(Some("test/abc"));
    announce();
    assert!(f.front.limits().is_empty(), "not limited is what a watcher assumes");
    turn_ended("failed", Some(credit()), 0);
    let other = conversation::agents_dir().join("2027-01-15-080000+0000");
    std::fs::create_dir_all(&other).unwrap();
    conversation::set_current_path(other);
    announce();
    assert_eq!(f.front.limits().last(), Some(&None), "the watcher is told the new agent is not limited");
    let n = f.front.limits().len();
    announce();
    assert_eq!(f.front.limits().len(), n, "once");
}

#[test]
fn a_yielded_turn_lifts_it_too() {
    let _f = fx(Some("test/abc"));
    turn_ended("failed", Some(credit()), 0);
    turn_ended("yielded", None, 0);
    assert!(!is_limited());
}

#[test]
fn a_limit_with_no_starter_and_no_coordinator_mails_nobody_and_says_so_in_the_state() {
    let f = fx(None);
    turn_ended("failed", Some(credit()), 0);
    assert!(is_limited());
    assert!(f.mails().is_empty());
    let s = read(&f.dir).unwrap();
    assert_eq!((s.beacon, s.beacon_to), (true, None), "decided: never retried");
}

#[test]
fn the_state_follows_the_current_conversation() {
    let f = fx(Some("test/abc"));
    turn_ended("failed", Some(credit()), 0);
    let other = conversation::agents_dir().join("2027-01-15-080000+0000");
    std::fs::create_dir_all(&other).unwrap();
    conversation::set_current_path(other);
    assert!(!is_limited(), "another agent is not limited");
    conversation::set_current_path(f.dir.clone());
    assert!(is_limited());
}

#[test]
fn the_timer_is_due_once_and_leaves_no_deadline_after() {
    let _f = fx(Some("test/abc"));
    assert_eq!(deadline(), None, "not limited");
    turn_ended("failed", Some(window(Some(now_epoch() - 120))), 0);
    assert!(deadline().is_some());
    assert!(retry_due(), "the reset and its minute are past");
    assert!(!retry_due(), "once per limit");
    assert_eq!(deadline(), None);
}

#[test]
fn a_reset_in_the_future_is_not_yet_due() {
    let _f = fx(Some("test/abc"));
    turn_ended("failed", Some(window(Some(now_epoch() + 3600))), 0);
    assert!(!retry_due());
    let wait = deadline().expect("a deadline").saturating_duration_since(Instant::now());
    assert!(wait > Duration::from_secs(3600) && wait <= Duration::from_secs(3660), "{wait:?}");
}

#[test]
fn an_idle_compaction_due_after_a_limit_is_skipped_without_a_request() {
    let f = fx(None);
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert!(is_limited());
    super::super::idle::seen_at(&f.dir, Instant::now());
    let before = f.front.events.lock().unwrap().len();
    super::super::idle::compact(&mut super::super::Session::default());
    let after: Vec<String> = f.front.events.lock().unwrap()[before..].iter().map(|e| format!("{e:?}")).collect();
    assert!(after.is_empty(), "no title, no notice, no compaction: {after:?}");
}

// --- a sent command, and a move off the limit's provider ----------------------------------------------------

#[test]
fn a_sent_provider_model_or_tier_passes_the_hold_and_other_harness_lines_wait() {
    let s = state(window(Some(T0 + 600)));
    for line in ["/provider glm", "/model opus", "/tier low"] {
        assert!(!holds_at(Some(&s), line, Some("harness"), true, T0), "{line}");
    }
    for line in ["/model", "/model a b", "/help model", "/agent-wake x"] {
        assert!(holds_at(Some(&s), line, Some("harness"), false, T0), "{line}");
    }
    assert!(holds_at(Some(&s), "/model opus", Some("agent"), true, T0), "only a harness line is a sent command");
}

#[test]
fn a_harness_provider_line_no_agent_sent_is_held() {
    // the hold trusts the sender (`by` on the wire), not the text: the same line with no `by` waits
    let s = state(window(Some(T0 + 600)));
    for line in ["/provider glm", "/model opus", "/tier low"] {
        assert!(holds_at(Some(&s), line, Some("harness"), false, T0), "{line}");
    }
}

#[test]
fn a_limit_is_off_when_the_agent_leaves_its_provider() {
    assert!(off_limit(&window(None), false, "glm"), "a subscription's limit holds only on Claude Code");
    assert!(!off_limit(&window(None), true, "anthropic-sonnet"), "another Claude Code provider is the same subscription");
    assert!(off_limit(&credit(), true, "anthropic-sonnet"), "a provider's limit, on another provider");
    assert!(!off_limit(&credit(), false, "anthropic-opus"), "on its own provider");
    assert!(!off_limit(&Limit { kind: LimitKind::Credit, ..Default::default() }, false, "glm"), "one that names neither holds");
}

#[test]
fn a_move_off_the_limit_s_provider_lifts_it_and_starts_no_turn() {
    let f = fx(None);
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert!(!lift_if_off(true, "anthropic-sonnet"), "still on Claude Code");
    assert!(is_limited());
    assert!(lift_if_off(false, "glm"));
    assert!(!is_limited());
    assert_eq!(read(&f.dir), None, "the file goes");
    assert_eq!(f.front.limits().last(), Some(&None), "the front ends are told it lifted");
    assert!(f.front.notices().iter().any(|n| n.contains("[moved to glm: the usage limit")), "{:?}", f.front.notices());
    assert_eq!(deadline(), None, "nothing is resent: the move starts no turn");
    assert!(!retry_due());
    assert!(release_waits(), "the held lines wait for a line from the prompt");
    prompted(true);
    assert!(release_waits(), "a second sent command releases nothing");
    prompted(false);
    assert!(!release_waits(), "a line from the prompt lets them go");
    assert!(!lift_if_off(false, "glm"), "nothing to lift");
    // a lift's flag is its own: a new limit clears one left standing
    turn_ended("failed", Some(window(Some(T0 + 600))), 0);
    assert!(lift_if_off(false, "glm") && release_waits());
    turn_ended("failed", Some(window(Some(T0 + 900))), 0);
    assert!(is_limited() && !release_waits(), "the new limit's own lift sets it again");
}
