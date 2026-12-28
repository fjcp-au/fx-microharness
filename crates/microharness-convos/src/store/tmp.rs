//! A conversation's tmp folder: `tmp/<stamp>/` under the microspace, where the
//! conversation's agent writes its scratch (`$(tmp)/`). The store owns its
//! path and its lifetime, so every program that clears it does it the same way.
//!
//! - **Named by the stamp**, not the directory name: a rename keeps the stamp, so
//!   the folder stays with its conversation
//! - **Made** when a conversation is created or opened (`ensure_tmp`)
//! - **Cleared** when the conversation is archived or deleted
//! - **Swept** (`sweep_tmp`, for a periodic caller) when its conversation has no
//!   live session and nothing in the folder has been touched for a while; a
//!   conversation a live session holds is never swept
//! - **Loose entries** (`sweep_loose_tmp`): whatever else is at the top of
//!   `tmp/` (the tools' own temp files, from `TMPDIR`); swept by the newest
//!   modification time anywhere inside an entry, never a conversation's own
//!   folder, and never a name on the `KEEP_IN_TMP` list (`.gitkeep` and
//!   `.gitignore`, the files that keep the folder in git)
//! - **Dry run**: both sweeps take `dry_run`, which removes nothing and reports
//!   in `removed` what it would remove
//!
//! A store without a tmp root (`Store::with_tmp` not called) has none of this.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{take_for_removal, Store};
use crate::confined::{Dir, Kind};
use crate::names;

/// whether `name` is a conversation's folder name: a whole stamp and no more
fn is_stamp(name: &str) -> bool {
    names::stamp_of(Path::new(name)).is_some_and(|s| s == name)
}

/// the top-level names in `tmp/` that `sweep_loose_tmp` never removes, whatever
/// their age: the files that keep the folder in git. Everything else goes once
/// idle, build caches included: what is in use is spared by its newest mtime
pub const KEEP_IN_TMP: &[&str] = &[".gitkeep", ".gitignore"];

/// what a sweep did
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// the entries removed (in a dry run, the ones that would be)
    pub removed: Vec<PathBuf>,
    /// how many were left: in use, or touched too recently
    pub kept: usize,
    /// the entries that could not be removed, with why
    pub failed: Vec<(PathBuf, String)>,
    /// the links unlinked in the removals (where each was, and where it led): a sign of a planted one, also logged
    pub links: Vec<(PathBuf, PathBuf)>,
}

impl Store {
    /// this store with a tmp root: the microspace's `tmp/`
    pub fn with_tmp(mut self, root: impl Into<PathBuf>) -> Self {
        self.tmp = Some(root.into());
        self
    }

    /// the tmp root, if the store has one
    pub fn tmp_root(&self) -> Option<&Path> {
        self.tmp.as_deref()
    }

    /// the tmp folder of `conversation` (its directory in `agents/`), whether
    /// or not it exists yet: `<tmp root>/<stamp>`; None for a store with no tmp
    /// root, or a directory with no stamp
    pub fn tmp_dir(&self, conversation: &Path) -> Option<PathBuf> {
        Some(self.tmp.as_ref()?.join(names::stamp_of(conversation)?))
    }

    /// the tmp root as a confined handle, opened from its parent with no link followed: None when the store has
    /// no root, or it is not there (and `create` is off); an error when `tmp` is a link (a [`confined::LinkRefused`])
    /// or can't be opened. Agents can write `tmp/`, so a planted link there must delete or create nothing.
    pub(super) fn open_tmp(&self, create: bool) -> std::io::Result<Option<Dir>> {
        let Some(root) = &self.tmp else { return Ok(None) };
        let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} is not a folder below another", root.display())));
        };
        let parent = match crate::confined::open_root(parent) {
            Ok(parent) => parent,
            Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if create {
            return parent.create_dir_all(Path::new(name)).map(Some);
        }
        match parent.open_dir(name) {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// why the tmp root is not used, if it is refused (a link, with its target, or a folder that can't be opened):
    /// for a start-up warning; nothing is made or removed
    pub fn tmp_refusal(&self) -> Option<String> {
        self.open_tmp(false).err().map(|e| format!("the tmp folder {} is left alone: {e}", self.tmp.as_deref().unwrap_or(Path::new("")).display()))
    }

    /// the tmp root for a sweep: None, with a failure noted in `swept` when `tmp` is a link or can't be opened
    fn open_tmp_for_sweep(&self, swept: &mut Swept) -> Option<Dir> {
        match self.open_tmp(false) {
            Ok(dir) => dir,
            // (a link says where it leads in its message: the caller logs it with the rest of `failed`)
            Err(e) => {
                swept.failed.push((self.tmp.clone().unwrap_or_default(), e.to_string()));
                None
            }
        }
    }

    /// make `conversation`'s tmp folder if it is not there: its path, or None
    /// when the store has no tmp root; an error when `tmp` is a link
    pub fn ensure_tmp(&self, conversation: &Path) -> std::io::Result<Option<PathBuf>> {
        let Some(path) = self.tmp_dir(conversation) else { return Ok(None) };
        let Some(root) = self.open_tmp(true)? else { return Ok(None) };
        root.create_dir_all(Path::new(path.file_name().expect("a stamp is a name")))?;
        Ok(Some(path))
    }

    /// remove `conversation`'s tmp folder, if it has one; whether one was
    /// removed. The caller has made sure the conversation is gone or not in use
    pub fn clear_tmp(&self, conversation: &Path) -> std::io::Result<bool> {
        let Some(path) = self.tmp_dir(conversation) else { return Ok(false) };
        let Some(root) = self.open_tmp(false)? else { return Ok(false) };
        let name = path.file_name().expect("a stamp is a name");
        match root.remove_entry(name) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// remove the tmp folders no live session needs: a conversation's folder
    /// whose conversation is not held and in which nothing has been touched for
    /// `max_age` before `now`, and the same of a folder whose conversation is
    /// gone. The conversation's lock is taken while its folder is removed, so a
    /// session cannot start on it meanwhile. With `dry_run`, nothing is removed.
    pub fn sweep_tmp(&self, max_age: Duration, now: SystemTime, dry_run: bool) -> Swept {
        let mut swept = Swept::default();
        let Some(root) = self.open_tmp_for_sweep(&mut swept) else { return swept };
        for (os_name, kind) in root.entries().unwrap_or_default() {
            let name = os_name.to_string_lossy().into_owned();
            // (a link named like a stamp is not a conversation's folder; the loose sweep takes it)
            if kind != Kind::Dir || !is_stamp(&name) {
                continue;
            }
            if !idle(&root, &os_name, max_age, now) {
                swept.kept += 1;
                continue;
            }
            let conversation = self.paths().into_iter().find(|c| names::stamp_of(c).as_deref() == Some(name.as_str()));
            let _guard = match conversation.as_deref().map(take_for_removal) {
                Some(Err(_holder)) => {
                    swept.kept += 1;
                    continue;
                }
                Some(Ok(guard)) => guard,
                None => None,
            };
            record(&mut swept, &root, &self.tmp_root().unwrap_or(Path::new("")).join(&os_name), &os_name, dry_run);
        }
        swept
    }

    /// remove what else is at the top of the tmp root, by age: every entry that
    /// is not a conversation's own folder or on the `KEEP_IN_TMP` list, and in
    /// which nothing, however deep, has been touched for `max_age` before `now`.
    /// With `dry_run`, nothing is removed.
    pub fn sweep_loose_tmp(&self, max_age: Duration, now: SystemTime, dry_run: bool) -> Swept {
        let mut swept = Swept::default();
        let Some(root) = self.open_tmp_for_sweep(&mut swept) else { return swept };
        for (os_name, kind) in root.entries().unwrap_or_default() {
            let name = os_name.to_string_lossy().into_owned();
            if kind == Kind::Dir && is_stamp(&name) {
                continue;
            }
            if KEEP_IN_TMP.contains(&name.as_str()) {
                swept.kept += 1;
                continue;
            }
            if idle(&root, &os_name, max_age, now) {
                record(&mut swept, &root, &self.tmp_root().unwrap_or(Path::new("")).join(&os_name), &os_name, dry_run);
            } else {
                swept.kept += 1;
            }
        }
        swept
    }
}

/// remove one entry of `root` (a file, a link or a folder: a link is unlinked, never followed), noting how it
/// went under `path`; a dry run only notes it
fn record(swept: &mut Swept, root: &Dir, path: &Path, name: &OsStr, dry_run: bool) {
    if dry_run {
        swept.removed.push(path.to_path_buf());
        return;
    }
    match root.remove_entry_noting(name, &mut swept.links) {
        Ok(()) => swept.removed.push(path.to_path_buf()),
        Err(e) => swept.failed.push((path.to_path_buf(), e.to_string())),
    }
}

/// nothing in `name` of `root` (a file, or a folder and all it holds) has been touched
/// for `max_age` before `now`; a modified time in the future counts as touched
/// just now
fn idle(root: &Dir, name: &OsStr, max_age: Duration, now: SystemTime) -> bool {
    let touched = root.newest(name).unwrap_or(SystemTime::UNIX_EPOCH);
    now.duration_since(touched).is_ok_and(|age| age >= max_age)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::{Acquired, Lock};

    const DAY: Duration = Duration::from_secs(86_400);
    const A: &str = "2026-01-03-140509+0100";
    const B: &str = "2026-01-04-090000+0100-quick-fox";

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Store,
        tmp: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let store = Store::new(dir.path().join("convos")).with_tmp(&tmp);
        Fixture { _dir: dir, store, tmp }
    }

    fn convo(f: &Fixture, name: &str) -> PathBuf {
        let path = f.store.dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// a file in `dir`, last touched `days` days before `now`
    fn file(dir: &Path, name: &str, days: u64, now: SystemTime) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        let f = std::fs::File::create(&path).unwrap();
        f.set_modified(now - DAY * days as u32).unwrap();
        path
    }

    /// `dir`'s own modified time, set after what it holds (creating files touches it)
    fn age(dir: &Path, days: u64, now: SystemTime) {
        std::fs::File::open(dir).unwrap().set_modified(now - DAY * days as u32).unwrap();
    }

    #[test]
    fn the_folder_is_named_by_the_stamp_and_a_rename_keeps_it() {
        let f = fixture();
        let path = convo(&f, B);
        assert_eq!(f.store.tmp_dir(&path), Some(f.tmp.join("2026-01-04-090000+0100")));
        assert_eq!(f.store.tmp_dir(Path::new("/x/notes")), None);
        assert_eq!(Store::new("/c").tmp_dir(&path), None);
        assert_eq!(Store::new("/c").ensure_tmp(&path).unwrap(), None);
        assert_eq!(f.store.tmp_root(), Some(f.tmp.as_path()));
        let made = f.store.ensure_tmp(&path).unwrap().unwrap();
        assert!(made.is_dir());
        std::fs::write(made.join("x"), "1").unwrap();
        let renamed = f.store.rename(&path, "other name", None).unwrap();
        assert_eq!(f.store.tmp_dir(&renamed.path), Some(made.clone()));
        assert!(made.join("x").exists());
    }

    #[test]
    fn archiving_and_deleting_a_conversation_clear_its_folder() {
        let f = fixture();
        let (a, b) = (convo(&f, A), convo(&f, B));
        let (ta, tb) = (f.store.ensure_tmp(&a).unwrap().unwrap(), f.store.ensure_tmp(&b).unwrap().unwrap());
        std::fs::write(ta.join("x"), "1").unwrap();
        f.store.archive(&a).unwrap();
        assert!(!ta.exists() && tb.exists());
        f.store.delete(&b).unwrap();
        assert!(!tb.exists());
        // clearing a folder that is not there is not an error
        assert!(!f.store.clear_tmp(&a).unwrap());
    }

    #[test]
    fn a_refused_archive_or_delete_leaves_the_folder() {
        let f = fixture();
        let a = convo(&f, A);
        let tmp = f.store.ensure_tmp(&a).unwrap().unwrap();
        let Acquired::Held(held) = Lock::acquire(&a).unwrap() else { panic!("busy") };
        assert!(f.store.archive(&a).is_err());
        assert!(f.store.delete(&a).is_err());
        assert!(tmp.exists());
        held.release();
    }

    #[test]
    fn create_makes_the_folder() {
        let f = fixture();
        let path = f.store.create(|_| false).unwrap();
        assert!(f.store.tmp_dir(&path).unwrap().is_dir());
    }

    #[test]
    fn the_sweep_removes_an_idle_folder_and_keeps_a_recent_or_held_one() {
        let f = fixture();
        let now = SystemTime::now();
        let (a, b) = (convo(&f, A), convo(&f, B));
        let old = f.store.ensure_tmp(&a).unwrap().unwrap();
        let recent = f.store.ensure_tmp(&b).unwrap().unwrap();
        file(&old, "x", 8, now);
        age(&old, 8, now);
        // one fresh file keeps the whole folder
        file(&recent, "x", 8, now);
        file(&recent.join("deep"), "y", 1, now);
        age(&recent, 8, now);
        let swept = f.store.sweep_tmp(7 * DAY, now, false);
        assert_eq!((swept.removed, swept.kept, swept.failed), (vec![old.clone()], 1, vec![]));
        assert!(!old.exists() && recent.exists());
        // the same folder, idle but held
        file(&recent.join("deep"), "y", 9, now);
        age(&recent.join("deep"), 9, now);
        age(&recent, 9, now);
        let Acquired::Held(held) = Lock::acquire(&b).unwrap() else { panic!("busy") };
        let swept = f.store.sweep_tmp(7 * DAY, now, false);
        assert_eq!((swept.removed.len(), swept.kept), (0, 1));
        held.release();
        assert_eq!(f.store.sweep_tmp(7 * DAY, now, false).removed, vec![recent]);
    }

    #[test]
    fn the_sweep_removes_an_idle_folder_whose_conversation_is_gone_and_leaves_other_entries() {
        let f = fixture();
        let now = SystemTime::now();
        let orphan = f.tmp.join(A);
        file(&orphan, "x", 30, now);
        age(&orphan, 30, now);
        let young_orphan = f.tmp.join(B.split_at(22).0);
        file(&young_orphan, "x", 0, now);
        let loose = file(&f.tmp, "notes.txt", 30, now);
        let swept = f.store.sweep_tmp(7 * DAY, now, false);
        assert_eq!((swept.removed, swept.kept), (vec![orphan], 1));
        assert!(young_orphan.exists() && loose.exists());
        // a store with no tmp root, or no tmp folder, sweeps nothing
        assert_eq!(Store::new("/c").sweep_tmp(DAY, now, false), Swept::default());
        assert_eq!(Store::new("/c").with_tmp("/nowhere/tmp").sweep_loose_tmp(DAY, now, false), Swept::default());
    }

    #[test]
    fn the_loose_sweep_takes_old_entries_that_are_not_a_conversations_folder() {
        let f = fixture();
        let now = SystemTime::now();
        let a = convo(&f, A);
        let own = f.store.ensure_tmp(&a).unwrap().unwrap();
        file(&own, "x", 30, now);
        age(&own, 30, now);
        let old_file = file(&f.tmp, "old.txt", 8, now);
        let new_file = file(&f.tmp, "new.txt", 1, now);
        let old_dir = f.tmp.join("scratch");
        file(&old_dir, "x", 8, now);
        age(&old_dir, 8, now);
        let swept = f.store.sweep_loose_tmp(7 * DAY, now, false);
        let mut removed = swept.removed.clone();
        removed.sort();
        assert_eq!((removed, swept.kept, swept.failed), (vec![old_file, old_dir], 1, vec![]));
        assert!(own.exists() && new_file.exists());
    }

    #[test]
    fn the_loose_sweep_judges_an_entry_by_its_newest_file() {
        let f = fixture();
        let now = SystemTime::now();
        // an old folder with one fresh file deep inside: in use
        let busy = f.tmp.join("busy");
        file(&busy.join("a/b"), "old", 30, now);
        file(&busy.join("a/b"), "fresh", 0, now);
        age(&busy, 30, now);
        let swept = f.store.sweep_loose_tmp(7 * DAY, now, false);
        assert_eq!((swept.removed, swept.kept), (vec![], 1));
        assert!(busy.exists());
    }

    #[test]
    fn the_loose_sweep_keeps_only_gitkeep_and_gitignore_and_takes_idle_build_caches() {
        let f = fixture();
        let now = SystemTime::now();
        let kept: Vec<PathBuf> = [".gitkeep", ".gitignore"].iter().map(|name| file(&f.tmp, name, 90, now)).collect();
        let idle_dirs: Vec<PathBuf> = ["target", "foo-build", "cargo-home", ".venv"].iter().map(|name| {
            let dir = f.tmp.join(name);
            file(&dir, "x", 90, now);
            age(&dir, 90, now);
            dir
        }).collect();
        let fresh = f.tmp.join("swift-build");
        file(&fresh, "x", 1, now);
        age(&fresh, 90, now);
        let swept = f.store.sweep_loose_tmp(7 * DAY, now, false);
        let mut removed = swept.removed.clone();
        removed.sort();
        let mut expected = idle_dirs.clone();
        expected.sort();
        assert_eq!((removed, swept.kept), (expected, 3));
        assert!(kept.iter().all(|p| p.exists()) && fresh.exists() && idle_dirs.iter().all(|d| !d.exists()));
    }

    #[test]
    fn a_dry_run_reports_what_would_go_and_removes_nothing() {
        let f = fixture();
        let now = SystemTime::now();
        let a = convo(&f, A);
        let own = f.store.ensure_tmp(&a).unwrap().unwrap();
        file(&own, "x", 30, now);
        age(&own, 30, now);
        let old_file = file(&f.tmp, "old.txt", 8, now);
        let orphan = f.tmp.join(B.split_at(22).0);
        file(&orphan, "x", 30, now);
        age(&orphan, 30, now);
        let loose = f.store.sweep_loose_tmp(7 * DAY, now, true);
        assert_eq!(loose.removed, vec![old_file.clone()]);
        let folders = f.store.sweep_tmp(7 * DAY, now, true);
        assert_eq!(folders.removed, vec![own.clone(), orphan.clone()]);
        assert!(old_file.exists() && own.exists() && orphan.exists());
        // and the real thing then takes the same
        assert_eq!(f.store.sweep_loose_tmp(7 * DAY, now, false).removed, loose.removed);
        assert_eq!(f.store.sweep_tmp(7 * DAY, now, false).removed, folders.removed);
    }

    /// `tmp` replaced by a link to `docs`, which holds `keep`; the old tmp is gone
    fn linked_tmp(f: &Fixture) -> PathBuf {
        let docs = f.tmp.parent().unwrap().join("docs");
        std::fs::create_dir_all(docs.join(A)).unwrap();
        std::fs::write(docs.join(A).join("keep"), "precious").unwrap();
        std::fs::write(docs.join("loose.txt"), "precious").unwrap();
        std::fs::remove_dir_all(&f.tmp).unwrap();
        std::os::unix::fs::symlink(&docs, &f.tmp).unwrap();
        docs
    }

    fn intact(docs: &Path) -> bool {
        docs.join(A).join("keep").exists() && docs.join("loose.txt").exists()
    }

    #[test]
    fn a_linked_tmp_is_refused_by_every_sweep_and_deletes_nothing() {
        let f = fixture();
        let docs = linked_tmp(&f);
        // far past any age, and the folder named like a conversation's
        let later = SystemTime::now() + 400 * DAY;
        for dry_run in [false, true] {
            let folders = f.store.sweep_tmp(7 * DAY, later, dry_run);
            let loose = f.store.sweep_loose_tmp(7 * DAY, later, dry_run);
            for swept in [folders, loose] {
                assert!(swept.removed.is_empty(), "{swept:?}");
                assert_eq!(swept.failed.len(), 1);
                assert!(swept.failed[0].1.contains("is a link to") && swept.failed[0].1.contains("docs"), "{:?}", swept.failed);
            }
        }
        assert!(intact(&docs));
    }

    #[test]
    fn a_linked_tmp_is_refused_by_ensure_and_clear_and_the_agent_is_still_made() {
        let f = fixture();
        let docs = linked_tmp(&f);
        let a = convo(&f, A);
        let e = f.store.ensure_tmp(&a).unwrap_err();
        assert!(crate::confined::link_refused(&e).is_some(), "{e}");
        assert!(f.store.clear_tmp(&a).is_err());
        assert!(f.store.tmp_refusal().is_some_and(|why| why.contains("is a link to")));
        assert!(intact(&docs) && !docs.join(B.split_at(22).0).exists());
        // archiving and deleting go on, and leave what the link leads to
        assert!(f.store.create(|_| false).is_ok());
        f.store.delete(&a).unwrap();
        assert!(intact(&docs));
    }

    #[test]
    fn a_link_named_like_a_conversations_folder_is_unlinked_and_never_followed() {
        let f = fixture();
        let now = SystemTime::now();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("keep"), "precious").unwrap();
        let planted = f.tmp.join(A);
        std::os::unix::fs::symlink(elsewhere.path(), &planted).unwrap();
        let swept = f.store.sweep_tmp(7 * DAY, now + 400 * DAY, false);
        assert!(swept.failed.is_empty(), "{swept:?}");
        let loose = f.store.sweep_loose_tmp(7 * DAY, now + 400 * DAY, false);
        assert!(loose.failed.is_empty(), "{loose:?}");
        assert!(elsewhere.path().join("keep").exists());
        assert!(std::fs::symlink_metadata(&planted).is_err(), "the planted link itself goes");
        assert_eq!(loose.links, vec![(planted.clone(), elsewhere.path().to_path_buf())], "said, with where it led");
    }

    #[test]
    fn a_missing_tmp_is_not_a_refusal() {
        let f = fixture();
        std::fs::remove_dir_all(&f.tmp).unwrap();
        assert!(f.store.tmp_refusal().is_none());
        assert_eq!(f.store.sweep_tmp(7 * DAY, SystemTime::now(), false).failed, vec![]);
    }
}
