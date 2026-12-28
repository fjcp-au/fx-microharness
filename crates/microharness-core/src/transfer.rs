//! The transfer folder (`.microspace/transfer/`, or `MICA_TRANSFER_DIR`): where a tool's attachments land
//! before the harness moves them into the conversation's.
//!
//! Every agent may write it, so a link planted at it, or below its anchor, must not lead the harness
//! anywhere. It is opened once, from the realpath of the root agents cannot write
//! (`toolbox.transfer_anchor`), one component at a time with no link followed
//! (`microharness_convos::confined`), and every use goes through that handle: the start-up sweep,
//! attachment promotion and the attach write. A link at the folder is logged with its target, shown
//! as a start-up warning, and the folder is left alone.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use microharness_config::config;
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_convos::confined::{Dir, Kind, Removed};

/// the names the sweep leaves: the tracked `.gitignore`
const KEEP: &[&str] = &[".gitignore"];

enum State {
    Unopened,
    /// the folder it was opened for, and its handle
    Open(PathBuf, Arc<Dir>),
    /// the folder it was refused for, and why
    Refused(PathBuf, String),
}

static STATE: Mutex<State> = Mutex::new(State::Unopened);

/// the folder at `dir` below `anchor`, made where missing, no link followed
pub fn open_below(anchor: &Path, dir: &Path) -> io::Result<Dir> {
    let rel = dir.strip_prefix(anchor)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not below {}", dir.display(), anchor.display())))?;
    microharness_convos::confined::open_root(anchor)?.create_dir_all(rel)
}

/// open the configured transfer folder (once per folder) and keep the handle
fn ensure() -> Option<Arc<Dir>> {
    let toolbox = &config::cfg().toolbox;
    let mut state = STATE.lock().expect("transfer lock");
    match &*state {
        State::Open(dir, handle) if *dir == toolbox.transfer_dir => return Some(handle.clone()),
        State::Refused(dir, _) if *dir == toolbox.transfer_dir => return None,
        _ => {}
    }
    match open_below(&toolbox.transfer_anchor, &toolbox.transfer_dir) {
        Ok(handle) => {
            let handle = Arc::new(handle);
            *state = State::Open(toolbox.transfer_dir.clone(), handle.clone());
            Some(handle)
        }
        Err(e) => {
            let why = format!("the transfer folder {} is left alone, and no attachment can be made: {e}", toolbox.transfer_dir.display());
            *state = State::Refused(toolbox.transfer_dir.clone(), why);
            None
        }
    }
}

/// open the transfer folder at start-up; the handle is kept for every later use
pub fn open() {
    *STATE.lock().expect("transfer lock") = State::Unopened;
    let _ = ensure();
}

/// the handle on the transfer folder, opened at start-up: none when it was refused (a link)
pub fn handle() -> Option<Arc<Dir>> {
    ensure()
}

/// why the transfer folder is not in use, if it was refused
pub fn refusal() -> Option<String> {
    ensure();
    match &*STATE.lock().expect("transfer lock") {
        State::Refused(_, why) => Some(why.clone()),
        _ => None,
    }
}

/// empty the transfer folder: promotion moves (never copies), so anything left is a crashed tool run's orphan.
/// The tracked `.gitignore` stays; a link in it is unlinked, its target never touched
pub fn sweep() -> Removed {
    handle().map(|dir| dir.remove_contents(KEEP)).unwrap_or_default()
}

/// write a new file `name` into the transfer folder; refused when `name` is not one plain name, or the folder is
pub fn write_new(name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = handle().ok_or_else(|| io::Error::other(refusal().unwrap_or_else(|| "the transfer folder is not open".into())))?;
    dir.write_new(OsStr::new(name), bytes)
}

#[cfg(test)]
type Hook = Box<dyn Fn(&Dir, &OsStr)>;

#[cfg(test)]
thread_local! {
    /// called between the kind check and the rename of a promotion: where a test swaps the file for a link
    static AFTER_KIND: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
}

/// move the regular file `name` of the transfer folder into `dest` (no link, folder or fifo is ever moved); whether it moved.
/// An agent can swap the file for a link, or a hard link to a file elsewhere, between the check and the rename, and the
/// harness reads `dest` by path afterwards: so what landed is checked again through `dest` (which agents cannot write)
/// and removed there unless it is a regular file with no other hard link
pub fn promote(name: &str, dest: &Dir) -> bool {
    let Some(dir) = handle() else { return false };
    let name = OsStr::new(name);
    if !dir.kind(name).is_ok_and(|kind| kind == Kind::File) {
        return false;
    }
    #[cfg(test)]
    AFTER_KIND.with(|hook| if let Some(f) = hook.borrow().as_ref() { f(&dir, name) });
    if dir.rename_into(name, dest, name).is_err() {
        return false;
    }
    if dest.is_lone_file(name).unwrap_or(false) {
        return true;
    }
    // a link, a folder or a hard link landed: unlinked there, its target never touched
    if let Err(e) = dest.remove_entry(name) {
        let text = format!("[WARNING: {}: not promoted, and could not be removed: {e}]", dest.join(name).display());
        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Warning });
    }
    false
}

#[cfg(test)]
mod tests;
