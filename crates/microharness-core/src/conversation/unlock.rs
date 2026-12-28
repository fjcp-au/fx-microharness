//! A conversation's lock, as the in-use message describes it. The lock is a kernel flock on `mica.lock`, which
//! the kernel drops when its holder dies, so a dead session never blocks a resume or a switch. What a crash does
//! leave is the payload: the holder's pid and start time, which readers that never flock (FXMacroscope) take as
//! "in use" while that pid is alive --- and the kernel may hand the pid to another program. A listing's probe
//! empties a stale payload (flock free); a held flock is never broken, so the in-use message names the live
//! agent holding it, or says how to free it (`/unlock` is gone: nothing was left for it to do by hand).
//!
//! The flock, its payload and the probe are the `microharness-convos` crate's (`lock`).

use std::path::Path;

use microharness_convos::lock;
use microprotocol_util::sessionlog;
use serde_json::json;

use crate::conversation::{self, LOCK_FILE};

#[cfg(test)]
use microharness_convos::lock::{is_mica_program, program_of, MICA_PROGRAMS};
use microharness_convos::lock::recorded;

/// the lock record of a stale payload a listing's probe emptied, logged
pub fn log_cleared(path: &Path, record: &lock::Recorded) {
    sessionlog::log_at(sessionlog::Level::Info, "lock-record-cleared", json!({"conversation": conversation::file_name(path), "holder": record.describe()}));
}

/// for an in-use message: nothing more when the payload names a live MICA (the message names it); otherwise how to
/// free the lock, since the record does not say who holds it
pub fn stale_hint(path: &Path) -> String {
    match recorded(path) {
        Some(r) if r.is_mica() => String::new(),
        _ => {
            let lock = path.join(LOCK_FILE);
            format!(" --- the lock record does not name an active MICA agent: a process still has {} open (`lsof {}` names it); \
                     end it, or quit and reopen", lock.display(), lock.display())
        }
    }
}

#[cfg(test)]
mod tests;
