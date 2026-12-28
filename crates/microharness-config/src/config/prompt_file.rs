//! The system prompt as a shipped file: `$(user-config)/SYSTEM-PROMPT.md`,
//! installed and checked exactly as tier 1's `microspace.toml` is
//! (docs/config-tiers-design.md, "Tier 1: shipped, installed, checked"):
//!
//! - its first line is a header carrying the release and the sha256 of the
//!   rest: `<!-- fx-microharness 1.NN.0 shipped system prompt, sha256 <hash>
//!   --- do not edit: put changes in SYSTEM-PROMPT.local.md -->`
//! - the binary holds the same file (`assets/SYSTEM-PROMPT.md`), as the
//!   reference the check compares against and the copy `--init user` writes
//! - the prompt MICA uses is the disk file's body, whenever there is one;
//!   missing, the binary's copy stands in
//! - at startup: edited (or no header), a warning, the edited file still
//!   used; missing, a warning; an unedited file of any version is current,
//!   since microskills ships it (041502). A warning, never a refusal
//!
//! `SYSTEM-PROMPT.local.md` beside it is the user's own additions, never
//! touched by a release; `conversation::rules` puts it right after this one.

use std::path::PathBuf;

use microprotocol_sandbox::config_tiers::sha256_hex;

use crate::config;

/// the system prompt's body, as this release ships it
pub const SHIPPED: &str = include_str!("../../assets/SYSTEM-PROMPT.md");

/// the installed file's name, in `$(user-config)/`
pub const FILE_NAME: &str = "SYSTEM-PROMPT.md";
/// the user's own additions, beside it
pub const LOCAL_FILE_NAME: &str = "SYSTEM-PROMPT.local.md";

const HEADER_START: &str = "<!-- fx-microharness ";
const HEADER_MIDDLE: &str = " shipped system prompt, sha256 ";
const HEADER_END: &str = " --- do not edit: put changes in SYSTEM-PROMPT.local.md -->";

/// `$(user-config)/SYSTEM-PROMPT.md`, a link into microskills; a process that runs from last known good reads it through the
/// reroute to last known good's microskills, so production's newer file can't stop it
pub fn path() -> PathBuf {
    crate::install::defaults_file(crate::install::root(), &microprotocol_util::home_dir(), || config::config_dir().join(FILE_NAME))
}

/// `$(user-config)/SYSTEM-PROMPT.local.md`
pub fn local_path() -> PathBuf {
    config::config_dir().join(LOCAL_FILE_NAME)
}

/// the header line (no newline) for `body`
pub fn header(version: &str, body: &str) -> String {
    format!("{HEADER_START}{version}{HEADER_MIDDLE}{}{HEADER_END}", sha256_hex(body))
}

/// the file as this release installs it: the header line, then the body
pub fn shipped_file() -> String {
    format!("{}\n{SHIPPED}", header(crate::VERSION, SHIPPED))
}

/// the include lines that end the shipped body (from its first `@include` line outside a code fence): what a file from before the
/// includes gets appended, and what a test's own folders replace parts of
pub fn include_block() -> &'static str {
    let mut fenced = false;
    let mut at = 0;
    for line in SHIPPED.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
        } else if !fenced && line.starts_with("@include ") {
            return &SHIPPED[at..];
        }
        at += line.len();
    }
    ""
}

/// the file split at its header: (version, hash, body), if it has one; what
/// follows the hash is not checked, so the wording after it may change
fn split_header(text: &str) -> Option<(String, String, &str)> {
    let (first, body) = text.split_once('\n').unwrap_or((text, ""));
    let rest = first.trim_end_matches('\r').strip_prefix(HEADER_START)?;
    let (version, rest) = rest.split_once(HEADER_MIDDLE)?;
    let hash = rest.split(' ').next().unwrap_or("");
    let valid = !version.is_empty() && !version.contains(' ')
        && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
    valid.then(|| (version.to_string(), hash.to_string(), body))
}

/// what the startup check found the file to be
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// an unedited shipped file of any version (its body matches its header's hash)
    Current,
    /// no file: the binary's copy stands in
    Missing,
    /// changed since it was installed, or with no header
    Edited,
}

/// the file's text checked: its state, and the body to use
pub fn check(text: Option<&str>) -> (State, String) {
    let Some(text) = text else { return (State::Missing, SHIPPED.to_string()) };
    match split_header(text) {
        Some((_, hash, body)) if sha256_hex(body) == hash => (State::Current, body.to_string()),
        Some((_, _, body)) => (State::Edited, body.to_string()),
        None => (State::Edited, text.to_string()),
    }
}

/// the disk file read and checked
pub fn load() -> (State, String) {
    check(std::fs::read_to_string(path()).ok().as_deref())
}

/// the startup warning for the file's state (None when it is current)
pub fn warning(state: &State) -> Option<String> {
    warning_in(state, crate::install::root())
}

/// `warning` for a process that runs from `root` (last known good), or from production when none
pub fn warning_in(state: &State, root: Option<&std::path::Path>) -> Option<String> {
    let file = path();
    let file = file.display();
    match state {
        State::Current => None,
        State::Missing => Some(format!("{file} is missing: this agent runs on the system prompt built into \
                                        fx-microharness --- {}", crate::install::reinstall_advice(root))),
        State::Edited => Some(format!("{file} differs from the shipped system prompt, and this agent uses it as it \
                                       is: move your changes into {}, then {} to restore it", local_path().display(),
                                      crate::install::reinstall_advice(root))),
    }
}

#[cfg(test)]
mod tests;
