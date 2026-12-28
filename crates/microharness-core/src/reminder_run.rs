//! `fx-microharness reminder-run --package P --id X`: run one reminder's call without a session, for the macro
//! harness's tick. No core, no model, no conversation lock.
//!
//! - **Prints** one `ReminderRun` as JSON on stdout; the exit code is 0 when it printed one, 2 for a usage error, 1 when
//!   the reminder could not be read or has no call
//! - **No screen:** any gate ask ends the run as `needs_session` before anything runs (`call::run_without_screen`);
//!   the macro harness then schedules the line as today, and the session runs the call itself
//! - **The toolbox's record:** `reminders ran` once a run happened, then `reminders exit`; a `needs_session` run marks
//!   nothing, so the session's own run does. A `ran` that fails is logged (warn, `reminders`) and said on stderr; the
//!   run's result is still printed and the exit is still 0, as the call did run
//! - **The proxy:** the run's proxy allows no unlisted reads (D4 of the design): `web-reads` is forced to `block`
//! - **Output:** whole; `call_text` cuts each stream for the wake line, so `bytes_cut` stays 0

use microharness_config::config::{Fallible, Fatal};
use microprotocol::scheduled_prompt::ReminderRun;

use crate::tools::reminders::{self, call};
use crate::tools::netproxy;

pub const USAGE: &str = "usage: fx-microharness reminder-run --package PACKAGE --id ID";

pub const EXIT_USAGE: i32 = 2;

/// the command: `args` follow `reminder-run`
pub fn main(args: &[String]) -> Fallible<i32> {
    let Some((package, id)) = parse(args) else {
        eprintln!("{USAGE}");
        return Ok(EXIT_USAGE);
    };
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::load_config()?;
    point_at(std::path::Path::new(&package));
    crate::audit::refresh_who();
    microharness_events::audit::enable(); // the call is in the audit log, as `reminder: ID`
    netproxy::force_block();
    netproxy::launch(&microharness_config::config::cfg().toolbox.rules, &netproxy::core_rules());
    let run = run_one(std::path::Path::new(&package), &id);
    netproxy::stop();
    let Some((run, marked)) = run else {
        eprintln!("fx-microharness: error: {package} holds no reminder {id} with a call");
        return Ok(1);
    };
    if let Err(why) = marked {
        // the run happened and its result is printed; but its next due time did not move, so say so where it is read
        eprintln!("fx-microharness: warning: reminder {id} ran but could not be marked ran: {why}");
    }
    println!("{}", serde_json::to_string(&run).map_err(|e| Fatal::Message(e.to_string()))?);
    microharness_events::audit::flush_all_denials();
    Ok(0)
}

/// the current path is the package's `conversation/` folder, as every other caller sets it: `package()` finds the
/// package only from there, so with the package folder itself `reminders ran` and `exit` never ran (050654)
fn point_at(package: &std::path::Path) {
    let conversation = package.join(microprotocol_util::locations::PACKAGE_CONVERSATION_DIR);
    crate::conversation::set_current_path(conversation);
}

/// reminder `id` of `package`, run with no screen: None when it is missing or holds no call; a `needs_session` run
/// marks nothing, a real one is marked `ran` and then `exit`. The second is the `ran` mark's outcome
fn run_one(package: &std::path::Path, id: &str) -> Option<(ReminderRun, Result<(), String>)> {
    let reminder = call::read(package, id).filter(|r| r.call.is_some())?;
    let (done, _) = microharness_events::events::intercept(|| call::run_without_screen(&reminder));
    Some(match done {
        call::Done::NeedsSession => (ReminderRun { needs_session: true, ..ReminderRun::default() }, Ok(())),
        call::Done::Ran(run) => {
            let marked = reminders::ran_without_turn(Some(id.to_string()));
            reminders::mark_exit(id, call::recorded_exit(&run));
            (run, marked)
        }
    })
}

/// `--package P --id X`, in either order
fn parse(args: &[String]) -> Option<(String, String)> {
    let (mut package, mut id) = (None, None);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--package" => &mut package,
            "--id" => &mut id,
            _ => return None,
        };
        let value = it.next().filter(|v| !v.is_empty() && !v.starts_with("--"))?;
        if slot.replace(value.clone()).is_some() {
            return None;
        }
    }
    Some((package?, id?))
}

#[cfg(test)]
mod tests;
