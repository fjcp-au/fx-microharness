//! The beacon: who gets it, the coordinator, the exact words for each kind of limit, and the sending (a fake
//! `fx-macromail`, one that does not know `--auto`, and one that is not there).

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::*;
use crate::test_config::micro;
use limited::State;

const T0: i64 = 1_800_000_000; // 2027-01-15 08:00:00 UTC

fn utc_now() -> LocalTime {
    std::env::set_var("TZ", "UTC");
    LocalTime::at(std::time::UNIX_EPOCH + std::time::Duration::from_secs(T0 as u64))
}

fn state(limit: Limit, line: &str, origin: Option<&str>, tool_calls: u64) -> State {
    State { key: limited::key(&limit), limit, since: "2027-01-15 07:55:10+00:00".into(), line: line.into(), origin: origin.map(str::to_string),
            tool_calls, beacon: true, beacon_to: None }
}

fn window(resets_at: Option<i64>) -> Limit {
    Limit { kind: LimitKind::Window, source: Some("claude-subscription".into()), window: Some("five_hour".into()), resets_at, ..Default::default() }
}

// --- who ------------------------------------------------------------------------------------------

#[test]
fn the_starter_gets_it() {
    assert_eq!(recipient(Some("arch/2026-11-26-x"), Some("miha/engineer"), Some("arch")).as_deref(), Some("arch/2026-11-26-x"));
    assert_eq!(recipient(Some("  arch/x "), None, None).as_deref(), Some("arch/x"));
}

#[test]
fn a_human_starter_or_none_means_the_coordinator() {
    assert_eq!(recipient(Some(microprotocol::agents::STARTER_FELIX), Some("miha/engineer"), Some("arch")).as_deref(), Some("arch"));
    assert_eq!(recipient(Some(""), Some("miha/engineer"), Some("arch")).as_deref(), Some("arch"));
    assert_eq!(recipient(None, None, Some("arch")).as_deref(), Some("arch"));
}

#[test]
fn nobody_when_the_coordinator_is_the_agents_own_microspace_or_there_is_none() {
    assert_eq!(recipient(None, Some("arch/comms"), Some("arch")), None);
    assert_eq!(recipient(None, Some("arch"), Some("arch")), None);
    assert_eq!(recipient(None, Some("miha/engineer"), None), None);
    assert_eq!(recipient(None, Some("miha/engineer"), Some("  ")), None);
}

#[test]
fn the_coordinator_is_read_from_the_nearest_macrospace_above() {
    let root = std::env::temp_dir().join(format!("beacon-coord-{}", std::process::id()));
    let micro = root.join("repos").join("miha");
    std::fs::create_dir_all(&micro).unwrap();
    // the temp dir can sit in a real macrospace: an empty one nearer comes first, and it names none
    std::fs::create_dir_all(root.join(".macrospace")).unwrap();
    assert_eq!(coordinator(&micro), None, "a macrospace with no config names no coordinator");
    std::fs::write(root.join(".macrospace").join("config.toml"), "name = \"fx\"\ncoordinator = \"arch\"\n").unwrap();
    assert_eq!(coordinator(&micro).as_deref(), Some("arch"));
    std::fs::write(root.join(".macrospace").join("config.toml"), "name = \"fx\"\n").unwrap();
    assert_eq!(coordinator(&micro), None);
    std::fs::write(root.join(".macrospace").join("config.toml"), "not toml [").unwrap();
    assert_eq!(coordinator(&micro), None);
    std::fs::remove_dir_all(&root).unwrap();
}

// --- the words -------------------------------------------------------------------------------------

#[test]
fn the_cut_turn_is_named_by_its_origin() {
    assert_eq!(origin_words(None), "a line typed to it");
    assert_eq!(origin_words(Some("")), "a line typed to it");
    assert_eq!(origin_words(Some("mail")), "a mail nudge");
    assert_eq!(origin_words(Some("harness")), "a note from the harness");
    assert_eq!(origin_words(Some("agent")), "a task from the agent that started it");
    assert_eq!(origin_words(Some("phone")), "a line from phone");
}

#[test]
fn the_line_is_clipped_to_one_short_line() {
    assert_eq!(clip("  hello\nworld"), "hello");
    assert_eq!(clip(&"x".repeat(100)), "x".repeat(100));
    assert_eq!(clip(&"y".repeat(101)), format!("{}...", "y".repeat(100)));
    assert_eq!(clip(""), "");
}

#[test]
fn the_tool_calls_are_counted_in_words() {
    assert_eq!(tool_calls_text(0), "cut before its first request");
    assert_eq!(tool_calls_text(1), "cut after 1 tool call");
    assert_eq!(tool_calls_text(7), "cut after 7 tool calls");
}

#[test]
fn a_window_with_a_reset_resumes_by_itself() {
    let s = state(window(Some(T0 + 1800)), "do the thing\nmore", Some("mail"), 3);
    let (subject, body) = compose("arch/x", &s, &utc_now());
    assert_eq!(subject, "limit: arch/x stopped (Claude 5-hour window, until 08:30+00:00)");
    assert_eq!(body, "# limit: arch/x stopped (Claude 5-hour window, until 08:30+00:00)\n\n\
                      [sent by MICA itself, with no model: arch/x hit a usage limit and stopped]\n\n\
                      - limit: the Claude subscription's 5-hour window, rejected at 07:55:10+00:00; resets 08:30+00:00\n\
                      - doing: \"do the thing\" (a mail nudge), cut after 3 tool calls\n\
                      - next: it resumes the cut turn by itself when the limit lifts (held in the resume queue); nothing to do unless it shouldn't\n\
                      - no reply needed: it can't read mail until then\n");
}

#[test]
fn a_reset_on_another_day_carries_its_date() {
    let s = state(window(Some(T0 + 86_400 + 60)), "x", None, 0);
    let (subject, _) = compose("a", &s, &utc_now());
    assert_eq!(subject, "limit: a stopped (Claude 5-hour window, until 2027-01-16 08:01+00:00)");
    let mut earlier = s.clone();
    earlier.since = "2027-01-14 23:55:10+00:00".into();
    let (_, body) = compose("a", &earlier, &utc_now());
    assert!(body.contains("rejected at 2027-01-14 23:55:10+00:00"), "{body}");
}

#[test]
fn credit_waits_for_the_human() {
    let limit = Limit { kind: LimitKind::Credit, provider: Some("anthropic-opus".into()), topup: true, ..Default::default() };
    let (subject, body) = compose("arch/x", &state(limit, "go", None, 0), &utc_now());
    assert_eq!(subject, "limit: arch/x stopped (anthropic-opus credit balance too low)");
    assert!(body.contains("- limit: the anthropic-opus provider's credit balance is too low; rejected at 07:55:10+00:00\n"), "{body}");
    assert!(body.contains("- doing: \"go\" (a line typed to it), cut before its first request\n"), "{body}");
    assert!(body.contains("- next: it waits; it tries again on Try now (FXMacroscope or the phone) or a line typed to it\n"), "{body}");
}

#[test]
fn a_cap_or_a_window_with_no_reset_waits_too() {
    let cap = Limit { kind: LimitKind::Cap, provider: Some("p".into()), ..Default::default() };
    let (subject, body) = compose("a", &state(cap, "", Some("harness"), 1), &utc_now());
    assert_eq!(subject, "limit: a stopped (p spending cap reached)");
    assert!(body.contains("- limit: the p provider's spending cap is reached, rejected at 07:55:10+00:00\n"), "{body}");
    assert!(body.contains("- doing: a turn, cut after 1 tool call\n"), "no line, no quote: {body}");
    assert!(body.contains("- next: it waits;"), "{body}");
    let (_, body) = compose("a", &state(window(None), "x", None, 0), &utc_now());
    assert!(body.contains("- next: it waits;"), "{body}");
}

#[test]
fn an_unknown_window_is_shown_by_its_name() {
    let limit = Limit { kind: LimitKind::Window, provider: Some("p".into()), window: Some("monthly".into()), resets_at: Some(T0 + 60), ..Default::default() };
    let (subject, _) = compose("a", &state(limit, "x", None, 0), &utc_now());
    assert_eq!(subject, "limit: a stopped (p monthly, until 08:01+00:00)");
}

// --- sending ---------------------------------------------------------------------------------------

/// an executable script in `dir` and the log it writes (what it was run with, one line a run); `refuse_auto` makes it
/// fail the way an `fx-macromail` without `--auto` does
fn fake(dir: &std::path::Path, refuse_auto: bool) -> (PathBuf, PathBuf) {
    let bin = dir.join("fake-macromail");
    let refuse = if refuse_auto {
        "for a in \"$@\"; do if [ \"$a\" = \"--auto\" ]; then echo 'error: unrecognized arguments: --auto' >&2; exit 2; fi; done\n"
    } else {
        ""
    };
    std::fs::write(&bin, format!("#!/bin/sh\n{refuse}echo \"$@\" >> \"$0.log\"\ncat > \"$0.body\"\n")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    let log = dir.join("fake-macromail.log");
    (bin, log)
}

fn lines(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
}

#[test]
fn the_mail_is_sent_with_the_auto_tag_and_the_body_on_stdin() {
    let m = micro();
    let (bin, log) = fake(&m.root, false);
    assert_eq!(mail("arch/x", "# hello\n\nbody\n"), (true, false));
    assert_eq!(lines(&log), vec!["send --address arch/x --auto beacon --input -"]);
    assert_eq!(std::fs::read_to_string(format!("{}.body", bin.display())).unwrap(), "# hello\n\nbody\n");
}

#[test]
fn an_older_fx_macromail_is_run_again_without_auto() {
    let m = micro();
    let (_bin, log) = fake(&m.root, true);
    assert_eq!(mail("arch/x", "# hello\n"), (true, false));
    assert_eq!(lines(&log), vec!["send --address arch/x --input -"]);
}

#[test]
fn a_program_that_is_not_there_sends_nothing() {
    let _m = micro();
    std::env::set_var("MICA_TEST_MACROMAIL", "/nonexistent/fx-macromail");
    assert_eq!(mail("arch/x", "# hello\n"), (false, false));
}

#[test]
fn a_program_that_fails_for_another_reason_is_not_run_again() {
    let m = micro();
    let bin = m.root.join("failing");
    std::fs::write(&bin, "#!/bin/sh\necho \"$@\" >> \"$0.log\"\necho 'no such address' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    assert_eq!(mail("arch/x", "# hello\n"), (false, false));
    assert_eq!(lines(&m.root.join("failing.log")).len(), 1);
}

#[test]
fn a_send_that_never_returns_is_killed_and_the_next_address_is_tried() {
    let m = micro();
    let bin = m.root.join("hangs");
    // hangs for a full address with a slash (the starter), delivers to a plain code
    std::fs::write(&bin, "#!/bin/sh\ncase \"$*\" in *--address\\ */*) sleep 60;; esac\necho \"$@\" >> \"$0.log\"\ncat >/dev/null\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    std::env::set_var("MICA_TEST_BEACON_DEADLINE_MS", "300");
    let dir = crate::conversation::agents_dir().join("2027-01-15-075001+0000");
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = microharness_convos::Meta::default();
    meta.set_extra(microharness_convos::meta::STARTER_KEY, "arch/queue-tool");
    meta.write(&dir).unwrap();
    crate::conversation::set_current_path(dir);
    let s = state(window(Some(T0 + 600)), "x", None, 0);
    let started = Instant::now();
    assert_eq!(send_for(&s, &utc_now()).as_deref(), Some("arch/queue-tool"));
    std::env::remove_var("MICA_TEST_BEACON_DEADLINE_MS");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(lines(&m.root.join("hangs.log")).len(), 1);
}

#[test]
fn a_starter_whose_stamp_is_gone_is_tried_by_its_plain_address() {
    let m = micro();
    let bin = m.root.join("picky");
    // refuses an address with a slash, as macromail refuses a conversation that is gone
    std::fs::write(&bin, "#!/bin/sh\ncase \"$*\" in *--address\\ */*) echo 'unknown conversation' >&2; exit 1;; esac\necho \"$@\" >> \"$0.log\"\ncat >/dev/null\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    let dir = crate::conversation::agents_dir().join("2027-01-15-075000+0000");
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = microharness_convos::Meta::default();
    meta.set_extra(microharness_convos::meta::STARTER_KEY, "arch/2026-gone");
    meta.write(&dir).unwrap();
    crate::conversation::set_current_path(dir);
    let s = state(window(Some(T0 + 600)), "x", None, 0);
    assert_eq!(send_for(&s, &utc_now()).as_deref(), Some("arch/2026-gone"));
    let log = lines(&m.root.join("picky.log"));
    assert_eq!(log.len(), 1);
    assert!(log[0].contains("--address arch --auto beacon"), "{log:?}");
}
