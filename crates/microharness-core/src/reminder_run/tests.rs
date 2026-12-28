//! `fx-microharness reminder-run`: its arguments and its usage error, and the run (`run_one`) with the fake toolbox. `call`'s own
//! tests cover how a call is run and read.

use std::path::PathBuf;

use super::*;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn package_and_id_come_in_either_order() {
    let want = Some(("/p/x.agent".to_string(), "r1".to_string()));
    assert_eq!(parse(&args(&["--package", "/p/x.agent", "--id", "r1"])), want);
    assert_eq!(parse(&args(&["--id", "r1", "--package", "/p/x.agent"])), want);
}

#[test]
fn a_missing_repeated_or_unknown_flag_is_a_usage_error() {
    for bad in [
        &["--package", "/p"][..],
        &["--id", "r1"],
        &[],
        &["--package", "/p", "--id", "r1", "--id", "r2"],
        &["--package", "/p", "--id"],
        &["--package", "--id", "r1"],
        &["--package", "/p", "--id", "r1", "--json"],
        &["--package", "", "--id", "r1"],
    ] {
        assert_eq!(parse(&args(bad)), None, "{bad:?}");
    }
}

#[test]
fn a_usage_error_exits_two() {
    assert_eq!(main(&args(&["--id", "r1"])).unwrap(), EXIT_USAGE);
}

// --- the run ------------------------------------------------------------------------------------

use serde_json::json;

use crate::tools::tests::{ctx, Ctx};

/// a package agent whose `reminders.json` holds `reminders`
fn package_with(reminders: serde_json::Value) -> (Ctx, PathBuf) {
    let c = ctx();
    crate::conversation::reset_new_folder();
    crate::conversation::launch(None).expect("a package agent");
    let package = crate::conversation::package().expect("a package");
    std::fs::write(package.join("reminders.json"), json!({"version": 1, "reminders": reminders}).to_string()).unwrap();
    (c, package)
}

#[test]
fn a_reminder_that_is_missing_or_holds_no_call_is_no_run() {
    let (_c, package) = package_with(json!([{"id": "a", "prompt": "say hi"}]));
    assert!(run_one(&package, "a").is_none());
    assert!(run_one(&package, "nope").is_none());
}

#[test]
fn a_call_runs_and_is_marked_ran_then_exit() {
    let (c, package) = package_with(json!([{"id": "b", "call": {"tool": "run-shell", "args": {"command": "echo 42"}}}]));
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 3\n--- stdout ---\n42\n--- stderr ---\n");
    let (run, marked) = run_one(&package, "b").expect("a run");
    assert_eq!(marked, Ok(()));
    assert_eq!((run.exit, run.stdout.as_str(), run.needs_session), (3, "42", false));
    let argv = c.argv();
    assert!(argv.windows(2).any(|w| w == ["reminders", "exit"]), "the last mark is the exit: {argv:?}");
    assert!(argv.windows(2).any(|w| w == ["--code", "3"]), "{argv:?}");
}

#[test]
fn a_ran_that_fails_is_reported_with_the_run_still_returned() {
    let (c, package) = package_with(json!([{"id": "d", "call": {"tool": "run-shell", "args": {"command": "echo 42"}}}]));
    c.no_gate();
    c.toolbox("", "fx-microtoolbox: reminders: no reminder d", 1); // every toolbox call fails, the `ran` too
    let (_run, marked) = run_one(&package, "d").expect("a run is still returned");
    let why = marked.expect_err("the failed ran is returned, not dropped");
    assert!(why.contains("no reminder d"), "{why}");
}

#[test]
fn a_call_that_needs_approval_is_left_to_the_session_and_marks_nothing() {
    let (c, package) = package_with(json!([{"id": "c", "call": {"tool": "run-shell", "args": {"command": "ls", "unsandboxed": true}}}]));
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n--- stderr ---\n");
    let (run, _) = run_one(&package, "c").expect("a run");
    assert!(run.needs_session);
    assert!(!c.spawned(), "nothing ran and nothing was marked");
}

#[test]
fn the_run_points_at_the_conversation_folder_so_the_ran_mark_finds_its_package() {
    let (c, package) = package_with(json!([{"id": "e", "call": {"tool": "run-shell", "args": {"command": "echo 42"}}}]));
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n42\n--- stderr ---\n");
    // as `main` sets it: the package folder is what maha passes, and `point_at` makes it the current path
    crate::conversation::set_current_path(package.clone());
    assert_eq!(crate::conversation::package(), None, "the package folder itself finds no package: the 050654 fault");
    point_at(&package);
    assert_eq!(crate::conversation::package(), Some(package.clone()));
    let (_run, marked) = run_one(&package, "e").expect("a run");
    assert_eq!(marked, Ok(()));
    let argv = c.argv();
    // the fake toolbox keeps the last call only, the `exit` that follows the `ran`; `exit` is skipped with no package
    assert!(argv.windows(2).any(|w| w == ["reminders", "exit"]), "the marks ran: {argv:?}");
}
