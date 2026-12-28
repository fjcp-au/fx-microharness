//! The cold-resume gate: the judgement from its facts, what the setting decides for a
//! turn nobody typed, `cache.json`, the words, and the gate itself over a fake front end
//! (no model, no core: Send and Cancel are the answers that start nothing).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use super::*;
use crate::test_config::micro_unloaded;
use microharness_config::config::tests::Micro;
use microharness_events::events::Frontend;
use microharness_events::gates::{GateEnd, Prompted};
use microprotocol::limits::Choice;

const HOUR: Duration = Duration::from_secs(60 * 60);
const MIN: i64 = 100_000;
const NOW: i64 = 1_800_000_000_000;

fn last(ago: Duration, provider: &str, model: &str, input: i64) -> Last {
    Last { at_ms: NOW - ago.as_millis() as i64, provider: provider.into(), model: model.into(), input, ..Default::default() }
}

/// what a request would be written for now: the provider and model `last` uses, on `account`, with `preamble`
fn target<'a>(account: Option<&'a str>, preamble: Option<&'a str>) -> Target<'a> {
    Target { provider: "claude-code-opus", model: "claude-opus-5-5", account, preamble }
}

fn judged(last: Option<&Last>, status_tokens: i64) -> Assessment {
    judge(last, NOW, HOUR, &target(Some("default"), Some("p1")), status_tokens, MIN)
}

// --- the judgement ---------------------------------------------------------------------------

#[test]
fn a_request_within_the_lifetime_leaves_the_cache_warm() {
    let l = last(Duration::from_secs(59 * 60), "claude-code-opus", "claude-opus-5-5", 180_000);
    let a = judged(Some(&l), 0);
    assert_eq!((a.why, a.cold(), a.asks()), (Why::Warm, false, false));
    assert_eq!(a.age, Some(Duration::from_secs(59 * 60)));
}

#[test]
fn a_request_a_lifetime_ago_or_more_is_expired() {
    for ago in [HOUR, HOUR + Duration::from_secs(1), Duration::from_secs(10 * 3600)] {
        let l = last(ago, "claude-code-opus", "claude-opus-5-5", 180_000);
        let a = judged(Some(&l), 0);
        assert_eq!((a.why, a.cold(), a.asks()), (Why::Expired, true, true), "{ago:?}");
    }
}

#[test]
fn a_changed_model_or_provider_is_cold_however_recent_the_request() {
    for (provider, model) in [("claude-code-opus", "claude-opus-4"), ("other", "claude-opus-5-5")] {
        let l = last(Duration::from_secs(5), provider, model, 180_000);
        assert_eq!(judged(Some(&l), 0).why, Why::Changed, "{provider} {model}");
    }
}

#[test]
fn a_switched_claude_account_is_cold_however_recent_the_request() {
    // 101950: a switch keeps the provider and the model, but each account has its own prompt cache
    let mut l = last(Duration::from_secs(5), "claude-code-opus", "claude-opus-5-5", 180_000);
    l.account = Some("default".into());
    let a = judge(Some(&l), NOW, HOUR, &target(Some("anthropic2"), None), 0, MIN);
    assert_eq!((a.why, a.cold(), a.asks()), (Why::Account, true, true));
    assert_eq!(judge(Some(&l), NOW, HOUR, &target(Some("default"), None), 0, MIN).why, Why::Warm, "the same account");
    l.account = None;
    assert_eq!(judge(Some(&l), NOW, HOUR, &target(Some("anthropic2"), None), 0, MIN).why, Why::Warm,
               "a record from before the account was kept judges as before");
}

#[test]
fn a_changed_system_prompt_or_tool_list_is_cold_however_recent_the_request() {
    // 101952: the cache is keyed by the request's opening text, which a rebuilt system prompt or a new tool list changes
    let mut l = last(Duration::from_secs(5), "claude-code-opus", "claude-opus-5-5", 180_000);
    l.preamble = Some("p1".into());
    let a = judge(Some(&l), NOW, HOUR, &target(None, Some("p2")), 0, MIN);
    assert_eq!((a.why, a.cold(), a.asks()), (Why::Preamble, true, true));
    assert_eq!(judge(Some(&l), NOW, HOUR, &target(None, Some("p1")), 0, MIN).why, Why::Warm, "the same preamble");
    assert_eq!(judge(Some(&l), NOW, HOUR, &target(None, None), 0, MIN).why, Why::Warm, "nothing to compare with now");
    l.preamble = None;
    assert_eq!(judge(Some(&l), NOW, HOUR, &target(None, Some("p2")), 0, MIN).why, Why::Warm,
               "a record from before the preamble was kept judges as before");
}

#[test]
fn the_account_is_a_claude_code_providers_alone_and_a_lone_one_is_default() {
    assert_eq!(account_for(true, Some("anthropic2".into())).as_deref(), Some("anthropic2"));
    assert_eq!(account_for(true, None).as_deref(), Some("default"), "no name told to the core is the default account");
    assert_eq!(account_for(false, Some("anthropic2".into())), None, "an API provider has no Claude account");
}

#[test]
fn the_preamble_hash_follows_the_prompt_and_the_tools() {
    let tools = vec![json!({"name": "read-file"})];
    let h = hash_preamble("system", &tools);
    assert_eq!(h, hash_preamble("system", &tools), "stable");
    assert_ne!(h, hash_preamble("system.", &tools));
    assert_ne!(h, hash_preamble("system", &[json!({"name": "write-file"})]));
    assert_ne!(hash_preamble("ab", &[]), hash_preamble("a", &[json!("b")]), "the prompt and the tools are kept apart");
}

#[test]
fn no_record_is_cold() {
    let a = judged(None, 150_000);
    assert_eq!((a.why, a.age, a.cold(), a.asks()), (Why::NoRecord, None, true, true));
}

#[test]
fn a_clock_that_went_backwards_is_not_a_negative_age() {
    let l = Last { at_ms: NOW + 5_000, provider: "claude-code-opus".into(), model: "claude-opus-5-5".into(), input: 1, ..Default::default() };
    assert_eq!(judged(Some(&l), 0).age, Some(Duration::ZERO));
}

#[test]
fn the_gate_asks_only_when_cold_and_large() {
    let old = Duration::from_secs(5 * 3600);
    let big = last(old, "claude-code-opus", "claude-opus-5-5", MIN);
    let small = last(old, "claude-code-opus", "claude-opus-5-5", MIN - 1);
    assert!(judged(Some(&big), 0).asks(), "at the minimum is large");
    assert!(!judged(Some(&small), 0).asks());
    assert!(!judged(Some(&small), 0).large);
}

#[test]
fn the_cores_percent_stands_in_for_a_request_that_is_not_on_record() {
    assert!(judged(None, MIN).asks());
    assert!(!judged(None, MIN - 1).asks());
    let zero = last(Duration::from_secs(5 * 3600), "claude-code-opus", "claude-opus-5-5", 0);
    assert_eq!(judged(Some(&zero), 120_000).tokens, 120_000, "a record with no input does not hide the context");
    let known = last(Duration::from_secs(5 * 3600), "claude-code-opus", "claude-opus-5-5", 30_000);
    assert_eq!(judged(Some(&known), 190_000).tokens, 30_000, "the request's own count wins");
}

// --- what the setting decides --------------------------------------------------------------------

fn planned(attended: bool, setting: ColdUnattended, answer: Action) -> (Action, bool) {
    let mut asked = false;
    let action = plan(attended, setting, || {
        asked = true;
        answer
    });
    (action, asked)
}

#[test]
fn a_typed_line_always_asks_whatever_the_setting() {
    for setting in [ColdUnattended::Ask, ColdUnattended::Compact, ColdUnattended::Send] {
        for answer in [Action::Send, Action::Compact, Action::Clear, Action::Cancel] {
            assert_eq!(planned(true, setting, answer), (answer, true), "{setting:?} {answer:?}");
        }
    }
}

#[test]
fn a_turn_the_harness_started_follows_the_setting() {
    assert_eq!(planned(false, ColdUnattended::Ask, Action::Cancel), (Action::Cancel, true));
    assert_eq!(planned(false, ColdUnattended::Compact, Action::Cancel), (Action::Compact, false));
    assert_eq!(planned(false, ColdUnattended::Send, Action::Cancel), (Action::Send, false));
}

// --- the words ---------------------------------------------------------------------------------------

#[test]
fn the_gate_says_the_size_and_why_the_cache_is_cold() {
    let expired = Assessment { why: Why::Expired, tokens: 182_345, large: true, ttl: HOUR, age: Some(Duration::from_secs(3 * 3600 + 12 * 60)) };
    assert_eq!(detail(&expired), "182k tokens to re-read uncached: the last request was 3 h 12 min ago, and the cache lasts 1 h");
    let changed = Assessment { why: Why::Changed, tokens: 900, ..expired };
    assert_eq!(detail(&changed), "900 tokens to re-read uncached: the model or provider is not the one the cache was written for");
    let none = Assessment { why: Why::NoRecord, age: None, ..expired };
    assert!(detail(&none).ends_with("no earlier request is on record, so the cache is taken as cold"));
    let account = Assessment { why: Why::Account, ..expired };
    assert!(detail(&account).ends_with(": the Claude account changed since the last request"), "{}", detail(&account));
    let preamble = Assessment { why: Why::Preamble, ..expired };
    assert!(detail(&preamble).ends_with(": the system prompt or the tool list changed since the last request"), "{}", detail(&preamble));
}

#[test]
fn a_span_is_in_the_largest_units() {
    assert_eq!(span(Duration::from_secs(40)), "40 s");
    assert_eq!(span(Duration::from_secs(5 * 60)), "5 min");
    assert_eq!(span(Duration::from_secs(2 * 3600)), "2 h");
    assert_eq!(span(Duration::from_secs(26 * 3600 + 5 * 60 + 59)), "26 h 5 min");
}

#[test]
fn the_clear_note_names_the_day_the_minute_and_the_offset() {
    let at = microprotocol_util::clock::LocalTime::at(UNIX_EPOCH + Duration::from_secs(1_800_000_000));
    let note = clear_note(&at);
    let stamp = at.ymd_hms_offset();
    let expected = format!("{CLEAR_NOTE_START}{} at {}{}, before a cold resume: the earlier conversation is in the transcript and the record, not in this context]",
                           &stamp[..10], &stamp[11..16], &stamp[19..]);
    assert_eq!(note, expected);
    assert!(note.starts_with(&format!("{CLEAR_NOTE_START}20")) && note.ends_with("not in this context]"));
}

// --- cache.json ---------------------------------------------------------------------------------------

#[test]
fn the_last_request_round_trips_through_cache_json_and_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(dir.path()), None);
    let l = last(Duration::ZERO, "claude-code-opus", "claude-opus-5-5", 123_456);
    write(dir.path(), &l);
    assert_eq!(read(dir.path()), Some(l.clone()));
    let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(text.contains("\"at\":\"20"), "a readable time rides it: {text}");
    forget(dir.path());
    assert_eq!(read(dir.path()), None);
    forget(dir.path()); // nothing to forget is fine
}

#[test]
fn cache_json_keeps_the_account_and_the_preamble_and_reads_a_file_without_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut l = last(Duration::ZERO, "claude-code-opus", "claude-opus-5-5", 1);
    l.account = Some("anthropic2".into());
    l.preamble = Some("abc123".into());
    write(dir.path(), &l);
    assert_eq!(read(dir.path()), Some(l.clone()));
    std::fs::write(dir.path().join(FILE), r#"{"at_ms": 1, "provider": "p", "model": "m", "input": 2}"#).unwrap();
    let old = read(dir.path()).expect("a file from before still reads");
    assert_eq!((old.account, old.preamble), (None, None));
}

#[test]
fn a_file_that_is_not_this_format_is_no_record() {
    let dir = tempfile::tempdir().unwrap();
    for text in ["", "not json", "{}", r#"{"at_ms": 1}"#, r#"{"at_ms": "x", "provider": "p", "model": "m"}"#] {
        std::fs::write(dir.path().join(FILE), text).unwrap();
        assert_eq!(read(dir.path()), None, "{text:?}");
    }
}

#[test]
fn a_conversation_directory_that_is_gone_is_not_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let gone: PathBuf = dir.path().join("renamed-away");
    write(&gone, &last(Duration::ZERO, "p", "m", 1));
    assert!(!gone.exists());
}

// --- the gate -------------------------------------------------------------------------------------------

/// a front end that answers the cold gate from a queue and keeps what it was asked
struct Answering {
    answers: Mutex<VecDeque<Result<String, GateEnd>>>,
    asked: Mutex<Vec<(String, Vec<String>, String)>>,
}

impl Frontend for Answering {
    fn event(&self, _event: Event) {}

    fn prompt(&self, _p: i64, _c: &str, _pr: &str, _d: Option<Instant>) -> Result<Prompted, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve(&self, _command: &str, _detail: &str, _host: Option<&str>, _five_minutes: bool) -> Result<String, GateEnd> {
        panic!("the cold gate offers choices");
    }

    fn approve_choices(&self, command: &str, _detail: &str, choices: &[Choice], default: &str) -> Result<String, GateEnd> {
        self.asked.lock().unwrap().push((command.to_string(), choices.iter().map(|c| c.id.clone()).collect(), default.to_string()));
        self.answers.lock().unwrap().pop_front().unwrap_or(Err(GateEnd::Eof))
    }

    fn reply(&self, _request: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn shell(&self, _command: &str, _shared: bool) -> Result<events::ShellOut, GateEnd> {
        Err(GateEnd::Eof)
    }
}

fn answering(answers: &[Result<&str, GateEnd>]) -> &'static Answering {
    let front: &'static Answering = Box::leak(Box::new(Answering {
        answers: Mutex::new(answers.iter().map(|a| a.map(str::to_string)).collect()),
        asked: Mutex::new(Vec::new()),
    }));
    events::set_frontend(front);
    front
}

/// the testkit's config with `[agent.context]` given the lines `context`, on the claude core, with a conversation
/// directory that holds a request `ago` ago of `input` tokens
fn cold_conversation(context: &str, ago: Duration, input: i64) -> (Micro, PathBuf) {
    let m = micro_unloaded();
    let text = m.env.default_global_config()
        .replace("[agent.tab-title]\n", &format!("[agent.context]\ncompact-at-tokens = 200000\n{context}\n[agent.tab-title]\n"));
    m.env.write_global_config(&text);
    m.reload().unwrap();
    idle::reset();
    let path = conversation::current_path();
    std::fs::create_dir_all(&path).unwrap();
    config::inference::restore_provider(config::inference::claude_code_binding("claude-code-opus", "claude-opus-5-5", "medium".into()), Default::default());
    let provider = config::inference::provider();
    write(&path, &Last { at_ms: now_ms() - ago.as_millis() as i64, provider: provider.name, model: provider.model, input, ..Default::default() });
    (m, path)
}

const LONG_AGO: Duration = Duration::from_secs(5 * 3600);

#[test]
fn a_warm_context_goes_without_asking() {
    let front = answering(&[]);
    let (_m, _path) = cold_conversation("", Duration::from_secs(60), 180_000);
    assert_eq!(gate(&mut Session::default(), true), Action::Send);
    assert!(front.asked.lock().unwrap().is_empty());
}

#[test]
fn a_recent_request_under_another_preamble_asks() {
    // 101952: inside the lifetime, but the system prompt or the tool list is not the one the cache was written for
    let front = answering(&[Ok("cancel")]);
    let (_m, path) = cold_conversation("", Duration::from_secs(60), 180_000);
    let mut l = read(&path).unwrap();
    l.preamble = Some("not this one".into());
    write(&path, &l);
    assert_eq!(gate(&mut Session::default(), true), Action::Cancel);
    l.preamble = Some(link::preamble_hash(crate::cores::current()));
    write(&path, &l);
    assert_eq!(gate(&mut Session::default(), true), Action::Send, "the same preamble is warm");
    assert_eq!(front.asked.lock().unwrap().len(), 1);
}

#[test]
fn a_turn_with_nothing_switched_leaves_the_next_one_warm() {
    // the review of 101950 and 101952: what the gate compares agrees with what predict and usage keep
    let front = answering(&[]);
    let (_m, path) = cold_conversation("", Duration::from_secs(60), 180_000);
    assert_eq!(gate(&mut Session::default(), true), Action::Send);
    predict(&Session::default());
    usage(&path, Some(180_000), Some(179_000), Some(0));
    flush();
    let kept = read(&path).unwrap();
    assert_eq!(kept.account.as_deref(), Some("default"), "no accounts record: the default account");
    assert!(kept.preamble.is_some(), "the preamble's hash is kept");
    assert_eq!(gate(&mut Session::default(), true), Action::Send, "the same account and prompt: warm");
    assert!(front.asked.lock().unwrap().is_empty());
}

#[test]
fn a_small_context_goes_without_asking() {
    let front = answering(&[]);
    let (_m, _path) = cold_conversation("", LONG_AGO, 5_000);
    assert_eq!(gate(&mut Session::default(), true), Action::Send);
    assert!(front.asked.lock().unwrap().is_empty());
}

#[test]
fn a_cold_large_context_asks_with_the_four_choices_and_cancel_sends_nothing() {
    let front = answering(&[Ok("cancel")]);
    let (_m, _path) = cold_conversation("", LONG_AGO, 180_000);
    assert_eq!(gate(&mut Session::default(), true), Action::Cancel);
    let asked = front.asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].1, [COLD_SEND, COLD_COMPACT, COLD_CLEAR, COLD_CANCEL]);
    assert_eq!(asked[0].2, COLD_SEND);
}

#[test]
fn send_at_the_gate_sends_and_a_hang_up_or_anything_else_cancels() {
    let front = answering(&[Ok("send"), Err(GateEnd::Eof), Ok("show"), Ok("5"), Ok("yes"), Ok("")]);
    let (_m, _path) = cold_conversation("", LONG_AGO, 180_000);
    let mut answers = Vec::new();
    for _ in 0..6 {
        answers.push(gate(&mut Session::default(), true));
    }
    assert_eq!(answers, [Action::Send, Action::Cancel, Action::Cancel, Action::Cancel, Action::Cancel, Action::Cancel]);
    assert_eq!(front.asked.lock().unwrap().len(), 6);
}

#[test]
fn nothing_but_a_choice_gives_the_cold_gate_a_send_not_a_pass_nor_the_setting() {
    // an open five-minute pass, the harness-started setting `send` and a typed line: the human is still asked, and
    // a `5` (which opens the pass at an ordinary gate) is a decline here
    let front = answering(&[Ok("5"), Ok("n")]);
    let (_m, _path) = cold_conversation("cold-resume-unattended = \"send\"", LONG_AGO, 180_000);
    gates::open_unsandboxed_pass();
    assert!(gates::unsandboxed_pass_live());
    assert_eq!(gate(&mut Session::default(), true), Action::Cancel);
    assert_eq!(gate(&mut Session::default(), true), Action::Cancel);
    assert_eq!(front.asked.lock().unwrap().len(), 2);
}

#[test]
fn a_turn_the_harness_started_sends_unasked_only_on_the_setting_send() {
    let front = answering(&[Ok("cancel")]);
    let (_m, _path) = cold_conversation("cold-resume-unattended = \"send\"", LONG_AGO, 180_000);
    assert_eq!(gate(&mut Session::default(), false), Action::Send);
    assert!(front.asked.lock().unwrap().is_empty());
}

#[test]
fn a_turn_the_harness_started_asks_on_the_setting_ask() {
    let front = answering(&[Ok("cancel")]);
    let (_m, _path) = cold_conversation("", LONG_AGO, 180_000);
    assert_eq!(config::cfg().conversation.cold_resume_unattended, ColdUnattended::Ask);
    assert_eq!(gate(&mut Session::default(), false), Action::Cancel);
    assert_eq!(front.asked.lock().unwrap().len(), 1);
}

#[test]
fn a_core_with_no_known_cache_lifetime_has_no_gate() {
    let (_m, _path) = cold_conversation("", LONG_AGO, 180_000);
    // a micro provider with no prompt-cache-ttl has none
    config::inference::override_provider("fake").unwrap();
    assert_eq!(assess(Core::Micro, &Status::default()), None);
}

#[test]
fn the_cold_minimum_follows_the_idle_minimum_unless_set() {
    let (_m, _path) = cold_conversation("", LONG_AGO, 1);
    assert_eq!(min_tokens(), 100_000);
}

#[test]
fn the_cold_minimum_is_its_own_when_set() {
    let (_m, _path) = cold_conversation("idle-compact-min-tokens = 50000", LONG_AGO, 1);
    assert_eq!(min_tokens(), 50_000);
}

#[test]
fn the_cold_minimum_set_wins_over_the_idle_one() {
    let (_m, _path) = cold_conversation("idle-compact-min-tokens = 50000\ncold-resume-min-tokens = 7000", LONG_AGO, 1);
    assert_eq!(min_tokens(), 7_000);
}

#[test]
fn a_usage_event_keeps_the_request_and_logs_the_check() {
    let (_m, path) = cold_conversation("", LONG_AGO, 1);
    forget(&path);
    predict(&Session::default());
    usage(&path, Some(150_010), Some(150_000), Some(0)); // `input` is the whole prompt
    let kept = read(&path).expect("cache.json written");
    assert_eq!(kept.input, 150_010);
    assert!(now_ms() - kept.at_ms < 60_000);
    assert!(PREDICTED.lock().unwrap().is_none(), "the prediction is taken once per turn");
    let check = CHECKED.lock().unwrap().clone().expect("the check waits for the turn's end");
    assert_eq!((check["predicted"].as_str(), check["came"].as_str(), check["input"].as_i64()), (Some("cold"), Some("warm"), Some(150_010)));
    flush();
    assert!(CHECKED.lock().unwrap().is_none());
    flush();
    // the whole prompt came uncached: cold, whatever the prediction
    forget(&path);
    predict(&Session::default());
    usage(&path, Some(150_010), Some(0), Some(150_000));
    let check = CHECKED.lock().unwrap().clone().expect("a check");
    assert_eq!((check["came"].as_str(), check["input"].as_i64()), (Some("cold"), Some(150_010)));
    flush();
    usage(&path, Some(5), None, None); // a later request of the same turn: no prediction to check, still kept
    assert_eq!(read(&path).unwrap().input, 5);
}

#[test]
fn a_turn_of_five_calls_is_checked_on_its_first_call_and_keeps_its_last() {
    // 020130: the core sends one `usage` per call; the check reads the first (cold: it wrote the prompt), the file the last
    let (_m, path) = cold_conversation("", LONG_AGO, 1);
    forget(&path);
    predict(&Session::default());
    usage(&path, Some(150_010), Some(0), Some(150_000)); // call 1: the prompt written
    for call in 1..5 {
        usage(&path, Some(150_010 + call * 100), Some(150_000), Some(call * 100)); // calls 2 to 5: read from the cache
    }
    let check = CHECKED.lock().unwrap().clone().expect("a check");
    assert_eq!((check["came"].as_str(), check["input"].as_i64(), check["cache_created"].as_i64()), (Some("cold"), Some(150_010), Some(150_000)));
    assert_eq!(read(&path).unwrap().input, 150_410, "cache.json is the last call's request");
    flush();
    // a turn of one call leaves the same kind of file and no second check
    forget(&path);
    predict(&Session::default());
    usage(&path, Some(150_410), Some(150_000), Some(410));
    assert_eq!(read(&path).unwrap().input, 150_410);
    assert_eq!(CHECKED.lock().unwrap().clone().unwrap()["came"], "warm");
    flush();
}

#[test]
fn a_switch_made_during_the_turn_leaves_the_request_kept_for_the_provider_it_went_to() {
    // 133819: a tool's `/provider` moves the config, not the running core, so the turn's usage is the old cache's
    let (_m, path) = cold_conversation("", LONG_AGO, 1);
    forget(&path);
    predict(&Session::default());
    let before = config::inference::provider().name;
    config::inference::override_provider("fake").unwrap();
    assert_ne!(config::inference::provider().name, before);
    usage(&path, Some(150_010), Some(150_000), Some(0));
    flush();
    assert_eq!(read(&path).unwrap().provider, before);
}

// --- the compaction before a switch (133819) ----------------------------------------------------------------

/// the assessment of new settings against a request `ago` ago on the old ones, `tokens` large
fn assessed_switch(ago: Duration, tokens: i64, account: Option<&str>) -> Assessment {
    let mut l = last(ago, "old-provider", "claude-opus-5-5", tokens);
    l.account = Some("default".into());
    judge(Some(&l), NOW, HOUR, &target(account, None), 0, MIN)
}

#[test]
fn a_switch_while_warm_and_large_compacts() {
    let a = assessed_switch(Duration::from_secs(60), 180_000, Some("default"));
    assert_eq!(a.why, Why::Changed);
    assert_eq!(switch_plan(&a, false, false), Some(Switch::Compact));
}

#[test]
fn a_switch_while_cold_small_or_limited_does_not_compact() {
    let cold = assessed_switch(HOUR + Duration::from_secs(1), 180_000, Some("default"));
    assert_eq!(switch_plan(&cold, false, false), Some(Switch::Skip("cold")));
    let small = assessed_switch(Duration::from_secs(60), 50_000, Some("default"));
    assert_eq!(switch_plan(&small, false, false), Some(Switch::Skip("small")));
    let warm = assessed_switch(Duration::from_secs(60), 180_000, Some("default"));
    assert_eq!(switch_plan(&warm, true, false), Some(Switch::Skip("limited")));
}

#[test]
fn settings_that_did_not_move_make_no_switch() {
    let l = last(Duration::from_secs(60), "claude-code-opus", "claude-opus-5-5", 180_000);
    assert_eq!(switch_plan(&judged(Some(&l), 0), false, false), None, "warm on the same settings");
    assert_eq!(switch_plan(&judged(None, 0), false, false), None, "nothing kept to save");
}

#[test]
fn an_account_switch_needs_a_core_that_takes_the_old_account() {
    let mut l = last(Duration::from_secs(60), "claude-code-opus", "claude-opus-5-5", 180_000);
    l.account = Some("default".into());
    let a = judge(Some(&l), NOW, HOUR, &target(Some("anthropic2"), None), 0, MIN);
    assert_eq!(a.why, Why::Account);
    assert_eq!(switch_plan(&a, false, false), Some(Switch::Skip("no-account-compact")));
    assert_eq!(switch_plan(&a, false, true), Some(Switch::Compact));
}

// --- the settings -------------------------------------------------------------------------------------------

#[test]
fn a_provider_s_own_minimum_beats_the_global_one() {
    let m = micro_unloaded();
    let text = m.env.default_global_config()
        .replace("model    = \"fake-model\"\n", "model    = \"fake-model\"\ncold-resume-min-tokens = 9000\n")
        .replace("[agent.tab-title]\n", "[agent.context]\ncold-resume-min-tokens = 70000\n[agent.tab-title]\n");
    m.env.write_global_config(&text);
    m.reload().unwrap();
    assert_eq!(min_tokens(), 9_000); // the fake provider's
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(min_tokens(), 70_000);
}

#[test]
fn the_unattended_setting_reads_ask_compact_send_and_defaults_to_ask() {
    for (line, expected) in [("", ColdUnattended::Ask), ("cold-resume-unattended = \"ask\"", ColdUnattended::Ask),
                             ("cold-resume-unattended = \"compact\"", ColdUnattended::Compact),
                             ("cold-resume-unattended = \"send\"", ColdUnattended::Send)] {
        let (_m, _path) = cold_conversation(line, LONG_AGO, 1);
        assert_eq!(config::cfg().conversation.cold_resume_unattended, expected, "{line:?}");
    }
}

#[test]
fn bad_cold_settings_are_refused_with_the_key() {
    for (context, key) in [("cold-resume-unattended = \"yes\"", "cold-resume-unattended"), ("cold-resume-unattended = true", "cold-resume-unattended"),
                           ("cold-resume-min-tokens = 0", "cold-resume-min-tokens"), ("cold-resume-min-tokens = \"big\"", "cold-resume-min-tokens")] {
        let m = micro_unloaded();
        let text = m.env.default_global_config()
            .replace("[agent.tab-title]\n", &format!("[agent.context]\n{context}\n[agent.tab-title]\n"));
        m.env.write_global_config(&text);
        let message = microharness_config::config::tests::fatal(m.reload());
        assert!(message.starts_with(&format!("error: invalid [agent.context] {key} in ")), "{context}: {message}");
    }
    let m = micro_unloaded();
    let text = m.env.default_global_config()
        .replace("model    = \"fake-model\"\n", "model    = \"fake-model\"\ncold-resume-min-tokens = 0\n");
    m.env.write_global_config(&text);
    let message = microharness_config::config::tests::fatal(m.reload());
    assert!(message.starts_with("error: invalid [inference.providers.fake] cold-resume-min-tokens in "), "{message}");
}

#[test]
fn a_start_logs_its_first_requests_cache_and_hashes_against_the_last_start() {
    let key = |account: &str, system: &str, tools: &str| StartKey {
        account: Some(account.into()), model: "claude-opus-5-5".into(), system: system.into(), tools: Some(tools.into()) };
    let (first, state) = start_fields(&key("default", "p1", "t1"), Some(150), Some(100), Some(50), None, Some(90), "resume");
    assert_eq!((first["gap_secs"].as_i64(), first["reason"].as_str()), (Some(90), Some("resume")));
    assert_eq!((first["cache_read"].as_i64(), first["cache_created"].as_i64(), first["input"].as_i64()), (Some(100), Some(50), Some(150)));
    assert_eq!((first["first"].as_bool(), first["system_prompt"].as_str(), first["tools"].as_str()), (Some(true), Some("p1"), Some("t1")));
    assert!(first["same_prompt"].is_null());
    let (again, _) = start_fields(&key("work", "p1", "t1"), None, Some(0), Some(150), Some(&state), None, "core_restart");
    assert_eq!((again["first"].as_bool(), again["same_prompt"].as_bool(), again["same_tools"].as_bool(), again["same_account"].as_bool(),
                again["same_model"].as_bool()), (Some(false), Some(true), Some(true), Some(false), Some(true)));
    let (changed, _) = start_fields(&key("default", "p2", "t2"), None, None, None, Some(&state), None, "core_restart");
    assert_eq!((changed["same_prompt"].as_bool(), changed["same_tools"].as_bool(), changed["same_account"].as_bool()),
               (Some(false), Some(false), Some(true)));
}

#[test]
fn a_start_line_is_kept_in_the_agents_directory_and_read_by_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let key = StartKey { account: None, model: "m".into(), system: "p".into(), tools: None };
    // no cache.json and no start file: a new agent, no gap, nothing to compare
    let one = start_line(dir.path(), &key, 1, now_ms(), Some(10), Some(0), Some(10));
    assert_eq!((one["reason"].as_str(), one["first"].as_bool(), one["gap_secs"].is_null()), (Some("new_agent"), Some(true), true));
    assert!(dir.path().join(START_FILE).is_file());
    // cache.json from a request 120 s ago: a resume, with the gap since it; the start file of the first is compared
    write(dir.path(), &Last { at_ms: now_ms() - 120_000, provider: "p".into(), model: "m".into(), input: 1, ..Default::default() });
    // the request went out 10 s ago; the usage arrives now: the gap is to the request
    let two = start_line(dir.path(), &key, 1, now_ms() - 10_000, Some(10), Some(0), Some(10));
    assert_eq!((two["reason"].as_str(), two["first"].as_bool(), two["same_prompt"].as_bool()), (Some("resume"), Some(false), Some(true)));
    assert!((110..=115).contains(&two["gap_secs"].as_i64().unwrap()), "{two}");
    assert!(one["tools"].is_null() && two["same_tools"].is_null(), "no tool list yet is null, not a hash, and nothing to compare");
    assert!(!dir.path().join(format!("{START_FILE}.tmp")).exists());
    // a core started later in the process is a restart
    assert_eq!(start_line(dir.path(), &key, 2, now_ms(), None, None, None)["reason"], "core_restart");
    // a compaction drops cache.json: the start file still says it is a resume, with no gap
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    let after = start_line(dir.path(), &key, 1, now_ms(), None, None, None);
    assert_eq!((after["reason"].as_str(), after["gap_secs"].is_null()), (Some("resume"), true));
}

#[test]
fn a_new_core_process_is_a_start_of_its_own() {
    use std::sync::atomic::Ordering::SeqCst;
    START_LOGGED.store(true, SeqCst);
    let before = CORE_STARTS.load(SeqCst);
    core_started();
    assert_eq!((START_LOGGED.load(SeqCst), CORE_STARTS.load(SeqCst)), (false, before + 1), "the next usage logs again");
    assert_eq!((start_reason(1, false), start_reason(1, true), start_reason(2, true)), ("new_agent", "resume", "core_restart"));
}
