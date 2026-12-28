//! The old YAML session logs, tidied at every start (fx-agents-arch's `docs/2026-12-06-conversation-records-design.md`,
//! "The migration"): the session log is lines of the plain logs now, and the YAML files left in `$(user-state)/` move
//! out of the way, then go after 30 days.
//!
//! - **Where it looks:** the top level of `$(user-state)/`, with no recursion; a folder (`audit/`, `archive/`, `logs/`)
//!   or a link is never entered or touched
//! - **What moves:** a `*.yaml` that starts with the session log's header, or with a `log-entry` document (an
//!   older writer's, from before the header), a `*.unversioned.yaml`, and `session-log.yaml`; by `rename` (its modification time kept) into `logs/fx-microharness/session-yaml/`
//! - **What stays:** a file written in the last 10 minutes (an older harness may still be writing it: a later start
//!   moves it), and one whose name is already in `session-yaml/`
//! - **What goes:** a file in `session-yaml/` last written over 30 days ago; the folder too, once it is empty
//! - **A failure** is a warning line in the log, never the start's error

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use microprotocol_util::sessionlog::{self, Level};
use serde_json::json;

/// the folder under the harness's log folder the old files move into
pub const FOLDER: &str = "session-yaml";
/// the start of an old session log (mitp's `sessionlog::HEADER`, deprecated, without its version line)
const HEADER: &[u8] = b"---\nformat: mica-session-log\n";
/// the start of an older one, from before the header: its first entry
const FIRST_ENTRY: &[u8] = b"---\nlog-entry:";
/// a file written more recently than this may still be an older harness's
const STILL_WRITTEN: Duration = Duration::from_secs(10 * 60);
/// a moved file last written longer ago than this is deleted
const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// what one tidy did: the names moved and deleted, and each failure with its path
#[derive(Debug, Default, PartialEq)]
pub struct Tidied {
    pub moved: Vec<String>,
    pub deleted: Vec<String>,
    pub failed: Vec<(PathBuf, String)>,
}

/// at every real start: the state dir's old files into the harness's log folder, and the old ones there deleted;
/// said in the log, never to the human
pub fn tidy() {
    let Ok(logs) = microprotocol_log::log_dir(crate::logging::PROGRAM) else { return };
    let tidied = tidy_in(&microprotocol_util::state_dir(), &logs.join(FOLDER), SystemTime::now());
    for (path, why) in &tidied.failed {
        sessionlog::log_at(Level::Warning, "session-yaml-failed", json!({"path": path, "error": why}));
    }
    if !tidied.moved.is_empty() || !tidied.deleted.is_empty() {
        sessionlog::log_at(Level::Info, "session-yaml", json!({"moved": tidied.moved.len(), "deleted": tidied.deleted.len()}));
    }
}

/// the tidy of `state`'s top level into `into`, as at `now`
pub fn tidy_in(state: &Path, into: &Path, now: SystemTime) -> Tidied {
    let mut tidied = Tidied::default();
    move_old(state, into, now, &mut tidied);
    delete_old(into, now, &mut tidied);
    tidied
}

fn move_old(state: &Path, into: &Path, now: SystemTime, tidied: &mut Tidied) {
    let Ok(entries) = std::fs::read_dir(state) else { return };
    let mut names: Vec<String> = entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok()).filter(|n| n.ends_with(".yaml")).collect();
    names.sort();
    for name in names {
        let from = state.join(&name);
        // a file another start has moved meanwhile is gone: skipped, as is one still being written
        let Ok(meta) = std::fs::symlink_metadata(&from) else { continue };
        if !meta.is_file() || written_within(&meta, now, STILL_WRITTEN) || !is_old_log(&name, &from) {
            continue;
        }
        let to = into.join(&name);
        if to.exists() {
            continue;
        }
        if let Err(e) = std::fs::create_dir_all(into) {
            tidied.failed.push((into.to_path_buf(), e.to_string()));
            return;
        }
        match std::fs::rename(&from, &to) {
            Ok(()) => tidied.moved.push(name),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tidied.failed.push((from, e.to_string())),
        }
    }
}

fn delete_old(into: &Path, now: SystemTime, tidied: &mut Tidied) {
    let Ok(entries) = std::fs::read_dir(into) else { return };
    let mut left = false;
    for entry in entries.flatten() {
        let path = entry.path();
        let old = entry.file_type().is_ok_and(|t| t.is_file())
            && std::fs::symlink_metadata(&path).is_ok_and(|m| !written_within(&m, now, KEPT_FOR));
        if !old {
            left = true;
            continue;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => tidied.deleted.push(entry.file_name().to_string_lossy().into_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                left = true;
                tidied.failed.push((path, e.to_string()));
            }
        }
    }
    if !left {
        let _ = std::fs::remove_dir(into); // another start may have put one in since: then it stays
    }
}

/// last written less than `within` before `now` (a time in the future counts as recent)
fn written_within(meta: &std::fs::Metadata, now: SystemTime, within: Duration) -> bool {
    meta.modified().map_or(true, |at| now.duration_since(at).map_or(true, |age| age < within))
}

/// an old session log by its name, or by its first lines
fn is_old_log(name: &str, path: &Path) -> bool {
    if name == "session-log.yaml" || name.ends_with(".unversioned.yaml") {
        return true;
    }
    let mut head = Vec::with_capacity(HEADER.len());
    std::fs::File::open(path).and_then(|f| f.take(HEADER.len() as u64).read_to_end(&mut head)).is_ok()
        && (head.starts_with(HEADER) || head.starts_with(FIRST_ENTRY))
}

#[cfg(test)]
mod tests;
