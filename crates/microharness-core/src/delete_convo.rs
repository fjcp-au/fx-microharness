//! `fx-microharness --delete-agent TARGET [--json]`: delete one agent of
//! the microspace the command runs in, with no session, no config, no provider
//! and no network, for a program (the macro harness) to call.
//!
//! It shares its parts with `/delete-agent`: `conversation::resolve` (the
//! target), `conversation::delete_dir` (the flock, the move to the Bin) and
//! `recipient::clear_if_recipient` (the mail recipient). Only the
//! agents folder's own subdirectories are candidates, so an archived
//! agent (`z_archive/`) is never touched.
//!
//! The agent goes to the Bin, so the Finder can put it back: one item per
//! run, so macOS always records where it came from.
//!
//! Output: exit 0 and one line on stdout saying what was deleted and where it
//! went (`bin` in JSON, null off macOS, where it is removed); any other
//! exit and one line on stderr saying why. With `--json` each line is one JSON
//! object. Exit codes: 0 deleted; 1 an I/O error; 2 a usage error; 3 no such
//! agent; 4 the target matches more than one; 5 a live session holds it.

use serde_json::{json, Value};

use microharness_config::config::Fallible;
use crate::conversation::{self, DeleteFailed, Unresolved};

pub const USAGE: &str = "usage: fx-microharness --delete-agent TARGET [--json]";

/// the exit codes
pub const EXIT_IO: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_FOUND: i32 = 3;
pub const EXIT_AMBIGUOUS: i32 = 4;
pub const EXIT_LOCKED: i32 = 5;

/// what a run came to: the line to print, and the exit code
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub code: i32,
    pub stdout: Option<String>,
    pub stderr: Vec<String>,
}

/// a refusal: its line (an object with `--json`) on stderr, and its exit code; `--archive-agent` shares it
pub(crate) fn failure(json: bool, code: i32, kind: &str, message: String, extra: Value) -> Outcome {
    let line = if json {
        let mut object = json!({"error": kind, "message": message});
        if let (Some(into), Some(from)) = (object.as_object_mut(), extra.as_object()) {
            into.extend(from.clone());
        }
        microprotocol_util::pyfmt::dumps(&object)
    } else {
        format!("fx-microharness: error: {message}")
    };
    Outcome { code, stdout: None, stderr: vec![line] }
}

/// delete `target` from this microspace's agents
pub fn delete(target: &str, json: bool) -> Outcome {
    let path = match conversation::resolve(target) {
        Ok(path) => path,
        Err(Unresolved::NotFound { .. }) => {
            return failure(json, EXIT_NOT_FOUND, "not-found", format!("no agent matching '{target}'"), Value::Null);
        }
        Err(Unresolved::Ambiguous { listed }) => {
            let message = format!("'{target}' matches {} agents: {}", listed.len(), listed.join(", "));
            return failure(json, EXIT_AMBIGUOUS, "ambiguous", message, json!({"matches": listed}));
        }
    };
    let name = conversation::file_name(&path);
    let doomed = crate::audit::doomed(&path);
    let bin = match conversation::delete_dir(&path) {
        Ok(bin) => {
            crate::audit::deleted(doomed, &crate::audit::one_shot_deleter());
            bin
        }
        Err(DeleteFailed::Locked(holder)) => {
            return failure(json, EXIT_LOCKED, "locked", format!("{name} is active in another window: {holder}"), json!({"conversation": name}));
        }
        Err(DeleteFailed::Io(e)) => {
            let message = format!("delete of {name} failed: {}", microprotocol_util::pyfmt::oserror(&e, None));
            return failure(json, EXIT_IO, "io", message, json!({"conversation": name}));
        }
    };
    let mut stderr = Vec::new();
    let recipient = conversation::recipient::clear_if_recipient(&name);
    if let Some(Some(why)) = &recipient {
        stderr.push(format!("fx-microharness: warning: {name} was the mail recipient, and `fx-macromail recipient --clear` failed: {why}"));
    }
    let cleared = matches!(recipient, Some(None));
    let stdout = if json {
        let bin = bin.as_ref().map(|p| p.to_string_lossy().into_owned());
        microprotocol_util::pyfmt::dumps(&json!({"deleted": name, "bin": bin, "mail_recipient_cleared": cleared}))
    } else {
        let what = if bin.is_some() { format!("moved {name} to the Bin") } else { format!("deleted {name}") };
        if cleared { format!("{what} (it was the mail recipient: cleared)") } else { what }
    };
    Outcome { code: 0, stdout: Some(stdout), stderr }
}

/// the command: `args` follow `--delete-agent`
pub fn main(args: &[String]) -> Fallible<i32> {
    let (target, json) = match args {
        [target] if target != "--json" => (target, false),
        [target, flag] if target != "--json" && flag == "--json" => (target, true),
        [flag, target] if flag == "--json" && target != "--json" => (target, true),
        _ => {
            eprintln!("{USAGE}");
            return Ok(EXIT_USAGE);
        }
    };
    if target.is_empty() || target == "." || target.starts_with('-') {
        eprintln!("{USAGE}\nfx-microharness: error: '{target}' names no agent");
        return Ok(EXIT_USAGE);
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    microharness_events::audit::enable(); // the one-shot writes the deletion to the audit log
    let outcome = delete(target, json);
    print(&outcome);
    Ok(outcome.code)
}

/// print an outcome: its line on stdout, its warnings or error on stderr
pub(crate) fn print(outcome: &Outcome) {
    if let Some(line) = &outcome.stdout {
        println!("{line}");
    }
    for line in &outcome.stderr {
        eprintln!("{line}");
    }
}
