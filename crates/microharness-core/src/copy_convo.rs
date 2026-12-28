//! `fx-microharness --new-agent-from-copy PATH`: make a copied package an agent of its own, with no session, no
//! config, no provider and no network, for a program (the macro harness, on its `new-agent-from-copy` request) to
//! call (fx-agents-arch `docs/2026-12-02-panel-drag-and-filter-design.md`, "The wire: `new-agent-from-copy`").
//!
//! - **PATH** is the package folder, from the microspace root or absolute; it must be a live package of the
//!   microspace the command runs in
//! - **The work** is the store's `new_agent_from_copy`: a new stamp in `agent.json` and `conversation/meta.json`,
//!   the core's session (`claude-session`) deleted, any copied lock record removed
//! - **Never a held package:** one another session holds is refused, untouched
//!
//! Output: exit 0 and the new stamp on stdout; any other exit and the reason on stderr. Exit codes: 0 made; 1
//! refused (no live package there, an I/O error); 2 a usage error; 3 locked, another live session holds it. Any
//! other code is a refusal.

use std::path::PathBuf;

use microharness_config::config::Fallible;
use microharness_convos::store::CopyFailed;

use crate::conversation;
use crate::rename_convo::Outcome;

pub const USAGE: &str = "usage: fx-microharness --new-agent-from-copy PATH";

/// the exit codes
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_LOCKED: i32 = 3;

fn refused(code: i32, message: String) -> Outcome {
    Outcome { code, stdout: None, stderr: Some(format!("fx-microharness: error: {message}")) }
}

/// make the package at `path` (from the microspace root, or absolute) an agent of its own
pub fn make(path: &str) -> Outcome {
    let package = PathBuf::from(microprotocol_util::locations::microspace_root()).join(path);
    match conversation::store().new_agent_from_copy(&package, conversation::no_stamp_taken) {
        Ok(stamp) => Outcome { code: 0, stdout: Some(stamp), stderr: None },
        Err(CopyFailed::NotAPackage) => refused(EXIT_REFUSED, format!("{path} is no agent package of this microspace")),
        Err(CopyFailed::Locked(holder)) => refused(EXIT_LOCKED, format!("{path} is active in another window: {holder}")),
        Err(CopyFailed::Io(e)) => {
            refused(EXIT_REFUSED, format!("{path} could not be made a new agent: {}", microprotocol_util::pyfmt::oserror(&e, None)))
        }
    }
}

/// the command: `args` follow `--new-agent-from-copy`
pub fn main(args: &[String]) -> Fallible<i32> {
    let [path] = args else {
        eprintln!("{USAGE}");
        return Ok(EXIT_USAGE);
    };
    if path.is_empty() || path.starts_with('-') {
        eprintln!("{USAGE}\nfx-microharness: error: '{path}' names no package");
        return Ok(EXIT_USAGE);
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    let outcome = make(path);
    if let Some(line) = &outcome.stdout {
        println!("{line}");
    }
    if let Some(line) = &outcome.stderr {
        eprintln!("{line}");
    }
    Ok(outcome.code)
}
