//! What ties an agent to its file or folder, and finding it again when it
//! has moved (fx-microprotocol's docs/file-sessions.md, "Re-pairing"; the
//! design is fx-macroscope's agent-target-repairing-design.md):
//!
//! - **identity:** a file's or folder's `FileId` with its volume's UUID
//!   (`getattrlist`'s `ATTR_VOL_UUID`), and its content hash (`FileHash`)
//! - **the ladder** for a file agent: the path; then the file ID, by
//!   `fsgetpath` on the volume it names; then the hash, by a bounded search of
//!   the microspace. One match re-pairs, as a relink does; several are
//!   candidates; none is an orphan
//! - **a folder's record** (`CwdId`): its identity and the names in it
//!
//! The platform calls are macOS's; elsewhere there is no volume and no
//! lookup by ID, and the ladder goes from the path to the hash.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use microprotocol::file_session::{FileHash, FileId, MAX_CANDIDATES};
use microprotocol::repair::CwdId;
use microprotocol_util::clock::LocalTime;
use sha2::{Digest, Sha256};

/// a file above this is neither hashed nor searched for
pub const MAX_HASHED_BYTES: u64 = 16 * 1024 * 1024;

/// a file under this is not searched for (too many files look the same)
pub const MIN_SEARCHED_BYTES: u64 = 64;

/// the search stops after this many files are hashed ...
pub const MAX_HASHED_FILES: usize = 200;

/// ... or after this long
pub const SEARCH_BUDGET: Duration = Duration::from_secs(2);

/// a file's or folder's identity now, with its volume's UUID where the
/// platform has one
pub fn file_id(path: &Path) -> Option<FileId> {
    let id = FileId::of(path)?;
    Some(match platform::volume_uuid(path) {
        Some(volume) => id.on_volume(volume),
        None => id,
    })
}

/// the path a file ID names now, on the volume it names (None: the volume is
/// not mounted, the file is gone, or the platform can't say)
pub fn path_of(id: &FileId) -> Option<PathBuf> {
    platform::path_of(id)
}

/// a file's content as `about` records it: sha256, its length and its time
/// (None: not a regular file, above `MAX_HASHED_BYTES`, or unreadable)
pub fn hash_file(path: &Path) -> Option<FileHash> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_HASHED_BYTES {
        return None;
    }
    let (value, size) = digest(path)?;
    let at = LocalTime::at(meta.modified().ok()?).iso_seconds();
    Some(FileHash::sha256(value, size, at))
}

/// lowercase hex sha256 of a file's bytes, and how many there were
fn digest(path: &Path) -> Option<(String, u64)> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        size += n as u64;
    }
    Some((hasher.finalize().iter().map(|b| format!("{b:02x}")).collect(), size))
}

/// a folder's record: its identity (with the volume) and the names in it
pub fn cwd_id(dir: &Path) -> Option<CwdId> {
    let mut record = CwdId::of(dir)?;
    record.dir_id = file_id(dir)?;
    Some(record)
}

/// which rung of the ladder found the file
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rung {
    FileId,
    Hash,
}

/// where the ladder left a file agent's file
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairing {
    /// the path still names the file
    Path,
    /// the file is at `to` now (relative to the root, `/`-separated)
    Moved { to: String, by: Rung },
    /// no one match: the paths that look like it, the likeliest first (none
    /// when the search found nothing, or had no hash to go by)
    Orphaned { candidates: Vec<String> },
}

/// run the ladder for a file agent whose file was at `path` (relative to
/// `root`), with the identity and the content it last recorded
pub fn ladder(root: &Path, path: &str, id: Option<&FileId>, hash: Option<&FileHash>) -> Pairing {
    if root.join(path).is_file() {
        return Pairing::Path;
    }
    if let Some(to) = id.and_then(|id| by_file_id(root, id)) {
        return Pairing::Moved { to, by: Rung::FileId };
    }
    let Some(hash) = hash.filter(|h| h.is_usable() && (MIN_SEARCHED_BYTES..=MAX_HASHED_BYTES).contains(&h.size)) else {
        return Pairing::Orphaned { candidates: Vec::new() };
    };
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut found = search(root, hash);
    match found.len() {
        0 => Pairing::Orphaned { candidates: Vec::new() },
        1 => Pairing::Moved { to: found.remove(0), by: Rung::Hash },
        _ => {
            let mut with_the_name: Vec<String> = found.iter().filter(|p| p.rsplit('/').next() == Some(name)).cloned().collect();
            if with_the_name.len() == 1 {
                return Pairing::Moved { to: with_the_name.remove(0), by: Rung::Hash };
            }
            // the ones with the old name first
            found.sort_by_key(|p| p.rsplit('/').next() != Some(name));
            found.truncate(MAX_CANDIDATES);
            Pairing::Orphaned { candidates: found }
        }
    }
}

/// rung 2: the file the ID names, when it is a regular file inside the root
fn by_file_id(root: &Path, id: &FileId) -> Option<String> {
    let found = path_of(id)?;
    let real_root = std::fs::canonicalize(root).ok()?;
    let found = std::fs::canonicalize(found).ok()?;
    if !found.is_file() || !FileId::of(&found)?.same_file(id) {
        return None;
    }
    let relative = relative_to(&real_root, &found)?;
    (!inside_private(&relative)).then_some(relative)
}

/// `path` relative to `root`, `/`-separated (None: not inside it)
fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let inside = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = inside.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// a path in `.git/` or `.microspace/`, which the search never looks in
fn inside_private(relative: &str) -> bool {
    relative.split('/').next().is_some_and(|first| first == ".git" || first == ".microspace")
}

/// rung 3: the files of the microspace with this content, in path order. Not
/// `.git/`, `.microspace/`, a nested microspace, a symlink, or a file git
/// ignores; only files of the hash's size are read, and the search stops after
/// `MAX_HASHED_FILES` of them or `SEARCH_BUDGET`
pub fn search(root: &Path, hash: &FileHash) -> Vec<String> {
    search_within(root, hash, MAX_HASHED_FILES, SEARCH_BUDGET)
}

pub(crate) fn search_within(root: &Path, hash: &FileHash, max_files: usize, budget: Duration) -> Vec<String> {
    let started = Instant::now();
    // git's word counts only when the microspace itself is not in an ignored place
    let honour_git = crate::gitignore::ignored(root, root) != Some(true);
    let mut hashed = 0usize;
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                let name = entry.file_name();
                if name == ".git" || name == ".microspace" || path.join(".microspace").is_dir() {
                    continue;
                }
                pending.push(path);
            } else if kind.is_file() {
                if started.elapsed() >= budget || hashed >= max_files {
                    found.sort();
                    return found;
                }
                if entry.metadata().map(|m| m.len()).ok() != Some(hash.size) {
                    continue;
                }
                if honour_git && crate::gitignore::ignored(root, &path) == Some(true) {
                    continue;
                }
                hashed += 1;
                if digest(&path).is_some_and(|(value, _)| value == hash.value) {
                    if let Some(relative) = relative_to(root, &path) {
                        found.push(relative);
                    }
                }
            }
        }
    }
    found.sort();
    found
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use microprotocol::file_session::FileId;

    extern "C" {
        /// the path of the object with this ID on the volume with this
        /// `fsid`; the length written (with the NUL), or -1
        fn fsgetpath(buf: *mut c_char, buflen: libc::size_t, fsid: *mut libc::fsid_t, obj_id: u64) -> libc::ssize_t;
    }

    /// the UUID of the volume `path` is on, `8F2C0B6E-1D54-4C1E-9B7A-3A6E5D0C4F11`
    pub fn volume_uuid(path: &Path) -> Option<String> {
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: a zeroed attrlist is the documented starting point; getattrlist
        // writes at most the buffer's length, a length word then the 16 UUID bytes
        let mut list: libc::attrlist = unsafe { std::mem::zeroed() };
        list.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        list.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID;
        let mut buffer = [0u8; 4 + 16];
        let rc = unsafe {
            libc::getattrlist(c_path.as_ptr(), &mut list as *mut libc::attrlist as *mut c_void,
                              buffer.as_mut_ptr() as *mut c_void, buffer.len(), 0)
        };
        if rc != 0 || u32::from_ne_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) < buffer.len() as u32 {
            return None;
        }
        let u = &buffer[4..];
        Some(format!("{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
                     u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15]))
    }

    /// every mounted volume: its `fsid` and where it is mounted
    fn mounts() -> Vec<(libc::fsid_t, PathBuf)> {
        let mut table: *mut libc::statfs = std::ptr::null_mut();
        // SAFETY: getmntinfo points `table` at its own buffer of `count` entries
        let count = unsafe { libc::getmntinfo(&mut table, libc::MNT_NOWAIT) };
        if count <= 0 || table.is_null() {
            return Vec::new();
        }
        (0..count as usize).map(|i| {
            let entry = unsafe { &*table.add(i) };
            let on = unsafe { CStr::from_ptr(entry.f_mntonname.as_ptr()) };
            (entry.f_fsid, PathBuf::from(std::ffi::OsStr::from_bytes(on.to_bytes())))
        }).collect()
    }

    pub fn path_of(id: &FileId) -> Option<PathBuf> {
        let mut fsid = mounts().into_iter().find_map(|(fsid, mount)| {
            let it_is = match &id.volume {
                Some(volume) => volume_uuid(&mount).as_deref() == Some(volume.as_str()),
                None => std::os::unix::fs::MetadataExt::dev(&std::fs::metadata(&mount).ok()?) == id.device,
            };
            it_is.then_some(fsid)
        })?;
        let mut buffer = vec![0 as c_char; 4 * libc::PATH_MAX as usize];
        // SAFETY: fsgetpath writes a NUL-terminated path of at most `buflen` bytes
        let written = unsafe { fsgetpath(buffer.as_mut_ptr(), buffer.len(), &mut fsid, id.inode) };
        if written <= 0 {
            return None;
        }
        let path = unsafe { CStr::from_ptr(buffer.as_ptr()) };
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use std::path::{Path, PathBuf};

    use microprotocol::file_session::FileId;

    pub fn volume_uuid(_path: &Path) -> Option<String> {
        None
    }

    pub fn path_of(_id: &FileId) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests;
