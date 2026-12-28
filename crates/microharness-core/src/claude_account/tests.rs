//! The account commands, on a scratch home and state folder with a fake `claude`.

use std::cell::RefCell;

use microprotocol::ui_events::{UsageLimits, UsageWindow};
use serde_json::json;

use super::*;

const NOW: i64 = 1_800_000_000;

struct Fake {
    login: Result<(), String>,
    /// the email of the account being added, and of the default account
    email: Option<String>,
    default_email: Option<String>,
    credentials: bool,
    logins: RefCell<Vec<PathBuf>>,
}

impl Fake {
    fn signing_in(email: &str) -> Fake {
        Fake { login: Ok(()), email: Some(email.into()), default_email: Some("alice@home.example".into()), credentials: true, logins: RefCell::new(Vec::new()) }
    }
}

impl Claude for Fake {
    fn login(&self, dir: &Path) -> Result<(), String> {
        self.logins.borrow_mut().push(dir.to_path_buf());
        self.login.clone()
    }

    fn email(&self, dir: &Path) -> Option<String> {
        if dir.ends_with(".claude") { self.default_email.clone() } else { self.email.clone() }
    }

    fn has_credentials(&self, _dir: &Path) -> bool {
        self.credentials
    }
}

fn places() -> (tempfile::TempDir, Places) {
    let tmp = tempfile::tempdir().unwrap();
    let p = Places { home: tmp.path().join("home"), state: tmp.path().join("state") };
    std::fs::create_dir_all(&p.home).unwrap();
    std::fs::create_dir_all(&p.state).unwrap();
    (tmp, p)
}

fn record(p: &Places) -> Accounts {
    accounts::try_read_from(&p.file()).unwrap().unwrap()
}

fn figures(source: &str, observed_at: i64, status: &str, resets_at: Option<i64>, account: Option<&str>) -> UsageLimits {
    UsageLimits { source: source.into(), observed_at, status: Some(status.into()), resets_at, limiting_window: None, windows: Vec::new(),
                  overage: None, account: account.map(str::to_string) }
}

fn put(file: &Path, limits: &UsageLimits) {
    store::write(file, limits).unwrap();
}

/// `limits` with a 5-hour window resetting at `five_hour` and a weekly one at `weekly`, each 40% used
fn with_windows(mut limits: UsageLimits, five_hour: i64, weekly: i64) -> UsageLimits {
    limits.windows = [("five_hour", five_hour), ("seven_day", weekly)].into_iter().map(|(name, at)| UsageWindow {
        name: name.into(), utilization: serde_json::Number::from_f64(0.4), resets_at: Some(at), status: Some("allowed".into()),
    }).collect();
    limits
}

#[test]
fn the_first_added_account_writes_the_record_with_default_and_links_the_sessions() {
    let (_tmp, p) = places();
    let fake = Fake::signing_in("work@example.com");
    let lines = add(&p, &fake, "work").unwrap();
    let dir = p.home.join(".claude-work");
    assert_eq!(*fake.logins.borrow(), vec![dir.clone()]);
    let rec = record(&p);
    assert_eq!(rec.active, "default", "adding doesn't switch");
    assert_eq!(rec.accounts["work"].dir, dir.to_string_lossy());
    assert_eq!(rec.accounts["work"].email.as_deref(), Some("work@example.com"));
    assert_eq!(rec.accounts["default"].dir, p.home.join(".claude").to_string_lossy());
    assert_eq!(rec.accounts["default"].email.as_deref(), Some("alice@home.example"));
    assert_eq!(std::fs::read_link(dir.join(SESSIONS)).unwrap(), p.home.join(".claude").join(SESSIONS));
    assert!(lines.iter().any(|l| l.contains("--claude-account work")), "{lines:?}");
}

#[test]
fn signing_in_again_on_a_name_keeps_what_the_record_holds_beyond_the_dir_and_email() {
    let (_tmp, p) = places();
    std::fs::write(p.file(), r#"{"active":"default","future":1,"accounts":{"default":{"dir":"/h/.claude","email":"alice@home.example"},"work":{"dir":"/h/.claude-work","email":"old@example.com","note":"mine"}}}"#).unwrap();
    add(&p, &Fake::signing_in("new@example.com"), "work").unwrap();
    let text = std::fs::read_to_string(p.file()).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["future"], 1);
    assert_eq!(v["accounts"]["work"]["note"], "mine");
    assert_eq!(v["accounts"]["work"]["email"], "new@example.com");
    assert_eq!(v["accounts"]["work"]["dir"], p.home.join(".claude-work").to_string_lossy().as_ref());
}

#[test]
fn another_accounts_email_records_nothing_and_removes_the_directory() {
    let (_tmp, p) = places();
    let err = add(&p, &Fake::signing_in("alice@home.example"), "work").unwrap_err();
    assert!(err.contains("already the account 'default'"), "{err}");
    assert!(!p.file().exists());
    assert!(!p.home.join(".claude-work").exists());
    assert!(p.home.join(".claude").join(SESSIONS).is_dir(), "the shared sessions stay");
}

#[test]
fn a_cancelled_sign_in_records_nothing_and_removes_only_a_directory_it_made() {
    let (_tmp, p) = places();
    let cancelled = Fake { login: Err("the sign-in timed out after 10 minutes".into()), ..Fake::signing_in("w@example.com") };
    let err = add(&p, &cancelled, "work").unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    assert!(!p.file().exists() && !p.home.join(".claude-work").exists());
    // a directory that was there before is left
    std::fs::create_dir_all(p.home.join(".claude-mine")).unwrap();
    add(&p, &cancelled, "mine").unwrap_err();
    assert!(p.home.join(".claude-mine").is_dir());
}

// process-wide: the SIGTERM handler lives in this process, so the test sends the signal to itself.
// nextest runs each test in its own process, so it cannot touch another test's handlers.
#[test]
fn a_sigterm_cancels_a_waiting_sign_in_and_removes_the_folder_it_made() {
    use std::os::unix::fs::PermissionsExt as _;
    let (tmp, p) = places();
    // a fake `claude` first on PATH: it marks that the sign-in started, then only waits, as a browser sign-in does
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    let started = tmp.path().join("started");
    std::fs::write(&claude, format!("#!/bin/sh\ntouch {}\nexec sleep 60\n", started.display())).unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::set_var("PATH", std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap());
    // the signal goes to this process, as a ^C or a kill would: after the marker, so the sign-in is already waiting
    microprotocol_util::install_abort_handler(libc::SIGTERM);
    let pid = std::process::id() as libc::pid_t;
    let sender = std::thread::spawn(move || {
        let waited = Instant::now();
        while !started.exists() && waited.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: kill sends a signal to this process, which has the abort handler installed above
        unsafe { libc::kill(pid, libc::SIGTERM) };
    });
    let begun = Instant::now();
    let result = add(&p, &RealClaude { home: p.home.clone() }, "work");
    sender.join().unwrap();
    std::env::set_var("PATH", path);
    microprotocol_util::take_abort();
    assert_eq!(result.unwrap_err(), "the sign-in was cancelled");
    assert!(begun.elapsed() < Duration::from_secs(30), "the wait ran on instead: {:?}", begun.elapsed());
    assert!(!p.file().exists() && !p.home.join(".claude-work").exists());
}

#[test]
fn no_credentials_after_the_sign_in_records_nothing() {
    let (_tmp, p) = places();
    let fake = Fake { credentials: false, ..Fake::signing_in("w@example.com") };
    let err = add(&p, &fake, "work").unwrap_err();
    assert!(err.contains("Claude Code-credentials-") && err.contains("nothing was recorded"), "{err}");
    assert!(!p.file().exists() && !p.home.join(".claude-work").exists());
}

#[test]
fn bad_names_are_refused_before_anything_is_made() {
    let (_tmp, p) = places();
    let fake = Fake::signing_in("w@example.com");
    for name in ["default", "anthropic", "anthropic1", "Work", "-x", "", "a/b", &"a".repeat(33)] {
        add(&p, &fake, name).unwrap_err();
    }
    assert!(fake.logins.borrow().is_empty());
    assert_eq!(std::fs::read_dir(&p.home).unwrap().count(), 0);
}

#[test]
fn a_damaged_record_is_refused_by_every_writer_and_left_as_it_is() {
    let (_tmp, p) = places();
    std::fs::write(p.file(), "{ not json").unwrap();
    let fake = Fake::signing_in("w@example.com");
    let err = add(&p, &fake, "work").unwrap_err();
    assert!(err.contains("claude-accounts.json") && err.contains("nothing was changed"), "{err}");
    assert!(fake.logins.borrow().is_empty() && !p.home.join(".claude-work").exists());
    assert!(switch(&p, "work", NOW).unwrap_err().contains("claude-accounts.json"));
    assert!(remove(&p, "work").unwrap_err().contains("claude-accounts.json"));
    assert_eq!(std::fs::read_to_string(p.file()).unwrap(), "{ not json");
    // a record with no account is damaged too
    std::fs::write(p.file(), r#"{"active":"default","accounts":{}}"#).unwrap();
    assert!(switch(&p, "work", NOW).unwrap_err().contains("no account in it"));
}

fn two_accounts(p: &Places) {
    add(p, &Fake::signing_in("work@example.com"), "work").unwrap();
}

#[test]
fn a_switch_moves_the_figures_with_the_accounts_and_writes_active() {
    let (_tmp, p) = places();
    two_accounts(&p);
    put(&p.main_usage(), &figures("claude-subscription", NOW - 60, "allowed", None, None));
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW - 600, "allowed_warning", None, Some("work")));
    let lines = switch(&p, "work", NOW).unwrap();
    assert!(lines[0].contains("work (was anthropic1)"), "{lines:?}");
    assert!(lines[1].contains("carry on"), "{lines:?}");
    assert_eq!(record(&p).active, "work");
    let main = store::read(&p.main_usage());
    assert_eq!(main["claude-subscription"]["status"], "allowed_warning", "the new account's figures are in place");
    let old = store::read(&p.state.join("usage-limits-default.json"));
    assert_eq!(old["claude-subscription"]["observed_at"], NOW - 60, "the old account's went to its own file");
    assert!(!p.state.join("usage-limits-work.json").exists());
    // and back
    switch(&p, "default", NOW).unwrap();
    assert_eq!(store::read(&p.main_usage())["claude-subscription"]["observed_at"], NOW - 60);
}

#[test]
fn a_switch_to_a_rejected_account_says_work_is_limited_until_its_reset_and_a_passed_reset_does_not_count() {
    let (_tmp, p) = places();
    two_accounts(&p);
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW - 60, "rejected", Some(NOW + 3600), Some("work")));
    let lines = switch(&p, "work", NOW).unwrap();
    assert!(lines[1].starts_with("work is limited until ") && lines[1].ends_with("; agents stay held"), "{lines:?}");
    // the figures are stale by the next switch: not rejected any more
    switch(&p, "default", NOW).unwrap();
    let lines = switch(&p, "work", NOW + 7200).unwrap();
    assert!(lines[1].contains("carry on"), "{lines:?}");
}

#[test]
fn a_switch_to_an_unknown_or_the_active_account_changes_nothing() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let err = switch(&p, "nope", NOW).unwrap_err();
    assert!(err.contains("no account named 'nope'") && err.contains("anthropic1, work"), "{err}");
    assert!(switch(&p, "BAD", NOW).unwrap_err().contains("not a valid account name"));
    assert_eq!(switch(&p, "default", NOW).unwrap(), vec!["'anthropic1' is already the active account".to_string()]);
    assert_eq!(record(&p).active, "default");
    assert_eq!(record(&p).switched_at, Some(NOW), "the active account again only stamps the time");
}

#[test]
fn a_switch_stamps_the_time_and_so_does_a_rerun_on_the_active_account() {
    let (_tmp, p) = places();
    two_accounts(&p);
    assert_eq!(record(&p).switched_at, None);
    switch(&p, "work", NOW).unwrap();
    assert_eq!((record(&p).active.as_str(), record(&p).switched_at), ("work", Some(NOW)));
    // the same account again is "check again now": the stamp moves, the account does not
    assert_eq!(switch(&p, "work", NOW + 90).unwrap(), vec!["'work' is already the active account".to_string()]);
    assert_eq!((record(&p).active.as_str(), record(&p).switched_at), ("work", Some(NOW + 90)));
}

#[test]
fn removing_forgets_the_account_and_deletes_its_directory_and_figures_but_not_the_shared_sessions() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let shared = p.home.join(".claude").join(SESSIONS);
    std::fs::write(shared.join("session.jsonl"), "x").unwrap();
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW, "allowed", None, Some("work")));
    let lines = remove(&p, "work").unwrap();
    assert!(!record(&p).accounts.contains_key("work"));
    assert!(!p.home.join(".claude-work").exists() && !p.state.join("usage-limits-work.json").exists());
    assert!(shared.join("session.jsonl").is_file(), "the sessions stay");
    assert!(lines.iter().any(|l| l.contains("Keychain Access") && l.contains("Claude Code-credentials-")), "{lines:?}");
}

#[test]
fn removing_refuses_the_active_account_default_and_an_unknown_one() {
    let (_tmp, p) = places();
    two_accounts(&p);
    assert!(remove(&p, "default").unwrap_err().contains("can't be removed"));
    assert!(remove(&p, "nope").unwrap_err().contains("no account named"));
    switch(&p, "work", NOW).unwrap();
    assert!(remove(&p, "work").unwrap_err().contains("is the active account"));
    assert!(p.home.join(".claude-work").is_dir() && record(&p).accounts.contains_key("work"));
}

#[test]
fn a_directory_the_suite_did_not_make_is_left_when_its_account_is_removed() {
    let (_tmp, p) = places();
    let elsewhere = p.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(p.file(), json!({"active": "default", "accounts": {"default": {"dir": p.home.join(".claude")}, "odd": {"dir": elsewhere}}}).to_string()).unwrap();
    let lines = remove(&p, "odd").unwrap();
    assert!(elsewhere.is_dir());
    assert!(lines.iter().any(|l| l.contains("left as it is")), "{lines:?}");
}

#[test]
fn the_list_marks_the_active_account_and_shows_emails_and_figures() {
    let (_tmp, p) = places();
    assert_eq!(list(&p, false, NOW).unwrap(), "Claude Code accounts:\n* anthropic1  (email unknown)  no figures yet\n", "no record is one default account");
    two_accounts(&p);
    let window = serde_json::from_value(json!({"name": "five_hour", "utilization": 0.42, "resets_at": NOW + 3600})).unwrap();
    put(&p.main_usage(), &UsageLimits { windows: vec![window], ..figures("claude-subscription", NOW - 120, "allowed", None, None) });
    let text = list(&p, false, NOW).unwrap();
    let reset = crate::cores::limits::report::when(NOW + 3600, NOW, false);
    assert_eq!(text, format!("Claude Code accounts:\n* anthropic1  alice@home.example  5-hour 42% · resets {reset}, seen 2 min ago\n  work        work@example.com  no figures yet\n"));
    switch(&p, "work", NOW).unwrap();
    let text = list(&p, false, NOW).unwrap();
    assert!(text.contains("  anthropic1") && text.contains("* work"), "{text}");
    let v: serde_json::Value = serde_json::from_str(&list(&p, true, NOW).unwrap()).unwrap();
    assert_eq!(v["active"], "work");
    assert_eq!(v["accounts"][0]["name"], "anthropic1");
    assert_eq!(v["accounts"][0]["usage"][0]["observed_at"], NOW - 120);
    assert_eq!(v["accounts"][1]["active"], true);
    assert_eq!(v["accounts"][1]["email"], "work@example.com");
}

#[test]
fn the_slash_command_lists_bare_and_switches_with_a_name_in_the_words_of_the_flag() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let lines = slash_lines(&p, "", NOW).unwrap();
    assert_eq!(lines[0], "Claude Code accounts:", "{lines:?}");
    assert_eq!(lines[1], "* anthropic1  alice@home.example  no figures yet", "{lines:?}");
    assert!(lines[2].starts_with("  work") && lines.last().unwrap().starts_with("/claude-account NAME"), "{lines:?}");
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW - 60, "rejected", Some(NOW + 3600), Some("work")));
    let lines = slash_lines(&p, " work ", NOW).unwrap();
    assert!(lines[0].contains("work (was anthropic1)"), "{lines:?}");
    assert!(lines[1].starts_with("work is limited until ") && lines[1].ends_with("; agents stay held"), "the flag's refusal wording: {lines:?}");
    assert_eq!(record(&p).active, "work");
}

#[test]
fn the_slash_command_refuses_what_the_flag_refuses_and_changes_nothing() {
    let (_tmp, p) = places();
    two_accounts(&p);
    assert!(slash_lines(&p, "nobody", NOW).unwrap_err().contains("no account named 'nobody'"));
    assert!(slash_lines(&p, "work now", NOW).unwrap_err().starts_with("usage: /claude-account"));
    assert!(slash_lines(&p, "bad/name", NOW).is_err());
    assert_eq!(record(&p).active, "default");
    assert_eq!(slash_lines(&p, "default", NOW).unwrap(), vec!["'anthropic1' is already the active account".to_string()]);
}

#[test]
fn the_base_account_is_shown_as_anthropic1_and_typed_as_any_reserved_name_while_the_record_keeps_default() {
    let (_tmp, p) = places();
    two_accounts(&p);
    for alias in ["anthropic1", "anthropic", "default"] {
        switch(&p, "work", NOW).unwrap();
        let lines = switch(&p, alias, NOW).unwrap();
        assert!(lines[0].starts_with("active Claude account: anthropic1 (was work)"), "{alias}: {lines:?}");
        assert_eq!(record(&p).active, "default", "the record keeps the stored name: {alias}");
        assert_eq!(slash_lines(&p, alias, NOW).unwrap(), vec!["'anthropic1' is already the active account".to_string()]);
    }
    assert!(record(&p).accounts.contains_key("default") && !record(&p).accounts.contains_key("anthropic1"));
    let v: serde_json::Value = serde_json::from_str(&list(&p, true, NOW).unwrap()).unwrap();
    assert_eq!(v["active"], "anthropic1");
    assert_eq!((v["accounts"][0]["name"].clone(), v["accounts"][0]["active"].clone()), (json!("anthropic1"), json!(true)));
    for name in ["anthropic1", "anthropic", "default"] {
        assert!(remove(&p, name).unwrap_err().starts_with("'anthropic1' is ~/.claude"), "{name}");
        assert!(add(&p, &Fake::signing_in("x@example.com"), name).unwrap_err().starts_with("'anthropic1' is ~/.claude"), "{name}");
    }
    assert_eq!(shown("default"), "anthropic1");
    assert_eq!((stored("anthropic1"), stored("anthropic"), stored("default"), stored("work")), ("default", "default", "default", "work"));
}

#[test]
fn the_list_notes_an_account_recorded_under_a_reserved_name() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let mut old = record(&p);
    let work = old.accounts.remove("work").unwrap();
    old.accounts.insert("anthropic".into(), work);
    write_record(&p, &old).unwrap();
    let text = list(&p, false, NOW).unwrap();
    assert!(text.lines().any(|l| l.starts_with("note: the account recorded as 'anthropic' can't be reached") && l.ends_with("remove it with an older fx-microharness")), "{text}");
    assert!(!list(&p, true, NOW).unwrap().contains("note:"), "the JSON listing has no note");
}

#[test]
fn a_damaged_record_lists_as_an_error_naming_the_file() {
    let (_tmp, p) = places();
    std::fs::write(p.file(), "[]").unwrap();
    assert!(list(&p, false, NOW).unwrap_err().contains("claude-accounts.json"));
}

#[test]
fn usage_names_the_other_accounts_figures_with_their_age() {
    let (_tmp, p) = places();
    two_accounts(&p);
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW - 7200, "rejected", Some(NOW + 60), Some("work")));
    let text = others_report(&record(&p), &p.state, NOW);
    assert_eq!(text, "other accounts:\n  work: rejected, seen 2 h ago\n");
    assert_eq!(others_report(&Accounts::single_default(&p.home), &p.state, NOW), "");
}

#[test]
fn figures_are_kept_in_the_file_of_their_account_under_the_lock() {
    let (_tmp, p) = places();
    two_accounts(&p);
    switch(&p, "work", NOW).unwrap();
    // the active account's figures go to usage-limits.json, the other's to its own file
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW, "allowed", None, Some("work"))).unwrap());
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW + 1, "allowed_warning", None, None)).unwrap());
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW, "allowed", None, Some("BAD NAME"))).is_ok_and(|kept| !kept));
    assert_eq!(store::read(&p.main_usage())["claude-subscription"]["observed_at"], NOW);
    assert_eq!(store::read(&p.state.join("usage-limits-default.json"))["claude-subscription"]["observed_at"], NOW + 1);
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW + 5, "allowed", None, Some("default"))).unwrap());
    assert_eq!(store::read(&p.state.join("usage-limits-default.json"))["claude-subscription"]["observed_at"], NOW + 5);
}

#[test]
fn figures_with_no_record_go_to_the_one_file() {
    let (_tmp, p) = places();
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW, "allowed", None, None)).unwrap());
    assert!(store::keep_in(&p.state, &figures("other", NOW, "allowed", None, Some("default"))).unwrap());
    assert_eq!(store::read(&p.main_usage()).len(), 2);
}

#[test]
fn the_email_comes_from_the_status_json_wherever_claude_code_puts_it() {
    assert_eq!(email_from(r#"{"loggedIn":true,"email":"a@b.example"}"#).as_deref(), Some("a@b.example"));
    assert_eq!(email_from(r#"{"account":{"email":"c@d.example"}}"#).as_deref(), Some("c@d.example"));
    assert_eq!(email_from(r#"{"emailAddress":" e@f.example "}"#).as_deref(), Some("e@f.example"));
    assert_eq!(email_from(r#"{"loggedIn":false}"#), None);
    assert_eq!(email_from("not json"), None);
}

#[test]
fn limited_until_is_the_latest_reset_still_ahead_of_a_rejected_figure() {
    let mut entries = serde_json::Map::new();
    entries.insert("a".into(), serde_json::to_value(figures("a", 0, "rejected", Some(NOW + 100), None)).unwrap());
    entries.insert("b".into(), serde_json::to_value(figures("b", 0, "rejected", Some(NOW + 900), None)).unwrap());
    entries.insert("c".into(), serde_json::to_value(figures("c", 0, "allowed", Some(NOW + 9000), None)).unwrap());
    entries.insert("d".into(), serde_json::to_value(figures("d", 0, "rejected", Some(NOW - 1), None)).unwrap());
    assert_eq!(limited_until(&entries, NOW), Some(NOW + 900));
    assert_eq!(limited_until(&entries, NOW + 1000), None);
}

#[test]
fn the_lock_is_taken_one_holder_at_a_time() {
    let (_tmp, p) = places();
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handles: Vec<_> = (0..4).map(|_| {
        let (state, counter) = (p.state.clone(), counter.clone());
        std::thread::spawn(move || store::with_lock(&state, || {
            let inside = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            inside
        }).unwrap())
    }).collect();
    for h in handles {
        assert_eq!(h.join().unwrap(), 0, "nobody else was inside");
    }
}

#[test]
fn a_damaged_record_does_not_move_the_active_accounts_figures_to_the_wrong_file() {
    let (_tmp, p) = places();
    // damaged (no account in it), but its `active` still reads: the active account's figures stay in the one file
    std::fs::write(p.file(), json!({"active": "work", "accounts": {}}).to_string()).unwrap();
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW, "allowed", None, Some("work"))).unwrap());
    assert_eq!(store::read(&p.main_usage())["claude-subscription"]["observed_at"], NOW);
    // another account's go to its own file, as they would with a sound record
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW, "allowed", None, Some("default"))).unwrap());
    assert!(p.state.join("usage-limits-default.json").is_file());
    // no `active` to be read: nothing is written, and the caller gets the reason to warn with
    std::fs::write(p.file(), "{ not json").unwrap();
    let before = std::fs::read_to_string(p.main_usage()).unwrap();
    let err = store::keep_in(&p.state, &figures("claude-subscription", NOW + 9, "allowed", None, Some("work"))).unwrap_err();
    assert!(err.to_string().contains("damaged"), "{err}");
    assert_eq!(std::fs::read_to_string(p.main_usage()).unwrap(), before);
}

#[test]
fn a_refused_record_after_a_good_sign_in_names_the_keychain_item_left_behind() {
    let (_tmp, p) = places();
    let err = add(&p, &Fake::signing_in("alice@home.example"), "work").unwrap_err();
    assert!(err.contains("Keychain Access") && err.contains("Claude Code-credentials-"), "{err}");
    // a sign-in that did not happen leaves no item to name
    let (_tmp, p) = places();
    let mut cancelled = Fake::signing_in("work@example.org");
    cancelled.login = Err("cancelled".into());
    assert!(!add(&p, &cancelled, "work").unwrap_err().contains("Keychain Access"));
}

#[test]
fn removing_leaves_a_directory_whose_projects_is_a_real_folder() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let projects = p.home.join(".claude-work").join(SESSIONS);
    std::fs::remove_file(&projects).unwrap(); // the link goes; a real folder with a session takes its place
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(projects.join("session.jsonl"), "x").unwrap();
    let lines = remove(&p, "work").unwrap();
    assert!(!record(&p).accounts.contains_key("work"), "the account is forgotten all the same");
    assert!(projects.join("session.jsonl").is_file(), "the account's own sessions stay");
    assert!(lines.iter().any(|l| l.contains("left as it is") && l.contains("real folder")), "{lines:?}");
}

fn spend_json(fetched_at: i64) -> String {
    format!(r#"{{"source":"claude-subscription","fetched_at":{fetched_at},"enabled":true,"used":{{"amount_minor":541,"currency":"USD","exponent":2}},"next_after":{},"backoff":300}}"#, fetched_at + 300)
}

#[test]
fn usage_lists_the_other_accounts_extra_usage_from_their_own_files_whoever_is_active() {
    let (_tmp, p) = places();
    two_accounts(&p);
    std::fs::write(p.state.join("usage-spend.json"), spend_json(NOW - 60)).unwrap();
    std::fs::write(p.state.join("usage-spend-work.json"), spend_json(NOW - 7200)).unwrap();
    // `default` is active: `work`'s file is its own
    let text = others_report(&record(&p), &p.state, NOW);
    assert!(text.starts_with("other accounts:\n  work: extra usage: US$5.41 this month; balance unknown; as of ") && text.ends_with("(2 h ago)\n"), "{text}");
    assert!(!text.contains("no figures yet") && !text.contains("default"), "{text}");
    // after a switch the files are not renamed: `default`'s spend is still usage-spend.json
    switch(&p, "work", NOW).unwrap();
    assert!(p.state.join("usage-spend.json").exists() && p.state.join("usage-spend-work.json").exists());
    let text = others_report(&record(&p), &p.state, NOW);
    assert!(text.starts_with("other accounts:\n  anthropic1: extra usage: US$5.41 this month; ") && text.ends_with("(1 min ago)\n"), "{text}");
    assert!(!text.contains("work"), "{text}");
}

#[test]
fn an_other_account_with_only_spend_is_not_said_to_have_no_figures() {
    let (_tmp, p) = places();
    two_accounts(&p);
    assert_eq!(others_report(&record(&p), &p.state, NOW), "other accounts:\n  work: no figures yet\n");
    std::fs::write(p.state.join("usage-spend-work.json"), spend_json(NOW)).unwrap();
    put(&p.state.join("usage-limits-work.json"), &figures("claude-subscription", NOW, "allowed", None, Some("work")));
    let text = others_report(&record(&p), &p.state, NOW);
    assert_eq!(text.matches("  work: ").count(), 2, "the limits' line and the spend's: {text}");
}

#[test]
fn the_usage_report_shows_the_active_accounts_extra_usage_and_says_when_the_record_cannot_be_read() {
    let (_tmp, p) = places();
    std::fs::write(p.state.join("usage-spend.json"), spend_json(NOW)).unwrap();
    // no record: `default` is active, its spend follows the windows
    let (text, note) = report::with_accounts("windows\n".into(), &p.state, &p.home, NOW);
    assert!(text.starts_with("windows\nextra usage: US$5.41 this month") && note.is_empty(), "{text}");
    // two accounts, `work` active: its own file, and the account named first
    two_accounts(&p);
    switch(&p, "work", NOW).unwrap();
    std::fs::write(p.state.join("usage-spend-work.json"), spend_json(NOW - 60)).unwrap();
    let (text, _) = report::with_accounts("windows\n".into(), &p.state, &p.home, NOW);
    assert!(text.starts_with("account: work\nwindows\nextra usage: US$5.41 this month") && text.contains("other accounts:\n  anthropic1: extra usage"), "{text}");
    // a damaged record: nothing is guessed, and the note says why
    std::fs::write(p.file(), "[]").unwrap();
    let (text, note) = report::with_accounts("windows\n".into(), &p.state, &p.home, NOW);
    assert_eq!(text, "windows\n");
    assert!(note.contains("the account record cannot be read") && note.contains("extra usage is not shown"), "{note}");
}

#[test]
fn a_state_folder_that_is_a_file_is_a_lock_error_naming_it() {
    let (_tmp, p) = places();
    std::fs::remove_dir_all(&p.state).unwrap();
    std::fs::write(&p.state, "not a folder").unwrap();
    for err in [switch(&p, "default", NOW).unwrap_err(), remove(&p, "work").unwrap_err()] {
        assert!(err.starts_with(&format!("cannot take the lock in {}: ", p.state.display())), "{err}");
    }
}

#[test]
fn a_state_folder_that_cannot_be_written_changes_nothing_and_says_why() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_tmp, p) = places();
    two_accounts(&p);
    put(&p.main_usage(), &figures("claude-subscription", NOW - 60, "allowed", None, None));
    let before = std::fs::read_to_string(p.file()).unwrap();
    std::fs::set_permissions(&p.state, std::fs::Permissions::from_mode(0o555)).unwrap();
    let moved = switch(&p, "work", NOW);
    let removed = remove(&p, "work");
    std::fs::set_permissions(&p.state, std::fs::Permissions::from_mode(0o755)).unwrap();
    let moved = moved.unwrap_err();
    assert!(moved.contains("cannot"), "{moved}");
    let removed = removed.unwrap_err();
    assert!(removed.contains("cannot"), "{removed}");
    assert_eq!(std::fs::read_to_string(p.file()).unwrap(), before, "the record is as it was");
    assert_eq!(record(&p).active, "default");
}

#[test]
fn several_sources_are_each_named_and_an_unreadable_one_is_said() {
    let entries: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "a-source": serde_json::to_value(figures("a-source", NOW - 60, "allowed", None, None)).unwrap(),
        "b-source": 5,
    })).unwrap();
    let lines = summaries(&entries, NOW);
    assert!(lines[0].starts_with("a-source: "), "{lines:?}");
    assert_eq!(lines[1], "b-source: unreadable figures");
    let one: serde_json::Map<String, Value> = entries.into_iter().take(1).collect();
    assert!(!summaries(&one, NOW)[0].starts_with("a-source: "), "one source is not named");
}

/// 225916, the cause: the turn that ran a switch ends on the old account, so its figures go to the old
/// account's file and the active file keeps the new account's old figures until a turn runs on it
#[test]
fn figures_from_a_turn_still_on_the_old_account_leave_the_active_file_as_it_was() {
    let (_tmp, p) = places();
    two_accounts(&p);
    let old = NOW - 3 * 3600;
    put(&p.state.join("usage-limits-work.json"), &with_windows(figures("claude-subscription", old, "allowed", None, Some("work")), old + 3600, old + 5 * 86_400));
    switch(&p, "work", NOW).unwrap();
    assert!(store::keep_in(&p.state, &figures("claude-subscription", NOW + 30, "allowed", None, Some("default"))).unwrap());
    assert_eq!(store::read(&p.main_usage())["claude-subscription"]["observed_at"], old, "the active file still holds work's figures from before the switch");
    // `--usage` shows the passed 5-hour reset as passed, with no share
    let (text, _, _) = report::output(&p.main_usage(), false, NOW + 30);
    let five_hour = text.lines().find(|l| l.trim_start().starts_with("5-hour")).unwrap_or_else(|| panic!("{text}"));
    assert!(five_hour.contains("free since") && !five_hour.contains('%'), "{text}");
}
