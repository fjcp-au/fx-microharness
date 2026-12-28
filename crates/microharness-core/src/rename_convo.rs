//! `fx-microharness --rename-agent TARGET NAME`: rename one inactive agent of the microspace the command
//! runs in, with no session, no config, no provider and no network, for a program (the macro harness) to
//! call (fx-microprotocol's `docs/rename-agent.md`, "The one-shot"). A live agent is renamed by its own
//! session (`rename::request`); this line never touches a conversation another session holds.
//!
//! It shares its parts with `/rename-agent`: `conversation::resolve` (the target) and the store's
//! `rename` (the slug, the taken-name check, the flock, the move, the typed name in `meta.json`). Only
//! the agents folder's own subdirectories are candidates, so an archived agent (`z_archive/`) is never
//! touched.
//!
//! Output: exit 0 and the new directory name on stdout; any other exit and the reason on stderr. Exit
//! codes: 0 renamed; 1 refused (a name taken, an empty slug, no such agent, an ambiguous target, an I/O
//! error); 2 a usage error; 3 locked, another live session holds the agent. Any other code is a refusal.

use microharness_config::config::Fallible;
use microharness_convos::store::RenameFailed;
use crate::conversation::{self, Unresolved};

pub const USAGE: &str = "usage: fx-microharness --rename-agent TARGET NAME";

/// the exit codes
pub const EXIT_REFUSED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_LOCKED: i32 = 3;

/// what a run came to: the new directory name for stdout, or the refusal for stderr, and the exit code
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub code: i32,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
}

fn refused(code: i32, message: String) -> Outcome {
    Outcome { code, stdout: None, stderr: Some(format!("fx-microharness: error: {message}")) }
}

/// rename `target` of this microspace's agents to `name`
pub fn rename(target: &str, name: &str) -> Outcome {
    let path = match conversation::resolve(target) {
        Ok(path) => path,
        Err(Unresolved::NotFound { .. }) => return refused(EXIT_REFUSED, format!("no agent matching '{target}'")),
        Err(Unresolved::Ambiguous { listed }) => {
            return refused(EXIT_REFUSED, format!("'{target}' matches {} agents: {}", listed.len(), listed.join(", ")));
        }
    };
    let was = conversation::file_name(&path);
    match conversation::store().rename(&path, name, None) {
        Ok(done) => Outcome { code: 0, stdout: Some(conversation::file_name(&done.path)), stderr: None },
        Err(failed) => {
            let (code, text) = match failed {
                RenameFailed::Empty { name } => (EXIT_REFUSED, format!("'{name}' slugifies to nothing")),
                RenameFailed::NoStamp => (EXIT_REFUSED, format!("{was} has no timestamp stamp")),
                RenameFailed::Taken { slug, by } => (EXIT_REFUSED, format!("the name '{slug}' is taken by {by}")),
                RenameFailed::FileAgent => (EXIT_REFUSED, format!("{was} is a file agent: its file names it")),
                RenameFailed::Exists(to) => (EXIT_REFUSED, format!("{to} already exists")),
                RenameFailed::Locked(holder) => (EXIT_LOCKED, format!("{was} is active in another window: {holder}")),
                RenameFailed::Io(e) => (EXIT_REFUSED, format!("rename of {was} failed: {}", microprotocol_util::pyfmt::oserror(&e, None))),
            };
            refused(code, text)
        }
    }
}

/// the command: `args` follow `--rename-agent`
pub fn main(args: &[String]) -> Fallible<i32> {
    let [target, name] = args else {
        eprintln!("{USAGE}");
        return Ok(EXIT_USAGE);
    };
    if target.is_empty() || target == "." || target.starts_with('-') {
        eprintln!("{USAGE}\nfx-microharness: error: '{target}' names no agent");
        return Ok(EXIT_USAGE);
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    let outcome = rename(target, name);
    if let Some(line) = &outcome.stdout {
        println!("{line}");
    }
    if let Some(line) = &outcome.stderr {
        eprintln!("{line}");
    }
    Ok(outcome.code)
}
