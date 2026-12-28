//! The files the system prompt is built from, opened without following a link an agent may have planted.
//!
//! A sandboxed command can write `$(microspace-config)/AGENTS.md`, `rules/`, `skills/` and the like, so `ln -s ~/.config/fx-agents/secrets/x
//! AGENTS.md` would put a file the sandbox denies it into the prompt, which the model then repeats. So each file and folder is opened
//! one name at a time, relative to a handle on a root agents cannot write, with `O_NOFOLLOW` (`microharness_convos::confined`).
//! A link is followed only when it is declared in tier 2's `[toolbox.links]` (`microspace.local.toml`, which no sandboxed command
//! can write), or is a system link; any other link is skipped, and said at start-up. A followed link that leads into a shipped
//! secret is skipped too, whatever its entry says.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use microharness_config::config;
use microharness_config::config::links;
use microharness_config::config::toolbox::ShippedSecrets;
use microharness_convos::confined::{self, Declared, Dir, Kind};

/// a link that was not followed: where it is, what it says, and where it really leads (none when it leads nowhere)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub path: PathBuf,
    pub target: PathBuf,
    pub real: Option<PathBuf>,
}

/// the longest a path is shown at in a warning: a link's name and target are strings an agent chose
const SHOWN: usize = 200;

fn shown(path: &Path) -> String {
    let text = path.display().to_string().escape_debug().to_string();
    match text.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text,
    }
}

impl Refused {
    /// the start-up warning for it: escaped and capped, with what to do about a link made on purpose
    pub fn warning(&self) -> String {
        let leads = match &self.real {
            Some(real) => format!("to {}", shown(real)),
            None => format!("nowhere ({})", shown(&self.target)),
        };
        let declare = self.entry().map(|line| format!("; {}", links::declare_hint(&line))).unwrap_or_default();
        format!("{} is a link {leads}, and is not followed: it is not declared (a sandboxed command may have planted it), so it is left out of the prompt{declare}",
                shown(&self.path))
    }

    /// the `[toolbox.links]` line that would declare it, when it leads somewhere
    pub fn entry(&self) -> Option<String> {
        self.real.as_ref().map(|real| links::entry_line(&self.path, real, real.is_dir()))
    }
}

/// the start-up warning for a prompt file with other hard links, which is left out of the prompt
pub fn hard_link_warning(path: &Path, links: u64) -> String {
    format!("{} has {links} hard links, and is not read: a sandboxed command may have linked it to a file it may not read (`ln`), so it is left out of the prompt; make it a copy, not a hard link", shown(path))
}

/// the start-up warning for a link that leads into a path the shipped rules deny (`~/.ssh/`): it is not followed, whatever
/// the user declared, since no secret goes into the prompt
pub fn secret_link_warning(link: &Path, real: &Path, secret: &Path) -> String {
    format!("[symlink: {} -> {}] is not followed: it leads into {}, which the shipped rules deny as a secret, and no secret is read into the prompt \
             (a `secret = \"ok\"` on a [toolbox.links] entry admits a tool's reads, never the prompt's); it is left out of the prompt",
            shown(link), shown(real), shown(secret))
}

/// a folder of the prompt's sources: a root agents cannot write, and the names below it, opened one at a time
#[derive(Debug, Clone)]
pub struct Spot {
    root: PathBuf,
    below: Vec<OsString>,
}

impl Spot {
    /// `below` names under `root`
    pub fn under(root: &Path, below: &[&str]) -> Spot {
        Spot { root: root.to_path_buf(), below: below.iter().map(OsString::from).collect() }
    }

    /// a folder that is its own root (a test's, or one the user names)
    pub fn alone(dir: &Path) -> Spot {
        Spot { root: dir.to_path_buf(), below: Vec::new() }
    }
}

/// opens what the prompt reads, keeping the links it would not follow
pub struct Reader {
    declared: Declared,
    secrets: ShippedSecrets,
    refused: RefCell<Vec<Refused>>,
    hard_linked: RefCell<Vec<confined::HardLinked>>,
    /// the links followed into a secret the user has not accepted: the link, where it leads, and the secret
    into_secrets: RefCell<Vec<(PathBuf, PathBuf, PathBuf)>>,
}

impl Reader {
    /// a reader that follows the links the loaded config declares (none, when none is loaded)
    pub fn new() -> Reader {
        let secrets = if config::is_loaded() { config::cfg().toolbox.secrets.clone() } else { ShippedSecrets::default() };
        Reader::declaring(confined::declared(), secrets)
    }

    /// a reader that follows the links `declared` names, and never one into `secrets`
    pub fn declaring(declared: Declared, secrets: ShippedSecrets) -> Reader {
        Reader { declared, secrets, refused: RefCell::new(Vec::new()), hard_linked: RefCell::new(Vec::new()), into_secrets: RefCell::new(Vec::new()) }
    }

    /// the links not followed so far, each once, in the order met
    pub fn refused(&self) -> Vec<Refused> {
        let mut out: Vec<Refused> = Vec::new();
        for r in self.refused.borrow().iter() {
            if !out.iter().any(|seen| seen.path == r.path) {
                out.push(r.clone());
            }
        }
        out
    }

    /// the files not read because they have other hard links, each once, in the order met
    pub fn hard_linked(&self) -> Vec<(PathBuf, u64)> {
        let mut out: Vec<(PathBuf, u64)> = Vec::new();
        for h in self.hard_linked.borrow().iter() {
            if !out.iter().any(|(path, _)| *path == h.path) {
                out.push((h.path.clone(), h.links));
            }
        }
        out
    }

    /// the links met that lead into a shipped secret, and so are not followed, each once, in the order met: the link, its real path
    /// and the secret
    pub fn into_secrets(&self) -> Vec<(PathBuf, PathBuf, PathBuf)> {
        let mut out: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
        for s in self.into_secrets.borrow().iter() {
            if !out.iter().any(|seen| seen.0 == s.0) {
                out.push(s.clone());
            }
        }
        out
    }

    /// the shipped secret that `path`, or what it leads to, is or lies under: the literal ones and the `/**/` tails, ignoring case,
    /// whatever any allow says (an include never reads one, though a tool may with the user's `secret = "ok"`)
    pub fn secret_at(&self, path: &Path) -> Option<PathBuf> {
        self.secrets.secret_at(path).or_else(|| self.secrets.secret_at(&std::fs::canonicalize(path).ok()?))
    }

    /// whether the link at `link`, now followed to `real`, leads into a shipped secret: if so it is noted, and not read
    fn leads_into_secret(&self, link: PathBuf, real: &Path) -> bool {
        let Some(secret) = self.secret_at(real) else { return false };
        self.into_secrets.borrow_mut().push((link, real.to_path_buf(), secret));
        true
    }

    /// note a read refused for hard links (anything else is not one)
    fn note_hard_links(&self, e: &std::io::Error) {
        if let Some(h) = confined::hard_linked(e) {
            self.hard_linked.borrow_mut().push(confined::HardLinked { path: h.path.clone(), links: h.links });
        }
    }

    /// note a link the walk would not follow, to be said at start-up
    fn refuse(&self, e: &std::io::Error) {
        if let Some(link) = confined::link_refused(e) {
            let real = std::fs::canonicalize(&link.path).ok();
            self.refused.borrow_mut().push(Refused { path: link.path.clone(), target: link.target.clone(), real });
        }
    }

    /// the folder `name` in `parent`, followed only through a declared (or system) link, and never into a shipped secret; none
    /// when it is missing or refused
    pub fn folder(&self, parent: &Dir, name: &OsStr) -> Option<Dir> {
        // in last known good the name may be sent elsewhere (`confined::reroute`); production opens it as it stands
        let at = parent.join(name);
        let sent = confined::reroute(&at);
        let opened = if sent == at { parent.open_dir(name) } else { Dir::open(&sent, &self.declared) };
        match opened {
            // a followed link is walked again from `/`, so the handle's path is its real path
            Ok(dir) if dir.path() != parent.join(name) && self.leads_into_secret(parent.join(name), dir.path()) => None,
            Ok(dir) => Some(dir),
            Err(e) => {
                self.refuse(&e);
                None
            }
        }
    }

    /// the folder of `spot`: the root, then each name through [`Reader::folder`]
    pub fn open(&self, spot: &Spot) -> Option<Dir> {
        let root = Dir::open_root_declaring(&spot.root, self.declared.clone()).ok()?;
        spot.below.iter().try_fold(root, |dir, name| self.folder(&dir, name))
    }

    /// the text of the file `name` in `parent`, followed only through a declared (or system) link, and never into a shipped secret;
    /// none when it is missing, refused or not text
    pub fn file(&self, parent: &Dir, name: &OsStr) -> Option<String> {
        if matches!(parent.kind(name), Ok(Kind::Link)) {
            let at = parent.join(name);
            if let Ok(real) = std::fs::canonicalize(&at) {
                if self.leads_into_secret(at, &real) {
                    return None;
                }
            }
        }
        let at = parent.join(name);
        let sent = confined::reroute(&at);
        let read = if sent == at {
            parent.read_sole_file(name)
        } else {
            match (sent.parent(), sent.file_name()) {
                (Some(dir), Some(file)) => Dir::open(dir, &self.declared).and_then(|d| d.read_sole_file(file)),
                _ => Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
            }
        };
        match read {
            Ok(bytes) => String::from_utf8(bytes).ok(),
            Err(e) => {
                self.note_hard_links(&e);
                self.refuse(&e);
                None
            }
        }
    }

    /// the text of the file `name` below the root of `spot` (as [`Reader::open`] reaches it)
    pub fn file_in(&self, spot: &Spot, name: &str) -> Option<String> {
        self.file(&self.open(spot)?, OsStr::new(name))
    }

    /// the names in `dir` that are files or links, with the extension `ext`, sorted
    pub fn files_with(&self, dir: &Dir, ext: &str) -> Vec<OsString> {
        let Ok(entries) = dir.entries() else { return Vec::new() };
        entries.into_iter().filter(|(name, kind)| matches!(kind, Kind::File | Kind::Link) && Path::new(name).extension().and_then(|e| e.to_str()) == Some(ext))
            .map(|(name, _)| name).collect()
    }

    /// the names in `dir` that are folders or links, sorted (a link is kept: it may lead to a folder)
    pub fn folders(&self, dir: &Dir) -> Vec<OsString> {
        let Ok(entries) = dir.entries() else { return Vec::new() };
        entries.into_iter().filter(|(_, kind)| matches!(kind, Kind::Dir | Kind::Link)).map(|(name, _)| name).collect()
    }
}

impl Default for Reader {
    fn default() -> Reader {
        Reader::new()
    }
}

#[cfg(test)]
mod tests;
