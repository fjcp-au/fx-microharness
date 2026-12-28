//! How the harness's own code, which runs outside the sandbox, touches a path agents can write: through
//! mitp's no-follow walk (`microprotocol_util::nofollow`), with the links the user declared.
//!
//! - **The walk:** each component is opened relative to the last handle with `O_NOFOLLOW`; a link is refused with
//!   a [`LinkRefused`] naming where it leads, unless it is declared or a system link (macOS's `/tmp`)
//! - **Declared links:** the `[toolbox.links]` table, set once at config load with [`set_declared`]; every walk
//!   here takes them
//! - **Start folders** (the microspace, the macrospace, the user config folder) are resolved once, with
//!   [`add_start_folder`]: a path below one is walked from its real path, so a microspace opened through a link of
//!   the user's still opens
//! - **Deleting never follows:** a removal unlinks a link, declared or not, and never enters it

use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::{fs::File, io};

pub use microprotocol_util::nofollow::{hard_linked, link_refused, Declared, Dir, HardLinked, Kind, Leads, LinkRefused, Links, Removed, MAX_DEPTH};

#[cfg(test)]
mod tests;

/// the declared links every walk here takes
static DECLARED: RwLock<Option<Declared>> = RwLock::new(None);

/// the start folders: each as it was given, and its real path
static STARTS: RwLock<Vec<(PathBuf, PathBuf)>> = RwLock::new(Vec::new());

/// a rewrite of the path to be opened, set only for a process that runs from last known good
type Rewrite = Box<dyn Fn(&Path) -> PathBuf + Send + Sync>;

/// where reads are sent instead (`install::apply`); none for production, which opens each path as given
static REWRITE: RwLock<Option<Rewrite>> = RwLock::new(None);

/// send every later open through `rewrite` (a process in last known good reads the user config's links through its own
/// install); never called for production
pub fn set_rewrite(rewrite: impl Fn(&Path) -> PathBuf + Send + Sync + 'static) {
    *REWRITE.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(rewrite));
}

/// `path` as it is to be opened: rewritten when a rewrite is set
///
/// - **Reads only matter:** the rewrite names the user config's installer links and the macrospace's wow links, which no
///   sandboxed command and no harness code writes through; anything else is returned as given
/// - **The prompt's reader** (`prompt_files::Reader`) opens by name and calls this for each name it opens
pub fn reroute(path: &Path) -> PathBuf {
    match REWRITE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(rewrite) => rewrite(path),
        None => path.to_path_buf(),
    }
}

fn rewritten(path: PathBuf) -> PathBuf {
    reroute(&path)
}

/// set the declared links (from `[toolbox.links]`, at config load)
pub fn set_declared(declared: Declared) {
    *DECLARED.write().unwrap_or_else(|e| e.into_inner()) = Some(declared);
}

/// the declared links set so far (none before config load)
pub fn declared() -> Declared {
    DECLARED.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// resolve a start folder once: a path below it (as given, or as its real path) is then walked from its real path;
/// a folder that cannot be resolved is left out
pub fn add_start_folder(path: &Path) {
    let Ok(real) = std::fs::canonicalize(path) else { return };
    let mut starts = STARTS.write().unwrap_or_else(|e| e.into_inner());
    if !starts.iter().any(|(given, _)| given == path) {
        starts.push((path.to_path_buf(), real));
    }
}

/// the start folder `path` is below (the deepest), as its real path and the rest of `path`
fn start_of(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let starts = STARTS.read().unwrap_or_else(|e| e.into_inner());
    starts
        .iter()
        .flat_map(|(given, real)| [given, real].into_iter().filter_map(move |base| Some((real.clone(), path.strip_prefix(base).ok()?.to_path_buf(), base.components().count()))))
        .max_by_key(|(_, _, depth)| *depth)
        .map(|(real, rel, _)| (real, rel))
}

/// `path` made absolute, from the working folder when it is relative
fn absolute(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() { Ok(path.to_path_buf()) } else { Ok(std::env::current_dir()?.join(path)) }
}

/// open a start folder: resolved once, with the declared links followed below it
pub fn open_root(path: &Path) -> io::Result<Dir> {
    Dir::open_root_declaring(path, declared())
}

/// open the folder at `path`: from its start folder when it is below one, else walked from `/`
pub fn open(path: &Path) -> io::Result<Dir> {
    let path = rewritten(absolute(path)?);
    match start_of(&path) {
        Some((real, rel)) => open_root(&real)?.open_rel(&rel),
        None => Dir::open(&path, &declared()),
    }
}

/// the folder `path` is in, and its name
fn parent_of(path: &Path) -> io::Result<(Dir, std::ffi::OsString)> {
    // rewritten as a whole, so that a file the rewrite names itself (the user's `AGENTS.md`) is sent too
    let path = rewritten(absolute(path)?);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("'{}' is not a file path", path.display())));
    };
    Ok((open(parent)?, name.to_os_string()))
}

/// open the file at `path` for reading, walked as [`open`] does
pub fn open_file(path: &Path) -> io::Result<File> {
    let (dir, name) = parent_of(path)?;
    dir.open_file(&name)
}

/// how many links at the end of a path [`real_path`] follows, one after another
const MAX_LAST_HOPS: usize = 40;

/// the real path of the file or folder at `path`: where the walk went, past every link on the way (a
/// [`LinkRefused`] error for one that is neither declared nor a system link)
///
/// - **the walk's own path,** never a second resolve of `path` by name, which a link swapped in after the walk would lead
///   elsewhere
/// - `.` and `..` are taken lexically
/// - a link at the end is checked, then its target walked in turn; nothing but a link is opened there (a planted pipe
///   would block)
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    real_path_after(path, 0)
}

/// [`real_path`], `hops` links in at the end
fn real_path_after(path: &Path, hops: usize) -> io::Result<PathBuf> {
    let path = lexical(&absolute(path)?);
    if path.parent().is_none() {
        return Ok(path);
    }
    let (dir, name) = parent_of(&path)?;
    let real = if dir.kind(&name)? == Kind::Link {
        dir.open_file(&name)?;
        if hops >= MAX_LAST_HOPS {
            return Err(io::Error::other(format!("{}: more than {MAX_LAST_HOPS} links followed", path.display())));
        }
        real_path_after(&dir.path().join(dir.read_link(&name)?), hops + 1)?
    } else {
        dir.join(&name)
    };
    #[cfg(test)]
    tests::after_walk();
    Ok(real)
}

/// `path` with `.` dropped and each `..` taking off the name before it
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// the bytes of the file at `path`, walked as [`open`] does
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    let (dir, name) = parent_of(path)?;
    dir.read_file(&name)
}

/// the bytes of the file at `path`, walked as [`open`] does, unless it has other hard links (a [`HardLinked`] error):
/// for a source of the prompt
pub fn read_sole(path: &Path) -> io::Result<Vec<u8>> {
    let (dir, name) = parent_of(path)?;
    dir.read_sole_file(&name)
}
