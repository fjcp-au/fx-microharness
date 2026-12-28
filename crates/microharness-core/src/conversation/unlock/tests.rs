//! The lock's sweep, and the in-use message's hint (`/unlock` is gone).

use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use super::*;
use crate::ui::slash_commands::tests::{flock_other, run, session, start_at, Fx, STAMP_A, STAMP_B};

fn payload(pid: u32) -> String {
    format!("{{\"format\":\"mica-conversation-lock\",\"version\":1,\"pid\":{pid},\"started\":\"2026-11-09 23:01:05+11:00\"}}\n")
}

/// a conversation (B) beside the session's own (A), its lock file holding `text`
fn other(fx: &Fx, text: Option<&str>) -> PathBuf {
    start_at(&fx.sys_only(STAMP_A));
    conversation::acquire_lock(&fx.convos().join(STAMP_A));
    let b = fx.sys_only(STAMP_B);
    if let Some(text) = text {
        std::fs::write(b.join(LOCK_FILE), text).unwrap();
    }
    b
}

fn lock_text(conversation: &Path) -> String {
    std::fs::read_to_string(conversation.join(LOCK_FILE)).unwrap()
}

/// a pid no process has any more
fn dead_pid() -> u32 {
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// another program alive under a pid (killed on drop)
struct Sleeper(Child);

impl Sleeper {
    fn new() -> Sleeper {
        Sleeper(Command::new("/bin/sleep").arg("30").spawn().unwrap())
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn programs_are_named_and_the_dead_are_none() {
    super::lock::accept_program_prefix("microharness_core-");
    assert!(program_of(std::process::id() as i32).is_some_and(|p| is_mica_program(&p)));
    let sleeper = Sleeper::new();
    // "sleep" on the host; the sandbox refuses another process's path: alive, not a MICA, either way
    let sleeping = program_of(sleeper.0.id() as i32).unwrap();
    assert!(["sleep", "unknown program"].contains(&sleeping.as_str()), "{sleeping}");
    assert_eq!(program_of(dead_pid() as i32), None);
    assert_eq!(program_of(0), None);
    assert!(MICA_PROGRAMS.iter().all(|p| is_mica_program(p)));
}

#[test]
fn the_in_use_message_points_here_only_when_the_holder_looks_stale() {
    let fx = Fx::new();
    let b = other(&fx, Some(&payload(dead_pid())));
    let held = flock_other(&b);
    let out = run(&format!("/agent {STAMP_B}"), &mut session()).1;
    assert!(out.contains("does not name an active MICA agent: a process still has") && out.contains("quit and reopen"), "{out}");
    drop(held);
    std::fs::write(b.join(LOCK_FILE), payload(std::process::id())).unwrap();
    let _held = flock_other(&b);
    let out = run(&format!("/agent {STAMP_B}"), &mut session()).1;
    assert!(out.contains("is active in another window: pid") && !out.contains("quit and reopen"), "{out}");
}

// --- the listings' sweep ---------------------------------------------------------------

/// the log's lines written while `f` ran
fn logged(_fx: &Fx, f: impl FnOnce()) -> String {
    crate::test_log::logged(f).1
}

#[test]
fn a_listing_clears_a_stale_record_and_logs_it() {
    let fx = Fx::new();
    let pid = dead_pid();
    let b = other(&fx, Some(&payload(pid)));
    let log = logged(&fx, || {
        run("/switch-convo", &mut session());
    });
    assert_eq!(lock_text(&b), "");
    assert!(log.contains("lock-record-cleared") && log.contains(STAMP_B) && log.contains(&format!("pid {pid} (gone)")), "{log}");
}

#[test]
fn a_listing_clears_a_record_naming_another_program() {
    let fx = Fx::new();
    let sleeper = Sleeper::new();
    let b = other(&fx, Some(&payload(sleeper.0.id())));
    conversation::sweep_stale_locks();
    assert_eq!(lock_text(&b), "");
}

#[test]
fn a_listing_leaves_a_live_record() {
    let fx = Fx::new();
    let live = payload(std::process::id()); // this test binary stands in for a MICA
    let b = other(&fx, Some(&live));
    let _held = flock_other(&b);
    conversation::sweep_stale_locks();
    assert_eq!(lock_text(&b), live);
}

#[test]
fn a_listing_leaves_a_live_micas_record_even_with_the_flock_free() {
    let fx = Fx::new();
    let live = payload(std::process::id()); // a reused pid of another session: /unlock is the deliberate way
    let b = other(&fx, Some(&live));
    conversation::sweep_stale_locks();
    assert_eq!(lock_text(&b), live);
}

#[test]
fn a_listing_leaves_a_record_whose_flock_an_unnamed_process_holds() {
    let fx = Fx::new();
    let stale = payload(dead_pid());
    let b = other(&fx, Some(&stale));
    let _held = flock_other(&b);
    conversation::sweep_stale_locks();
    assert_eq!(lock_text(&b), stale);
}

#[test]
fn a_launch_sweeps_before_it_picks() {
    let fx = Fx::new();
    let b = other(&fx, Some(&payload(dead_pid())));
    conversation::reset(); // the session lets go of A, as at a fresh launch
    let _ = conversation::launch(Some("-")); // a new conversation: no pick touches B
    assert_eq!(lock_text(&b), "");
}

#[test]
fn a_probe_held_for_an_instant_does_not_refuse_a_taker() {
    let fx = Fx::new();
    let b = other(&fx, None);
    let probe = flock_other(&b);
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(15));
        drop(probe);
    });
    assert!(conversation::acquire_lock(&b)); // the retry outlasts the probe
    release.join().unwrap();
}
