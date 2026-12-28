//! The newest usage figures, on disk: `$(user-state)/usage-limits.json` holds the
//! active Claude account's, one entry per `source` (the `usage-limits` event as
//! mitp's `UsageLimits` serialises it); each other account's last figures are in
//! `usage-limits-<name>.json` beside it. Every MICA writes them, so a write
//! takes the state folder's lock, picks the file by the figures' `account`
//! against the active one in `claude-accounts.json`, reads it and keeps
//! whichever figures are newer by `observed_at`, then replaces it atomically (a
//! temporary file, then a rename). Newer figures with no status (the usage
//! endpoint's, windows only) are merged in: the entry's status, limiting window
//! and overage stay while their reset is ahead (`merged`). The account commands take the same lock
//! (`with_lock`) to switch accounts. A failed write is a warning, once a
//! session, and never stops anything.

use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use microprotocol::ui_events::UsageLimits;
use microprotocol_util::claude_accounts;
use serde_json::{Map, Value};

use microharness_events::events::{self, Event, Severity, Voice};

pub const FILE_NAME: &str = "usage-limits.json";

/// the lock file in the state folder, shared by the usage files and `claude-accounts.json`
pub const LOCK_NAME: &str = "usage-limits.lock";

/// run `f` holding the exclusive lock of the state folder `state` (the usage files and the accounts file are
/// read and changed only under it); it waits for another holder, and the lock is released when `f` is done.
/// Not re-entrant: `f` must not take it again
pub fn with_lock<T>(state: &Path, f: impl FnOnce() -> T) -> io::Result<T> {
    std::fs::create_dir_all(state)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(state.join(LOCK_NAME))?;
    loop {
        // SAFETY: flock on a descriptor this function owns
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            break;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    let out = f();
    drop(file); // closing the descriptor releases the lock
    Ok(out)
}

/// the file in `state` that holds the figures of `account` given the `active` one: `usage-limits.json` for the
/// active account, else the account's own; None for an invalid name
pub fn file_for(state: &Path, active: &str, account: &str) -> Option<PathBuf> {
    if account == active {
        return Some(state.join(FILE_NAME));
    }
    claude_accounts::usage_file_for(state, account)
}

/// the file every MICA on the account shares
pub fn path() -> PathBuf {
    microprotocol_util::locations::state_dir().join(FILE_NAME)
}

/// the file's entries by source: none when it is missing (a session starts
/// only on a file `check` passes)
pub fn read(path: &Path) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(path) else { return Map::new() };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(entries)) => entries,
        _ => Map::new(),
    }
}

/// whether the file at `path` can be read in the current format: it is missing,
/// or every entry is a source's `UsageLimits`; else why not
pub fn check(path: &Path) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{FILE_NAME} cannot be read: {e}")),
    };
    let Ok(Value::Object(entries)) = serde_json::from_str::<Value>(&text) else {
        return Err(format!("{FILE_NAME} is not a JSON object of usage figures by source"));
    };
    for (source, entry) in entries {
        serde_json::from_value::<UsageLimits>(entry).map_err(|e| format!("{FILE_NAME} entry {source:?} is not usage figures: {e}"))?;
    }
    Ok(())
}

fn observed_at(entry: &Value) -> Option<i64> {
    entry.get("observed_at").and_then(Value::as_i64)
}

/// `limits` as they go into the file over `held`, the source's entry there (225916). Figures with a status (a
/// turn's) replace it whole. Figures with none (the usage endpoint's: windows only) keep `held`'s status,
/// reset and limiting window while that reset is ahead of them, its overage while the overage's reset (else
/// the entry's) is, and each window's status while that window's reset is; so a `rejected` the readers
/// (`claude_account::limited_until` and the rest) go by is not wiped by a fetch before its reset
fn merged(limits: &UsageLimits, held: Option<UsageLimits>) -> UsageLimits {
    let mut out = limits.clone();
    let Some(held) = held.filter(|_| limits.status.is_none()) else { return out };
    let ahead = |at: Option<i64>| at.is_some_and(|at| at > limits.observed_at);
    if ahead(held.resets_at) {
        out.status = held.status;
        out.resets_at = held.resets_at;
        out.limiting_window = held.limiting_window;
    }
    if out.overage.is_none() && ahead(held.overage.as_ref().and_then(|o| o.resets_at).or(held.resets_at)) {
        out.overage = held.overage;
    }
    for window in out.windows.iter_mut().filter(|w| w.status.is_none()) {
        if let Some(kept) = held.windows.iter().find(|h| h.name == window.name && ahead(h.resets_at)) {
            window.status = kept.status.clone();
        }
    }
    out
}

/// put `limits` into the file at `path`, unless it holds newer figures of the
/// same source: whether they went in. Figures with no status are merged into the
/// entry (`merged`); other sources' entries are kept as they are
pub fn write(path: &Path, limits: &UsageLimits) -> io::Result<bool> {
    write_merged(path, limits).map(|written| written.is_some())
}

/// `write`, giving the figures as they went into the file (merged), or None when newer ones are held
pub fn write_merged(path: &Path, limits: &UsageLimits) -> io::Result<Option<UsageLimits>> {
    let mut entries = read(path);
    if entries.get(&limits.source).and_then(observed_at).is_some_and(|kept| kept > limits.observed_at) {
        return Ok(None);
    }
    let held = entries.get(&limits.source).and_then(|e| serde_json::from_value::<UsageLimits>(e.clone()).ok());
    let limits = merged(limits, held);
    entries.insert(limits.source.clone(), serde_json::to_value(&limits).map_err(io::Error::other)?);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_file_name(format!(".{FILE_NAME}.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(&Value::Object(entries)).map_err(io::Error::other)? + "\n";
    std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(Some(limits))
}

/// put `limits` where their account's figures go in the state folder `state` (see `file_for`), under the lock:
/// whether they went in. The record is read strictly: a damaged one must not
/// make the active account look like `default` (its figures would go to the
/// wrong file), so the active account is taken from the record's own `active`
/// entry when that can still be read, and else nothing is written (an error
/// the caller warns about)
pub fn keep_in(state: &Path, limits: &UsageLimits) -> io::Result<bool> {
    kept_in(state, limits).map(|written| written.is_some())
}

/// `keep_in`, giving the figures as they went into their account's file (merged), or None when nothing went in
pub fn kept_in(state: &Path, limits: &UsageLimits) -> io::Result<Option<UsageLimits>> {
    let account = limits.account.as_deref().unwrap_or(claude_accounts::DEFAULT_ACCOUNT);
    let record = state.join(claude_accounts::FILE_NAME);
    with_lock(state, || {
        let active = match claude_accounts::try_read_from(&record) {
            Ok(Some(accounts)) => accounts.active,
            Ok(None) => claude_accounts::DEFAULT_ACCOUNT.to_string(),
            Err(why) => salvaged_active(&record).ok_or_else(|| io::Error::other(format!("the accounts record is damaged ({why}), so the figures' file is unknown")))?,
        };
        match file_for(state, &active, account) {
            Some(file) => write_merged(&file, limits),
            None => Ok(None),
        }
    })?
}

/// the `active` entry of a damaged record, when the file is still a JSON object that has one
fn salvaged_active(record: &Path) -> Option<String> {
    let value = serde_json::from_str::<Value>(&std::fs::read_to_string(record).ok()?).ok()?;
    value.get("active")?.as_str().filter(|name| claude_accounts::is_valid_name(name)).map(str::to_string)
}

static WARNED: AtomicBool = AtomicBool::new(false);

/// write the figures MICA now keeps to the shared file: them as they went in (merged with the file's entry),
/// or None when nothing went in (newer figures held, an invalid account, a failure, which warns once)
pub fn keep(limits: &UsageLimits) -> Option<UsageLimits> {
    let path = target()?;
    let state = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    kept_in(&state, limits).unwrap_or_else(|e| {
        if !WARNED.swap(true, Ordering::Relaxed) {
            events::emit(Event::Notice { text: format!("[WARNING: the usage figures weren't saved to {}: {e}]", path.display()),
                                         voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning });
        }
        None
    })
}

#[cfg(not(test))]
fn target() -> Option<PathBuf> {
    Some(path())
}

/// unit tests write only where a test says (never the real state folder)
#[cfg(test)]
pub(crate) static TEST_TARGET: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[cfg(test)]
fn target() -> Option<PathBuf> {
    TEST_TARGET.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
