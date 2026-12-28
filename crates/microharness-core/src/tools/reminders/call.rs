//! A reminder that holds a tool call instead of a prompt (fx-agents-arch's
//! `docs/designs/2026-12-08-100857-reminder-runs-script-design.md`, "The short-lived run (miha)" and "In the session"):
//! at each due time the call runs with no model, and the agent gets a turn only when the run isn't quiet.
//!
//! - **One run:** `execute` makes the call plain (`dispatch::normalise`) and runs it through the live dispatch and its
//!   approval gate, as the agent's own call goes. A `run-shell` call gets a fresh sandboxed shell (D3) and the reminder's
//!   timeout; a script keeps the timeout its own front matter gives
//! - **Two places:** `fx-microharness reminder-run` (`crate::reminder_run`, no session and no screen) and the session's
//!   own prompt loop (`in_session`, for a call that needs the human's y/N: D2)
//! - **No screen:** in `reminder-run` any ask of the gate declines at once and sets `ASKED`, so the run ends as "needs a
//!   session" before anything ran
//! - **Audit:** the call's entry carries `reminder: ID` as its call id
//! - **The turn:** `microprotocol::scheduled_prompt::call_text` makes the wake line; `ReminderRun::wakes` is the rule

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use microprotocol::scheduled_prompt::{call_text, ReminderRun, ScheduledPrompt, HARNESS_FEATURE_REMINDER_CALLS};
use serde_json::{json, Value};

use crate::audit::{self, Outcome, Ran};
use crate::tools::dispatch::{self, Fail};
use crate::tools::{self, shells};

#[cfg(test)]
mod tests;

/// the feature maha offers beside `reminders`, and the toolbox lists in `--features`
pub const FEATURE: &str = HARNESS_FEATURE_REMINDER_CALLS;

/// the keys of a stored `run-shell` call that never reach the run: the reminder's `timeout` is the one, each run has a
/// fresh shell (D3), and its output is wanted whole
const SHELL_KEYS_DROPPED: [&str; 7] = ["timeout", "shell", "name", "resume", "filter", "head", "tail"];

/// a `reminder-run` has no screen: every ask of the gate is declined, and says so in `ASKED`
static NO_SCREEN: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);

/// the gate's answer while no screen is there (None: there is one): declined, and noted, so nothing runs
pub(crate) fn refuse_ask() -> Option<(bool, String)> {
    NO_SCREEN.load(Ordering::SeqCst).then(|| {
        ASKED.store(true, Ordering::SeqCst);
        (false, "needs a session".to_string())
    })
}

/// how a run ended: it ran (quiet or not), or a gate asked and nothing ran
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Ran(ReminderRun),
    NeedsSession,
}

/// reminder `id` of the package at `package`, as `reminders.json` holds it (None: no such file, no such id, or one
/// that does not read)
pub fn read(package: &Path, id: &str) -> Option<ScheduledPrompt> {
    let text = std::fs::read_to_string(package.join("reminders.json")).ok()?;
    let file: Value = serde_json::from_str(&text).ok()?;
    file.get("reminders")?.as_array()?.iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(id))
        .and_then(|r| serde_json::from_value(r.clone()).ok())
}

/// a run that never got a result: its exit is `-1`, and the why is its stderr
pub fn failed(why: impl Into<String>) -> ReminderRun {
    ReminderRun { exit: -1, stderr: why.into(), ..ReminderRun::default() }
}

/// the exit code `reminders exit` records: `-1` for a run killed at its timeout
pub fn recorded_exit(run: &ReminderRun) -> i32 {
    if run.timed_out { -1 } else { run.exit }
}

/// `execute` with no screen: any ask of the gate ends it as `NeedsSession`, with nothing run
pub fn run_without_screen(reminder: &ScheduledPrompt) -> Done {
    ASKED.store(false, Ordering::SeqCst);
    NO_SCREEN.store(true, Ordering::SeqCst);
    let done = execute(reminder);
    NO_SCREEN.store(false, Ordering::SeqCst);
    if ASKED.swap(false, Ordering::SeqCst) { Done::NeedsSession } else { done }
}

/// one run of the reminder's call, through the live dispatch and gate; the audit entry written
pub fn execute(reminder: &ScheduledPrompt) -> Done {
    let Some(call) = &reminder.call else { return Done::Ran(failed("the reminder holds no call")) };
    let timeout = reminder.timeout_secs();
    let Value::Object(mut args) = call.args.clone() else { return Done::Ran(failed("the call's args are not an object")) };
    // a missing or odd `unsandboxed` is sandboxed: the stored call never widens what the live call would get
    let unsandboxed = args.get("unsandboxed") == Some(&Value::Bool(true));
    args.remove("unsandboxed");
    if unsandboxed {
        args.insert("unsandboxed".into(), Value::Bool(true));
    }
    if call.tool == "run-shell" {
        for key in SHELL_KEYS_DROPPED {
            args.remove(key);
        }
    } else if !dispatch::is_script_tool(&call.tool) {
        return Done::Ran(failed(format!("error: no script tool named {}: a reminder's call is run-shell or a curated script", call.tool)));
    }
    let normal = match dispatch::normalise(&call.tool, &args) {
        Ok(normal) => normal,
        Err(refusal) => return Done::Ran(failed(refusal)),
    };
    // a Chrome tool asks on every call and takes no pass: with no screen it is the session's
    if NO_SCREEN.load(Ordering::SeqCst) && microprotocol_sandbox::scripts::NO_PASS_SCRIPTS.contains(&normal.tool.as_str()) {
        return Done::NeedsSession;
    }
    let started = crate::wall_instant::WallInstant::now();
    let result = if normal.tool == "run-shell" {
        let command = microprotocol::arg_str(&normal.args, "command");
        tools::run_shell(&command, timeout as i64, !normal.unsandboxed, None, None, None).map_err(Fail::from)
    } else {
        dispatch::run_normal(None, &normal)
    };
    if NO_SCREEN.load(Ordering::SeqCst) && ASKED.load(Ordering::SeqCst) {
        return Done::NeedsSession; // asked, so declined: nothing ran, and no entry is written
    }
    let (run, outcome) = match result {
        Ok(output) => {
            let text = output.text();
            let outcome = if tools::is_declined(&text) { Outcome::Declined } else { Outcome::Ok };
            (parse_run(&text), outcome)
        }
        Err(Fail::Interrupted) => (failed("interrupted"), Outcome::Interrupted),
        Err(Fail::BadArgument(why)) => (failed(why), Outcome::Error),
    };
    let outcome = if outcome == Outcome::Ok && recorded_exit(&run) != 0 { Outcome::Error } else { outcome };
    let exit_code = (normal.tool == "run-shell" && !run.timed_out && outcome != Outcome::Declined).then_some(i64::from(run.exit));
    audit::record_tool_call(&normal.tool, &json!(format!("reminder: {}", reminder.id)), &normal.args, !normal.unsandboxed,
                            Ran { outcome, started, exit_code, direct: false });
    Done::Ran(run)
}

/// a call's result text as what the run left. A `run-shell` result has its `cwd:` and `exit code:` rows, then the
/// `--- stdout ---` and `--- stderr ---` sections; an `error:` is a run that never got one (a timeout names itself);
/// a declined call is a failed one; any other text is a script's output, which exited 0
pub fn parse_run(text: &str) -> ReminderRun {
    let text = text.trim_end();
    // a quiet script's placeholder is no output
    let text = if text == "(no output)" { "" } else { text };
    if tools::is_declined(text) {
        return failed(text);
    }
    if text.starts_with("error:") {
        let timed_out = text.contains("timed out");
        let exit = if timed_out { -1 } else { exit_in_error(text).unwrap_or(-1) };
        return ReminderRun { exit, stderr: text.to_string(), timed_out, ..ReminderRun::default() };
    }
    let lines: Vec<&str> = text.lines().collect();
    if let Some(rows) = shells::one_shot_rows(&lines) {
        let exit = audit::exit_code_of(text).and_then(|code| i32::try_from(code).ok()).unwrap_or(-1);
        let (mut stdout, mut stderr): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        let mut into_stderr = None;
        for line in &lines[rows..] {
            match *line {
                "--- stdout ---" if into_stderr.is_none() => into_stderr = Some(false),
                "--- stderr ---" => into_stderr = Some(true),
                l if l.starts_with("working directory is now ") || l.starts_with(tools::DOLLAR_SLASH_HINT_START) => {}
                l => match into_stderr {
                    Some(true) => stderr.push(l),
                    Some(false) => stdout.push(l),
                    None => {}
                },
            }
        }
        return ReminderRun { exit, stdout: stdout.join("\n"), stderr: stderr.join("\n"), ..ReminderRun::default() };
    }
    ReminderRun { stdout: text.to_string(), ..ReminderRun::default() }
}

/// the `N` of an `(exit N)` in an error text, when it has one
fn exit_in_error(text: &str) -> Option<i32> {
    let rest = &text[text.find("(exit ")? + "(exit ".len()..];
    rest[..rest.find(')')?].trim().parse().ok()
}

// --- in the session (D2) ----------------------------------------------------------------------

/// what the prompt loop does with a reminder's line
#[derive(Debug, PartialEq, Eq)]
pub enum InSession {
    /// no call: the line is a prompt, as before
    NotACall,
    /// the call ran quietly (or its tick piled up behind a run): no turn
    Quiet,
    /// the call needs the agent: this is the turn's line
    Wake(String),
}

/// the line of each reminder that arrived, and when: a line that came while its own call ran is a pile-up
static ARRIVALS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// the last in-session run: the reminder, when it started and when it ended
static LAST_RUN: Mutex<Option<(String, Instant, Instant)>> = Mutex::new(None);

/// reminder `id`'s line arrived now
pub(crate) fn arrival(id: &str) {
    ARRIVALS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(id.to_string(), Instant::now());
}

/// whether the line of reminder `id` taken now arrived while that reminder's last call was running: its tick was
/// said again before the run ended, so it is marked ran and not run
fn piled_up(id: &str) -> bool {
    let at = ARRIVALS.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.remove(id));
    let last = LAST_RUN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    matches!((at, last), (Some(at), Some((last, started, ended))) if last == id && started <= at && at <= ended)
}

/// a reminder's line that the prompt loop has taken: when its reminder holds a call, run it here (the gate asks as it
/// does for the agent's own call), before any model turn. `ran` is marked as the call starts and `exit` when it ends
pub fn in_session(id: &str) -> InSession {
    let Some(package) = crate::conversation::package() else { return InSession::NotACall };
    let Some(reminder) = read(&package, id).filter(|r| r.call.is_some()) else { return InSession::NotACall };
    if piled_up(id) {
        let _ = super::ran_without_turn(Some(id.to_string()));
        return InSession::Quiet;
    }
    let started = Instant::now();
    let _ = super::ran_without_turn(Some(id.to_string())); // `ran`, as the call starts
    let run = match execute(&reminder) {
        Done::Ran(run) => run,
        Done::NeedsSession => failed("needs approval"), // never in a session, which has a screen
    };
    *LAST_RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some((id.to_string(), started, Instant::now()));
    super::mark_exit(id, recorded_exit(&run));
    if run.wakes() { InSession::Wake(call_text(&reminder, &run)) } else { InSession::Quiet }
}

/// forget the arrivals and the last run (a test's, or a switch of package)
pub fn forget() {
    *ARRIVALS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *LAST_RUN.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
