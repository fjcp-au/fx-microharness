//! `fx-microharness --sweep-archive DAYS [--json]`: delete the archived agents of the microspace the command runs
//! in whose `archived` mark is more than DAYS days old, with no session, no config, no provider and no network,
//! for a program (the macro harness, once a day) to call.
//!
//! - **What it looks at:** every package under a `z_archive/`, and the old store's `agents/z_archive/`
//! - **What it deletes:** only an agent whose `meta.json` has an `archived` mark with a readable `at` older than
//!   DAYS; one moved there by hand (no mark) is never touched
//! - **Each deletion** takes the agent's lock as `--delete-agent` does, and writes the audit entry `agent`,
//!   `deleted`, with `by` `sweep` and `segments`
//!
//! Output: one line per agent deleted, `deleted ID` (its path from the microspace root), and a warning on stderr
//! for each one that could not be; with `--json`, one object `{"deleted": [ID...], "failed": [{"agent": ID,
//! "message": TEXT}...]}`. Exit 0 when nothing failed; 1 when a deletion failed; 2 a usage error.

use std::path::{Path, PathBuf};

use serde_json::json;

use microharness_config::config::Fallible;
use microharness_convos::packages;
use microharness_convos::store::{iso_epoch, ARCHIVE_DIR};
use crate::conversation::{self, meta::Meta, names, DeleteFailed};
use crate::delete_convo::{EXIT_IO, EXIT_USAGE};

pub const USAGE: &str = "usage: fx-microharness --sweep-archive DAYS [--json]";

/// who the audit log names as the deleter
const BY: &str = "sweep";

/// a day, in seconds
const DAY: i64 = 86_400;

/// what a sweep came to: the agents deleted, and those that could not be (with why), each by its path from the
/// microspace root
#[derive(Debug, Default, PartialEq)]
pub struct Swept {
    pub deleted: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// the agent at `conversation` was archived (its mark says so) before `cutoff`, in UTC epoch seconds
fn archived_before(conversation: &Path, cutoff: i64) -> bool {
    Meta::read(conversation).archived().and_then(|a| iso_epoch(&a.at)).is_some_and(|at| at < cutoff)
}

/// every archived agent of the microspace at `root` (whose old store is `agents`), by its conversation folder:
/// the packages under a `z_archive/`, then the old store's archived agents
fn archived_agents(root: &Path, agents: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = packages::scan(root).into_iter().filter(|p| p.archived).map(|p| p.conversation()).collect();
    if let Ok(entries) = std::fs::read_dir(agents.join(ARCHIVE_DIR)) {
        let mut old: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path())
            .filter(|p| p.is_dir() && names::stamp_of(p).is_some()).collect();
        old.sort();
        found.extend(old);
    }
    found
}

/// delete each archived agent of this microspace whose mark is older than `days` days at `now` (UTC epoch seconds)
pub fn sweep(days: u64, now: i64) -> Swept {
    let root = PathBuf::from(microprotocol_util::locations::microspace_root());
    let cutoff = now - i64::try_from(days).unwrap_or(i64::MAX / DAY) * DAY;
    let store = conversation::store();
    let mut swept = Swept::default();
    for path in archived_agents(&root, &conversation::agents_dir()) {
        if !archived_before(&path, cutoff) {
            continue;
        }
        let id = crate::archive_convo::from_root(&path);
        let leaving = crate::audit::doomed(&path);
        match store.delete(&path) {
            Ok(()) => {
                crate::audit::deleted(leaving, BY);
                swept.deleted.push(id);
            }
            Err(DeleteFailed::Locked(_)) => swept.failed.push((id, format!("active in another window: {}", conversation::holder_text(&path)))),
            Err(DeleteFailed::Io(e)) => swept.failed.push((id, microprotocol_util::pyfmt::oserror(&e, None))),
        }
    }
    swept
}

/// the lines a sweep prints: stdout's, then stderr's
fn lines(swept: &Swept, json: bool) -> (Vec<String>, Vec<String>) {
    if json {
        let failed: Vec<_> = swept.failed.iter().map(|(id, why)| json!({"agent": id, "message": why})).collect();
        return (vec![microprotocol_util::pyfmt::dumps(&json!({"deleted": swept.deleted, "failed": failed}))], Vec::new());
    }
    let out = swept.deleted.iter().map(|id| format!("deleted {id}")).collect();
    let err = swept.failed.iter().map(|(id, why)| format!("fx-microharness: warning: could not delete {id}: {why}")).collect();
    (out, err)
}

/// the flags: the days to keep, and whether to print an object
fn parse(args: &[String]) -> Option<(u64, bool)> {
    let (days, json) = match args {
        [days] => (days, false),
        [days, flag] | [flag, days] if flag == "--json" => (days, true),
        _ => return None,
    };
    days.parse::<u64>().ok().filter(|d| *d > 0).map(|d| (d, json))
}

/// the command: `args` follow `--sweep-archive`
pub fn main(args: &[String]) -> Fallible<i32> {
    let Some((days, json)) = parse(args) else {
        eprintln!("{USAGE}\nfx-microharness: error: DAYS is a whole number of days, 1 or more");
        return Ok(EXIT_USAGE);
    };
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    microharness_events::audit::enable(); // the one-shot writes each deletion to the audit log
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let swept = sweep(days, now);
    let (out, err) = lines(&swept, json);
    out.iter().for_each(|line| println!("{line}"));
    err.iter().for_each(|line| eprintln!("{line}"));
    Ok(if swept.failed.is_empty() { 0 } else { EXIT_IO })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn days_is_a_whole_number_of_one_or_more_and_json_goes_either_side() {
        assert_eq!(parse(&args(&["30"])), Some((30, false)));
        assert_eq!(parse(&args(&["30", "--json"])), Some((30, true)));
        assert_eq!(parse(&args(&["--json", "7"])), Some((7, true)));
        for bad in [&[][..], &["0"], &["-1"], &["1.5"], &["x"], &["--json"], &["3", "4"], &["3", "--bogus"]] {
            assert_eq!(parse(&args(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn only_a_mark_older_than_the_cutoff_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, meta: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("meta.json"), format!(r#"{{"format": "mica-conversation-meta", "version": 2, {meta}}}"#)).unwrap();
            path
        };
        let old = write("old", r#""archived": {"at": "2026-11-01T10:00:00+11:00", "by": "auto"}"#);
        let new = write("new", r#""archived": {"at": "2026-12-01T10:00:00+11:00", "by": "alice"}"#);
        let none = write("none", r#""name": "moved by hand""#);
        let bad = write("bad", r#""archived": {"at": "last week"}"#);
        let cutoff = iso_epoch("2026-11-15T00:00:00Z").unwrap();
        assert!(archived_before(&old, cutoff));
        for path in [&new, &none, &bad] {
            assert!(!archived_before(path, cutoff), "{path:?}");
        }
        assert!(!archived_before(&dir.path().join("missing"), cutoff));
    }

    #[test]
    fn the_lines_say_what_went_each_way() {
        let swept = Swept { deleted: vec!["z_archive/fox.agent".into()], failed: vec![("z_archive/owl.agent".into(), "boom".into())] };
        assert_eq!(lines(&swept, false), (vec!["deleted z_archive/fox.agent".to_string()],
                                          vec!["fx-microharness: warning: could not delete z_archive/owl.agent: boom".to_string()]));
        let (out, err) = lines(&swept, true);
        assert!(err.is_empty());
        let value: serde_json::Value = serde_json::from_str(&out[0]).unwrap();
        assert_eq!(value, json!({"deleted": ["z_archive/fox.agent"], "failed": [{"agent": "z_archive/owl.agent", "message": "boom"}]}));
    }
}
