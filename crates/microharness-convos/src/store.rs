//! The conversation store: a microspace's `agents/` folder --- list, resolve a
//! target, create, rename, archive and delete, with the lock probes each needs.
//!
//! Anything in `agents/` not named with a stamp (`z_archive/`, say) is not a
//! conversation: never listed, resolved or switched to.
//!
//! A store made with a root (`with_root`, as `for_microspace` does) also holds the agents the scan finds as
//! packages (`packages`): listed and resolved beside the old store's, and the old store's name rules cover both:
//!
//! - a package's `path` is its `conversation/` folder (where its `meta.json` and `mica.lock` are, as an old
//!   agent's folder holds them), and its `id` its folder's path from the root
//! - a lookup by stamp or name that misses scans once more before it says so
//! - a lookup that hits a package whose folder is gone (moved or deleted since the scan) scans again first
//! - a folder agent's name is unique among the microspace's: when an old agent and a package, or two packages,
//!   have one, the old agent keeps it, else the earliest stamp does (never the most recently active, so a name,
//!   and the mail address with it, never moves to whoever last ran), and the other has no slug (`clash`),
//!   reached by its stamp
//! - a copy (a second package with a stamp, or a package with the stamp of an old agent, which is the original in
//!   phase 1) is reached by its `id` alone
//! - a store with a root makes new agents as packages (`new_agent`), and renames, archives and deletes a package as the
//!   old store's agents (`package` has them); a store with no root (an anonymous folder) keeps its agents in its `agents/`
//! - the old store's agents are moved into packages by `migrate`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use microprotocol_util::clock::LocalTime;
use serde_json::{json, Value};

use crate::lock::{self, Recorded, LOCK_FILE};
use crate::meta::Meta;
use crate::names;
use crate::packages::{self, Package};

pub mod claim;
mod migrate;
mod package;
mod tmp;
pub use migrate::{add_gitignore_lines, Migrated, Migration, MOVED_FILE};
pub use package::{agent_field, read_agent_json, remove_agent_field, set_agent_field, write_agent_json};
pub use tmp::Swept;

/// inside the agents folder: where an archived agent goes
pub const ARCHIVE_DIR: &str = "z_archive";

/// inside a microspace's dotdir: the agents folder (`agents/` since the agents rename; a reader of another repo finds it
/// through `microprotocol_util::locations::agent_store_in`, which falls back to the old `convos/` until it is upgraded)
pub use microprotocol_util::locations::AGENTS_DIR;

/// the microspace's conversations folder
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    /// the microspace's `tmp/`, where each conversation has a folder (see `tmp`)
    tmp: Option<PathBuf>,
    /// the microspace's root, which the scan for packages starts at; none: no package is looked for
    root: Option<PathBuf>,
    /// the packages the last scan found (shared by the clones of this store)
    found: Arc<Mutex<Option<Vec<Package>>>>,
}

/// why a target named no one conversation; `listed` is what to show the
/// human: every conversation when none matched, the matches when several did
#[derive(Debug, PartialEq)]
pub enum Unresolved {
    NotFound { listed: Vec<String> },
    Ambiguous { listed: Vec<String> },
}

/// why a conversation was not deleted
#[derive(Debug)]
pub enum DeleteFailed {
    /// a live session holds it: the holder's identity
    Locked(String),
    Io(std::io::Error),
}

/// why a conversation was not archived
#[derive(Debug)]
pub enum ArchiveFailed {
    /// a live session holds it: the holder's identity
    Locked(String),
    /// the archive already has one of that name
    Exists(PathBuf),
    /// not a conversation of this store
    NotAConversation,
    Io(std::io::Error),
}

/// why a conversation was not renamed
#[derive(Debug)]
pub enum RenameFailed {
    /// the name slugifies to nothing
    Empty { name: String },
    /// the conversation's directory has no stamp to keep
    NoStamp,
    /// a file agent is named by its file
    FileAgent,
    /// another conversation already has this slug
    Taken { slug: String, by: String },
    /// a directory of the new name exists
    Exists(String),
    /// another live session holds it: the holder's identity
    Locked(String),
    Io(std::io::Error),
}

/// a conversation after a rename
#[derive(Debug, PartialEq, Eq)]
pub struct Renamed {
    pub path: PathBuf,
    /// the directory moved (false: it already had that slug)
    pub moved: bool,
}

/// why a copied package was not made an agent of its own (`new_agent_from_copy`)
#[derive(Debug)]
pub enum CopyFailed {
    /// the scan finds no live package there: none, an archived one, or another microspace's
    NotAPackage,
    /// another live session holds it: the holder's identity
    Locked(String),
    Io(std::io::Error),
}

/// one conversation, as a listing reports it
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    /// the stamp, `2026-11-15-120431+1100`
    pub stamp: String,
    /// the directory name: `<stamp>[-<slug>]`
    pub id: String,
    pub slug: Option<String>,
    /// the slug; else the stamp's six-digit time if no other conversation
    /// shares it; else the stamp
    pub short: String,
    /// RFC 3339: meta.json's `last-active`, else the stamp
    pub last_active: String,
    /// RFC 3339: meta.json's `last-human`, when a human last spoke to it; None when never (or from an older MICA)
    pub last_human: Option<String>,
    /// a live session holds it (this process's own sessions count)
    pub held: bool,
    /// who holds it, from its lock record; None when it is not held
    pub holder: Option<String>,
    /// what a file conversation is about; None for a folder conversation
    pub about: Option<Value>,
    /// the name as typed, when it was named
    pub name: Option<String>,
    /// starred (`meta.json`'s `starred`): a front end lists it first in its group
    pub starred: bool,
    /// a package's folder, its path from the microspace root (`docs/engineer.agent`); None for an agent in the old store
    pub package: Option<String>,
    /// a file agent whose file is gone
    pub lost: bool,
    /// a package whose stamp another has
    pub copy: bool,
    /// the folder agent that lost a name clash: no slug, reached by its stamp
    pub clash: bool,
}

impl Entry {
    /// the listing's JSON form (`fx-microharness --list-agents --json`); `last_human` is left out when never set,
    /// and `starred`, `package`, `lost`, `copy` and `clash` unless they are so
    pub fn to_json(&self) -> Value {
        let mut item = json!({"stamp": self.stamp, "id": self.id, "slug": self.slug, "short": self.short,
                              "last_active": self.last_active, "held": self.held, "about": self.about,
                              "name": self.name, "holder": self.holder});
        if let (Some(last_human), Value::Object(map)) = (&self.last_human, &mut item) {
            map.insert("last_human".into(), json!(last_human));
        }
        if let Value::Object(map) = &mut item {
            for (key, on) in [("starred", self.starred), ("lost", self.lost), ("copy", self.copy), ("clash", self.clash)] {
                if on {
                    map.insert(key.into(), json!(true));
                }
            }
            if let Some(package) = &self.package {
                map.insert("package".into(), json!(package));
            }
        }
        item
    }
}

/// one agent of either place, as resolving and listing see it
#[derive(Debug, Clone)]
struct Cand {
    /// an old agent's folder; a package's `conversation/` folder
    path: PathBuf,
    /// the old folder's name; the package's path from the root
    id: String,
    stamp: String,
    /// the name it answers to (a file agent's package: its file's path from the root); none for an unnamed one,
    /// and the clash's loser
    slug: Option<String>,
    /// the stamp's six-digit time
    time: String,
    package: Option<Package>,
    clash: bool,
}

impl Cand {
    fn of_old(path: PathBuf) -> Cand {
        Cand { id: file_name(&path), stamp: names::stamp_of(&path).unwrap_or_default(), slug: names::slug_of(&path),
               time: names::conversation_time(&path), package: None, clash: false, path }
    }

    fn of_package(p: &Package, root: &Path) -> Cand {
        let slug = if p.agent.is_file_agent() { p.file_path(root) } else { p.name_slug() };
        Cand { path: p.conversation(), id: p.id.clone(), stamp: p.stamp().to_string(), slug,
               time: p.stamp().get(11..17).unwrap_or_default().to_string(), package: Some(p.clone()), clash: false }
    }

    fn copy(&self) -> bool {
        self.package.as_ref().is_some_and(|p| p.copy)
    }

    /// a folder agent: its name is unique among the microspace's
    fn is_folder_agent(&self) -> bool {
        self.package.as_ref().is_none_or(|p| !p.agent.is_file_agent())
    }

    /// what a bare name resolves by: the slug, else the stamp's time
    fn conversation_id(&self) -> String {
        self.slug.clone().unwrap_or_else(|| self.time.clone())
    }

    /// when it was last active, as UTC epoch seconds: meta.json's `last-active`, else the stamp
    fn active_epoch(&self) -> i64 {
        Meta::read(&self.path).last_active.as_deref().and_then(iso_epoch).unwrap_or_else(|| self.stamp_epoch())
    }

    fn stamp_epoch(&self) -> i64 {
        microprotocol_util::clock::parse_stamp(&self.stamp).unwrap_or(i64::MIN)
    }

    /// the order of a listing: the later first
    fn order_key(&self) -> (i64, i64, String) {
        (self.active_epoch(), self.stamp_epoch(), self.id.clone())
    }
}

/// settle the folder agents' names: of those with one slug where a package is among them, an old agent keeps it
/// over a package (phase 1); else the earliest stamp keeps it; the others lose it (`clash`). It never goes by who was
/// active last: a name, and the mail address with it, must not move to whichever agent ran most recently. Old agents
/// alone are left as they are (they resolve as ambiguous, as they always did)
fn settle_names(cands: &mut [Cand]) {
    let mut by_slug: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, c) in cands.iter().enumerate().filter(|(_, c)| c.is_folder_agent() && !c.copy()) {
        if let Some(slug) = &c.slug {
            by_slug.entry(slug.clone()).or_default().push(i);
        }
    }
    let groups: Vec<&Vec<usize>> = by_slug.values().filter(|g| g.len() > 1 && g.iter().any(|&i| cands[i].package.is_some())).collect();
    for group in groups {
        let old: Vec<usize> = group.iter().copied().filter(|&i| cands[i].package.is_none()).collect();
        let losers: Vec<usize> = if old.is_empty() {
            // a stamp that does not parse sorts last, so a malformed package never keeps the name
            let keeper = group.iter().copied().min_by_key(|&i| (cands[i].stamp_epoch() == i64::MIN, cands[i].stamp_epoch(), cands[i].id.clone())).expect("a group");
            group.iter().copied().filter(|&i| i != keeper).collect()
        } else {
            group.iter().copied().filter(|&i| cands[i].package.is_some()).collect()
        };
        for i in losers {
            cands[i].slug = None;
            cands[i].clash = true;
        }
    }
}

/// one conversation's flock probed and released at once: whether a live
/// session holds it; a free one whose lock record is stale has it cleared, and
/// `on_cleared` is told. Where the lock cannot be opened for writing (a sandboxed listing: the built-in rules refuse
/// any write in a package) it is probed read-only, which still tells a held one, and a stale record stays
fn probe_one(convo: &Path, on_cleared: &mut impl FnMut(&Path, &Recorded)) -> bool {
    let lock = convo.join(LOCK_FILE);
    let opened = std::fs::OpenOptions::new().read(true).write(true).open(&lock).or_else(|_| std::fs::File::open(&lock));
    let Ok(file) = opened else { return false };
    match lock::try_flock(&file) {
        Ok(false) => true,
        Ok(true) => {
            if let Some(r) = lock::clear_if_stale(convo, &file) { // under our flock, released as the file closes
                on_cleared(convo, &r);
            }
            false
        }
        Err(_) => false,
    }
}

/// an agent's name: an old agent's folder's name; `<stamp>[-<slug>]` for a package's `conversation/` folder
fn file_name(path: &Path) -> String {
    names::dir_name(path)
}

/// a package's folder name without `.agent` (`new-agent`, `engineer`); none for an old agent
fn folder_of(c: &Cand) -> Option<&str> {
    c.package.as_ref()?;
    let name = c.id.rsplit('/').next()?;
    Some(name.strip_suffix(microprotocol_util::locations::package_suffix().as_str()).unwrap_or(name))
}

/// the name the user sees an agent by among `all`, never its stamp where it has another: the first of its slug (a file
/// agent: its file's path), its package's folder name (`new-agent`) and, for an unnamed old agent, its short name
/// (`short_of`) that resolves to the agent itself; else its `id` (a package's path from the root, an old agent's
/// folder name), which always does. A copy: its package's path
fn display_of(c: &Cand, all: &[Cand]) -> String {
    if c.copy() {
        return c.id.clone();
    }
    let old_unnamed = c.package.is_none() && c.slug.is_none();
    let forms = [c.slug.clone(), folder_of(c).map(str::to_string), old_unnamed.then(|| short_of(c, all))];
    forms.into_iter().flatten()
        .find(|form| matches!(lookup(all, form, None), Lookup::Found(p) if p == c.path))
        .unwrap_or_else(|| c.id.clone())
}

/// the display names (`display_of`) of `cands` among `all`, sorted
fn display_names(cands: &[&Cand], all: &[Cand]) -> Vec<String> {
    let mut names: Vec<String> = cands.iter().map(|c| display_of(c, all)).collect();
    names.sort();
    names
}

/// a target written as a path, as a path from the microspace `root`: a leading `$/` or `./`, or the root itself (as
/// given, or its real path), and a trailing `/` taken off (`$/docs/x.md` gives `docs/x.md`)
fn target_path(arg: &str, root: Option<&Path>) -> String {
    let mut t = arg.trim_end_matches('/');
    if let Some(root) = root.filter(|_| t.starts_with('/')) {
        let real = microprotocol_util::locations::realpath(root);
        for r in [root, real.as_path()] {
            if let Ok(below) = Path::new(t).strip_prefix(r) {
                t = below.to_str().unwrap_or(t);
                break;
            }
        }
    }
    t.strip_prefix("$/").or_else(|| t.strip_prefix("./")).unwrap_or(t).to_string()
}

/// the agent a non-empty target names among `all`: see `Store::resolve`. A copy is reached by its `id` alone
fn resolve_in(all: &[Cand], arg: &str, root: Option<&Path>) -> Result<PathBuf, Unresolved> {
    match lookup(all, arg, root) {
        Lookup::Found(path) => Ok(path),
        Lookup::Missing(live) => Err(Unresolved::NotFound { listed: display_names(&live, all) }),
        Lookup::Tied(candidates) => Err(Unresolved::Ambiguous { listed: display_names(&candidates, all) }),
    }
}

/// what a target finds among `all`, before any name is put to the agents of a miss or a tie
enum Lookup<'a> {
    /// the one agent it names
    Found(PathBuf),
    /// none: the live agents
    Missing(Vec<&'a Cand>),
    /// more than one: the agents it names
    Tied(Vec<&'a Cand>),
}

/// the lookup behind `resolve_in`, and behind `display_of`'s check that a name finds its own agent
fn lookup<'a>(all: &'a [Cand], arg: &str, root: Option<&Path>) -> Lookup<'a> {
    let path = target_path(arg, root);
    if let Some(exact) = all.iter().find(|c| c.id == arg || (!path.is_empty() && c.package.is_some() && c.id == path)) {
        return Lookup::Found(exact.path.clone());
    }
    let live: Vec<&Cand> = all.iter().filter(|c| !c.copy()).collect();
    let candidates: Vec<&Cand> = if names::stamp_prefix_re().is_match(arg) {
        live.iter().copied().filter(|c| c.stamp.starts_with(arg)).collect()
    } else {
        let wanted = names::slug(arg);
        let named: Vec<&Cand> = live.iter().copied().filter(|c| c.time == arg || c.conversation_id() == wanted
            || c.slug.as_deref() == Some(arg) || (!path.is_empty() && c.slug.as_deref() == Some(path.as_str()))).collect();
        // a package's folder name only when nothing answers to the target: `b/engineer.agent` lost the name
        // `engineer` to another, and does not tie with it
        let suffix = microprotocol_util::locations::package_suffix();
        let folder = path.strip_suffix(suffix.as_str()).unwrap_or(&path);
        if named.is_empty() && !folder.is_empty() {
            live.iter().copied().filter(|c| folder_of(c) == Some(folder)).collect()
        } else {
            named
        }
    };
    match candidates.len() {
        1 => Lookup::Found(candidates[0].path.clone()),
        // a full name from before a rename (a window's saved one, a restart's): the stamp never changes, so it
        // still names the one agent that has it
        0 => match names::stamp_of(Path::new(arg)) {
            Some(stamp) if live.iter().filter(|c| c.stamp == stamp).count() == 1 =>
                Lookup::Found(live.iter().find(|c| c.stamp == stamp).expect("one with the stamp").path.clone()),
            _ => Lookup::Missing(live),
        },
        _ => Lookup::Tied(candidates),
    }
}

/// an agent's short name among `all`: its slug; else the stamp's six-digit time, if no other unnamed one has the
/// same; else the full stamp
fn short_of(c: &Cand, all: &[Cand]) -> String {
    if let Some(slug) = &c.slug {
        return slug.clone();
    }
    let shared = all.iter().filter(|o| o.path != c.path && o.slug.is_none() && o.time == c.time).count();
    if c.time.is_empty() || shared > 0 { c.stamp.clone() } else { c.time.clone() }
}

/// when a session last worked on the conversation, as UTC epoch seconds:
/// meta.json's last-active, else the conversation's stamp. never a file mtime
pub fn last_active(path: &Path) -> i64 {
    Meta::read(path).last_active.as_deref().and_then(iso_epoch).unwrap_or_else(|| names::stamp_epoch(path))
}

/// an RFC 3339 time (`2026-11-06T13:01:58+11:00`, fractions and `Z` allowed)
/// as UTC epoch seconds
pub fn iso_epoch(text: &str) -> Option<i64> {
    let (date, rest) = (text.get(..10)?, text.get(10..)?);
    let rest = rest.strip_prefix('T')?;
    let (hms, zone) = (rest.get(..8)?, rest.get(8..)?);
    let zone = zone.strip_prefix('.').map_or(zone, |f| f.trim_start_matches(|c: char| c.is_ascii_digit()));
    let offset = match zone {
        "Z" => "+0000".to_string(),
        z if z.len() == 6 && z.as_bytes()[3] == b':' => format!("{}{}", &z[..3], &z[4..]),
        _ => return None,
    };
    microprotocol_util::clock::parse_stamp(&format!("{date}-{}{offset}", hms.replace(':', "")))
}

impl Store {
    /// the store in `dir` (a microspace's `agents/`; it need not exist yet)
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), tmp: None, root: None, found: Arc::default() }
    }

    /// the store of the microspace rooted at `root`: its `.microspace/agents/` (`convos/` while only that exists, or
    /// neither does: `agent_store_in`), and the packages a scan of `root` finds,
    /// with `<root>/tmp/` as its tmp root
    pub fn for_microspace(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self::new(microprotocol_util::locations::agent_store_in(&root.join(microprotocol_util::locations::DEFAULT_DOTDIR)))
            .with_tmp(root.join(microprotocol_util::locations::TMP_DIR)).with_root(root)
    }

    /// the store also holds the packages a scan of the microspace at `root` finds
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = Some(root.into());
        self
    }

    /// the packages of the microspace, archived and copies too: the last scan's, or a scan made now (`fresh`, or
    /// when there is none yet). A scan of a store with no root finds none
    pub fn packages(&self, fresh: bool) -> Vec<Package> {
        let Some(root) = &self.root else { return Vec::new() };
        let mut found = self.found.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if fresh || found.is_none() {
            let mut scanned = packages::scan(root);
            // phase 1: an old agent with a package's stamp is the original, the package its copy
            let old: BTreeSet<String> = self.old_paths().iter().filter_map(|p| names::stamp_of(p)).collect();
            for p in scanned.iter_mut().filter(|p| !p.archived && old.contains(p.stamp())) {
                p.copy = true;
            }
            *found = Some(scanned);
        }
        found.clone().unwrap_or_default()
    }

    /// every agent, the old store's and the packages', their names settled; `fresh` scans for packages now
    fn cands(&self, fresh: bool) -> Vec<Cand> {
        let mut all: Vec<Cand> = self.old_paths().into_iter().map(Cand::of_old).collect();
        if let Some(root) = &self.root {
            all.extend(self.packages(fresh).iter().filter(|p| !p.archived).map(|p| Cand::of_package(p, root)));
        }
        settle_names(&mut all);
        all
    }

    /// scan for packages now, after one was made, moved or removed (the last scan's agents count as known, so a copy
    /// never takes an agent's place)
    pub fn rescan(&self) {
        self.packages(true);
    }

    /// `cands` from the last scan, unless a package of it has lost its folder (a `git mv`, a pull, a delete since the
    /// scan): then scanned again, so a lookup never answers with a folder that is gone, and a resume never writes
    /// into it (a ghost)
    fn live_cands(&self) -> Vec<Cand> {
        let all = self.cands(false);
        if all.iter().any(|c| c.package.is_some() && !c.path.is_dir()) { self.cands(true) } else { all }
    }

    /// the store of an anonymous folder `folder` (a session opened with
    /// `--anonymous`, in a folder with no `.microspace/`): its anonymous state
    /// dir's agent store (the same rule). No tmp root: nothing is written into the folder
    pub fn for_anonymous(folder: &str) -> Self {
        Self::new(microprotocol_util::locations::agent_store_in(&microprotocol_util::locations::anonymous_state_dir(folder)))
    }

    /// the store of the folder `root`, whichever it is: the microspace's
    /// (`for_microspace`) when it has a `.microspace/`, else the anonymous
    /// folder's (`for_anonymous`)
    pub fn for_folder(root: &str) -> Self {
        if Path::new(root).join(microprotocol_util::locations::DEFAULT_DOTDIR).is_dir() {
            Self::for_microspace(root)
        } else {
            Self::for_anonymous(root)
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// every agent's folder: the old store's (`old_paths`) and the packages' `conversation/` folders of the last scan
    /// (a copy and an archived one left out)
    pub fn paths(&self) -> Vec<PathBuf> {
        let mut all = self.old_paths();
        all.extend(self.packages(false).iter().filter(|p| !p.archived && !p.copy).map(Package::conversation));
        all
    }

    /// the old store's agent directories: every subdir of `agents/` carrying a stamp name, except a ghost (see `is_ghost`)
    pub fn old_paths(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        entries.filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir() && names::stamp_of(p).is_some() && !self.is_ghost(p)).collect()
    }

    /// a ghost: a directory holding only the claude core's session file, beside a directory of the same stamp that holds more.
    /// A renamed conversation's still-running core makes one at the old name when its turn ends; it is no conversation, and
    /// is never listed or resolved
    pub fn is_ghost(&self, path: &Path) -> bool {
        let Some(stamp) = names::stamp_of(path) else { return false };
        holds_only_session(path) && std::fs::read_dir(&self.dir).into_iter().flatten().filter_map(Result::ok).map(|e| e.path())
            .any(|p| p != path && p.is_dir() && names::stamp_of(&p).as_deref() == Some(stamp.as_str()) && !holds_only_session(&p))
    }

    /// remove a ghost (see `is_ghost`); true when it was one and is gone, false when it is none (nothing is touched)
    pub fn remove_ghost(&self, path: &Path) -> bool {
        self.is_ghost(path) && std::fs::remove_dir_all(path).is_ok()
    }

    /// remove every ghost of the store (see `is_ghost`), as one pass; how many went. Safe at any time: a ghost always has
    /// a real twin, and a live core that writes another is closed (and the new one removed) by its session
    pub fn remove_ghosts(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return 0 };
        let found: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
        found.iter().filter(|p| self.remove_ghost(p)).count()
    }

    /// the conversation a non-empty target names: a full directory name or a package's path from the root (which
    /// wins outright: `<stamp>` is not ambiguous beside `<stamp>-twin`), a leading
    /// part of the stamp, the unique six-digit time, the unique slug, a file agent's file, or a package's folder name
    /// (`new-agent`, `.agent` optional). A path may start `$/`, `./` or the root, and end `/`. Only
    /// the store's own subdirectories are candidates, so an archived
    /// conversation is never one. A part of a directory name or slug is no
    /// target here (see `resolve_prefix`). What a miss or a tie lists are display names (`display_of`), each a target
    /// that names its one agent
    pub fn resolve(&self, arg: &str) -> Result<PathBuf, Unresolved> {
        let root = self.root.as_deref();
        match resolve_in(&self.live_cands(), arg, root) {
            // a miss scans for packages once more before it says so: one may have come (a pull, a copy) since
            Err(Unresolved::NotFound { .. }) if root.is_some() => resolve_in(&self.cands(true), arg, root),
            other => other,
        }
    }

    /// the copy a target names, for the start check: a name, slug, time, stamp or folder name that only copies answer
    /// to (`resolve` passes them over), scanned afresh. Of several copies it names, the first: the refusal names the
    /// rest. None when it names no copy
    pub fn resolve_copy(&self, arg: &str) -> Option<PathBuf> {
        let mut copies: Vec<Cand> = self.cands(true).into_iter().filter(Cand::copy).collect();
        for package in copies.iter_mut().filter_map(|c| c.package.as_mut()) {
            package.copy = false; // so the lookup weighs them as it does the live agents
        }
        match lookup(&copies, arg, self.root.as_deref()) {
            Lookup::Found(path) => Some(path),
            Lookup::Tied(named) => named.first().map(|c| c.path.clone()),
            Lookup::Missing(_) => None,
        }
    }

    /// `resolve`, and when that finds nothing, the unique conversation whose
    /// directory name or slug starts with the target (`2026-01-04-090000+0100-f`,
    /// or `fo` for `fox`). What `resolve` finds, or finds ambiguous, is its
    /// answer here too, so a prefix never overrides a full name; a caller that
    /// deletes on the answer should prefer plain `resolve`
    pub fn resolve_prefix(&self, arg: &str) -> Result<PathBuf, Unresolved> {
        match self.resolve(arg) {
            Err(Unresolved::NotFound { listed }) if !arg.is_empty() => {
                let wanted = names::slug(arg);
                let cands = self.live_cands();
                let found: Vec<&Cand> = cands.iter().filter(|c| !c.copy() && (c.id.starts_with(arg)
                    || (!wanted.is_empty() && c.slug.as_deref().is_some_and(|s| s.starts_with(&wanted))))).collect();
                match found.len() {
                    0 => Err(Unresolved::NotFound { listed }),
                    1 => Ok(found[0].path.clone()),
                    _ => Err(Unresolved::Ambiguous { listed: display_names(&found, &cands) }),
                }
            }
            other => other,
        }
    }

    /// every agent (a copy left out) with the name the user sees it by (`display_of`), sorted by that name
    pub fn display_listing(&self) -> Vec<(PathBuf, String)> {
        let all = self.live_cands();
        let mut named: Vec<(PathBuf, String)> = all.iter().filter(|c| !c.copy()).map(|c| (c.path.clone(), display_of(c, &all))).collect();
        named.sort_by(|a, b| a.1.cmp(&b.1));
        named
    }

    /// the name the user sees the agent at `conversation` by (`display_of`), scanning again when the last scan has no such
    /// agent (one just made or moved); for one the store still has not, its slug or its stamp's time, never the stamp
    pub fn display_name(&self, conversation: &Path) -> String {
        let real = microprotocol_util::locations::realpath(conversation);
        let named = |all: Vec<Cand>| all.iter().find(|c| c.path == conversation || c.path == real).map(|c| display_of(c, &all));
        named(self.live_cands()).or_else(|| self.root.as_ref().and_then(|_| named(self.cands(true))))
            .unwrap_or_else(|| names::conversation_id(conversation))
    }

    /// probe every conversation's flock, one at a time and released at once.
    /// The names held by an active agent; a free one whose lock record names a dead
    /// pid or another program has that record cleared, and `on_cleared` is told
    fn probe_all(&self, mut on_cleared: impl FnMut(&Path, &Recorded)) -> BTreeSet<String> {
        self.paths().into_iter().filter(|convo| probe_one(convo, &mut on_cleared)).map(|convo| file_name(&convo)).collect()
    }

    /// whether a live session holds this conversation (this process's own
    /// sessions count): its flock probed once and released at once, a stale lock
    /// record cleared on the way. False for a conversation with no lock file
    pub fn is_held(&self, conversation: &Path) -> bool {
        probe_one(conversation, &mut |_, _| {})
    }

    /// the pid of the live session that holds the conversation, from its lock
    /// record; None when it is not held, or its record names no pid this build
    /// reads
    pub fn holder_pid(&self, conversation: &Path) -> Option<i32> {
        self.is_held(conversation).then(|| lock::recorded(conversation)).flatten().map(|r| r.pid)
    }

    /// the conversation names another live session holds; `own`, this session's
    /// own conversation, is excluded. Stale lock records are cleared on the way,
    /// so readers that never flock rarely see a false "in use"
    pub fn locked_names(&self, own: Option<&Path>) -> BTreeSet<String> {
        self.locked_names_with(own, |_, _| {})
    }

    /// `locked_names`, telling `on_cleared` of each stale record it cleared
    pub fn locked_names_with(&self, own: Option<&Path>, on_cleared: impl FnMut(&Path, &Recorded)) -> BTreeSet<String> {
        let mut held = self.probe_all(on_cleared);
        if let Some(own) = own {
            held.remove(&file_name(own));
        }
        held
    }

    /// every conversation, most recently active first (a tie goes to the newer
    /// stamp, then the later name), with who holds it. `fresh` scans for packages now; without it the last scan's
    /// answer stands (a caller that lists often, a live front end's refresh, asks for a scan only when one is wanted)
    pub fn list(&self, fresh: bool) -> Vec<Entry> {
        let all = self.cands(fresh);
        let mut keyed: Vec<((i64, i64, String), &Cand)> = all.iter().map(|c| (c.order_key(), c)).collect();
        keyed.sort_by(|a, b| b.0.cmp(&a.0));
        keyed.into_iter().map(|(_, c)| {
            let meta = Meta::read(&c.path);
            let starred = meta.starred();
            let is_held = probe_one(&c.path, &mut |_, _| {});
            let package = c.package.as_ref();
            // the name as typed: a package's `agent.json` says it
            let name = package.map_or_else(|| meta.name.clone(), |p| p.agent.name.clone().or_else(|| meta.name.clone()));
            let about = meta.about.clone().or_else(|| package.and_then(|p| p.agent.about.clone()).map(Value::String));
            Entry {
                stamp: c.stamp.clone(),
                id: c.id.clone(),
                slug: c.slug.clone(),
                short: short_of(c, &all),
                last_active: meta.last_active.filter(|t| iso_epoch(t).is_some()).or_else(|| names::stamp_iso(&c.stamp)).unwrap_or_default(),
                last_human: meta.last_human.filter(|t| iso_epoch(t).is_some()),
                held: is_held,
                holder: is_held.then(|| lock::holder_summary(&c.path)),
                starred,
                about,
                name,
                path: c.path.clone(),
                package: package.map(|p| p.id.clone()),
                lost: package.is_some_and(|p| p.lost),
                copy: c.copy(),
                clash: c.clash,
            }
        }).collect()
    }

    /// the path a new conversation takes: `agents/YYYY-MM-DD-hhmmss±HHMM`, local
    /// time. Stamps have one-second resolution: a stamp already on disk (or one
    /// `is_taken` refuses) steps forward a
    /// second rather than reusing --- and overwriting --- that conversation.
    pub fn new_path(&self, is_taken: impl Fn(&str) -> bool) -> PathBuf {
        let mut t = std::time::SystemTime::now();
        loop {
            let stamp = LocalTime::at(t).stamp();
            let taken = std::fs::read_dir(&self.dir).map(|entries| entries.filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().starts_with(&stamp))).unwrap_or(false);
            if !taken && !is_taken(&stamp) {
                return self.dir.join(stamp);
            }
            t += std::time::Duration::from_secs(1);
        }
    }

    /// a new conversation on disk: its directory made, active now, and its
    /// tmp folder when the store has a tmp root
    pub fn create(&self, is_taken: impl Fn(&str) -> bool) -> std::io::Result<PathBuf> {
        let path = self.new_path(is_taken);
        std::fs::create_dir_all(&path)?;
        let _ = Meta::update(&path, |m| m.last_active = Some(LocalTime::now().iso_seconds()));
        // a linked `tmp` is refused (and said at start-up): the agent is still made, with no tmp folder
        match self.ensure_tmp(&path) {
            Err(e) if crate::confined::link_refused(&e).is_some() => {}
            other => {
                other?;
            }
        }
        Ok(path)
    }

    /// name a conversation: `-{slug}` appended to its stamp (slugs are unique
    /// across conversations), and the name as typed kept in its meta (`name`),
    /// for a title with its capitals and punctuation. `own` is this session's
    /// conversation, which a live-session check does not count. The directory
    /// stays where it is when it already has that slug.
    pub fn rename(&self, path: &Path, name: &str, own: Option<&Path>) -> Result<Renamed, RenameFailed> {
        let slug = names::slug(name);
        if slug.is_empty() {
            return Err(RenameFailed::Empty { name: name.to_string() });
        }
        if let Some(package) = names::package_of(path) {
            return self.rename_package(package, name, &slug, own);
        }
        let Some(stamp) = names::stamp_of(path) else { return Err(RenameFailed::NoStamp) };
        let to = path.with_file_name(format!("{stamp}-{slug}"));
        let moved = to != path;
        if moved {
            if let Some(clash) = self.cands(false).into_iter().find(|c| c.path != path && !c.copy() && c.conversation_id() == slug) {
                return Err(RenameFailed::Taken { slug, by: clash.id });
            }
            self.remove_ghost(&to); // a name this conversation once had, left behind by its core
            if to.exists() {
                return Err(RenameFailed::Exists(file_name(&to)));
            }
            if self.locked_names(own).contains(&file_name(path)) {
                return Err(RenameFailed::Locked(lock::holder_summary(path)));
            }
            std::fs::rename(path, &to).map_err(RenameFailed::Io)?;
        }
        let _ = Meta::update(&to, |m| m.name = Some(name.trim().to_string()));
        Ok(Renamed { path: to, moved })
    }

    /// the conversation whose slug is `name`'s, by its directory name: a name is taken when its slug is
    /// (None: free, or a name that slugifies to nothing)
    pub fn holder_of_name(&self, name: &str) -> Option<String> {
        let slug = names::slug(name);
        (!slug.is_empty()).then_some(())?;
        self.cands(false).into_iter().find(|c| !c.copy() && c.conversation_id() == slug).map(|c| c.id)
    }

    /// move a conversation to `agents/z_archive/`, where nothing lists it.
    /// Refused while a live session holds it (taken here, and kept until the
    /// move is done, so no session can start on it meanwhile). Its tmp folder
    /// goes with it.
    pub fn archive(&self, path: &Path) -> Result<PathBuf, ArchiveFailed> {
        self.archive_then(path, |_| {})
    }

    /// `archive`, with `then` run on the moved conversation while the lock is still held (the `archived` mark is
    /// written so); it runs only when the move is done
    pub fn archive_then(&self, path: &Path, then: impl FnOnce(&Path)) -> Result<PathBuf, ArchiveFailed> {
        self.archive_then_scanning(path, true, then)
    }

    /// `archive_then` for a one-shot command, which looks nothing up afterwards: the walk of the whole microspace
    /// that finds packages again is left out (150222)
    pub fn archive_then_once(&self, path: &Path, then: impl FnOnce(&Path)) -> Result<PathBuf, ArchiveFailed> {
        self.archive_then_scanning(path, false, then)
    }

    /// the package of the agent named `name` (its folder name, `fox` for `fox.agent`) when it is in `agents/` or the
    /// root, found by two lookups and no walk; `None` when it is elsewhere, and the caller walks
    pub fn package_named(&self, name: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let plain = !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "+._-".contains(c));
        if !plain {
            return None;
        }
        let folder = microprotocol_util::locations::package_name(name);
        [root.join(AGENTS_DIR).join(&folder), root.join(&folder)].into_iter()
            .find(|p| p.join("agent.json").is_file() && p.join("conversation").is_dir())
            .map(|p| p.join("conversation"))
    }

    fn archive_then_scanning(&self, path: &Path, rescan: bool, then: impl FnOnce(&Path)) -> Result<PathBuf, ArchiveFailed> {
        if let Some(package) = names::package_of(path) {
            return self.archive_package(package, rescan, then);
        }
        if path.parent() != Some(self.dir.as_path()) || names::stamp_of(path).is_none() {
            return Err(ArchiveFailed::NotAConversation);
        }
        let _guard = match take_for_removal(path) {
            Ok(guard) => guard,
            Err(holder) => return Err(ArchiveFailed::Locked(holder)),
        };
        let to = self.dir.join(ARCHIVE_DIR).join(file_name(path));
        if to.exists() {
            return Err(ArchiveFailed::Exists(to));
        }
        std::fs::create_dir_all(self.dir.join(ARCHIVE_DIR)).map_err(ArchiveFailed::Io)?;
        std::fs::rename(path, &to).map_err(ArchiveFailed::Io)?;
        then(&to);
        let _ = self.clear_tmp(path);
        Ok(to)
    }

    /// delete a conversation's directory: refused while a live session holds
    /// its flock (taken here, and kept until the directory is gone, so no session
    /// can start on it meanwhile). Its tmp folder goes with it.
    pub fn delete(&self, path: &Path) -> Result<(), DeleteFailed> {
        self.delete_hooked(path, false, || {}, || {})
    }

    /// `delete` for a caller that is itself a session: `own` says the
    /// conversation is the caller's own (it holds the flock, so there is none to
    /// take); `before` runs once the lock check has passed, just before the
    /// removal (close the record), and `on_failure` if the removal fails
    /// (reopen it)
    pub fn delete_hooked(&self, path: &Path, own: bool, before: impl FnOnce(), on_failure: impl FnOnce()) -> Result<(), DeleteFailed> {
        self.remove_hooked(path, own, before, on_failure, |doomed| std::fs::remove_dir_all(doomed).map(|()| None)).map(|_| ())
    }

    /// `delete_hooked`, but the agent goes to the Bin (`to_bin`), so the Finder can put it back: a user's delete.
    /// `Some` where it went; `None` off macOS, where it is removed
    pub fn bin_hooked(&self, path: &Path, own: bool, before: impl FnOnce(), on_failure: impl FnOnce()) -> Result<Option<PathBuf>, DeleteFailed> {
        self.remove_hooked(path, own, before, on_failure, crate::to_bin::to_bin)
    }

    /// the flock, the hooks, then `remove` on the agent's folder (its package's, for a package), then its tmp folder
    fn remove_hooked(&self, path: &Path, own: bool, before: impl FnOnce(), on_failure: impl FnOnce(),
                     remove: impl FnOnce(&Path) -> std::io::Result<Option<PathBuf>>) -> Result<Option<PathBuf>, DeleteFailed> {
        let _guard = if own {
            None
        } else {
            take_for_removal(path).map_err(DeleteFailed::Locked)?
        };
        before();
        // a package goes whole (its `agent.json` too); its stamp is read before it is gone, for the tmp folder
        let package = names::package_of(path);
        let stamp = names::stamp_of(path);
        let went = match remove(package.unwrap_or(path)) {
            Ok(went) => went,
            Err(e) => {
                on_failure();
                return Err(DeleteFailed::Io(e));
            }
        };
        let _ = match (package, stamp) {
            (Some(_), Some(stamp)) => self.clear_tmp(Path::new(&stamp)),
            _ => self.clear_tmp(path),
        };
        self.rescan();
        Ok(went)
    }
}

/// the claude core's file in a conversation's directory: its Claude session id
const CLAUDE_SESSION_FILE: &str = "claude-session";

/// a directory holding that one file and nothing else (a dotfile, a Finder's `.DS_Store` say, is not something): no
/// agent's record, so nothing for a data check to read and never a reason to refuse a microspace
pub fn holds_only_session(path: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(path) else { return false };
    let names: Vec<_> = entries.filter_map(Result::ok).map(|e| e.file_name()).filter(|n| !n.to_string_lossy().starts_with('.')).collect();
    names.len() == 1 && names[0] == CLAUDE_SESSION_FILE
}

/// the conversation's flock, held while it is removed or moved: `Ok(None)` when
/// there is no lock file (nobody holds it), `Err` the holder when a live
/// session does
/// the lock held while a conversation folder is moved: the folder's `mica.lock`, made when there is none, so the move is
/// always under a lock; the flock holds across the rename. `Err` names the holder
fn lock_for_move(path: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path.join(LOCK_FILE))
        .map_err(|e| format!("locking: {e}"))?;
    match lock::try_flock(&file) {
        Ok(false) => Err(format!("held by a live session: {}", lock::holder_summary(path))),
        Ok(true) => Ok(file),
        Err(e) => Err(format!("locking: {e}")),
    }
}

fn take_for_removal(path: &Path) -> Result<Option<std::fs::File>, String> {
    match std::fs::OpenOptions::new().read(true).write(true).open(path.join(LOCK_FILE)) {
        Ok(file) => match lock::try_flock(&file) {
            Ok(false) => Err(lock::holder_summary(path)),
            _ => Ok(Some(file)),
        },
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::{Acquired, Lock};

    const A: &str = "2026-01-03-140509+0100";
    const B: &str = "2026-01-04-090000+0100-fox";

    fn store_with(names: &[&str]) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        for n in names {
            std::fs::create_dir_all(dir.path().join(n)).unwrap();
        }
        std::fs::create_dir_all(dir.path().join(ARCHIVE_DIR).join("2026-01-01-000000+0000")).unwrap();
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    fn hold(store: &Store, name: &str) -> Lock {
        match Lock::acquire(&store.dir().join(name)).unwrap() {
            Acquired::Held(l) => l,
            Acquired::Busy => panic!("busy"),
        }
    }

    #[test]
    fn paths_are_the_stamped_directories_only() {
        let (_d, store) = store_with(&[A, B]);
        let mut names: Vec<String> = store.paths().iter().map(|p| file_name(p)).collect();
        names.sort();
        assert_eq!(names, [A, B]);
        assert!(Store::new("/nonexistent/convos").paths().is_empty());
    }

    /// what a renamed conversation's running core leaves: its session file alone, at the name the conversation had
    fn ghost_of(store: &Store, name: &str) -> PathBuf {
        let ghost = store.dir().join(name);
        std::fs::create_dir_all(&ghost).unwrap();
        std::fs::write(ghost.join(CLAUDE_SESSION_FILE), "{}").unwrap();
        ghost
    }

    #[test]
    fn a_directory_of_only_the_session_file_beside_its_renamed_twin_is_a_ghost_and_is_not_listed() {
        let renamed = format!("{A}-fox");
        let (_d, store) = store_with(&[&renamed]);
        std::fs::write(store.dir().join(&renamed).join("meta.json"), "{}").unwrap();
        let ghost = ghost_of(&store, A);
        assert!(store.is_ghost(&ghost));
        assert!(!store.is_ghost(&store.dir().join(&renamed)));
        let listed: Vec<String> = store.paths().iter().map(|p| file_name(p)).collect();
        assert_eq!(listed, std::slice::from_ref(&renamed));
        assert_eq!(store.list(true).len(), 1);
        assert_eq!(store.resolve(A).map(|p| file_name(&p)), Ok(renamed));
    }

    /// a client that saved the full name before a rename still finds the agent
    #[test]
    fn a_stale_full_name_resolves_by_its_stamp() {
        let renamed = format!("{A}-fox");
        let (_d, store) = store_with(&[&renamed]);
        let stale = format!("{A}-old-name");
        assert_eq!(store.resolve(&stale).map(|p| file_name(&p)), Ok(renamed));
        assert!(store.resolve("2026-01-03-140509+0100-x-y").is_ok(), "same stamp, other tail");
        assert!(matches!(store.resolve("2026-02-03-140509+0100-old"), Err(Unresolved::NotFound { .. })));
    }

    #[test]
    fn a_directory_of_only_the_session_file_with_no_twin_is_a_conversation_and_so_is_one_with_more() {
        let (_d, store) = store_with(&[]);
        let alone = ghost_of(&store, A);
        assert!(!store.is_ghost(&alone), "no other directory has its stamp");
        assert_eq!(store.paths(), std::slice::from_ref(&alone));
        // two of them, no real one: neither is hidden by the other
        let other = ghost_of(&store, &format!("{A}-fox"));
        assert!(!store.is_ghost(&alone) && !store.is_ghost(&other));
        // a twin beside a directory with more than the session file is no ghost
        let (_d, store) = store_with(&[A, &format!("{A}-fox")]);
        std::fs::write(store.dir().join(A).join(CLAUDE_SESSION_FILE), "{}").unwrap();
        std::fs::write(store.dir().join(A).join("meta.json"), "{}").unwrap();
        assert!(!store.is_ghost(&store.dir().join(A)));
    }

    #[test]
    fn removing_a_ghost_removes_only_a_ghost() {
        let renamed = format!("{A}-fox");
        let (_d, store) = store_with(&[&renamed]);
        std::fs::write(store.dir().join(&renamed).join("meta.json"), "{}").unwrap();
        let ghost = ghost_of(&store, A);
        assert!(!store.remove_ghost(&store.dir().join(&renamed)));
        assert!(store.dir().join(&renamed).join("meta.json").exists());
        assert!(store.remove_ghost(&ghost));
        assert!(!ghost.exists());
        assert!(!store.remove_ghost(&ghost), "gone is not a ghost");
    }

    #[test]
    fn a_conversation_renamed_back_to_a_name_a_ghost_holds_takes_it() {
        let (_d, store) = store_with(&[&format!("{A}-fox")]);
        std::fs::write(store.dir().join(format!("{A}-fox")).join("meta.json"), "{}").unwrap();
        let owl = store.rename(&store.dir().join(format!("{A}-fox")), "owl", None).unwrap();
        let ghost = ghost_of(&store, &format!("{A}-fox"));
        let back = store.rename(&owl.path, "fox", None).unwrap();
        assert_eq!(back.path, ghost, "the name is free again");
        assert!(back.path.join("meta.json").exists());
        assert!(!back.path.join(CLAUDE_SESSION_FILE).exists(), "the ghost's file went with the ghost");
    }

    #[test]
    fn a_dotfile_in_a_ghost_does_not_make_it_an_agent_and_goes_with_it() {
        let renamed = format!("{A}-fox");
        let (_d, store) = store_with(&[&renamed]);
        std::fs::write(store.dir().join(&renamed).join("meta.json"), "{}").unwrap();
        let ghost = ghost_of(&store, A);
        std::fs::write(ghost.join(".DS_Store"), "").unwrap();
        assert!(store.is_ghost(&ghost));
        assert_eq!(store.paths().len(), 1);
        assert!(store.remove_ghost(&ghost));
        assert!(!ghost.exists());
    }

    #[test]
    fn one_pass_removes_the_ghosts_beside_their_twins_and_only_those() {
        let (_d, store) = store_with(&[&format!("{A}-fox"), B]);
        std::fs::write(store.dir().join(format!("{A}-fox")).join("meta.json"), "{}").unwrap();
        std::fs::write(store.dir().join(B).join("meta.json"), "{}").unwrap();
        let ghost = ghost_of(&store, A);
        // no twin: kept; two only-session directories of one stamp, no real one: both kept
        let lone = ghost_of(&store, "2026-02-01-000000+0100");
        let pair = [ghost_of(&store, "2026-03-01-000000+0100"), ghost_of(&store, "2026-03-01-000000+0100-owl")];
        assert_eq!(store.remove_ghosts(), 1);
        assert!(!ghost.exists());
        assert!(lone.exists() && pair.iter().all(|p| p.exists()));
        assert!(store.dir().join(B).join("meta.json").exists());
        assert!(store.dir().join(ARCHIVE_DIR).exists(), "the archive is not touched");
        assert_eq!(store.remove_ghosts(), 0);
        assert_eq!(Store::new("/nonexistent/convos").remove_ghosts(), 0);
    }

    #[test]
    fn a_target_resolves_by_name_stamp_time_or_slug_and_never_to_the_archive() {
        let (_d, store) = store_with(&[A, B]);
        let at = |p: Result<PathBuf, Unresolved>| p.map(|p| file_name(&p));
        assert_eq!(at(store.resolve(A)), Ok(A.to_string()));
        assert_eq!(at(store.resolve("fox")), Ok(B.to_string()));
        assert_eq!(at(store.resolve("Fox")), Ok(B.to_string()));
        assert_eq!(at(store.resolve("140509")), Ok(A.to_string()));
        assert_eq!(at(store.resolve("2026-01-04")), Ok(B.to_string()));
        // what a miss or a tie lists are display names, never the stamps
        assert_eq!(at(store.resolve("2026-01")), Err(Unresolved::Ambiguous { listed: vec!["140509".into(), "fox".into()] }));
        assert_eq!(at(store.resolve("2026-01-01")), Err(Unresolved::NotFound { listed: vec!["140509".into(), "fox".into()] }));
        assert_eq!(at(store.resolve("zzz")), Err(Unresolved::NotFound { listed: vec!["140509".into(), "fox".into()] }));
    }

    #[test]
    fn an_exact_directory_name_wins_over_a_stamp_prefix_it_shares() {
        let twin = format!("{A}-twin");
        let (_d, store) = store_with(&[A, &twin]);
        let at = |p: Result<PathBuf, Unresolved>| p.map(|p| file_name(&p));
        assert_eq!(at(store.resolve(A)), Ok(A.to_string()), "the stamp is its own conversation's name");
        assert_eq!(at(store.resolve(&twin)), Ok(twin.clone()));
        // `140509` names the twin too, so the stamp is the one name that finds A alone
        assert_eq!(at(store.resolve("2026-01-03")), Err(Unresolved::Ambiguous { listed: vec![A.into(), "twin".into()] }));
        // only the twin on disk: the stamp is a prefix of exactly one
        let (_d, store) = store_with(&[&twin]);
        assert_eq!(at(store.resolve(A)), Ok(twin));
    }

    #[test]
    fn a_name_prefix_resolves_only_through_resolve_prefix() {
        let (_d, store) = store_with(&[A, B, "2026-01-05-100000+0100-fowl"]);
        let at = |p: Result<PathBuf, Unresolved>| p.map(|p| file_name(&p));
        let all = || vec!["140509".to_string(), "fowl".into(), "fox".into()];
        assert_eq!(at(store.resolve("fow")), Err(Unresolved::NotFound { listed: all() }), "resolve is stricter");
        assert_eq!(at(store.resolve_prefix("2026-01-04-090000+0100-f")), Ok(B.to_string()), "a directory name's prefix");
        assert_eq!(at(store.resolve_prefix("fox")), Ok(B.to_string()), "the slug itself, not a prefix of it, comes first");
        assert_eq!(at(store.resolve_prefix("fo")), Err(Unresolved::Ambiguous {
            listed: vec!["fowl".into(), "fox".into()] }), "two slugs start so");
        assert_eq!(at(store.resolve_prefix("fow")), Ok("2026-01-05-100000+0100-fowl".to_string()), "a slug's prefix");
        assert_eq!(at(store.resolve_prefix("fx")), Err(Unresolved::NotFound { listed: all() }));
    }

    #[test]
    fn a_store_is_made_from_a_microspace_root_or_an_anonymous_folder() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::for_microspace(root.path());
        assert_eq!(store.dir(), root.path().join(".microspace/convos"), "neither folder exists: the old name, by the lookup rule");
        assert_eq!(store.tmp_root(), Some(root.path().join("tmp").as_path()));
        let folder = root.path().to_str().unwrap();
        // a folder without a .microspace/ is an anonymous one: its state dir, and no tmp root
        let anonymous = Store::for_folder(folder);
        assert_eq!(anonymous.dir(), microprotocol_util::locations::anonymous_state_dir(folder).join("convos"));
        assert_eq!(anonymous.dir(), Store::for_anonymous(folder).dir());
        assert_eq!(anonymous.tmp_root(), None);
        std::fs::create_dir(root.path().join(".microspace")).unwrap();
        assert_eq!(Store::for_folder(folder).dir(), store.dir());
        assert_eq!(Store::for_folder(folder).tmp_root(), store.tmp_root());
        // once agents/ exists it is the store
        std::fs::create_dir_all(root.path().join(".microspace/agents")).unwrap();
        assert_eq!(Store::for_microspace(root.path()).dir(), root.path().join(".microspace/agents"));
    }

    #[test]
    fn one_conversations_hold_and_holder_are_asked_alone() {
        let (_d, store) = store_with(&[A, B]);
        let (a, b) = (store.dir().join(A), store.dir().join(B));
        assert!(!store.is_held(&a) && !store.is_held(&store.dir().join("missing")));
        assert_eq!(store.holder_pid(&a), None);
        let lock = hold(&store, A);
        assert!(store.is_held(&a) && !store.is_held(&b));
        assert_eq!(store.holder_pid(&a), Some(std::process::id() as i32));
        assert_eq!(store.holder_pid(&b), None);
        lock.release();
        assert!(!store.is_held(&a));
        assert_eq!(store.holder_pid(&a), None);
    }

    #[test]
    fn a_listing_says_who_holds_what_and_goes_most_recent_first() {
        let (_d, store) = store_with(&[A, B]);
        Meta::update(&store.dir().join(A), |m| m.last_active = Some("2026-01-09T10:00:00+01:00".into())).unwrap();
        Meta::update(&store.dir().join(B), |m| {
            m.name = Some("The Fox".into());
            m.about = Some(json!({"kind": "file", "path": "a.md", "file_id": null}));
        }).unwrap();
        let lock = hold(&store, A);
        let list = store.list(true);
        assert_eq!(list.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), [A, B]);
        let (a, b) = (&list[0], &list[1]);
        assert_eq!((a.stamp.as_str(), a.slug.clone(), a.short.as_str()), ("2026-01-03-140509+0100", None, "140509"));
        assert_eq!((a.last_active.as_str(), a.held), ("2026-01-09T10:00:00+01:00", true));
        assert!(a.holder.as_deref().unwrap().starts_with("pid "));
        assert_eq!((b.slug.as_deref(), b.short.as_str(), b.held, b.holder.clone()), (Some("fox"), "fox", false, None));
        assert_eq!(b.last_active, "2026-01-04T09:00:00+01:00", "from the stamp when meta has none");
        assert_eq!((b.name.as_deref(), b.about.is_some()), (Some("The Fox"), true));
        let json = a.to_json();
        for key in ["stamp", "id", "slug", "short", "last_active", "held", "about"] {
            assert!(json.get(key).is_some(), "{key}");
        }
        assert_eq!(json["slug"], Value::Null);
        assert_eq!(store.locked_names(None).into_iter().collect::<Vec<_>>(), [A]);
        assert!(store.locked_names(Some(&store.dir().join(A))).is_empty(), "our own is not another's");
        lock.release();
        assert!(!store.list(true)[0].held);
    }

    #[test]
    fn a_listing_carries_when_a_human_last_spoke_and_leaves_it_out_when_never() {
        let (_d, store) = store_with(&[A, B]);
        Meta::update(&store.dir().join(A), |m| m.last_human = Some("2026-01-09T10:30:00+01:00".into())).unwrap();
        Meta::update(&store.dir().join(B), |m| m.last_human = Some("not a time".into())).unwrap();
        let list = store.list(true);
        let a = list.iter().find(|e| e.id == A).unwrap();
        let b = list.iter().find(|e| e.id == B).unwrap();
        assert_eq!(a.last_human.as_deref(), Some("2026-01-09T10:30:00+01:00"));
        assert_eq!(a.to_json()["last_human"], "2026-01-09T10:30:00+01:00");
        assert_eq!(b.last_human, None, "a value that is no time is dropped, as last_active's is");
        assert!(b.to_json().get("last_human").is_none(), "absent, not null");
    }

    #[test]
    fn a_listing_clears_a_stale_record_and_says_so() {
        let (_d, store) = store_with(&[A]);
        std::fs::write(store.dir().join(A).join(LOCK_FILE),
                       format!("{{\"format\":\"{}\",\"version\":1,\"pid\":2147483646,\"started\":\"then\"}}", lock::LOCK_FORMAT)).unwrap();
        let mut told = Vec::new();
        assert!(store.locked_names_with(None, |p, r| told.push((file_name(p), r.pid))).is_empty());
        assert_eq!(told, [(A.to_string(), 2147483646)]);
        assert_eq!(std::fs::read_to_string(store.dir().join(A).join(LOCK_FILE)).unwrap(), "");
    }

    #[test]
    fn a_new_path_steps_past_a_taken_stamp() {
        let (_d, store) = store_with(&[]);
        let first = store.new_path(|_| false);
        std::fs::create_dir_all(&first).unwrap();
        let second = store.new_path(|_| false);
        assert_ne!(first, second);
        let third = store.new_path(|s| s == file_name(&second));
        assert_ne!(third, second);
        let made = store.create(|_| false).unwrap();
        assert!(made.is_dir() && Meta::read(&made).last_active.is_some());
        assert!(names::stamp_of(&made).is_some());
    }

    #[test]
    fn a_rename_keeps_the_stamp_and_refuses_what_clashes() {
        let (_d, store) = store_with(&[A, B]);
        let a = store.dir().join(A);
        assert!(matches!(store.rename(&a, "  !! ", None), Err(RenameFailed::Empty { .. })));
        assert!(matches!(store.rename(&store.dir().join("notes"), "x", None), Err(RenameFailed::NoStamp)));
        assert!(matches!(store.rename(&a, "Fox", None), Err(RenameFailed::Taken { by, .. }) if by == B));
        let lock = hold(&store, A);
        assert!(matches!(store.rename(&a, "Hen House", None), Err(RenameFailed::Locked(_))));
        let done = store.rename(&a, "Hen House", Some(&a)).unwrap();
        assert_eq!(done, Renamed { path: store.dir().join("2026-01-03-140509+0100-hen-house"), moved: true });
        assert_eq!(Meta::read(&done.path).name.as_deref(), Some("Hen House"));
        assert!(done.path.join(LOCK_FILE).exists(), "the lock file rode along");
        lock.release();
        let again = store.rename(&done.path, "hen   house!", None).unwrap();
        assert_eq!((again.moved, again.path.clone()), (false, done.path.clone()));
        assert_eq!(Meta::read(&again.path).name.as_deref(), Some("hen   house!"));
        std::fs::create_dir_all(store.dir().join("2026-01-03-140509+0100-owl")).unwrap();
        assert!(matches!(store.rename(&again.path, "owl", None), Err(RenameFailed::Taken { .. })));
    }

    #[test]
    fn a_name_is_taken_when_its_slug_is() {
        let (_d, store) = store_with(&[A, B]);
        assert_eq!(store.holder_of_name("Fox").as_deref(), Some(B));
        assert_eq!(store.holder_of_name("  FOX! ").as_deref(), Some(B));
        assert_eq!(store.holder_of_name("owl"), None);
        assert_eq!(store.holder_of_name(" !! "), None);
    }

    #[test]
    fn archiving_moves_it_out_of_the_listing_and_is_refused_while_held() {
        let (_d, store) = store_with(&[A, B]);
        let lock = hold(&store, A);
        assert!(matches!(store.archive(&store.dir().join(A)), Err(ArchiveFailed::Locked(_))));
        lock.release();
        let to = store.archive(&store.dir().join(A)).unwrap();
        assert_eq!(to, store.dir().join(ARCHIVE_DIR).join(A));
        assert!(to.is_dir() && !store.dir().join(A).exists());
        assert_eq!(store.paths().len(), 1);
        assert!(matches!(store.resolve(A), Err(Unresolved::NotFound { .. })));
        // one of that name is there already
        std::fs::create_dir_all(store.dir().join(A)).unwrap();
        assert!(matches!(store.archive(&store.dir().join(A)), Err(ArchiveFailed::Exists(_))));
        assert!(matches!(store.archive(&store.dir().join("notes")), Err(ArchiveFailed::NotAConversation)));
        assert!(matches!(store.archive(Path::new("/elsewhere/2026-01-03-140509+0100")), Err(ArchiveFailed::NotAConversation)));
    }

    #[test]
    fn deleting_is_refused_while_held_and_hooks_run_around_the_removal() {
        let (_d, store) = store_with(&[A, B]);
        let lock = hold(&store, A);
        match store.delete(&store.dir().join(A)) {
            Err(DeleteFailed::Locked(who)) => assert!(who.starts_with("pid ")),
            other => panic!("{other:?}"),
        }
        let order = std::cell::RefCell::new(Vec::new());
        // our own: no flock to take; the hooks bracket the removal
        let r = store.delete_hooked(&store.dir().join(A), true, || order.borrow_mut().push("before"), || order.borrow_mut().push("failed"));
        assert!(r.is_ok() && !store.dir().join(A).exists());
        assert_eq!(*order.borrow(), ["before"]);
        drop(lock);
        store.delete(&store.dir().join(B)).unwrap();
        // a failed removal: the target is a plain file
        let file = store.dir().join("2026-02-02-020202+0000");
        std::fs::write(&file, "x").unwrap();
        let order = std::cell::RefCell::new(Vec::new());
        assert!(matches!(store.delete_hooked(&file, false, || order.borrow_mut().push("before"), || order.borrow_mut().push("failed")),
                         Err(DeleteFailed::Io(_))));
        assert_eq!(*order.borrow(), ["before", "failed"]);
    }

    const P1: &str = "2026-11-27-100000+0800";
    const P2: &str = "2026-11-27-110000+0800";

    /// a microspace with an old agent `A` in `.microspace/agents/`, and its store reading packages
    fn space() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("m");
        std::fs::create_dir_all(root.join(".microspace").join(AGENTS_DIR).join(A)).unwrap();
        let store = Store::for_microspace(&root);
        (dir, root, store)
    }

    /// `rel` with each `.agent` as this build's package suffix: an inside test makes `*.agent-test` packages
    fn t(rel: &str) -> String {
        rel.replace(".agent", &microprotocol_util::locations::package_suffix())
    }

    /// `root/rel`, the suffix as `t` has it
    fn at(root: &Path, rel: &str) -> PathBuf {
        root.join(t(rel))
    }

    fn package_at(root: &Path, rel: &str, stamp: &str, name: &str) -> PathBuf {
        let path = at(root, rel);
        std::fs::create_dir_all(path.join("conversation")).unwrap();
        std::fs::write(path.join("agent.json"),
                       format!("{{\"format\":\"fx-agent\",\"version\":1,\"stamp\":\"{stamp}\",\"name\":\"{name}\"}}")).unwrap();
        std::fs::write(path.join("conversation/meta.json"), "{}").unwrap();
        path.join("conversation")
    }

    fn entry_of<'a>(list: &'a [Entry], id: &str) -> &'a Entry {
        let id = t(id);
        list.iter().find(|e| e.id == id).unwrap_or_else(|| panic!("no {id} in {:?}", list.iter().map(|e| &e.id).collect::<Vec<_>>()))
    }

    #[test]
    fn a_listing_holds_the_old_agents_and_the_packages() {
        let (_d, root, store) = space();
        let conversation = package_at(&root, "x/engineer.agent", P1, "engineer");
        std::fs::create_dir_all(root.join("z_archive")).unwrap();
        package_at(&root, "z_archive/gone.agent", P2, "gone");
        let list = store.list(true);
        assert_eq!(list.len(), 2, "{list:?}");
        let old = entry_of(&list, A);
        assert!(old.package.is_none() && !old.lost && !old.copy && !old.clash);
        let new = entry_of(&list, "x/engineer.agent");
        assert_eq!((new.stamp.as_str(), new.slug.as_deref(), new.short.as_str()), (P1, Some("engineer"), "engineer"));
        assert_eq!(new.package, Some(t("x/engineer.agent")));
        assert_eq!(new.path, conversation);
        assert_eq!(new.to_json()["package"], t("x/engineer.agent"));
        assert!(old.to_json().get("package").is_none() && old.to_json().get("clash").is_none());
        // by name, by id, by stamp; the archived one answers to none
        assert_eq!(store.resolve("engineer").unwrap(), conversation);
        assert_eq!(store.resolve(&t("x/engineer.agent")).unwrap(), conversation);
        assert_eq!(store.resolve(P1).unwrap(), conversation);
        assert!(matches!(store.resolve("gone"), Err(Unresolved::NotFound { .. })));
    }

    #[test]
    fn of_two_packages_with_one_name_the_earliest_stamp_keeps_it() {
        let (_d, root, store) = space();
        let early = package_at(&root, "a/engineer.agent", P1, "engineer");
        let late = package_at(&root, "b/engineer.agent", P2, "engineer");
        let list = store.list(true);
        let (kept, lost) = (entry_of(&list, "a/engineer.agent"), entry_of(&list, "b/engineer.agent"));
        assert!(kept.slug.as_deref() == Some("engineer") && !kept.clash);
        assert!(lost.slug.is_none() && lost.clash && lost.to_json()["clash"] == true);
        assert_eq!(lost.short, P2.get(11..17).unwrap());
        assert_eq!(store.resolve("engineer").unwrap(), early);
        // the loser is still reached by its id and its stamp
        assert_eq!(store.resolve(&t("b/engineer.agent")).unwrap(), late);
        assert_eq!(store.resolve(P2).unwrap(), late);
        // the loser takes the kept one's name: refused
        assert!(matches!(store.rename(&late, "engineer", None), Err(RenameFailed::Taken { .. })));
    }

    #[test]
    fn a_package_whose_stamp_does_not_parse_never_keeps_the_name() {
        let (_d, root, store) = space();
        package_at(&root, "a/engineer.agent", "not-a-stamp", "engineer"); // sorts first by id, and by a bare epoch
        let good = package_at(&root, "b/engineer.agent", P2, "engineer");
        let list = store.list(true);
        assert!(entry_of(&list, "b/engineer.agent").slug.as_deref() == Some("engineer"));
        assert!(entry_of(&list, "a/engineer.agent").clash);
        assert_eq!(store.resolve("engineer").unwrap(), good);
    }

    /// `last-active` written into a package's `conversation/meta.json`
    fn ran_at(conversation: &Path, when: &str) {
        std::fs::write(conversation.join("meta.json"), format!("{{\"last-active\":\"{when}\"}}")).unwrap();
    }

    #[test]
    fn a_name_does_not_move_when_the_other_agent_runs() {
        let (_d, root, store) = space();
        let early = package_at(&root, "a/engineer.agent", P1, "engineer");
        let late = package_at(&root, "b/engineer.agent", P2, "engineer");
        for (who, when) in [(&late, "2026-11-28T09:00:00+08:00"), (&early, "2026-11-29T09:00:00+08:00"), (&late, "2026-11-30T09:00:00+08:00")] {
            ran_at(who, when);
            assert_eq!(store.resolve("engineer").unwrap(), early, "after {who:?} ran at {when}");
            let list = store.list(true);
            assert!(!entry_of(&list, "a/engineer.agent").clash && entry_of(&list, "b/engineer.agent").clash);
        }
    }

    #[test]
    fn an_old_agent_keeps_a_name_over_a_package_whoever_is_earlier_or_ran_last() {
        let (_d, root, store) = space();
        let old = root.join(".microspace").join(AGENTS_DIR).join(format!("{A}-engineer"));
        std::fs::create_dir_all(&old).unwrap();
        // the package is earlier by its stamp and has run since
        let package = package_at(&root, "x/engineer.agent", "2025-12-31-100000+0800", "engineer");
        ran_at(&package, "2026-12-01T09:00:00+08:00");
        let list = store.list(true);
        let (kept, lost) = (entry_of(&list, &format!("{A}-engineer")), entry_of(&list, "x/engineer.agent"));
        assert!(kept.slug.as_deref() == Some("engineer") && !kept.clash, "{kept:?}");
        assert!(lost.slug.is_none() && lost.clash, "{lost:?}");
        assert_eq!(store.resolve("engineer").unwrap(), old);
        // the package is reached by its stamp and its id
        assert_eq!(store.resolve("2025-12-31-100000+0800").unwrap(), package);
        assert_eq!(store.resolve(&t("x/engineer.agent")).unwrap(), package);
    }

    #[test]
    fn a_package_with_an_old_agents_stamp_is_its_copy() {
        let (_d, root, store) = space();
        let package = package_at(&root, "x/hand-copied.agent", A, "hand-copied");
        let list = store.list(true);
        assert_eq!(list.len(), 2, "{list:?}");
        assert!(!entry_of(&list, A).copy && entry_of(&list, "x/hand-copied.agent").copy);
        // the stamp names the old agent alone (it was not ambiguous before packages), and the copy is reached by its id
        assert_eq!(store.resolve(A).unwrap(), root.join(".microspace").join(AGENTS_DIR).join(A));
        assert_eq!(store.resolve(&t("x/hand-copied.agent")).unwrap(), package);
        assert!(matches!(store.resolve("hand-copied"), Err(Unresolved::NotFound { .. })));
        // an archived package with the stamp is none
        std::fs::create_dir_all(root.join("z_archive")).unwrap();
        package_at(&root, "z_archive/old.agent", A, "old");
        assert_eq!(store.list(true).len(), 2);
    }

    #[test]
    fn a_package_that_moved_or_went_since_the_scan_is_not_answered_with_its_old_folder() {
        let (_d, root, store) = space();
        let old_place = package_at(&root, "a/engineer.agent", P1, "engineer");
        assert_eq!(store.resolve("engineer").unwrap(), old_place);
        // a `git mv`: the scan's answer is stale, and a resume would write a ghost folder at the old place
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::rename(at(&root, "a/engineer.agent"), at(&root, "b/engineer.agent")).unwrap();
        let new_place = at(&root, "b/engineer.agent/conversation");
        for target in ["engineer".to_string(), P1.to_string(), t("b/engineer.agent")] {
            assert_eq!(store.resolve(&target).unwrap(), new_place, "{target}");
        }
        std::fs::rename(at(&root, "b/engineer.agent"), at(&root, "c-engineer.agent")).unwrap();
        // the folder is the name: the renamed package answers to its new folder's name, not the old one
        assert_eq!(store.resolve_prefix("c-eng").unwrap(), at(&root, "c-engineer.agent/conversation"));
        assert!(matches!(store.resolve("engineer"), Err(Unresolved::NotFound { .. })));
        // deleted: it is no one
        std::fs::remove_dir_all(at(&root, "c-engineer.agent")).unwrap();
        assert!(matches!(store.resolve("c-engineer"), Err(Unresolved::NotFound { .. })));
        assert!(matches!(store.resolve(P1), Err(Unresolved::NotFound { .. })));
        assert!(!old_place.exists());
    }

    #[test]
    fn two_copies_are_listed_and_each_answers_to_its_id_alone() {
        let (_d, root, store) = space();
        let a = package_at(&root, "a/engineer.agent", P1, "engineer");
        let b = package_at(&root, "b/engineer.agent", P1, "engineer");
        let list = store.list(true);
        let copies: Vec<&Entry> = list.iter().filter(|e| e.copy).collect();
        assert_eq!(copies.len(), 2, "{list:?}");
        assert!(copies.iter().all(|c| c.to_json()["copy"] == true));
        assert!(matches!(store.resolve("engineer"), Err(Unresolved::NotFound { .. })));
        for copy in copies {
            assert_eq!(store.resolve(copy.package.as_deref().unwrap()).unwrap(), copy.path);
            assert!([&a, &b].contains(&&copy.path));
        }
    }

    /// every file under `dir` with its length and mtime
    fn snapshot(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let meta = std::fs::metadata(dir).unwrap();
        let mut out = vec![(dir.to_path_buf(), meta.len(), meta.modified().unwrap())];
        if meta.is_dir() {
            let mut children: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
            children.sort();
            for child in children {
                out.extend(snapshot(&child));
            }
        }
        out
    }

    #[test]
    fn a_listing_writes_nothing_in_a_package_and_still_tells_a_held_one() {
        let (_d, root, store) = space();
        let conversation = package_at(&root, "x/engineer.agent", P1, "engineer");
        let held = hold(&store, &conversation.to_string_lossy());
        let package = conversation.parent().unwrap().to_path_buf();
        let before = snapshot(&package);
        let list = store.list(true);
        assert!(entry_of(&list, "x/engineer.agent").held);
        assert_eq!(snapshot(&package), before, "no cache.json, no lock record, nothing new");
        assert!(!conversation.join("cache.json").exists());
        // a lock that can only be read (a sandboxed listing) is still probed
        drop(held);
        let held = hold(&store, &conversation.to_string_lossy());
        let lock = conversation.join(LOCK_FILE);
        let mut perms = std::fs::metadata(&lock).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&lock, perms).unwrap();
        assert!(entry_of(&store.list(true), "x/engineer.agent").held);
        drop(held);
        assert!(!entry_of(&store.list(true), "x/engineer.agent").held);
    }

    #[test]
    fn a_miss_scans_once_more_before_it_says_so() {
        let (_d, root, store) = space();
        assert_eq!(store.list(true).len(), 1);
        let late = package_at(&root, "later/pulled.agent", P2, "pulled");
        // the listing's scan is the last one; a plain name finds the new package by scanning on the miss
        assert_eq!(store.resolve("pulled").unwrap(), late);
        let nothing = store.resolve("never");
        assert!(matches!(nothing, Err(Unresolved::NotFound { ref listed }) if listed.contains(&"pulled".to_string())), "{nothing:?}");
        // a store with no root scans nothing
        assert!(Store::new(root.join(".microspace").join(AGENTS_DIR)).list(true).iter().all(|e| e.package.is_none()));
    }

    /// a package at `rel` (a path from the root) with `agent.json` holding `agent`, and its `conversation/`
    fn package_with(root: &Path, rel: &str, agent: &Value) -> PathBuf {
        let path = at(root, rel);
        std::fs::create_dir_all(path.join("conversation")).unwrap();
        std::fs::write(path.join("agent.json"), agent.to_string()).unwrap();
        path.join("conversation")
    }

    /// a file agent's package beside its file `rel` (made too)
    fn file_agent_at(root: &Path, rel: &str, stamp: &str) -> PathBuf {
        let file = root.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "x").unwrap();
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        package_with(root, &format!("{rel}.agent"), &json!({"format": "fx-agent", "version": 1, "stamp": stamp, "kind": "editor", "about": name}))
    }

    fn unnamed_at(root: &Path, rel: &str, stamp: &str) -> PathBuf {
        package_with(root, rel, &json!({"format": "fx-agent", "version": 1, "stamp": stamp}))
    }

    #[test]
    fn a_file_agent_answers_to_its_file_written_as_a_path() {
        let (_d, root, store) = space();
        let agent = file_agent_at(&root, "docs/notes.md", P1);
        store.rescan();
        let real = microprotocol_util::locations::realpath(&root);
        let targets = ["docs/notes.md".to_string(), "$/docs/notes.md".into(), "./docs/notes.md".into(), t("docs/notes.md.agent"),
                       format!("$/{}/", t("docs/notes.md.agent")), format!("{}/docs/notes.md", root.display()), format!("{}/docs/notes.md", real.display())];
        for target in &targets {
            assert_eq!(store.resolve(target).as_ref(), Ok(&agent), "{target}");
        }
        assert_eq!(store.display_name(&agent), "docs/notes.md");
        assert!(matches!(store.resolve("$/docs"), Err(Unresolved::NotFound { .. })));
        assert!(matches!(store.resolve("/elsewhere/docs/notes.md"), Err(Unresolved::NotFound { .. })));
    }

    #[test]
    fn an_unnamed_package_is_shown_and_found_by_its_folder_name() {
        let (_d, root, store) = space();
        let conversation = unnamed_at(&root, "agent-100000.agent", P1);
        store.rescan();
        assert_eq!(store.display_name(&conversation), "agent-100000");
        assert_eq!(store.resolve("agent-100000").as_ref(), Ok(&conversation));
        assert_eq!(store.resolve(&t("agent-100000.agent")).as_ref(), Ok(&conversation));
        let Err(Unresolved::NotFound { listed }) = store.resolve("never") else { panic!("a miss") };
        assert_eq!(listed, ["140509", "agent-100000"]);
        assert!(listed.iter().all(|n| !n.contains(P1) && !n.contains(A)), "no stamp: {listed:?}");
    }

    #[test]
    fn every_name_a_listing_shows_resolves_to_its_own_agent() {
        let (_d, root, store) = space();
        package_at(&root, "a/engineer.agent", P1, "engineer");
        package_at(&root, "b/engineer.agent", P2, "engineer"); // loses the name: shown by its package's path
        unnamed_at(&root, "c/agent-120000.agent", "2026-11-27-120000+0800");
        file_agent_at(&root, "notes.md", "2026-11-27-130000+0800");
        store.rescan();
        let listing = store.display_listing();
        let names: Vec<&str> = listing.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["140509", "agent-120000", t("b/engineer.agent").as_str(), "engineer", "notes.md"]);
        for (path, name) in &listing {
            assert_eq!(store.resolve(name).as_ref(), Ok(path), "{name}");
        }
        // a tie lists names that tell its agents apart
        let Err(Unresolved::Ambiguous { listed }) = store.resolve("2026-11-27") else { panic!("a tie") };
        assert_eq!(listed, ["agent-120000".to_string(), t("b/engineer.agent"), "engineer".into(), "notes.md".into()]);
    }

    #[test]
    fn a_name_another_agent_answers_to_is_never_shown() {
        let (_d, root, store) = space();
        file_agent_at(&root, "notes.md", P1); // `notes.md` also names `notes-md`, by its slug's form
        package_at(&root, "notes-md.agent", P2, "notes-md");
        store.rescan();
        let listing = store.display_listing();
        let names: Vec<&str> = listing.iter().map(|(_, n)| n.as_str()).collect();
        assert!(!names.contains(&"notes.md"), "{names:?}");
        for (path, name) in &listing {
            assert_eq!(store.resolve(name).as_ref(), Ok(path), "{name} among {names:?}");
        }
    }

    #[test]
    fn an_agent_the_store_has_not_is_shown_by_its_slug_or_time_never_its_stamp() {
        let (_d, root, store) = space();
        assert_eq!(store.display_name(&root.join("nowhere").join(B)), "fox");
        assert_eq!(store.display_name(&root.join("nowhere").join(A)), "140509");
    }
}
