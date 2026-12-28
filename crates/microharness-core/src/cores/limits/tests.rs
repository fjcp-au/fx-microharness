//! The kept figures: newest per source, and sent again on demand.

use super::*;

fn limits(source: &str, observed_at: i64, status: &str) -> UsageLimits {
    UsageLimits { source: source.into(), observed_at, status: Some(status.into()), resets_at: None,
                  limiting_window: None, windows: Vec::new(), overage: None, account: None }
}

/// the kept figures of `source`
fn kept(source: &str) -> Option<UsageLimits> {
    LAST.lock().unwrap().get(source).cloned()
}

/// held by each test that calls `seen` or points `store::TEST_TARGET`: under `cargo test` (threads, not nextest's
/// processes) a `seen` in one test would otherwise save to another's target, racing its writes and spending its warning
static TARGETING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    TARGETING.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn the_newest_figures_of_each_source_are_kept() {
    let _one = one_at_a_time();
    let (a, b) = ("test-kept-a", "test-kept-b");
    assert!(seen(&limits(a, 100, "allowed")).is_some());
    assert!(seen(&limits(b, 50, "allowed")).is_some());
    assert!(seen(&limits(a, 99, "rejected")).is_none(), "older figures are superseded");
    assert_eq!(kept(a).unwrap().status.as_deref(), Some("allowed"));
    assert!(seen(&limits(a, 100, "allowed_warning")).is_some(), "the same second is newer news");
    assert!(seen(&limits(a, 101, "rejected")).is_some());
    assert_eq!(kept(a).unwrap().status.as_deref(), Some("rejected"));
    assert_eq!(kept(b).unwrap().observed_at, 50, "another source keeps its own");
}

#[test]
fn the_kept_figures_are_sent_again() {
    let _one = one_at_a_time();
    let source = "test-resend";
    assert!(seen(&limits(source, 7, "allowed")).is_some());
    events::test_record_on();
    resend();
    let lines = events::test_recorded();
    events::test_record_off();
    assert!(lines.iter().any(|l| l.contains(r#""type":"usage-limits""#) && l.contains(r#""source":"test-resend""#)),
            "{lines:?}");
}

// --- the shared file -------------------------------------------------------------------

mod shared_file {
    use std::path::PathBuf;

    use microprotocol::ui_events::{UsageLimits, UsageOverage, UsageWindow};
    use serde_json::{json, Value};

    use super::super::{report, seen, store};
    use super::limits;
    use microharness_events::events;

    const NOW: i64 = 1_794_400_000;

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mica-usage-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn in_file(path: &std::path::Path, source: &str) -> Option<(i64, String)> {
        let entries = store::read(path);
        let entry = entries.get(source)?;
        Some((entry["observed_at"].as_i64()?, entry["status"].as_str()?.to_string()))
    }

    fn window(name: &str, used: f64, resets_at: i64) -> UsageWindow {
        UsageWindow { name: name.into(), utilization: serde_json::Number::from_f64(used), resets_at: Some(resets_at), status: Some("allowed".into()) }
    }

    fn figures() -> UsageLimits {
        UsageLimits { windows: vec![window("five_hour", 0.42, NOW + 3600), window("seven_day", 0.18, NOW + 3 * 86400)],
                      limiting_window: Some("five_hour".into()), ..limits("claude-subscription", NOW - 120, "allowed") }
    }

    #[test]
    fn two_writers_keep_the_newer_figures_of_each_source() {
        let path = dir().join(store::FILE_NAME);
        // two sessions, each writing what its core saw
        assert!(store::write(&path, &limits("claude-subscription", 200, "allowed_warning")).unwrap());
        assert!(!store::write(&path, &limits("claude-subscription", 150, "allowed")).unwrap(), "older never overwrites newer");
        assert_eq!(in_file(&path, "claude-subscription"), Some((200, "allowed_warning".into())));
        assert!(store::write(&path, &limits("claude-subscription", 200, "rejected")).unwrap(), "the same second is newer news");
        assert!(store::write(&path, &limits("other-source", 10, "allowed")).unwrap());
        assert!(store::write(&path, &limits("claude-subscription", 300, "allowed")).unwrap());
        assert_eq!(in_file(&path, "claude-subscription"), Some((300, "allowed".into())));
        assert_eq!(in_file(&path, "other-source"), Some((10, "allowed".into())), "another source's entry is kept");
        // atomic: no temporary file is left beside it
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from(store::FILE_NAME)]);
        // the file is the event as mitp serialises it, by source
        let text = std::fs::read_to_string(&path).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["claude-subscription"], serde_json::to_value(limits("claude-subscription", 300, "allowed")).unwrap());
    }

    /// the usage endpoint's figures (225916): windows only, with no status, limiting window or overage
    fn from_the_endpoint(observed_at: i64) -> UsageLimits {
        let windows = [window("five_hour", 0.97, NOW + 3600), window("seven_day", 0.5, NOW + 3 * 86400)];
        UsageLimits { status: None, windows: windows.into_iter().map(|w| UsageWindow { status: None, ..w }).collect(),
                      ..limits("claude-subscription", observed_at, "allowed") }
    }

    /// a turn's figures, limited by the 5-hour window until `reset`
    fn rejected_until(reset: i64) -> UsageLimits {
        UsageLimits { resets_at: Some(reset), limiting_window: Some("five_hour".into()),
                      overage: Some(UsageOverage { status: Some("rejected".into()), in_use: Some(false), resets_at: None }),
                      windows: vec![UsageWindow { status: Some("rejected".into()), ..window("five_hour", 1.0, reset) }, window("seven_day", 0.5, NOW + 3 * 86400)],
                      ..limits("claude-subscription", NOW - 600, "rejected") }
    }

    fn kept_in(path: &std::path::Path) -> UsageLimits {
        serde_json::from_value(store::read(path)["claude-subscription"].clone()).unwrap()
    }

    #[test]
    fn a_newer_figure_with_windows_only_keeps_a_rejected_status_while_its_reset_is_ahead() {
        let path = dir().join(store::FILE_NAME);
        store::write(&path, &rejected_until(NOW + 3600)).unwrap();
        assert!(store::write(&path, &from_the_endpoint(NOW)).unwrap());
        let kept = kept_in(&path);
        assert_eq!(kept.observed_at, NOW, "the newer figures are in");
        assert_eq!(kept.windows[0].fraction(), Some(0.97));
        assert_eq!((kept.status.as_deref(), kept.resets_at, kept.limiting_window.as_deref()), (Some("rejected"), Some(NOW + 3600), Some("five_hour")));
        assert_eq!(kept.overage.and_then(|o| o.status).as_deref(), Some("rejected"));
        assert_eq!(kept.windows[0].status.as_deref(), Some("rejected"), "the window's own status too");
        assert_eq!(kept.windows[1].status.as_deref(), Some("allowed"), "each window keeps its status while its own reset is ahead");
        assert_eq!(crate::claude_account::limited_until(&store::read(&path), NOW), Some(NOW + 3600), "what the readers see");
    }

    #[test]
    fn a_newer_figure_with_windows_only_drops_a_rejected_status_once_its_reset_has_passed() {
        let path = dir().join(store::FILE_NAME);
        store::write(&path, &rejected_until(NOW - 60)).unwrap();
        assert!(store::write(&path, &from_the_endpoint(NOW)).unwrap());
        let mut expected = from_the_endpoint(NOW);
        expected.windows[1].status = Some("allowed".into()); // the weekly window's reset is still ahead
        assert_eq!(kept_in(&path), expected, "the passed limit is gone, with its overage and its window's status");
        // a turn's figures, with a status, replace the entry whole as before
        store::write(&path, &UsageLimits { observed_at: NOW + 1, ..rejected_until(NOW + 3600) }).unwrap();
        let turn = limits("claude-subscription", NOW + 5, "allowed");
        assert!(store::write(&path, &turn).unwrap());
        assert_eq!(kept_in(&path), turn);
    }

    #[test]
    fn a_windows_only_figure_is_kept_and_sent_on_with_the_files_rejected_status() {
        let _one = super::one_at_a_time();
        let path = dir().join("state").join(store::FILE_NAME);
        *store::TEST_TARGET.lock().unwrap() = Some(path.clone());
        store::write(&path, &rejected_until(NOW + 3600)).unwrap();
        // a new session: nothing kept in memory yet, so the merge is against the file
        let forwarded = seen(&from_the_endpoint(NOW)).expect("newer figures are sent on");
        let kept = super::kept("claude-subscription").unwrap();
        *store::TEST_TARGET.lock().unwrap() = None;
        assert_eq!((forwarded.status.as_deref(), forwarded.resets_at), (Some("rejected"), Some(NOW + 3600)), "what the front ends and the hub get");
        assert_eq!(forwarded.windows[0].fraction(), Some(0.97), "with the endpoint's windows");
        assert_eq!(kept, forwarded, "what a late watcher is sent again");
    }

    #[test]
    fn a_session_saves_what_it_keeps_but_never_over_another_sessions_newer_figures() {
        let _one = super::one_at_a_time();
        let path = dir().join("state").join(store::FILE_NAME);
        *store::TEST_TARGET.lock().unwrap() = Some(path.clone());
        assert!(seen(&limits("test-saved", 500, "allowed")).is_some());
        assert_eq!(in_file(&path, "test-saved"), Some((500, "allowed".into())), "the folder is made too");
        // another MICA saves newer figures; this one's core then reports older ones
        store::write(&path, &limits("test-saved-other", 900, "rejected")).unwrap();
        store::write(&path, &limits("test-saved", 900, "rejected")).unwrap();
        let forwarded = seen(&limits("test-saved", 600, "allowed")).expect("newer than this session kept");
        assert_eq!(forwarded.observed_at, 600, "nothing went into the file, so they are sent on as they came");
        assert_eq!(in_file(&path, "test-saved"), Some((900, "rejected".into())));
        *store::TEST_TARGET.lock().unwrap() = None;
    }

    #[test]
    fn a_failed_save_warns_once_and_stops_nothing() {
        let _one = super::one_at_a_time();
        let blocker = dir().join("not-a-folder");
        std::fs::write(&blocker, "").unwrap();
        *store::TEST_TARGET.lock().unwrap() = Some(blocker.join(store::FILE_NAME));
        let (kept, printed) = events::intercept(|| {
            (seen(&limits("test-unsaved", 1, "allowed")).is_some(), seen(&limits("test-unsaved", 2, "allowed")).is_some())
        });
        *store::TEST_TARGET.lock().unwrap() = None;
        assert_eq!(kept, (true, true), "kept in memory all the same");
        assert_eq!(printed.matches("the usage figures weren't saved to").count(), 1, "{printed}");
    }

    #[test]
    fn the_file_check_passes_a_missing_file_and_good_figures_and_says_why_not_otherwise() {
        let folder = dir();
        let path = folder.join(store::FILE_NAME);
        assert_eq!(store::check(&path), Ok(()), "missing is fine");
        store::write(&path, &figures()).unwrap();
        assert_eq!(store::check(&path), Ok(()));
        std::fs::write(&path, "[1, 2]").unwrap();
        assert!(store::check(&path).unwrap_err().contains("is not a JSON object of usage figures by source"));
        std::fs::write(&path, r#"{"claude-subscription": {"observed_at": "soon"}}"#).unwrap();
        assert!(store::check(&path).unwrap_err().contains("entry \"claude-subscription\" is not usage figures"));
        assert!(store::check(&folder).unwrap_err().contains("cannot be read"), "a folder where the file should be");
    }

    #[test]
    fn the_report_gives_each_window_its_share_and_reset_and_a_passed_reset_no_share() {
        let entries = serde_json::from_value(json!({"claude-subscription": figures()})).unwrap();
        let text = report::render(&entries, NOW);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], format!("claude-subscription: allowed, seen {} (2 min ago)", report::when(NOW - 120, NOW, true)));
        assert_eq!(lines[1], format!("  5-hour   42%  resets {}", report::when(NOW + 3600, NOW, false)));
        assert_eq!(lines[2], format!("  weekly   18%  resets {}", report::when(NOW + 3 * 86400, NOW, false)));
        assert_eq!(lines.len(), 3, "{text}");
        // a passed reset, and a longer name: the columns line up
        let mut stale = figures();
        stale.windows.push(window("seven_day_opus", 0.05, NOW - 60));
        let text = report::render(&serde_json::from_value(json!({"claude-subscription": stale})).unwrap(), NOW);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[1].starts_with("  5-hour       42%  resets "), "{text}");
        assert_eq!(lines[3], format!("  weekly opus reset since {}", report::when(NOW - 60, NOW, false)));
        assert!(!lines[3].contains('%'), "a passed reset gives no share: {text}");
        // a limited account says so, and its overage
        let mut limited = figures();
        limited.status = Some("rejected".into());
        limited.overage = Some(microprotocol::ui_events::UsageOverage { status: Some("allowed".into()), in_use: Some(true), resets_at: None });
        let text = report::render(&serde_json::from_value(json!({"claude-subscription": limited})).unwrap(), NOW);
        assert!(text.starts_with("claude-subscription: rejected, seen ") && text.lines().next().unwrap().ends_with(", limited by 5-hour"), "{text}");
        assert!(text.ends_with("  overage: allowed, in use\n"), "{text}");
    }

    #[test]
    fn the_one_line_summary_says_limited_until_resets_or_free_since_and_never_drops_a_window() {
        let at = |t: i64| report::when(t, NOW, false);
        assert_eq!(report::summary(&figures(), NOW),
                   format!("5-hour 42% · resets {}, weekly 18% · resets {}, seen 2 min ago", at(NOW + 3600), at(NOW + 3 * 86400)));
        // rejected, the reset ahead: the limit lifts at the reset (no repeated status)
        let mut limited = figures();
        limited.status = Some("rejected".into());
        limited.windows[0].status = Some("rejected".into());
        assert_eq!(report::summary(&limited, NOW),
                   format!("5-hour limited until {}, weekly 18% · resets {}, seen 2 min ago", at(NOW + 3600), at(NOW + 3 * 86400)));
        // reset: the 5-hour window is free, the others reset; both stay
        let mut passed = figures();
        passed.windows[0].resets_at = Some(NOW - 600);
        passed.windows[1].resets_at = Some(NOW - 60);
        assert_eq!(report::summary(&passed, NOW), format!("5-hour free since {}, weekly reset since {}, seen 2 min ago", at(NOW - 600), at(NOW - 60)));
        // no 5-hour window (the default account): the weekly row alone
        let mut weekly = figures();
        weekly.windows.remove(0);
        assert_eq!(report::summary(&weekly, NOW), format!("weekly 18% · resets {}, seen 2 min ago", at(NOW + 3 * 86400)));
    }

    #[test]
    fn the_times_are_local_with_the_offset() {
        let today = report::when(NOW, NOW, false);
        assert!(today.len() == "07:10+11:00".len() && today.as_bytes()[2] == b':', "{today}");
        assert!(matches!(&today[5..6], "+" | "-"), "{today}");
        let soon = report::when(NOW + 3 * 86400, NOW, false);
        assert!(["Sun ", "Mon ", "Tue ", "Wed ", "Thu ", "Fri ", "Sat "].iter().any(|d| soon.starts_with(d)), "{soon}");
        assert_eq!(report::when(NOW + 30 * 86400, NOW, false).len(), "2026-12-14 07:10+11:00".len());
        assert_eq!(report::ago(5), "just now");
        assert_eq!(report::ago(125), "2 min ago");
        assert_eq!(report::ago(7200), "2 h ago");
        assert_eq!(report::ago(3 * 3600 + 600), "3 h 10 min ago");
        assert_eq!(report::ago(86400), "1 day ago");
        assert_eq!(report::label("seven_day_sonnet"), "weekly sonnet");
    }

    #[test]
    fn the_text_and_json_forms_and_no_file_yet() {
        let path = dir().join(store::FILE_NAME);
        let (out, err, code) = report::output(&path, false, NOW);
        assert!(out.starts_with("no usage figures yet: ") && out.contains("only the claude core reports them"), "{out}");
        assert_eq!((err.as_str(), code), ("", 0));
        let (out, err, code) = report::output(&path, true, NOW);
        assert_eq!((out.as_str(), code), ("", 1), "JSON or nothing on stdout");
        assert!(err.starts_with("no usage figures yet: "), "{err}");
        store::write(&path, &figures()).unwrap();
        let (out, _, code) = report::output(&path, false, NOW);
        assert!(out.starts_with("claude-subscription: allowed, seen ") && out.contains("  5-hour   42%  resets "), "{out}");
        assert_eq!(code, 0);
        let (out, _, code) = report::output(&path, true, NOW);
        assert_eq!((out, code), (std::fs::read_to_string(&path).unwrap(), 0), "the file as it is");
        // a file with nothing readable in it
        std::fs::write(&path, "not json").unwrap();
        let (out, err, code) = report::output(&path, false, NOW);
        assert_eq!((out.as_str(), code), ("", 1));
        assert!(err.contains("it holds none it can read"), "{err}");
    }

    #[test]
    fn a_missing_share_or_reset_is_a_question_mark_and_an_odd_entry_is_unreadable() {
        let at = |t: i64| report::when(t, NOW, false);
        let mut odd = figures();
        odd.windows[0].utilization = None;
        odd.windows[1].resets_at = None;
        odd.windows.push(UsageWindow { name: "some_window".into(), utilization: None, resets_at: None, status: Some("allowed_warning".into()) });
        assert_eq!(report::summary(&odd, NOW), format!("5-hour ? · resets {}, weekly 18%, some window ?, seen 2 min ago", at(NOW + 3600)));
        let entries = serde_json::from_value(json!({"claude-subscription": odd, "other": {"observed_at": "soon"}})).unwrap();
        let text = report::render(&entries, NOW);
        assert!(text.contains("  some window    ?  (allowed_warning)\n"), "{text}");
        assert!(text.ends_with("other: unreadable figures\n"), "{text}");
        assert_eq!(report::ago(3 * 86400), "3 days ago");
    }

    #[test]
    fn a_write_that_cannot_land_is_an_error_and_leaves_no_temporary_file() {
        let folder = dir();
        let path = folder.join(store::FILE_NAME);
        std::fs::create_dir_all(path.join("in-the-way")).unwrap();
        assert!(store::write(&path, &figures()).is_err());
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, [std::ffi::OsString::from(store::FILE_NAME)], "the folder in the way alone");
    }
}
