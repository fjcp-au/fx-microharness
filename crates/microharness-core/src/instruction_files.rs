//! The instruction and memory files every agent of a macrospace may write (`AGENTS.md`, `AGENTS.local.md`, `MEMORY.md`
//! and `MEMORY.local.md` of the user config and of the macrospace's config), and every other agent reads into its
//! prompt: one startup line naming the ones that changed since this microspace last started, so an edit nobody here made
//! shows. It is a mitigation, not a defence: an agent that writes one of these files can steer every agent that reads it
//! (cross-agent prompt injection is the known residual risk of the shared write grant).
//!
//! - **What is watched:** those files, and the prompt's rule files that live outside the microspace (`with_rules`), each under
//!   its real path.
//! - **What is compared:** a SHA-256 of each file's content (a link followed), kept per microspace in
//!   `$(user-state)/instruction-files/<slug>.json`, written by the harness itself, outside the sandbox's reach. The content,
//!   not the modification time: the same write grant lets a command put an old time back (`touch -r`), but not the old
//!   content back without undoing its edit.
//! - **What it misses:** an edit made and undone between two starts, one made after the session's start (it shows at the
//!   next start), and an edit this microspace's own agent or user made (they show too, once). It says a file changed, not
//!   whether the change is harmful.
//! - **The first start of a microspace** records the files and says nothing; a later one names each file made, changed or
//!   removed since the record, and records the new state.
//! - **The microspace's own files** are not watched: its agent and its user write those all the time.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// the files of one config folder that the shared write grant covers
const NAMES: [&str; 4] = ["AGENTS.md", "AGENTS.local.md", "MEMORY.md", "MEMORY.local.md"];

/// the watched files: `(what it is, path)` for the user config and, in a macrospace, its config folder
pub fn watched(user_config: &Path, macrospace_config: Option<&Path>) -> Vec<(&'static str, PathBuf)> {
    let mut out: Vec<(&'static str, PathBuf)> = NAMES.iter().map(|n| ("the user config's", user_config.join(n))).collect();
    if let Some(dir) = macrospace_config {
        out.extend(NAMES.iter().map(|n| ("the macrospace's", dir.join(n))));
    }
    out
}

/// `files` and the files the prompt's rules were read from (their real paths: the tree a link resolves to, not the names it was
/// reached by), except the microspace's own, which its agent and its user write all the time; each file once, under its real path
pub fn with_rules(mut files: Vec<(&'static str, PathBuf)>, rule_paths: &[PathBuf], microspace_root: &Path) -> Vec<(&'static str, PathBuf)> {
    let own = microprotocol_util::realpath(microspace_root);
    for path in rule_paths {
        let real = microprotocol_util::realpath(path);
        if real.starts_with(&own) || files.iter().any(|(_, f)| microprotocol_util::realpath(f) == real) {
            continue;
        }
        files.push(("a rule file of", real));
    }
    files
}

/// where a microspace's record lives
pub fn state_file(state_dir: &Path, microspace_root: &str) -> PathBuf {
    state_dir.join("instruction-files").join(format!("{}.json", microprotocol_util::locations::anonymous_slug(microspace_root)))
}

/// the prefix of a recorded fingerprint; a record from before it (modification times) has none and is not compared
const PREFIX: &str = "sha256:";

/// a file's content fingerprint, `sha256:` and the hex digest (read through the walk, so only a link it takes is
/// followed); none when it is not there, unreadable or behind a link it refuses
fn fingerprint(path: &Path) -> Option<String> {
    let bytes = microharness_convos::confined::read_file(path).ok()?;
    let hex: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{PREFIX}{hex}"))
}

/// Compare `files` with the record in `state` and record them as they are now; returns one line for what changed since
/// the record (made, changed or removed), none for a first start or when nothing did. A record that cannot be read or
/// written is no reason to stop: the comparison is then against nothing, or the next one will be.
pub fn changed_since_last_start(state: &Path, files: &[(&'static str, PathBuf)]) -> Option<String> {
    let before: Option<Map<String, Value>> = std::fs::read_to_string(state).ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|v| v.as_object().cloned());
    let now: Map<String, Value> = files.iter().filter_map(|(_, p)| Some((p.to_string_lossy().into_owned(), json!(fingerprint(p)?)))).collect();
    if let Some(dir) = state.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(state, Value::Object(now.clone()).to_string());
    let before = before?;
    let mut said: Vec<String> = Vec::new();
    for (whose, path) in files {
        let key = path.to_string_lossy().into_owned();
        let what = match (before.get(&key), now.get(&key)) {
            (None, Some(_)) => "made",
            (Some(_), None) => "removed",
            (Some(a), Some(b)) if a != b && a.as_str().is_some_and(|s| s.starts_with(PREFIX)) => "changed",
            _ => continue,
        };
        said.push(format!("{whose} {} ({what})", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
    }
    if said.is_empty() {
        return None;
    }
    Some(format!("instruction and memory files other agents may write changed since this microspace last started: {}; \
                  every agent reads them into its prompt, so check the edit is one you expect", said.join(", ")))
}

#[cfg(test)]
mod tests;
