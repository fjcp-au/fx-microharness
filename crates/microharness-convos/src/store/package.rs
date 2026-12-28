//! What the store does with a package: make one, rename it, archive it (`docs/agent-packages.md` in fx-microprotocol has
//! the layout). A package's `path` for these is its `conversation/` folder, as everywhere in the store; the package folder
//! is its parent.

use std::path::{Path, PathBuf};

use microprotocol::packages::AgentJson;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::locations::{
    archive_target, package_agent_json, package_conversation, package_name, ARCHIVE_DIR,
};

use super::{probe_one, take_for_removal, ArchiveFailed, CopyFailed, RenameFailed, Renamed, Store};
use crate::lock;
use crate::meta::{Meta, RESUME_NOTE_KEY, ROOT_KEY, STAMP_KEY};
use crate::names;
use crate::placement::{self, Placement};

/// in a package's `conversation/` folder: the core's own session (Claude Code's), which a copy must not share
pub const CORE_SESSION_FILE: &str = "claude-session";

/// `agent.json` written whole (temp file and rename), pretty, so a commit's diff shows what changed
pub fn write_agent_json(package: &Path, agent: &AgentJson) -> std::io::Result<()> {
    let text = format!("{}\n", serde_json::to_string_pretty(agent).map_err(std::io::Error::other)?);
    let temp = package.join(".agent.json.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, package_agent_json(package))
}

/// the package's `agent.json`, as read; None when there is none, or it does not read
pub fn read_agent_json(package: &Path) -> Option<AgentJson> {
    serde_json::from_str(&std::fs::read_to_string(package_agent_json(package)).ok()?).ok()
}

/// one of an agent's `role`, `starter`, `started` or `name`: from the package's `agent.json` for a package (the
/// `conversation/` folder `conversation` is of), else from an old agent's `meta.json`
pub fn agent_field(conversation: &Path, key: &str) -> Option<String> {
    match names::package_of(conversation) {
        Some(package) => {
            let value = serde_json::to_value(read_agent_json(package)?).ok()?;
            value.get(key).and_then(serde_json::Value::as_str).map(str::to_string)
        }
        None => Meta::read(conversation).extra(key).map(str::to_string),
    }
}

/// set one of those (see `agent_field`): in `agent.json` for a package, in `meta.json` for an old agent
pub fn set_agent_field(conversation: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let Some(package) = names::package_of(conversation) else {
        return Meta::update(conversation, |m| m.set_extra(key, value));
    };
    let Some(agent) = read_agent_json(package) else { return Ok(()) };
    let mut json = serde_json::to_value(&agent).map_err(std::io::Error::other)?;
    json[key] = serde_json::Value::String(value.to_string());
    // a value its field does not take (an unknown role) is dropped rather than written
    match serde_json::from_value::<AgentJson>(json) {
        Ok(changed) => write_agent_json(package, &changed),
        Err(_) => Ok(()),
    }
}

/// remove one of those (see `agent_field`): from `agent.json` for a package; an old agent's `meta.json` keeps it empty,
/// which reads as none
pub fn remove_agent_field(conversation: &Path, key: &str) -> std::io::Result<()> {
    let Some(package) = names::package_of(conversation) else {
        return Meta::update(conversation, |m| m.set_extra(key, ""));
    };
    let Some(agent) = read_agent_json(package) else { return Ok(()) };
    let mut json = serde_json::to_value(&agent).map_err(std::io::Error::other)?;
    if let Some(object) = json.as_object_mut() {
        object.remove(key);
    }
    let changed: AgentJson = serde_json::from_value(json).map_err(std::io::Error::other)?;
    write_agent_json(package, &changed)
}

/// the name of a package made with no name: the folder is the name, so this is its folder's too (`new-agent.agent`,
/// then `new-agent-2.agent`, ... by `free_package_name`), never a name made from the stamp
pub const NEW_AGENT_NAME: &str = "new-agent";

/// the name of the folder for `name` in `folder`: `name.agent`, or `name-2.agent`, `name-3.agent`, ... while one
/// of that name is there
pub fn free_package_name(folder: &Path, name: &str) -> String {
    let first = package_name(name);
    if !folder.join(&first).exists() {
        return first;
    }
    (2..).map(|n| package_name(&format!("{name}-{n}"))).find(|candidate| !folder.join(candidate).exists()).expect("a free name")
}

impl Store {
    /// a new agent on disk. A store with a root makes a package in `folder` (made if need be): `new-agent.agent` for a
    /// folder agent, `<file>.agent` for a file agent (`file`: the file's name, beside which it sits); a store with no
    /// root (an anonymous folder) makes it in its `agents/`, as `create` does. Returns the agent's path (the package's
    /// `conversation/` folder), with its `agent.json`, a `meta.json` (`stamp`, `root`, active now) and its tmp folder
    /// made. A folder agent asked for in a folder the scan for packages skips (`tmp/`, a nested microspace, ...) gets its
    /// package in the nearest folder the scan reaches, and a note saying so for its first start; a file agent beside a file
    /// in one is refused (`placement`)
    pub fn new_agent(&self, folder: &Path, file: Option<&str>, is_taken: impl Fn(&str) -> bool) -> std::io::Result<PathBuf> {
        self.new_named_agent(folder, file, None, is_taken)
    }

    /// a new agent, as `new_agent` makes one, named from the start: a folder agent with a `name` is made as
    /// `<slug>.agent`, with `agent.json`'s and `meta.json`'s `name` the name as typed, never `new-agent.agent` renamed
    /// after. A folder of that name already there: made unnamed, for the rename to refuse as before. A file agent and an
    /// anonymous folder's agent ignore the name
    pub fn new_named_agent(&self, folder: &Path, file: Option<&str>, name: Option<&str>, is_taken: impl Fn(&str) -> bool)
                           -> std::io::Result<PathBuf> {
        let Some(root) = &self.root else { return self.create(is_taken) };
        if let Some(file) = file {
            if let Some(why) = placement::refuse_file_agent(root, &folder.join(file)) {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, why));
            }
        }
        let placed = match file {
            Some(_) => Placement { folder: folder.to_path_buf(), why: None },
            None => placement::place(root, folder),
        };
        // a folder agent's package is made in the folder's `agents/` (the agent's home stays the folder), unless the scan
        // skips that one (`.microspace/agents` is the old store): then in the folder itself
        let in_agents = placed.folder.join(microprotocol_util::locations::AGENTS_FOLDER);
        let folder = if file.is_none() && placement::place(root, &in_agents).why.is_none() { in_agents } else { placed.folder.clone() };
        let folder = folder.as_path();
        let stamp = self.claim_stamp(&is_taken)?; // `store/claim.rs`: two creators in one second never share an id
        let named = name.map(str::trim).filter(|_| file.is_none()).map(|name| (name, crate::names::slug(name)))
            .filter(|(_, slug)| !slug.is_empty() && !folder.join(package_name(slug)).exists());
        let base = match (file, &named) {
            (Some(file), _) => file.to_string(),
            (None, Some((_, slug))) => slug.clone(),
            (None, None) => NEW_AGENT_NAME.to_string(),
        };
        std::fs::create_dir_all(folder)?;
        super::migrate::add_gitignore_lines(root);
        let package = folder.join(free_package_name(folder, &base));
        let conversation = package_conversation(&package);
        std::fs::create_dir_all(&conversation)?;
        let mut agent = AgentJson::new(&stamp);
        agent.about = file.map(str::to_string);
        agent.name = named.as_ref().map(|(name, _)| name.to_string());
        write_agent_json(&package, &agent)?;
        let root_text = root.to_string_lossy().into_owned();
        let _ = Meta::update(&conversation, |m| {
            m.last_active = Some(LocalTime::now().iso_seconds());
            m.set_extra(STAMP_KEY, &stamp);
            m.set_extra(ROOT_KEY, &root_text);
            m.name = agent.name.clone();
            if let Some(why) = &placed.why {
                m.set_extra(RESUME_NOTE_KEY, why);
            }
        });
        match self.ensure_tmp(&conversation) {
            Err(e) if crate::confined::link_refused(&e).is_some() => {}
            other => {
                other?;
            }
        }
        self.rescan();
        Ok(conversation)
    }

    /// read, change and write the `agent.json` of the agent at `conversation` (its `conversation/` folder); an agent
    /// of the old store has none, and this does nothing for it
    pub fn update_agent_json(&self, conversation: &Path, change: impl FnOnce(&mut AgentJson)) -> std::io::Result<()> {
        let Some(package) = names::package_of(conversation) else { return Ok(()) };
        let Some(mut agent) = read_agent_json(package) else { return Ok(()) };
        change(&mut agent);
        write_agent_json(package, &agent)
    }

    /// make the package at `package`, a copy of another agent's, an agent of its own (`fx-microharness
    /// --new-agent-from-copy`; fx-agents-arch `docs/2026-12-02-panel-drag-and-filter-design.md`):
    ///
    /// - **a new stamp,** claimed as for a new agent, in its `agent.json` and its `conversation/meta.json`, with this
    ///   microspace as its `root`
    /// - **its core's session deleted** ([`CORE_SESSION_FILE`]), so the copy's core starts afresh from the record, as
    ///   after a move to another machine
    /// - **any copied lock record removed**
    ///
    /// Refused for a folder where the scan finds no live package (none, an archived one, another microspace's), and
    /// while a live session holds it. Returns the new stamp
    pub fn new_agent_from_copy(&self, package: &Path, is_taken: impl Fn(&str) -> bool) -> Result<String, CopyFailed> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let own = real(package);
        let Some(found) = self.packages(true).into_iter().find(|p| !p.archived && real(&p.path) == own) else {
            return Err(CopyFailed::NotAPackage);
        };
        let conversation = found.conversation();
        let _guard = take_for_removal(&conversation).map_err(CopyFailed::Locked)?; // held until the lock record is gone
        let stamp = self.claim_stamp(&is_taken).map_err(CopyFailed::Io)?;
        let root_text = self.root.as_ref().map(|r| r.to_string_lossy().into_owned());
        for file in [CORE_SESSION_FILE, lock::LOCK_FILE] {
            match std::fs::remove_file(conversation.join(file)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(CopyFailed::Io(e)),
                _ => {}
            }
        }
        let mut agent = found.agent.clone();
        agent.stamp = stamp.clone();
        write_agent_json(&found.path, &agent).map_err(CopyFailed::Io)?;
        // `meta.json` last: its stamp is the agent's identity (it wins over `agent.json`'s), so a failure before it
        // leaves the copy as it was, to try again
        Meta::update(&conversation, |m| {
            m.set_extra(STAMP_KEY, &stamp);
            if let Some(root) = &root_text {
                m.set_extra(ROOT_KEY, root);
            }
        }).map_err(CopyFailed::Io)?;
        match self.ensure_tmp(&conversation) {
            Err(e) if crate::confined::link_refused(&e).is_none() => return Err(CopyFailed::Io(e)),
            _ => {}
        }
        self.rescan();
        Ok(stamp)
    }

    /// name a package: its folder becomes `<slug>.agent` beside where it was, `agent.json`'s `name` and `meta.json`'s
    /// `name` the name as typed. A file agent is named by its file: refused. The agent is the scan's (`meta.json`'s
    /// stamp wins), so an `agent.json` git swapped in is mended, not written back with the other agent's stamp
    pub(super) fn rename_package(&self, package: &Path, name: &str, slug: &str, own: Option<&Path>) -> Result<Renamed, RenameFailed> {
        let conversation = package_conversation(package);
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let own_path = real(package);
        let scanned = self.packages(true).into_iter().find(|p| real(&p.path) == own_path).map(|p| p.agent);
        let Some(mut agent) = scanned.or_else(|| read_agent_json(package)) else { return Err(RenameFailed::NoStamp) };
        if agent.is_file_agent() {
            return Err(RenameFailed::FileAgent);
        }
        let to = package.with_file_name(package_name(slug));
        let moved = to != package;
        if let Some(clash) = self.cands(false).into_iter().find(|c| c.path != conversation && !c.copy() && c.is_folder_agent() && c.conversation_id() == slug) {
            return Err(RenameFailed::Taken { slug: slug.to_string(), by: clash.id });
        }
        if moved {
            if to.exists() {
                return Err(RenameFailed::Exists(to.to_string_lossy().into_owned()));
            }
            if own != Some(conversation.as_path()) && probe_one(&conversation, &mut |_, _| {}) {
                return Err(RenameFailed::Locked(lock::holder_summary(&conversation)));
            }
            std::fs::rename(package, &to).map_err(RenameFailed::Io)?;
        }
        // `meta.json` first: its name wins over `agent.json`'s (a package with no `conversation/` yet has none)
        let after = package_conversation(&to);
        match Meta::update(&after, |m| m.name = Some(name.trim().to_string())) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(RenameFailed::Io(e)),
            _ => {}
        }
        agent.name = Some(name.trim().to_string());
        write_agent_json(&to, &agent).map_err(RenameFailed::Io)?;
        self.rescan();
        Ok(Renamed { path: after, moved })
    }

    /// move a package into the `z_archive/` beside it (`-2`, `-3` before `.agent` when a package of its name is there);
    /// anything under a `z_archive` counts as archived. Refused while a live session holds it. Its tmp folder goes.
    /// `then` runs on the moved conversation, the lock still held
    /// `rescan`: scan for packages again once the move is done (the scan walks the whole microspace, so a one-shot with no later lookup skips it)
    pub(super) fn archive_package(&self, package: &Path, rescan: bool, then: impl FnOnce(&Path)) -> Result<PathBuf, ArchiveFailed> {
        let conversation = package_conversation(package);
        if let Some(root) = &self.root {
            if microprotocol_util::locations::is_archived(root, package) {
                return Err(ArchiveFailed::NotAConversation);
            }
        }
        let _guard = match take_for_removal(&conversation) {
            Ok(guard) => guard,
            Err(holder) => return Err(ArchiveFailed::Locked(holder)),
        };
        let Some(to) = archive_target(package, |p| p.exists()) else { return Err(ArchiveFailed::NotAConversation) };
        std::fs::create_dir_all(package.parent().expect("a package has a folder").join(ARCHIVE_DIR)).map_err(ArchiveFailed::Io)?;
        std::fs::rename(package, &to).map_err(ArchiveFailed::Io)?;
        let moved = package_conversation(&to);
        then(&moved);
        let _ = self.clear_tmp(&moved);
        if rescan {
            self.rescan();
        }
        Ok(moved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::ROLE_KEY;
    use crate::store::{add_gitignore_lines, AGENTS_DIR, MOVED_FILE};

    fn space() -> (tempfile::TempDir, PathBuf, Store) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("m");
        std::fs::create_dir_all(root.join(".microspace").join(AGENTS_DIR)).unwrap();
        let store = Store::for_microspace(&root).with_tmp(root.join("tmp"));
        (dir, root, store)
    }

    /// `root/rel`, each `.agent` in it as this build's package suffix: an inside test makes `*.agent-test` packages
    fn at(root: &Path, rel: &str) -> PathBuf {
        root.join(rel.replace(".agent", &microprotocol_util::locations::package_suffix()))
    }

    fn old_agent(root: &Path, name: &str, meta: &str) -> PathBuf {
        let dir = root.join(".microspace").join(AGENTS_DIR).join(name);
        std::fs::create_dir_all(dir.join("segments")).unwrap();
        std::fs::write(dir.join("meta.json"), meta).unwrap();
        dir
    }

    #[test]
    fn package_named_finds_an_agent_by_folder_name_with_no_walk_and_archive_once_leaves_the_scan_alone() {
        let (_d, root, store) = space();
        let package_at = |root: &Path, rel: &str, stamp: &str, name: &str| {
            let path = at(root, rel);
            std::fs::create_dir_all(path.join("conversation")).unwrap();
            std::fs::write(path.join("agent.json"),
                           format!("{{\"format\":\"fx-agent\",\"version\":1,\"stamp\":\"{stamp}\",\"name\":\"{name}\"}}")).unwrap();
            std::fs::write(path.join("conversation/meta.json"), "{}").unwrap();
            path.join("conversation")
        };
        let conversation = package_at(&root, "agents/bli-150222-tester.agent", "2026-12-23-020000+1100", "t");
        assert_eq!(store.package_named("bli-150222-tester"), Some(conversation.clone()));
        assert_eq!(store.package_named("bli-150222-nobody"), None);
        assert_eq!(store.package_named("../x"), None);
        assert_eq!(store.package_named(""), None);
        // a package deeper than agents/ or the root is left to the walk
        package_at(&root, "docs/agents/deep.agent", "2026-12-23-020001+1100", "deep");
        assert_eq!(store.package_named("deep"), None);
        let before = store.packages(true).len();
        let to = store.archive_then_once(&conversation, |_| {}).unwrap();
        assert!(to.starts_with(at(&root, "agents/z_archive")));
        // the cached scan was not redone: it still lists the agent that has moved
        assert_eq!(store.packages(false).len(), before);
        assert_eq!(store.packages(true).iter().filter(|p| !p.archived).count(), before - 1);
    }

    #[test]
    fn a_new_agent_is_a_package_in_its_folder() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root.join("docs"), None, |_| false).unwrap();
        let package = path.parent().unwrap();
        assert_eq!(package.parent().unwrap(), root.join("docs/agents"));
        assert!(package.starts_with(root.join("docs")) && microprotocol_util::locations::package_slug(&package.file_name().unwrap().to_string_lossy()).is_some(), "{package:?}");
        assert_eq!(package.file_name().unwrap().to_string_lossy(), package_name(NEW_AGENT_NAME));
        let stamp = read_agent_json(package).unwrap().stamp;
        let meta = Meta::read(&path);
        assert_eq!((meta.stamp(), meta.root()), (Some(stamp.as_str()), Some(root.to_string_lossy().as_ref())));
        assert!(meta.last_active.is_some());
        assert_eq!(store.paths(), std::slice::from_ref(&path));
        assert!(store.resolve(&stamp).is_ok());
        // a second one in the same second is a new stamp, and a package of its own
        // and its folder is `new-agent-2`
        let second = store.new_agent(&root.join("docs"), None, |_| false).unwrap();
        assert_ne!(second, path);
        assert_eq!(second.parent().unwrap().file_name().unwrap().to_string_lossy(), package_name("new-agent-2"));
        assert_eq!(store.paths().len(), 2);
    }

    /// a started agent's `--name` names its package from the start, never `new-agent.agent` renamed after (013530)
    #[test]
    fn a_new_agent_given_a_name_is_made_under_it() {
        let (_d, root, store) = space();
        let path = store.new_named_agent(&root, None, Some(" Big Fox "), |_| false).unwrap();
        assert_eq!(path, at(&root, "agents/big-fox.agent/conversation"));
        assert_eq!(read_agent_json(path.parent().unwrap()).unwrap().name.as_deref(), Some("Big Fox"));
        assert_eq!(Meta::read(&path).name.as_deref(), Some("Big Fox"));
        assert_eq!(store.resolve("big-fox").unwrap(), path);
        // a folder of that name there already: made unnamed, as before, for the rename to refuse
        std::fs::create_dir_all(at(&root, "agents/taken.agent")).unwrap();
        let other = store.new_named_agent(&root, None, Some("taken"), |_| false).unwrap();
        assert_eq!(other.parent().unwrap().file_name().unwrap().to_string_lossy(), package_name(NEW_AGENT_NAME), "{other:?}");
        assert_eq!(read_agent_json(other.parent().unwrap()).unwrap().name, None);
        // a file agent is named by its file
        let file = store.new_named_agent(&root.join("docs"), Some("notes.md"), Some("other"), |_| false).unwrap();
        assert_eq!(file.parent().unwrap(), at(&root, "docs/notes.md.agent"));
    }

    #[test]
    fn a_new_file_agent_sits_beside_its_file_and_is_named_by_it() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root.join("docs"), Some("notes.md"), |_| false).unwrap();
        let package = path.parent().unwrap();
        assert_eq!(package, at(&root, "docs/notes.md.agent"));
        assert_eq!(read_agent_json(package).unwrap().about.as_deref(), Some("notes.md"));
        assert!(matches!(store.rename(&path, "other", None), Err(RenameFailed::FileAgent)));
    }

    #[test]
    fn a_folder_agent_is_renamed_by_moving_its_package() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        let renamed = store.rename(&path, "Big Fox", None).unwrap();
        assert!(renamed.moved);
        assert_eq!(renamed.path, at(&root, "agents/big-fox.agent/conversation"));
        assert_eq!(read_agent_json(renamed.path.parent().unwrap()).unwrap().name.as_deref(), Some("Big Fox"));
        assert_eq!(Meta::read(&renamed.path).name.as_deref(), Some("Big Fox"));
        assert!(!path.exists());
        assert_eq!(store.resolve("big-fox").unwrap(), renamed.path);
        // the same slug again does not move it; another agent's slug is refused
        assert!(!store.rename(&renamed.path, "big fox", None).unwrap().moved);
        let other = store.new_agent(&root, None, |_| false).unwrap();
        assert!(matches!(store.rename(&other, "BIG-FOX", None), Err(RenameFailed::Taken { .. })));
    }

    #[test]
    fn an_agent_whose_agent_json_git_swapped_keeps_its_stamp_and_name() {
        let (_d, root, store) = space();
        let path = store.rename(&store.new_agent(&root, None, |_| false).unwrap(), "engineer", None).unwrap().path;
        let stamp = Meta::read(&path).stamp().unwrap().to_string();
        // a checkout puts another agent's agent.json in its place
        let other = r#"{"format":"fx-agent","version":1,"stamp":"2026-11-27-103000+0800","name":"reviewer"}"#;
        std::fs::write(package_agent_json(path.parent().unwrap()), other).unwrap();
        let store = Store::for_microspace(&root).with_tmp(root.join("tmp"));
        assert_eq!(store.resolve("engineer").unwrap(), path);
        assert_eq!(store.resolve(&stamp).unwrap(), path);
        assert!(store.resolve("reviewer").is_err());
        assert_eq!(crate::names::dir_name(&path), format!("{stamp}-engineer"));
        assert_eq!(std::fs::read_to_string(package_agent_json(path.parent().unwrap())).unwrap(), other, "agent.json is not rewritten");
        // a rename mends it: the agent's own stamp, with its new name
        let renamed = store.rename(&path, "lead", None).unwrap().path;
        let agent = read_agent_json(renamed.parent().unwrap()).unwrap();
        assert_eq!((agent.stamp.as_str(), agent.name.as_deref()), (stamp.as_str(), Some("lead")));
    }

    #[test]
    fn a_field_is_set_in_agent_json_for_a_package_and_in_meta_json_for_an_old_agent() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        set_agent_field(&path, "starter", "arch/comms").unwrap();
        assert_eq!(agent_field(&path, "starter").as_deref(), Some("arch/comms"));
        // a value its field does not take is dropped, and agent.json stays as it was
        let before = std::fs::read(package_agent_json(path.parent().unwrap())).unwrap();
        set_agent_field(&path, "version", "two").unwrap();
        assert_eq!(std::fs::read(package_agent_json(path.parent().unwrap())).unwrap(), before);
        // a package whose agent.json does not read: nothing to set
        std::fs::write(package_agent_json(path.parent().unwrap()), "not json").unwrap();
        set_agent_field(&path, "starter", "x").unwrap();
        assert!(agent_field(&path, "starter").is_none());
        let old = old_agent(&root, "2026-11-20-100000+1100", r#"{"format":"mica-conversation-meta","version":2}"#);
        set_agent_field(&old, "starter", "arch/comms").unwrap();
        assert_eq!(agent_field(&old, "starter").as_deref(), Some("arch/comms"));
    }

    /// a field removed is gone from agent.json, and reads as none in an old agent's meta.json (the `role` tool's `default`)
    #[test]
    fn a_field_is_removed_from_agent_json_and_reads_as_none_in_meta_json() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        set_agent_field(&path, ROLE_KEY, "review").unwrap();
        set_agent_field(&path, "starter", "arch/comms").unwrap();
        remove_agent_field(&path, ROLE_KEY).unwrap();
        assert!(agent_field(&path, ROLE_KEY).is_none());
        assert_eq!(agent_field(&path, "starter").as_deref(), Some("arch/comms"), "the others stay");
        let text = std::fs::read_to_string(package_agent_json(path.parent().unwrap())).unwrap();
        assert!(!text.contains("\"role\""), "{text}");
        let old = old_agent(&root, "2026-11-20-100000+1100", r#"{"format":"mica-conversation-meta","version":2,"role":"review"}"#);
        remove_agent_field(&old, ROLE_KEY).unwrap();
        assert!(agent_field(&old, ROLE_KEY).is_none());
    }

    #[test]
    fn a_free_package_name_counts_up_past_the_ones_taken() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_package_name(dir.path(), "fox"), package_name("fox"));
        std::fs::create_dir(dir.path().join(package_name("fox"))).unwrap();
        assert_eq!(free_package_name(dir.path(), "fox"), package_name("fox-2"));
        std::fs::create_dir(dir.path().join(package_name("fox-2"))).unwrap();
        assert_eq!(free_package_name(dir.path(), "fox"), package_name("fox-3"));
    }

    #[test]
    fn agent_json_is_updated_for_a_package_and_left_alone_for_an_old_agent() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        store.update_agent_json(&path, |a| a.started = Some("2026-11-30".into())).unwrap();
        assert_eq!(read_agent_json(path.parent().unwrap()).unwrap().started.as_deref(), Some("2026-11-30"));
        let old = old_agent(&root, "2026-11-20-100000+1100", r#"{"format":"mica-conversation-meta","version":2}"#);
        store.update_agent_json(&old, |_| panic!("an old agent has no agent.json")).unwrap();
    }

    #[test]
    fn a_rename_onto_a_folder_that_is_there_or_of_a_held_agent_is_refused() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        std::fs::create_dir_all(at(&root, "agents/fox.agent")).unwrap();
        assert!(matches!(store.rename(&path, "fox", None), Err(RenameFailed::Exists(_))));
        let crate::lock::Acquired::Held(held) = crate::lock::Lock::acquire(&path).unwrap() else { panic!("not held") };
        assert!(matches!(store.rename(&path, "wolf", None), Err(RenameFailed::Locked(_))));
        assert!(matches!(store.archive(&path), Err(ArchiveFailed::Locked(_))));
        // the session that holds it may rename it
        assert!(store.rename(&path, "wolf", Some(&path)).unwrap().moved);
        held.release();
    }

    #[test]
    fn archiving_moves_the_package_beside_it_into_z_archive_and_deleting_removes_it_whole() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root.join("docs"), None, |_| false).unwrap();
        let named = store.rename(&path, "fox", None).unwrap().path;
        let to = store.archive(&named).unwrap();
        assert_eq!(to, at(&root, "docs/agents/z_archive/fox.agent/conversation"));
        assert!(!at(&root, "docs/agents/fox.agent").exists());
        assert!(store.paths().is_empty(), "archived is not listed");
        assert!(matches!(store.archive(&to), Err(ArchiveFailed::NotAConversation)));
        // a second of that name goes to `-2`
        let second = store.new_agent(&root.join("docs"), None, |_| false).unwrap();
        let second = store.rename(&second, "fox", None).unwrap().path;
        assert_eq!(store.archive(&second).unwrap(), at(&root, "docs/agents/z_archive/fox-2.agent/conversation"));
        store.delete(&to).unwrap();
        assert!(!at(&root, "docs/agents/z_archive/fox.agent").exists());
    }

    #[test]
    fn archive_then_runs_on_the_moved_conversation_and_never_on_a_refused_move() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        let named = store.rename(&path, "owl", None).unwrap().path;
        let crate::lock::Acquired::Held(held) = crate::lock::Lock::acquire(&named).unwrap() else { panic!("not held") };
        let mut ran = None;
        assert!(matches!(store.archive_then(&named, |p| ran = Some(p.to_path_buf())), Err(ArchiveFailed::Locked(_))));
        assert_eq!(ran, None);
        held.release();
        let to = store.archive_then(&named, |p| {
            // the session lock is still taken while `then` runs
            assert!(matches!(crate::lock::Lock::acquire(p).unwrap(), crate::lock::Acquired::Busy));
            ran = Some(p.to_path_buf());
        }).unwrap();
        assert_eq!((ran.as_deref(), to.as_path()), (Some(at(&root, "agents/z_archive/owl.agent/conversation").as_path()), at(&root, "agents/z_archive/owl.agent/conversation").as_path()));
    }

    #[test]
    fn migrating_moves_folder_and_file_and_archived_agents_into_packages() {
        let (_d, root, store) = space();
        std::fs::create_dir_all(root.join("tools/x")).unwrap();
        std::fs::write(root.join("docs.md"), "x").unwrap();
        let named = old_agent(&root, "2026-11-20-100000+1100-fox",
                              r#"{"format":"mica-conversation-meta","version":2,"name":"Fox","home":"tools/x","role":"review","starter":"arch/1","last-active":"2026-11-20T10:00:00+11:00","cwd":"docs","starred":true}"#);
        old_agent(&root, "2026-11-21-100000+1100", r#"{"format":"mica-conversation-meta","version":2}"#);
        old_agent(&root, "2026-11-22-100000+1100",
                  r#"{"format":"mica-conversation-meta","version":2,"about":{"kind":"file","path":"docs.md","file_id":{"device":1,"inode":2}}}"#);
        old_agent(&root, "2026-11-23-100000+1100",
                  r#"{"format":"mica-conversation-meta","version":2,"about":{"kind":"file","path":"gone/old.md","orphaned":true}}"#);
        old_agent(&root, "2026-11-24-100000+1100-fox", r#"{"format":"mica-conversation-meta","version":2,"name":"Fox"}"#);
        old_agent(&root, "z_archive/2026-11-10-100000+1100-old", r#"{"format":"mica-conversation-meta","version":2,"name":"Old"}"#);
        std::fs::write(root.join(".microspace/agents/files.toml"), "x").unwrap();
        std::fs::write(root.join(".gitignore"), "target").unwrap();
        std::fs::write(named.join("claude-session"), "{}").unwrap();
        assert!(store.needs_migration());
        let mut told = Vec::new();
        let done = store.migrate("3.37.0", |m| told.push(m.stamp.clone()));
        assert!(done.left.is_empty(), "{:?}", done.left);
        assert_eq!(done.moved.len(), 6);
        assert_eq!(told.len(), 6);
        // the home's package, the unnamed one at the root, the file ones beside their files, the second fox as -2
        let fox = at(&root, "tools/x/fox.agent");
        assert!(fox.join("conversation/claude-session").exists());
        let agent = read_agent_json(&fox).unwrap();
        assert_eq!((agent.name.as_deref(), agent.starter.as_deref(), agent.stamp.as_str()), (Some("Fox"), Some("arch/1"), "2026-11-20-100000+1100"));
        assert!(agent.role.is_some());
        let meta = Meta::read(&fox.join("conversation"));
        assert_eq!((meta.old_home(), meta.stamp(), meta.starred(), meta.cwd.as_deref()), (None, Some("2026-11-20-100000+1100"), true, Some("docs")));
        assert!(meta.root().is_some() && meta.extra(ROLE_KEY).is_none());
        assert!(at(&root, "new-agent.agent/agent.json").exists());
        assert_eq!(read_agent_json(&at(&root, "docs.md.agent")).unwrap().about.as_deref(), Some("docs.md"));
        assert!(Meta::read(&at(&root, "docs.md.agent/conversation")).other.contains_key("file_id"));
        assert_eq!(read_agent_json(&at(&root, "old.md.agent")).unwrap().about.as_deref(), Some("old.md"));
        assert_eq!(read_agent_json(&at(&root, "fox-2.agent")).unwrap().name.as_deref(), Some("Fox-2"));
        assert!(at(&root, "z_archive/old.agent/conversation/meta.json").exists());
        // the old place is left with the note alone
        let left: Vec<String> = std::fs::read_dir(root.join(".microspace/agents")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["MOVED"]);
        assert!(std::fs::read_to_string(root.join(".gitignore")).unwrap().ends_with("target\n**/*.agent/conversation/\n**/*.agent/shells.json*\n**/*.agent/stopped.json*\n**/*.agent/reminders.json*\n"));
        assert!(!store.needs_migration());
        // everything is listed from where it is now, the archived one not among them, the old.md one lost
        let list = store.list(true);
        assert_eq!(list.len(), 5, "{:?}", list.iter().map(|e| &e.id).collect::<Vec<_>>());
        assert!(list.iter().any(|e| e.lost));
        // a second run has nothing to do
        assert!(store.migrate("3.37.0", |_| {}).is_empty());
    }

    #[test]
    fn migrating_leaves_an_agent_a_live_session_holds() {
        let (_d, root, store) = space();
        let old = old_agent(&root, "2026-11-20-100000+1100", r#"{"format":"mica-conversation-meta","version":2}"#);
        let held = crate::lock::Lock::acquire(&old).unwrap();
        assert!(store.any_live());
        let done = store.migrate("3.37.0", |_| {});
        assert!(done.moved.is_empty() && done.left.len() == 1 && old.exists());
        if let crate::lock::Acquired::Held(l) = held {
            l.release();
        }
        assert!(!store.any_live());
        assert_eq!(store.migrate("3.37.0", |_| {}).moved.len(), 1);
    }

    #[test]
    fn a_move_that_fails_leaves_the_old_folder_as_it_was_and_no_note_claims_all_moved() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, root, store) = space();
        let ro = root.join("ro");
        std::fs::create_dir_all(&ro).unwrap();
        let meta = r#"{"format":"mica-conversation-meta","version":2,"home":"ro"}"#;
        let stuck = old_agent(&root, "2026-11-20-100000+1100-stuck", meta);
        let fine = old_agent(&root, "2026-11-21-100000+1100-fine", r#"{"format":"mica-conversation-meta","version":2}"#);
        std::fs::write(root.join(".microspace/agents/files.toml"), "x").unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let done = store.migrate("3.37.0", |_| {});
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((done.moved.len(), done.left.len()), (1, 1), "{:?}", done.left);
        // the stuck one is as it was: no package, no agent.json, its meta.json byte for byte, the lock file the only addition
        assert!(!fine.exists() && at(&root, "fine.agent/conversation/meta.json").exists());
        assert_eq!(std::fs::read_to_string(stuck.join("meta.json")).unwrap(), meta);
        assert!(std::fs::read_dir(&ro).unwrap().next().is_none());
        // not everything moved: no note, the index stays, and the next start tries again
        assert!(!root.join(".microspace/agents").join(MOVED_FILE).exists());
        assert!(root.join(".microspace/agents/files.toml").exists());
        assert!(store.needs_migration());
        assert_eq!(store.migrate("3.37.0", |_| {}).moved.len(), 1);
        assert!(root.join(".microspace/agents").join(MOVED_FILE).exists());
        assert!(!root.join(".microspace/agents/files.toml").exists());
    }

    #[test]
    fn the_gitignore_lines_ignore_a_package_s_files_in_any_folder_and_replace_the_anchored_line() {
        let (_d, root, _store) = space();
        std::fs::write(root.join(".gitignore"), "target\n*.agent/conversation/\n").unwrap();
        add_gitignore_lines(&root);
        let all = "target\n**/*.agent/conversation/\n**/*.agent/shells.json*\n**/*.agent/stopped.json*\n**/*.agent/reminders.json*\n";
        assert_eq!(std::fs::read_to_string(root.join(".gitignore")).unwrap(), all);
        add_gitignore_lines(&root);
        assert_eq!(std::fs::read_to_string(root.join(".gitignore")).unwrap(), all, "a second call adds nothing");
        let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
        assert!(git(&["init", "-q"]).status.success());
        // git judges the paths as named: no `.agent` folder is made (an inside test never makes one)
        assert!(git(&["check-ignore", "-q", "tools/x/fox.agent/conversation/meta.json"]).status.success(), "a nested conversation is ignored");
        assert!(!git(&["check-ignore", "-q", "tools/x/fox.agent/agent.json"]).status.success(), "agent.json is committed");
        for file in ["shells.json", "shells.json.lock", "shells.json.tmp", "stopped.json", "stopped.json.lock", "reminders.json",
                     "reminders.json.lock", "reminders.json.tmp"] {
            assert!(git(&["check-ignore", "-q", &format!("tools/x/fox.agent/{file}")]).status.success(), "{file} is ignored");
        }
    }

    #[test]
    fn a_gitignore_with_the_conversation_line_gets_only_the_shells_lines() {
        let (_d, root, _store) = space();
        // the old line beside the new one is left alone, so the new one is never there twice
        std::fs::write(root.join(".gitignore"), "*.agent/conversation/\n**/*.agent/conversation/").unwrap();
        add_gitignore_lines(&root);
        assert_eq!(std::fs::read_to_string(root.join(".gitignore")).unwrap(),
                   "*.agent/conversation/\n**/*.agent/conversation/\n**/*.agent/shells.json*\n**/*.agent/stopped.json*\n\
                    **/*.agent/reminders.json*\n");
    }

    #[test]
    fn a_microspace_already_on_packages_gets_the_reminders_line_at_its_next_start() {
        let (_d, root, store) = space();
        // moved before `reminders.json*` was a package line
        let before = "target\n**/*.agent/conversation/\n**/*.agent/shells.json*\n**/*.agent/stopped.json*\n";
        std::fs::write(root.join(".gitignore"), before).unwrap();
        store.top_up_gitignore();
        assert_eq!(std::fs::read_to_string(root.join(".gitignore")).unwrap(), format!("{before}**/*.agent/reminders.json*\n"));
    }

    #[test]
    fn a_microspace_not_on_packages_keeps_its_gitignore_at_a_start() {
        let (_d, root, store) = space();
        store.top_up_gitignore();
        assert!(!root.join(".gitignore").exists(), "none is made");
        std::fs::write(root.join(".gitignore"), "target\n").unwrap();
        store.top_up_gitignore();
        assert_eq!(std::fs::read_to_string(root.join(".gitignore")).unwrap(), "target\n");
    }

    fn note_of(conversation: &Path) -> Option<String> {
        Meta::read(conversation).extra(RESUME_NOTE_KEY).map(str::to_string)
    }

    #[test]
    fn a_new_folder_agent_where_the_scan_does_not_look_is_made_in_the_nearest_folder_it_does_and_says_so() {
        let (_d, root, store) = space();
        std::fs::create_dir_all(root.join("tools/inner/.microspace")).unwrap();
        for (asked, made_in, reason) in [
            ("tmp/gen", "", "$/tmp is generated"),
            ("docs/target/x", "docs", "$/docs/target is generated"),
            ("tools/inner", "tools", "$/tools/inner is a nested microspace"),
            (".microspace/agents", ".microspace", "not scanned for agents"),
        ] {
            let folder = root.join(asked);
            let path = store.new_agent(&folder, None, |_| false).unwrap();
            let package = path.parent().unwrap();
            // the package is in the folder's `agents/`, except where the scan skips that (the old store under `.microspace/`)
            let sub = if made_in == ".microspace" { root.join(made_in) } else { root.join(made_in).join("agents") };
            assert_eq!(package.parent().unwrap(), sub, "{asked}");
            let note = note_of(&path).unwrap_or_else(|| panic!("{asked}: no note"));
            assert!(note.starts_with(&format!("$/{asked} is not a place for an agent: ")) && note.contains(reason), "{note}");
            assert!(note.ends_with(&format!("its home is {}", placement::dollar(&root, &root.join(made_in)))), "{note}");
        }
        // a folder the scan reaches, hidden ones and `.microspace/` itself among them, is used as asked and has no note
        for asked in ["docs", ".cache", ".microspace", ".microspace/skills"] {
            let path = store.new_agent(&root.join(asked), None, |_| false).unwrap();
            let sub = if asked == ".microspace" { root.join(asked) } else { root.join(asked).join("agents") };
            assert_eq!(path.parent().unwrap().parent().unwrap(), sub, "{asked}");
            assert!(note_of(&path).is_none(), "{asked}");
        }
        // and every package made is found by the scan
        assert_eq!(store.paths().len(), 8);
    }

    #[test]
    fn a_new_file_agent_where_the_scan_does_not_look_is_refused() {
        let (_d, root, store) = space();
        std::fs::create_dir_all(root.join("sub/.microspace")).unwrap();
        let refused = store.new_agent(&root.join("tmp/gen"), Some("out.md"), |_| false).unwrap_err();
        assert_eq!(refused.to_string(), "file agents can't live under $/tmp (generated); open a folder agent instead");
        let refused = store.new_agent(&root.join("sub"), Some("out.md"), |_| false).unwrap_err();
        assert!(refused.to_string().contains("nested microspace"), "{refused}");
        assert!(store.paths().is_empty() && !root.join("tmp/gen").exists());
        // beside a file in `.microspace/`, a package is valid
        assert!(store.new_agent(&root.join(".microspace"), Some("AGENTS.md"), |_| false).is_ok());
    }

    #[test]
    fn migrating_an_agent_whose_place_the_scan_skips_keeps_it_in_the_nearest_folder_and_notes_it() {
        let (_d, root, store) = space();
        std::fs::create_dir_all(root.join("tmp/x")).unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir_all(root.join("sub/.microspace")).unwrap();
        std::fs::create_dir_all(root.join(".microspace/skills")).unwrap();
        std::fs::write(root.join("tmp/gen.md"), "x").unwrap();
        std::fs::write(root.join("sub/deep/in.md"), "x").unwrap();
        let file = |path: &str| format!(r#"{{"format":"mica-conversation-meta","version":2,"about":{{"kind":"file","path":"{path}","file_id":{{"device":1,"inode":2}}}}}}"#);
        let home = |path: &str| format!(r#"{{"format":"mica-conversation-meta","version":2,"home":"{path}"}}"#);
        old_agent(&root, "2026-11-20-100000+1100-tmpfox", &home("tmp/x"));
        old_agent(&root, "2026-11-20-110000+1100", &file("tmp/gen.md"));
        old_agent(&root, "2026-11-20-120000+1100", &file("sub/deep/in.md"));
        old_agent(&root, "2026-11-20-130000+1100-nest", &home("sub/deep"));
        old_agent(&root, "2026-11-20-140000+1100-dot", &home(".microspace/skills"));
        let mut told = Vec::new();
        let done = store.migrate("3.37.0", |m| told.push((m.stamp.clone(), m.note.clone())));
        assert!(done.left.is_empty(), "{:?}", done.left);
        let note = |stamp: &str| done.moved.iter().find(|m| m.stamp == stamp).and_then(|m| m.note.clone());
        // a folder agent goes to the nearest folder the scan reaches
        let fox = at(&root, "tmpfox.agent");
        assert!(fox.join("conversation/meta.json").exists());
        let fox_note = note("2026-11-20-100000+1100").unwrap();
        assert!(fox_note.starts_with("$/tmp/x is not a place for an agent: $/tmp is generated; its home is $/"), "{fox_note}");
        assert_eq!(note_of(&fox.join("conversation")), Some(fox_note));
        // a file agent there becomes a folder agent, keeping its stamp and history, its note naming the old file
        // the two nameless ones at the root are `new-agent` and `new-agent-2`, in whichever order they moved
        let by_stamp = |stamp: &str| ["new-agent.agent", "new-agent-2.agent"].iter().map(|n| at(&root, n))
            .find(|p| read_agent_json(p).is_some_and(|a| a.stamp == stamp)).expect("a nameless package of that stamp");
        let gen = by_stamp("2026-11-20-110000+1100");
        let agent = read_agent_json(&gen).unwrap();
        assert_eq!((agent.stamp.as_str(), agent.about), ("2026-11-20-110000+1100", None));
        let meta = Meta::read(&gen.join("conversation"));
        assert!(!meta.other.contains_key("file_id") && gen.join("conversation/segments").is_dir());
        let gen_note = note_of(&gen.join("conversation")).unwrap();
        assert!(gen_note.starts_with("this agent was the file agent of $/tmp/gen.md; $/tmp is not a place for an agent"), "{gen_note}");
        assert!(gen_note.ends_with("it is now a folder agent"), "{gen_note}");
        assert!(store.list(true).iter().all(|e| !e.lost), "none is lost: the folder agent has no file to lose");
        // a nested microspace: an outer agent is never put in one, the folder holding it takes it, file agent or not
        let inner_file = at(&root, "sub/deep/in.md.agent");
        assert!(!inner_file.exists() && !at(&root, "sub/new-agent.agent").exists(), "never inside the nested microspace");
        let outer = by_stamp("2026-11-20-120000+1100");
        assert!(outer.join("agent.json").exists(), "the folder holding the nested microspace is the root here");
        assert!(note_of(&outer.join("conversation")).unwrap().contains("a nested microspace"));
        assert!(at(&root, "nest.agent/conversation").is_dir());
        assert!(note_of(&at(&root, "nest.agent/conversation")).unwrap().contains("a nested microspace"));
        // a home in `.microspace/` is valid: no fallback, no note
        assert!(at(&root, ".microspace/skills/dot.agent/conversation").is_dir());
        assert!(note("2026-11-20-140000+1100").is_none());
        assert_eq!(told.iter().filter(|(_, n)| n.is_some()).count(), 4);
    }

    #[test]
    fn migrating_a_file_agent_in_a_nested_folder_of_the_root_finds_the_nearest_folder_not_the_root() {
        let (_d, root, store) = space();
        std::fs::create_dir_all(root.join("a/b/tmp/c")).unwrap();
        std::fs::write(root.join("a/b/tmp/c/f.md"), "x").unwrap();
        old_agent(&root, "2026-11-20-110000+1100", r#"{"format":"mica-conversation-meta","version":2,"about":{"kind":"file","path":"a/b/tmp/c/f.md"}}"#);
        let done = store.migrate("3.37.0", |_| {});
        assert_eq!(done.moved[0].to, at(&root, "a/b/new-agent.agent"));
        assert!(done.moved[0].note.as_deref().unwrap().contains("$/a/b/tmp is generated"));
    }

    #[test]
    fn a_new_agent_makes_the_gitignore_line_too() {
        let (_d, root, store) = space();
        store.new_agent(&root, None, |_| false).unwrap();
        assert!(std::fs::read_to_string(root.join(".gitignore")).unwrap().lines().any(|l| l == "**/*.agent/conversation/"));
    }

    /// `from` copied whole to `to`, as the Finder copies a package
    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    #[test]
    fn a_copy_made_a_new_agent_has_a_new_stamp_and_no_core_session_or_lock_record() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        let original = store.rename(&path, "fox", None).unwrap().path;
        let old = read_agent_json(original.parent().unwrap()).unwrap().stamp;
        std::fs::write(original.join(CORE_SESSION_FILE), "abc").unwrap();
        std::fs::write(original.join(lock::LOCK_FILE), r#"{"format":"mica-conversation-lock","version":1,"pid":1,"started":"x"}"#).unwrap();
        let copy = at(&root, "docs/fox-copy.agent");
        copy_tree(original.parent().unwrap(), &copy);
        assert!(store.packages(true).iter().all(|p| p.copy), "two packages with one stamp are both copies");
        let stamp = store.new_agent_from_copy(&copy, |_| false).unwrap();
        assert_ne!(stamp, old);
        let agent = read_agent_json(&copy).unwrap();
        assert_eq!((agent.stamp.as_str(), agent.name.as_deref()), (stamp.as_str(), Some("fox")));
        let conversation = package_conversation(&copy);
        assert_eq!(Meta::read(&conversation).stamp(), Some(stamp.as_str()));
        assert_eq!(Meta::read(&conversation).root(), Some(root.to_string_lossy().as_ref()));
        assert!(!conversation.join(CORE_SESSION_FILE).exists() && !conversation.join(lock::LOCK_FILE).exists());
        // the original is left as it was, and neither is a copy now
        assert_eq!(read_agent_json(original.parent().unwrap()).unwrap().stamp, old);
        assert!(original.join(CORE_SESSION_FILE).exists() && original.join(lock::LOCK_FILE).exists());
        assert!(store.packages(true).iter().all(|p| !p.copy));
        assert_eq!(store.resolve(&stamp).unwrap(), conversation);
    }

    #[test]
    fn a_copy_held_archived_or_not_a_package_is_refused_and_left_alone() {
        let (_d, root, store) = space();
        let path = store.new_agent(&root, None, |_| false).unwrap();
        let copy = at(&root, "copy.agent");
        copy_tree(path.parent().unwrap(), &copy);
        let before = std::fs::read(package_agent_json(&copy)).unwrap();
        let crate::lock::Acquired::Held(held) = crate::lock::Lock::acquire(&package_conversation(&copy)).unwrap() else { panic!("not held") };
        assert!(matches!(store.new_agent_from_copy(&copy, |_| false), Err(CopyFailed::Locked(_))));
        held.release();
        assert_eq!(std::fs::read(package_agent_json(&copy)).unwrap(), before);
        assert!(matches!(store.new_agent_from_copy(&root.join("docs"), |_| false), Err(CopyFailed::NotAPackage)));
        let archived = store.archive(&package_conversation(&copy)).unwrap();
        assert!(matches!(store.new_agent_from_copy(archived.parent().unwrap(), |_| false), Err(CopyFailed::NotAPackage)));
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = at(elsewhere.path(), "x.agent");
        copy_tree(path.parent().unwrap(), &outside);
        assert!(matches!(store.new_agent_from_copy(&outside, |_| false), Err(CopyFailed::NotAPackage)));
    }
}
