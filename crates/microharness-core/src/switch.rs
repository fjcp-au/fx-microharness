//! `/agent X` and `/agent-new`: a switch hands the session to a new MICA on the
//! target, never swaps the agent in place (fx-agents-arch
//! `docs/2026-12-03-switch-agent-new-harness-design.md`).
//!
//! - **The checks stay in the command** (`slash_commands::switch_convo`): a
//!   refusal leaves the session where it is; a switch that passes them is
//!   queued here, and the prompt loop takes it (`switching`, beside
//!   `restart::restarting`), so a switch is never mid-turn
//! - **With a container that offers it** (the `harness` line's
//!   `switch-requested`, or [`SWITCH_REQUESTED_ENV`] set at the launch): the
//!   record is saved and the lock released, `switch-requested` goes out, MICA's
//!   last line, and MICA exits 0; the container starts the new MICA
//! - **Without one,** MICA re-executes itself onto the target, as a restart
//!   does (`--restart-from`, the harness, editors and place carried), but with
//!   no `--file` or `--view` and no restart marker: the new MICA says nothing
//!   of a restart
//! - **The variable** is read and cleared at the very start (`take_env`), so no
//!   shell inherits it; a re-executed MICA gets it again for its own start

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::conversation;
use microharness_events::events::{self, Event, Severity, Voice};
use microprotocol::ui_events::{HARNESS_FEATURE_SWITCH_REQUESTED, SWITCH_REQUESTED_ENV};

/// the agent a switch goes to, waiting for the prompt loop: its conversation's path
static PENDING: Mutex<Option<PathBuf>> = Mutex::new(None);

/// the launch's environment said the container takes `switch-requested`
static BY_ENV: AtomicBool = AtomicBool::new(false);

fn pending_lock() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn reset() {
    *pending_lock() = None;
}

/// read and clear [`SWITCH_REQUESTED_ENV`]: called first thing in `run_main`, beside `restart::take_handoff`. Any value
/// but empty or `0` offers the event
pub fn take_env() {
    let set = std::env::var(SWITCH_REQUESTED_ENV).is_ok_and(|v| !v.is_empty() && v != "0");
    std::env::remove_var(SWITCH_REQUESTED_ENV);
    BY_ENV.store(set, Ordering::SeqCst);
}

/// the container takes `switch-requested`: its `harness` line offers it, or the launch's environment did
pub fn offered() -> bool {
    BY_ENV.load(Ordering::SeqCst) || crate::ui::viewer::harness_offers(HARNESS_FEATURE_SWITCH_REQUESTED)
}

/// the variable a re-executed MICA must see again, when this one was given it (it was cleared at the start)
pub fn env_for_child() -> Option<(&'static str, &'static str)> {
    BY_ENV.load(Ordering::SeqCst).then_some((SWITCH_REQUESTED_ENV, "1"))
}

/// the stamp a switch names the agent at `path` by: its stamp, else (an old agent with none) its name
pub fn stamp_of(path: &Path) -> String {
    conversation::names::stamp_of(path).unwrap_or_else(|| conversation::file_name(path))
}

/// queue the switch to the agent at `path`, its checks passed: the prompt loop takes it
pub fn request(path: PathBuf) {
    *pending_lock() = Some(path);
}

/// a switch is waiting
pub fn pending() -> bool {
    pending_lock().is_some()
}

/// the prompt loop's check: when a switch is waiting, save and let go of the agent, then either send
/// `switch-requested` and give the exit code (0), or re-execute onto the target. None when nothing waits
pub fn switching() -> Option<i32> {
    let target = pending_lock().take()?;
    crate::tools::set_slash_live(false);
    microharness_events::record::close();
    conversation::release_lock();
    if offered() {
        events::emit(Event::SwitchRequested { agent: stamp_of(&target) });
        return Some(0);
    }
    crate::cores::stop();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let e = crate::restart::reexec(&argv_for_switch(&argv), &conversation::file_name(&target));
    events::emit(Event::Notice { text: format!("[ERROR: switch failed: {e}]"), voice: Voice::Harness, blank_after: false,
                                 separate: true, severity: Severity::Error });
    Some(1)
}

/// the launch's arguments less `--file` and `--view` and their values (before any `--`): the target is a folder
/// agent or attaches its own file from its package, never the launch's
pub fn argv_for_switch(argv: &[String]) -> Vec<String> {
    const ATTACHING: [&str; 2] = ["--file", "--view"];
    let mut out = Vec::new();
    let mut skip_value = false;
    let mut options = true;
    for a in argv {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        if !options || a == "--" {
            options = false;
            out.push(a.clone());
        } else if ATTACHING.contains(&a.as_str()) {
            skip_value = true;
        } else if !ATTACHING.iter().any(|f| a.strip_prefix(f).is_some_and(|rest| rest.starts_with('='))) {
            out.push(a.clone());
        }
    }
    out
}

/// the agent a queued switch goes to --- TESTS ONLY
#[cfg(test)]
pub fn queued_for_tests() -> Option<PathBuf> {
    pending_lock().clone()
}

/// set or clear the variable's mark, as `take_env` would have left it --- TESTS ONLY
#[cfg(test)]
pub fn set_by_env_for_tests(on: bool) {
    BY_ENV.store(on, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn the_variable_is_read_and_cleared_at_the_start() {
        let _serial = microprotocol_testkit::serial();
        for (value, offered) in [("1", true), ("yes", true), ("0", false), ("", false)] {
            std::env::set_var(SWITCH_REQUESTED_ENV, value);
            take_env();
            assert!(std::env::var(SWITCH_REQUESTED_ENV).is_err(), "no shell inherits it");
            assert_eq!(BY_ENV.load(Ordering::SeqCst), offered, "{value:?}");
            assert_eq!(env_for_child().is_some(), offered, "a re-executed MICA is given it again");
        }
        take_env();
        assert!(!BY_ENV.load(Ordering::SeqCst), "unset: not offered");
    }

    #[test]
    fn a_queued_switch_is_taken_once() {
        let _serial = microprotocol_testkit::serial();
        // letting go of the agent reads the microspace's folders
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".microspace")).unwrap();
        microprotocol_util::freeze_microspace(Some(&root.display().to_string()));
        reset();
        set_by_env_for_tests(true);
        assert!(!pending());
        assert_eq!(switching(), None, "nothing waits");
        let target = PathBuf::from("/agents/2026-12-03-140112+0800-notes.agent/conversation");
        request(target.clone());
        assert!(pending());
        events::test_record_on();
        assert_eq!(switching(), Some(0));
        let seen: Vec<String> = events::test_recorded().into_iter().filter(|l| l.contains(r#""type":"switch-requested""#)).collect();
        events::test_record_off();
        set_by_env_for_tests(false);
        assert_eq!(seen, [format!(r#"{{"type":"switch-requested","agent":"{}"}}"#, stamp_of(&target))]);
        assert!(!pending() && switching().is_none(), "once");
    }

    #[test]
    fn a_re_executed_switch_drops_the_launch_s_file_and_view() {
        let argv = strings(&["-p", "x", "--file", "a.md", "--view=editor", "--view", "viewer", "--file=b.md", "--model", "m",
                             "--", "--file", "kept"]);
        assert_eq!(argv_for_switch(&argv), strings(&["-p", "x", "--model", "m", "--", "--file", "kept"]));
        assert_eq!(argv_for_switch(&strings(&["--filed", "--views"])), strings(&["--filed", "--views"]), "only the options");
    }
}
