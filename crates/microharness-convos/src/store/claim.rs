//! A new agent's id, claimed so that two agents made in the same second never share one (fx-agents-arch
//! `docs/2026-11-29-agents-without-stamps-design.md`, "Creating an agent").
//!
//! - **The steps,** each a second later than the last try: the id from the clock; the scan of the microspace's
//!   packages (archived ones count) and `is_taken`; then a claim, a file `$(microspace-tmp)/agent-id-claims/<id>`
//!   made with create-new, so only one creator wins it
//! - **Give up** after [`GIVE_UP_AFTER`]: creation fails with an error naming the microspace
//! - **The sweep:** before claiming, claims older than [`CLAIM_MAX_AGE`] go; a fresh one is never swept, as that
//!   would reopen the race; claims matter only during creation, so there is no lock
//! - **No claims folder** (a store with no tmp root, or a `tmp` that is a link, which is refused): the scan alone
//!   decides, as before

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::Store;
use crate::confined::{link_refused, Dir, Kind};

/// the folder under the microspace's `tmp/` that holds the claims
pub const CLAIMS_DIR: &str = "agent-id-claims";

/// how old a claim is when the sweep removes it
pub const CLAIM_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// how long a creator tries for an id before it gives up
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(5);

impl Store {
    /// the id for a new agent, claimed: now, local time, stepped forward a second while any agent has it (an old one,
    /// a package, an archived one), `is_taken` refuses it, or another creator holds its claim. An error when the
    /// claims folder can't be made or written, or no id was won within [`GIVE_UP_AFTER`]
    pub(super) fn claim_stamp(&self, is_taken: &impl Fn(&str) -> bool) -> std::io::Result<String> {
        self.claim_stamp_within(is_taken, GIVE_UP_AFTER)
    }

    /// `claim_stamp`, giving up after `give_up` (a test's shorter wait)
    fn claim_stamp_within(&self, is_taken: &impl Fn(&str) -> bool, give_up: Duration) -> std::io::Result<String> {
        let used: BTreeSet<String> = self.packages(true).iter().map(|p| p.stamp().to_string()).collect();
        let claims = self.open_claims()?;
        if let Some(dir) = &claims {
            sweep_claims(dir, SystemTime::now());
        }
        let started = Instant::now();
        let mut lost: BTreeSet<String> = BTreeSet::new();
        loop {
            // `new_path` steps past a stamp an old agent has or the closure refuses
            let path = self.new_path(|s| used.contains(s) || is_taken(s) || lost.contains(s));
            let stamp = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let Some(dir) = &claims else { return Ok(stamp) };
            match dir.write_new(OsStr::new(&stamp), b"") {
                Ok(()) => return Ok(stamp),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    lost.insert(stamp);
                }
                Err(e) => return Err(self.claim_error(&format!("its claim could not be written ({e})"))),
            }
            if started.elapsed() >= give_up {
                return Err(self.claim_error(&format!("no id could be claimed in {} seconds", give_up.as_secs())));
            }
        }
    }

    /// the other packages with the id of the agent at `conversation` (its `conversation/` folder), for the start check
    /// ("Starting an agent" in the design): an agent with any refuses to start, and so does each of them, as there is no
    /// tie-break. The id is the scan's, so an adopted package (its stamp in `conversation/meta.json`, no `agent.json`)
    /// counts too. Archived packages are left out, as they hold no name and never start; an agent of the old store has
    /// no package, and none
    pub fn same_id(&self, conversation: &Path) -> Vec<PathBuf> {
        let Some(package) = crate::names::package_of(conversation) else { return Vec::new() };
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let own = real(package);
        let live: Vec<_> = self.packages(true).into_iter().filter(|p| !p.archived).collect();
        let Some(stamp) = live.iter().find(|p| real(&p.path) == own).map(|p| p.stamp().to_string()) else { return Vec::new() };
        live.into_iter().filter(|p| p.stamp() == stamp && real(&p.path) != own).map(|p| p.path).collect()
    }

    /// the claims folder, made if need be: None for a store with no tmp root, or a `tmp` that is a link (refused, and
    /// said at start-up)
    fn open_claims(&self) -> std::io::Result<Option<Dir>> {
        let tmp = match self.open_tmp(true) {
            Ok(Some(tmp)) => tmp,
            Ok(None) => return Ok(None),
            Err(e) if link_refused(&e).is_some() => return Ok(None),
            Err(e) => return Err(self.claim_error(&format!("its tmp folder could not be opened ({e})"))),
        };
        match tmp.create_dir_all(Path::new(CLAIMS_DIR)) {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if link_refused(&e).is_some() => Ok(None),
            Err(e) => Err(self.claim_error(&format!("its claims folder could not be made ({e})"))),
        }
    }

    /// a new agent could not be made in this microspace, and why
    fn claim_error(&self, why: &str) -> std::io::Error {
        let place = self.root.as_deref().or(self.tmp.as_deref()).unwrap_or(self.dir.as_path());
        std::io::Error::other(format!("a new agent could not be made in the microspace {}: {why}", place.display()))
    }
}

/// remove the claims last touched more than [`CLAIM_MAX_AGE`] before `now`; a link is unlinked, never followed
fn sweep_claims(dir: &Dir, now: SystemTime) {
    for (name, kind) in dir.entries().unwrap_or_default() {
        let old = dir.newest(&name).is_some_and(|t| now.duration_since(t).is_ok_and(|age| age > CLAIM_MAX_AGE));
        if old || kind == Kind::Link {
            let _ = dir.remove_entry(&name);
        }
    }
}

#[cfg(test)]
mod tests;
