//! A reminder's call: what a run leaves (`parse_run`), the run through the live dispatch and gate (`execute`,
//! `run_without_screen`), and the in-session rule for a quiet or a waking result. The toolbox is the fake of
//! `Ctx::toolbox`, which answers every call the same way.

use microprotocol::scheduled_prompt::{ReminderCall, ScheduledPrompt};
use serde_json::{json, Value};

use super::*;
use crate::tools::tests::ctx;

fn reminder(tool: &str, args: Value) -> ScheduledPrompt {
    ScheduledPrompt {
        id: "r1".into(), label: "disk check".into(),
        call: Some(ReminderCall { tool: tool.into(), args }),
        ..ScheduledPrompt::default()
    }
}

fn ran(done: Done) -> ReminderRun {
    match done {
        Done::Ran(run) => run,
        Done::NeedsSession => panic!("needs a session"),
    }
}

// --- parse_run ---------------------------------------------------------------------------------

#[test]
fn a_run_shell_result_is_split_into_exit_stdout_and_stderr() {
    let run = parse_run("cwd: /tmp/\nexit code: 3\n--- stdout ---\nhello\nworld\n--- stderr ---\nbad\n");
    assert_eq!(run, ReminderRun { exit: 3, stdout: "hello\nworld".into(), stderr: "bad".into(), ..ReminderRun::default() });
}

#[test]
fn a_clean_quiet_run_shell_result_is_exit_zero_and_empty_streams() {
    let run = parse_run("cwd: /tmp/\nexit code: 0\n--- stdout ---\n--- stderr ---\n");
    assert_eq!(run.exit, 0);
    assert!(!run.wakes(), "{run:?}");
}

#[test]
fn the_footers_the_harness_adds_are_not_output() {
    let run = parse_run("cwd: /tmp/\nexit code: 0\n--- stdout ---\nhi\nworking directory is now $/docs/ (it persists)\n");
    assert_eq!(run.stdout, "hi");
}

#[test]
fn a_timeout_is_killed_and_exit_minus_one() {
    let run = parse_run("error: run-shell timed out after 5s");
    assert!(run.timed_out);
    assert_eq!(run.exit, -1);
    assert_eq!(recorded_exit(&run), -1);
    assert!(run.wakes());
}

#[test]
fn an_error_with_an_exit_keeps_the_exit_and_is_no_timeout() {
    let run = parse_run("error: the script failed (exit 7)");
    assert_eq!((run.exit, run.timed_out), (7, false));
    assert!(run.stderr.contains("failed"));
}

#[test]
fn an_error_with_no_exit_is_minus_one() {
    assert_eq!(parse_run("error: no such script").exit, -1);
}

#[test]
fn a_declined_call_is_a_failed_run() {
    let run = parse_run("user declined to run this command");
    assert_eq!(run.exit, -1);
    assert!(run.wakes());
}

#[test]
fn a_script_result_with_no_rows_is_its_output_at_exit_zero() {
    let run = parse_run("3 files changed");
    assert_eq!((run.exit, run.stdout.as_str()), (0, "3 files changed"));
}

#[test]
fn an_empty_script_result_does_not_wake() {
    assert!(!parse_run("").wakes());
}

#[test]
fn a_quiet_scripts_no_output_placeholder_does_not_wake() {
    assert!(!parse_run("(no output)").wakes());
    assert!(!parse_run("(no output)\n").wakes());
    assert!(parse_run("(no output) but this").wakes());
}

#[test]
fn only_a_failure_or_output_wakes() {
    assert!(parse_run("cwd: /tmp/\nexit code: 1\n--- stdout ---\n--- stderr ---\n").wakes());
    assert!(parse_run("cwd: /tmp/\nexit code: 0\n--- stdout ---\nx\n--- stderr ---\n").wakes());
}

// --- read --------------------------------------------------------------------------------------

#[test]
fn read_finds_the_reminder_by_id_and_its_call() {
    let dir = std::env::temp_dir().join(format!("call-read-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("reminders.json"), json!({"version": 1, "reminders": [
        {"id": "a", "prompt": "say hi"},
        {"id": "b", "label": "disk", "call": {"tool": "run-shell", "args": {"command": "df"}}, "timeout": 9},
    ]}).to_string()).unwrap();
    assert!(read(&dir, "a").unwrap().call.is_none());
    let b = read(&dir, "b").unwrap();
    assert_eq!((b.call.as_ref().unwrap().tool.as_str(), b.timeout_secs()), ("run-shell", 9));
    assert!(read(&dir, "c").is_none());
    assert!(read(&dir.join("nowhere"), "a").is_none());
    std::fs::remove_dir_all(&dir).ok();
}

// --- execute -----------------------------------------------------------------------------------

#[test]
fn a_sandboxed_run_shell_runs_and_its_result_is_the_run() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n42\n--- stderr ---\n");
    let (done, _) = microharness_events::events::intercept(|| execute(&reminder("run-shell", json!({"command": "echo 42"}))));
    let run = ran(done);
    assert_eq!((run.exit, run.stdout.as_str()), (0, "42"));
    assert!(c.spawned());
}

#[test]
fn the_stored_keys_that_would_hold_the_agents_shell_are_dropped() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n--- stderr ---\n");
    let args = json!({"command": "true", "shell": "sandboxed", "name": "x", "resume": true, "timeout": 999});
    let (done, _) = microharness_events::events::intercept(|| execute(&reminder("run-shell", args)));
    ran(done);
    let request = c.request().to_string();
    assert!(!request.contains("\"resume\""), "{request}");
    assert!(!request.contains("999"), "{request}");
}

#[test]
fn a_tool_that_is_no_script_is_a_failed_run() {
    let c = ctx();
    c.no_gate();
    let (done, _) = microharness_events::events::intercept(|| execute(&reminder("ask-human", json!({"question": "x"}))));
    let run = ran(done);
    assert_eq!(run.exit, -1);
    assert!(run.stderr.contains("no script tool"), "{run:?}");
    assert!(!c.spawned());
}

#[test]
fn a_call_with_args_that_are_no_object_is_a_failed_run() {
    let c = ctx();
    let (done, _) = microharness_events::events::intercept(|| execute(&reminder("run-shell", json!("df"))));
    assert_eq!(ran(done).exit, -1);
    assert!(!c.spawned());
}

#[test]
fn no_call_is_a_failed_run() {
    let c = ctx();
    let (done, _) = microharness_events::events::intercept(|| execute(&ScheduledPrompt::default()));
    assert_eq!(ran(done).exit, -1);
    assert!(!c.spawned());
}

// --- no screen (D2) ----------------------------------------------------------------------------

#[test]
fn an_unsandboxed_call_with_no_screen_asks_nothing_and_runs_nothing() {
    let c = ctx();
    c.no_gate(); // refuse_ask answers before the gate's hook: a hook that panics is never reached
    c.toolbox_ok("never");
    let call = reminder("run-shell", json!({"command": "ls", "unsandboxed": true}));
    let (done, _) = microharness_events::events::intercept(|| run_without_screen(&call));
    assert!(matches!(done, Done::NeedsSession));
    assert!(!c.spawned());
}

#[test]
fn a_sandboxed_call_with_no_screen_just_runs() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\nok\n--- stderr ---\n");
    let (done, _) = microharness_events::events::intercept(|| run_without_screen(&reminder("run-shell", json!({"command": "true"}))));
    assert_eq!(ran(done).stdout, "ok");
}

#[test]
fn unsandboxed_is_kept_only_when_exactly_true() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n--- stderr ---\n");
    for odd in [json!("true"), json!(1), json!(null), json!("yes")] {
        let call = reminder("run-shell", json!({"command": "true", "unsandboxed": odd}));
        let (done, _) = microharness_events::events::intercept(|| run_without_screen(&call));
        assert!(matches!(done, Done::Ran(_)), "{odd}");
    }
}

#[test]
fn a_chrome_call_with_no_screen_is_the_sessions() {
    let c = ctx();
    c.no_gate();
    let call = reminder("chrome-tabs", json!({}));
    let (done, _) = microharness_events::events::intercept(|| run_without_screen(&call));
    assert!(matches!(done, Done::NeedsSession));
}

#[test]
fn the_screen_is_back_after_a_run_without_one() {
    let c = ctx();
    c.no_gate();
    let call = reminder("run-shell", json!({"command": "ls", "unsandboxed": true}));
    let _ = microharness_events::events::intercept(|| run_without_screen(&call));
    assert!(refuse_ask().is_none(), "the no-screen switch stayed on");
}

#[test]
fn a_gate_asked_while_there_is_no_screen_is_declined_and_noted() {
    NO_SCREEN.store(true, Ordering::SeqCst);
    ASKED.store(false, Ordering::SeqCst);
    let first = refuse_ask();
    let asked = ASKED.swap(false, Ordering::SeqCst);
    NO_SCREEN.store(false, Ordering::SeqCst);
    assert_eq!(first, Some((false, "needs a session".to_string())));
    assert!(asked);
}

// --- in the session ----------------------------------------------------------------------------

#[test]
fn a_reminder_with_no_package_is_not_a_call() {
    let _c = ctx();
    crate::conversation::reset_new_folder();
    assert_eq!(in_session("r1"), InSession::NotACall);
}

#[test]
fn a_loud_run_makes_the_wake_line() {
    let loud = ReminderRun { exit: 2, ..ReminderRun::default() };
    let text = call_text(&reminder("run-shell", json!({"command": "df"})), &loud);
    assert!(text.contains("disk check") && text.contains("exit code 2"), "{text}");
}

#[test]
fn a_tick_that_arrived_while_the_call_ran_is_a_pile_up() {
    forget();
    let started = Instant::now();
    arrival("r1");
    *LAST_RUN.lock().unwrap() = Some(("r1".into(), started, Instant::now() + std::time::Duration::from_secs(5)));
    assert!(piled_up("r1"));
    assert!(!piled_up("r1"), "an arrival counts once");
    forget();
}

#[test]
fn a_tick_after_the_run_ended_is_not_a_pile_up() {
    forget();
    let started = Instant::now();
    let ended = Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(5));
    arrival("r1");
    *LAST_RUN.lock().unwrap() = Some(("r1".into(), started, ended));
    assert!(!piled_up("r1"));
    forget();
}

#[test]
fn another_reminders_run_is_no_pile_up() {
    forget();
    let started = Instant::now();
    arrival("r1");
    *LAST_RUN.lock().unwrap() = Some(("r2".into(), started, Instant::now() + std::time::Duration::from_secs(5)));
    assert!(!piled_up("r1"));
    forget();
}

// --- in_session --------------------------------------------------------------------------------

/// a package agent whose `reminders.json` holds reminder `r1`, with a `run-shell` call when `call`
fn session_with(call: bool) -> crate::tools::tests::Ctx {
    let c = ctx();
    crate::conversation::reset_new_folder();
    crate::conversation::launch(None).expect("a package agent");
    let package = crate::conversation::package().expect("a package");
    let r1 = if call {
        json!({"id": "r1", "label": "disk check", "call": {"tool": "run-shell", "args": {"command": "df"}}})
    } else {
        json!({"id": "r1", "prompt": "say hi"})
    };
    std::fs::write(package.join("reminders.json"), json!({"version": 1, "reminders": [r1]}).to_string()).unwrap();
    forget();
    c.no_gate();
    c
}

#[test]
fn a_prompt_only_reminder_is_not_a_call_in_the_session() {
    let _c = session_with(false);
    assert_eq!(in_session("r1"), InSession::NotACall);
    assert_eq!(in_session("nope"), InSession::NotACall);
}

#[test]
fn a_quiet_call_in_the_session_is_marked_and_wakes_nothing() {
    let c = session_with(true);
    c.toolbox_ok("cwd: /tmp/\nexit code: 0\n--- stdout ---\n--- stderr ---\n");
    assert_eq!(in_session("r1"), InSession::Quiet);
    let argv = c.argv();
    assert!(argv.windows(2).any(|w| w == ["reminders", "exit"]), "{argv:?}");
    forget();
}

#[test]
fn a_failed_call_in_the_session_wakes_the_agent_with_its_line() {
    let c = session_with(true);
    c.toolbox_ok("cwd: /tmp/\nexit code: 2\n--- stdout ---\nfull\n--- stderr ---\n");
    let InSession::Wake(text) = in_session("r1") else { panic!("no wake") };
    assert!(text.contains("disk check") && text.contains("exit code 2"), "{text}");
    forget();
}

#[test]
fn a_tick_said_again_during_the_run_is_marked_ran_and_not_run() {
    let c = session_with(true);
    c.toolbox_ok("ran");
    let started = Instant::now();
    arrival("r1");
    *LAST_RUN.lock().unwrap() = Some(("r1".into(), started, Instant::now() + std::time::Duration::from_secs(5)));
    assert_eq!(in_session("r1"), InSession::Quiet);
    let argv = c.argv();
    assert!(argv.windows(2).any(|w| w == ["reminders", "ran"]) && !argv.iter().any(|a| a == "exit"), "{argv:?}");
    forget();
}
