//! The microbox's mail recipient, when its conversation is deleted.
//!
//! fx-macromail keeps the conversation new mail goes to in
//! `$/.microbox/config.local.toml` (`recipient`, by its stamp since
//! fx-macromail 0.9.0, and `nominated`). fx-macromail owns that file and its
//! lock, so MICA changes it only through the program: deleting the recipient
//! conversation drops it (`recipient --clear`). A rename changes nothing:
//! the stamp, the conversation's identity, stays the same.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microprotocol_util::{locations, sessionlog};
use serde_json::json;

use microharness_events::events::{self, Event, Severity, Voice};

/// the program, unless a test runs a stand-in
static PROGRAM: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn reset() {
    *PROGRAM.lock().expect("program lock") = None;
}

/// run `program` instead of `fx-macromail` (tests)
#[cfg(test)]
pub(crate) fn use_program(program: &Path) {
    *PROGRAM.lock().expect("program lock") = Some(program.to_path_buf());
}

/// the microbox's recipient and whether it is nominated: None with no
/// microbox, no local settings, or no recipient in them
fn recipient(root: &Path) -> Option<(String, bool)> {
    let text = std::fs::read_to_string(root.join(".microbox").join("config.local.toml")).ok()?;
    let table = text.parse::<toml::Table>().ok()?;
    let name = table.get("recipient")?.as_str()?.to_string();
    Some((name, table.get("nominated").and_then(toml::Value::as_bool).unwrap_or(false)))
}

/// the microspace root, when the microbox's recipient is `name` --- its
/// stamp, as fx-macromail stores it --- with whether it is nominated; None in an anonymous session, whose
/// conversations are not the folder's
fn recipient_is(name: &str) -> Option<(PathBuf, bool)> {
    if microharness_config::anonymous::active() {
        return None;
    }
    let root = PathBuf::from(locations::microspace_root());
    let (stored, nominated) = recipient(&root)?;
    let stamp = super::names::stamp_of(Path::new(name));
    (stamp.as_deref() == Some(stored.as_str())).then_some((root, nominated))
}

/// run `fx-macromail recipient <args> --microbox <root>`: the failure's text,
/// or None
fn macromail(args: &[&str], root: &Path) -> Option<String> {
    let program = PROGRAM.lock().expect("program lock").clone().unwrap_or_else(|| PathBuf::from("fx-macromail"));
    let outcome = std::process::Command::new(&program)
        .arg("recipient").args(args).arg("--microbox").arg(root)
        .stdin(std::process::Stdio::null())
        .output();
    match outcome {
        Ok(out) if out.status.success() => None,
        Ok(out) => Some(format!("{} ({})", String::from_utf8_lossy(&out.stderr).trim(), out.status)),
        Err(e) => Some(microprotocol_util::pyfmt::oserror(&e, None)),
    }
}

/// `stamp` (a conversation's directory name) was just deleted: if it was the
/// microbox's recipient, drop the recipient. A failure is a warning, never
/// fatal: mail passes over a gone conversation anyway
pub fn deleted(stamp: &str) {
    match clear_if_recipient(stamp) {
        None => {}
        Some(failure) => report(failure),
    }
}

/// the same, saying nothing: None when `stamp` was not the recipient, else
/// the outcome of `fx-macromail recipient --clear` (the failure's text, if any)
pub fn clear_if_recipient(stamp: &str) -> Option<Option<String>> {
    let (root, _) = recipient_is(stamp)?;
    let failure = macromail(&["--clear"], &root);
    sessionlog::log_at(sessionlog::Level::Warning, "mail-recipient-cleared", json!({"conversation": stamp, "error": failure}));
    Some(failure)
}

fn report(failure: Option<String>) {
    match failure {
        None => events::emit(Event::Notice { text: "[it was the mail recipient: mail follows as usual]".into(), voice: Voice::Harness,
                                             blank_after: false, separate: false, severity: Severity::Info }),
        Some(why) => events::emit(Event::Notice {
            text: format!("[it was the mail recipient, and `fx-macromail recipient --clear` failed: {why} --- mail passes over a \
                           deleted agent anyway]"),
            voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning }),
    }
}

#[cfg(test)]
pub(crate) mod tests;
