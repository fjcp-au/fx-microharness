//! `fx-microharness --archive-agent TARGET [--by WHO] [--json]`: archive one agent of the microspace the
//! command runs in, with no session, no config, no provider and no network, for a program (the macro harness)
//! to call, as `--delete-agent` is.
//!
//! - **The move:** `Store::archive_then` takes the agent's lock, moves it into the `z_archive/` beside it and
//!   deletes its tmp folder
//! - **The mark:** with the lock still held, it writes `archived` (`at`, `by`) into the moved `meta.json` and
//!   removes `ended`; nothing is written when the move is refused
//! - **After:** the audit entry (`agent`, `archived`, with `by` and `segments`), and the mail recipient is
//!   cleared when it named this agent
//! - **`by`:** who asked; by default `--delete-agent`'s, the agent whose shell ran it, else `client`, so it never
//!   claims more than it knows; the macro harness passes the human's marker for its menu and `auto` for its timer
//!
//! Output and exit codes are `--delete-agent`'s: exit 0 and one line on stdout; any other exit and one line on
//! stderr. 1 an I/O error; 2 a usage error; 3 no such agent (an archived one included); 4 the target matches
//! more than one; 5 a live session holds it.

use std::path::Path;

use serde_json::{json, Value};

use microharness_config::config::Fallible;
use microharness_convos::store::ArchiveFailed;
use microprotocol::packages::Archived;
use crate::conversation::{self, names, Unresolved};
use crate::delete_convo::{failure, Outcome, EXIT_AMBIGUOUS, EXIT_IO, EXIT_LOCKED, EXIT_NOT_FOUND, EXIT_USAGE};

pub const USAGE: &str = "usage: fx-microharness --archive-agent TARGET [--by WHO] [--json]";

/// where the agent whose conversation is `to` is, from the microspace root: its package (`z_archive/fox.agent`),
/// or an old agent's folder; `--sweep-archive` names them so too
pub(crate) fn from_root(to: &Path) -> String {
    let place = names::package_of(to).unwrap_or(to);
    let root = microprotocol_util::locations::microspace_root();
    let below = place.strip_prefix(&root).unwrap_or(place);
    below.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// archive `target`, of this microspace's agents, as asked by `by`
pub fn archive(target: &str, by: &str, json: bool) -> Outcome {
    // 150222: an agent in `agents/` or the root is found by its folder name with no walk of the microspace
    // (a walk is about a second here, and each retire of an item's agents ran one per agent)
    let direct = conversation::store().package_named(target).map(Ok);
    let path = match direct.unwrap_or_else(|| conversation::resolve(target)) {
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
    let leaving = crate::audit::doomed(&path);
    let mark = Archived { at: microprotocol_util::clock::LocalTime::now().iso_seconds(), by: Some(by.to_string()), ..Default::default() };
    let mut marked = Ok(());
    let moved = conversation::store().archive_then_once(&path, |moved| {
        marked = conversation::meta::Meta::update(moved, |m| {
            m.set_archived(Some(&mark));
            m.set_ended(None);
        });
    });
    let to = match moved {
        Ok(to) => to,
        Err(ArchiveFailed::Locked(_)) => {
            let message = format!("{name} is active in another window: {}", conversation::holder_text(&path));
            return failure(json, EXIT_LOCKED, "locked", message, json!({"conversation": name}));
        }
        Err(ArchiveFailed::NotAConversation) => {
            return failure(json, EXIT_NOT_FOUND, "not-found", format!("{name} is no agent that can be archived"), json!({"conversation": name}));
        }
        Err(ArchiveFailed::Exists(there)) => {
            let message = format!("archive of {name} refused: {} is there already", there.display());
            return failure(json, EXIT_IO, "io", message, json!({"conversation": name}));
        }
        Err(ArchiveFailed::Io(e)) => {
            let message = format!("archive of {name} failed: {}", microprotocol_util::pyfmt::oserror(&e, None));
            return failure(json, EXIT_IO, "io", message, json!({"conversation": name}));
        }
    };
    crate::audit::archived(leaving, by);
    let mut stderr = Vec::new();
    if let Err(e) = marked {
        stderr.push(format!("fx-microharness: warning: {name} is archived, but its archived mark was not written, so no sweep \
                             deletes it: {}", microprotocol_util::pyfmt::oserror(&e, None)));
    }
    let recipient = conversation::recipient::clear_if_recipient(&name);
    if let Some(Some(why)) = &recipient {
        stderr.push(format!("fx-microharness: warning: {name} was the mail recipient, and `fx-macromail recipient --clear` failed: {why}"));
    }
    let cleared = matches!(recipient, Some(None));
    let at = from_root(&to);
    let stdout = if json {
        microprotocol_util::pyfmt::dumps(&json!({"conversation": name, "archived": at, "mail_recipient_cleared": cleared}))
    } else if cleared {
        format!("archived {name} to {at} (it was the mail recipient: cleared)")
    } else {
        format!("archived {name} to {at}")
    };
    Outcome { code: 0, stdout: Some(stdout), stderr }
}

/// the flags: the target, who asked (when `--by` says), and whether to print an object; a `--by` with no value,
/// an empty one or a flag after it is a usage error
fn parse(args: &[String]) -> Option<(String, Option<String>, bool)> {
    let (mut target, mut by, mut json) = (None, None, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--by" => by = Some(it.next().filter(|b| !b.is_empty() && !b.starts_with('-'))?.clone()),
            "--json" => json = true,
            a if a.starts_with('-') || target.is_some() => return None,
            a => target = Some(a.to_string()),
        }
    }
    Some((target?, by, json))
}

/// the command: `args` follow `--archive-agent`
pub fn main(args: &[String]) -> Fallible<i32> {
    let Some((target, by, json)) = parse(args) else {
        eprintln!("{USAGE}");
        return Ok(EXIT_USAGE);
    };
    if target.is_empty() || target == "." {
        eprintln!("{USAGE}\nfx-microharness: error: '{target}' names no agent");
        return Ok(EXIT_USAGE);
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    microharness_events::audit::enable(); // the one-shot writes the archive to the audit log
    let by = by.unwrap_or_else(crate::audit::one_shot_deleter);
    let outcome = archive(&target, &by, json);
    crate::delete_convo::print(&outcome);
    Ok(outcome.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_flags_parse_in_any_order_and_by_is_left_to_the_default_unless_given() {
        assert_eq!(parse(&args(&["fox"])), Some(("fox".into(), None, false)));
        assert_eq!(parse(&args(&["--json", "fox", "--by", "auto"])), Some(("fox".into(), Some("auto".into()), true)));
        assert_eq!(parse(&args(&["--by", "arch/comms", "fox"])), Some(("fox".into(), Some("arch/comms".into()), false)));
        for bad in [&[][..], &["fox", "owl"], &["--by"], &["fox", "--by"], &["--bogus", "fox"], &["--json"],
                    &["fox", "--by", "--json"], &["fox", "--by", ""]] {
            assert_eq!(parse(&args(bad)), None, "{bad:?}");
        }
    }
}
