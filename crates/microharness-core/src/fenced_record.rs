//! A MICA run alone (its launch carried no `harness` line, and none has come) writes its own record of the path-only links its sandboxed processes fence, so
//! the harnesses count its shells, which FXMacroscope doesn't see (fx-agents-arch's
//! `2026-12-02-hand-declared-path-only-links-design.md`, "The fenced set across the Mac").
//!
//! - **Where:** `<pid>.json` in mitp's `FENCED_RECORDS_FOLDER` (`$(user-state)/macroharness/fenced/`), which mito-2 fences
//! - **What:** `{"paths": [...], "written": "<local time with its offset>"}`, the declared paths as the loader gives them
//!   (`links::self_fenced`: none with a toolbox that doesn't fence them, so the set holds them back)
//! - **Written whole,** then renamed into place, before this MICA starts its first sandboxed process
//! - **Its lock:** `<pid>.lock` beside it, held with `flock` for as long as the record stands; a reader counts a record only
//!   while its lock is held
//! - **A stale record** (its lock free: a crashed writer) is deleted by the next writer, holding that lock while it
//!   deletes both files
//! - **A reused pid:** once it has its `flock`, a writer checks its lock file is still the one at the path (device and inode),
//!   and starts again if not
//! - **Dropped** when this MICA ends (`jsonl_mode::Running::finish`: every session, the terminal UI's included, is a
//!   JSONL one), or when a `harness` line comes: the harness counts this MICA by its `hello` from then

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use microharness_convos::confined::{Dir, Kind};

/// this process's record while it stands: its folder, and its lock file, flocked
struct Held {
    dir: Dir,
    _lock: File,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

/// how often a writer starts again when its lock file is replaced under it
const LOCK_TRIES: usize = 5;

/// the records' folder: mitp's `FENCED_RECORDS_FOLDER` under this user's state folder
pub fn folder() -> PathBuf {
    let rel = microprotocol_sandbox::links::FENCED_RECORDS_FOLDER.trim_start_matches("$(user-state)/");
    microprotocol_util::locations::state_dir().join(rel.trim_end_matches('/'))
}

/// write this process's record in `folder`, naming `paths`, and hold it until `drop_record`; stale records are swept first
pub fn write(folder: &Path, paths: &[String]) -> io::Result<()> {
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        let dir = open_folder(folder)?;
        sweep(&dir);
        let lock = take_lock(&dir, &lock_name(std::process::id()))?;
        *held = Some(Held { dir, _lock: lock });
    }
    let dir = &held.as_ref().expect("held").dir;
    let pid = std::process::id();
    let body = serde_json::json!({"paths": paths, "written": microprotocol_util::clock::LocalTime::now().iso_seconds()});
    let (part, whole) = (format!("{pid}.json.part"), record_name(pid));
    let _ = dir.remove_entry(OsStr::new(&part));
    dir.write_new(OsStr::new(&part), format!("{body}\n").as_bytes())?;
    dir.rename_into(OsStr::new(&part), dir, OsStr::new(&whole))
}

/// drop this process's record, and then its lock (a MICA ending, or a `harness` line come); nothing when there is none
pub fn drop_record() {
    let Some(held) = HELD.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let pid = std::process::id();
    let _ = held.dir.remove_entry(OsStr::new(&record_name(pid)));
    let _ = held.dir.remove_entry(OsStr::new(&lock_name(pid)));
}

/// this process holds a record
pub fn held() -> bool {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

fn record_name(pid: u32) -> String {
    format!("{pid}.json")
}

fn lock_name(pid: u32) -> String {
    format!("{pid}.lock")
}

/// the records' folder, made when missing, through the no-follow walk
fn open_folder(folder: &Path) -> io::Result<Dir> {
    let state = microprotocol_util::locations::state_dir();
    match folder.strip_prefix(&state) {
        Ok(rel) => microharness_convos::confined::open(&state)?.create_dir_all(rel),
        Err(_) => {
            let parent = folder.parent().ok_or_else(|| io::Error::other("the records' folder has no parent"))?;
            let name = folder.file_name().ok_or_else(|| io::Error::other("the records' folder has no name"))?;
            microharness_convos::confined::open(parent)?.create_dir_all(Path::new(name))
        }
    }
}

/// `flock` with `how`: whether it was taken
fn flock(file: &File, how: libc::c_int) -> bool {
    // SAFETY: flock takes a descriptor this process owns and touches no memory
    unsafe { libc::flock(file.as_raw_fd(), how) == 0 }
}

/// the lock file `name` in `dir`, made when missing and held; started again when the file at the path is no longer the
/// one locked (a stale-record sweep deleted it meanwhile)
fn take_lock(dir: &Dir, name: &str) -> io::Result<File> {
    for _ in 0..LOCK_TRIES {
        match dir.write_new(OsStr::new(name), b"") {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let file = dir.open_file(OsStr::new(name))?;
        if !flock(&file, libc::LOCK_EX) {
            return Err(io::Error::last_os_error());
        }
        if same_file(dir, name, &file) {
            return Ok(file);
        }
    }
    Err(io::Error::other(format!("the lock file {name} kept being replaced")))
}

/// the file at `name` in `dir` is still `file` (device and inode)
fn same_file(dir: &Dir, name: &str, file: &File) -> bool {
    let (Ok(at), Ok(held)) = (std::fs::symlink_metadata(dir.join(name)), file.metadata()) else { return false };
    at.is_file() && (at.dev(), at.ino()) == (held.dev(), held.ino())
}

/// the pid a record's file is named for: its record, its lock, or a record half written (`<pid>.json.part`)
fn pid_of(name: &str) -> Option<u32> {
    [".json", ".lock", ".json.part"].iter().find_map(|suffix| name.strip_suffix(suffix)?.parse().ok())
}

/// delete every other writer's files whose lock is free (its writer is gone: its record, a lone lock, a record half
/// written), holding that lock while it deletes them; the files of a pid with no lock file at all are gone too (a
/// writer makes its lock first)
fn sweep(dir: &Dir) {
    let Ok(entries) = dir.entries() else { return };
    let names: Vec<String> = entries.into_iter().filter(|(_, kind)| *kind == Kind::File)
                                    .filter_map(|(name, _)| name.into_string().ok()).collect();
    let own = std::process::id();
    let pids: std::collections::BTreeSet<u32> = names.iter().filter_map(|n| pid_of(n)).filter(|pid| *pid != own).collect();
    for pid in pids {
        let (record, part, lock) = (record_name(pid), format!("{pid}.json.part"), lock_name(pid));
        let remove = |name: &str| if names.iter().any(|n| n == name) { let _ = dir.remove_entry(OsStr::new(name)); };
        if !names.contains(&lock) {
            remove(&record);
            remove(&part);
            continue;
        }
        let Ok(file) = dir.open_file(OsStr::new(&lock)) else { continue };
        if flock(&file, libc::LOCK_EX | libc::LOCK_NB) && same_file(dir, &lock, &file) {
            remove(&record);
            remove(&part);
            remove(&lock);
        }
    }
}

#[cfg(test)]
mod tests;
