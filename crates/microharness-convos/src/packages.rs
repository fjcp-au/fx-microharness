//! The scan for agent packages (fx-microprotocol's docs/agent-packages.md): the one scanner, here.
//!
//! An agent is a `<slug>.agent/` folder that lives where it works. A scan of the microspace finds them:
//! it skips `.git`, `tmp`, `target`, `build`, `.build` and `node_modules` anywhere, `agents` and `mail` of
//! `.microspace/` (other hidden folders and `.microspace/` itself are entered: a package there is valid), does not
//! descend into a package or a nested microspace, and follows no symbolic link (`locations::scan_step` decides all of it; by its design a package that is a link is
//! not found either).
//!
//! What it finds, and how it reads each package:
//!
//! - **a stamp in `conversation/meta.json` wins:** only the harness writes it, while git can swap `agent.json` (a
//!   checkout, a merge); nothing is written back to `agent.json`; the agent's name is its folder's, never read from
//!   `name` in either file
//! - **a package with an `agent.json` of `meta.json`'s stamp, or with no stamp in `meta.json`,** is the agent it
//!   says; one of a newer format, or that won't read, is ignored
//! - **a package whose `agent.json` has another stamp than `meta.json`'s** holds another agent's `agent.json`: it is
//!   rebuilt from `meta.json`, as if it were missing
//! - **a package with no `agent.json` but a stamp in `conversation/meta.json`** is adopted: its `agent.json` is
//!   rebuilt (in memory: a scan writes nothing)
//! - **a package with no stamp anywhere** is ignored
//! - **two packages with one stamp** are both copies (since fx-microprotocol 7.0.0: neither is the original), each
//!   flagged `copy`
//! - **archived** is a package anywhere under a `z_archive` folder of the microspace; **lost** is a file
//!   agent whose file is no file beside its package
//!
//! Names (a folder agent's is unique among a microspace's unarchived folder agents) are the store's to settle,
//! as they take the old agent store's agents in too: see `store`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use microprotocol::packages::{AgentJson, ConversationMeta};
use microprotocol_util::locations::{
    self, file_of_package, is_archived, package_agent_json, package_conversation, package_is_lost, package_meta, package_slug,
    scan_step, ScanStep,
};

use crate::confined::{Dir, Kind};
use crate::names;

/// one package the scan found
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// the package folder, under the microspace root as the caller gave it
    pub path: PathBuf,
    /// its path from the microspace root, `/`-separated (`docs/engineer.agent`): unique, and what the listing's
    /// `id` is
    pub id: String,
    /// `agent.json` as read, or as rebuilt (`rebuilt`)
    pub agent: AgentJson,
    /// its `agent.json` was missing, or another agent's, and is rebuilt from `conversation/meta.json`
    pub rebuilt: bool,
    /// under a `z_archive` folder: never listed, resumed or given mail, and holds no name
    pub archived: bool,
    /// a file agent whose file is no file beside it
    pub lost: bool,
    /// a second package with a stamp another (the original) has; the store also flags a package with the stamp of an
    /// old-store agent (the original in phase 1)
    pub copy: bool,
}

impl Package {
    /// the agent's identity
    pub fn stamp(&self) -> &str {
        &self.agent.stamp
    }

    /// the package's `conversation/` folder: what holds its history, `meta.json` and lock, as an old agent's
    /// folder did
    pub fn conversation(&self) -> PathBuf {
        package_conversation(&self.path)
    }

    /// the name a folder agent answers to: the slug of its folder's name (the folder is the name); None for a file
    /// agent (it answers to its path: `file_path`)
    pub fn name_slug(&self) -> Option<String> {
        if self.agent.is_file_agent() {
            return None;
        }
        self.path.file_name()?.to_str().and_then(package_slug).map(names::slug).filter(|s| !s.is_empty())
    }

    /// a file agent's file, as a path from the microspace root (`docs/README.md`): the name it answers to
    pub fn file_path(&self, root: &Path) -> Option<String> {
        let file = file_of_package(&self.path, self.agent.about.as_deref()?)?;
        Some(relative(root, &file))
    }
}

/// `path` below `root`, `/`-separated (the whole path when it is not below)
fn relative(root: &Path, path: &Path) -> String {
    let below = path.strip_prefix(root).unwrap_or(path);
    below.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// every package of the microspace at `root`, archived ones too, in path order; a copy is flagged. Nothing is
/// written
pub fn scan(root: &Path) -> Vec<Package> {
    let real = locations::realpath(root);
    let found = package_folders(&real);
    let mut packages: Vec<Package> = found.into_iter().filter_map(|folder| {
        let path = root.join(folder.strip_prefix(&real).unwrap_or(&folder));
        read_package(root, &path)
    }).collect();
    mark_copies(&mut packages);
    packages
}

/// the text of the file at `path`, read through the walk
fn read_text(path: &Path) -> std::io::Result<String> {
    String::from_utf8(crate::confined::read_file(path)?).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// the package folders of the microspace at the real path `real`, in path order
fn package_folders(real: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(top) = crate::confined::open_root(real) {
        walk(real, &top, &mut found);
    }
    found
}

/// the package folders below the open folder `dir`, sorted, by the scan's rule for each folder
///
/// - **listed through the handle:** each folder is opened from the one above it, never by its path, so a folder swapped
///   for a link after its check is refused, not walked
/// - **the entry's own type,** which the listing already holds: no stat of each file (a monorepo has many), and a
///   symbolic link is no folder here, as the scan follows none (a declared link included)
fn walk(real: &Path, dir: &Dir, found: &mut Vec<PathBuf>) {
    let Ok(entries) = dir.entries() else { return };
    for (name, kind) in entries {
        if kind != Kind::Dir {
            continue;
        }
        let folder = dir.join(&name);
        match scan_step(real, &folder) {
            ScanStep::Skip => {}
            ScanStep::Package => found.push(folder),
            ScanStep::Descend => {
                #[cfg(test)]
                tests::before_descend(&folder);
                // a handle reached elsewhere came through a declared link: the scan follows none
                if let Some(sub) = dir.open_dir(&name).ok().filter(|sub| sub.path() == folder) {
                    walk(real, &sub, found);
                }
            }
        }
    }
}

/// one package, read through the walk (a link it refuses reads as missing): None when it is no agent (no stamp
/// anywhere, or an `agent.json` this build can't read); `meta.json`'s stamp and name win over `agent.json`'s
fn read_package(root: &Path, path: &Path) -> Option<Package> {
    let meta = ConversationMeta::of_text(&read_text(&package_meta(path)).unwrap_or_default());
    let (agent, rebuilt) = match read_text(&package_agent_json(path)) {
        Ok(text) => own_agent(path, serde_json::from_str(&text).ok()?, &meta)?,
        Err(_) => (rebuild(path, &meta)?, true),
    };
    if agent.stamp.is_empty() {
        return None;
    }
    Some(Package { path: path.to_path_buf(), id: relative(root, path), lost: package_is_lost(path, agent.about.as_deref()),
                   archived: is_archived(root, path), agent, rebuilt, copy: false })
}

/// the agent a package's `agent.json` gives, by `meta.json`, and whether it was rebuilt: with no stamp in `meta.json`,
/// `agent.json` as read; with another stamp, it is another agent's (git swapped it in), so the agent is rebuilt from
/// `meta.json`. None for an `agent.json` this build can't read. Nothing is written back
fn own_agent(path: &Path, agent: AgentJson, meta: &ConversationMeta) -> Option<(AgentJson, bool)> {
    let Some(stamp) = meta.stamp.as_deref().filter(|s| !s.is_empty()) else {
        return agent.readable().then_some((agent, false));
    };
    if agent.stamp != stamp {
        return Some((rebuild(path, meta)?, true));
    }
    if !agent.readable() {
        return None;
    }
    Some((agent, false))
}

/// the `agent.json` of a package that lost it (or holds another agent's): the stamp from `meta.json`, no name (the
/// folder is the name), and for a file agent (`meta.json` has its `kind`) its file from the folder's name
fn rebuild(path: &Path, meta: &ConversationMeta) -> Option<AgentJson> {
    let stamp = meta.stamp.as_deref().filter(|s| !s.is_empty())?;
    let mut agent = AgentJson::new(stamp);
    let slug = path.file_name().and_then(|n| n.to_str()).and_then(package_slug).map(str::to_string);
    if meta.kind.is_some() {
        agent.about = slug;
    }
    Some(agent)
}

/// flag the copies: every unarchived package whose stamp another unarchived one has (an archived one is never a
/// copy, nor makes one)
fn mark_copies(packages: &mut [Package]) {
    let mut by_stamp: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, p) in packages.iter().enumerate().filter(|(_, p)| !p.archived) {
        by_stamp.entry(p.stamp().to_string()).or_default().push(i);
    }
    for &i in by_stamp.values().filter(|v| v.len() > 1).flatten() {
        packages[i].copy = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "2026-11-27-103000+0800";
    const B: &str = "2026-11-27-110000+0800";

    type Hook = Option<Box<dyn Fn(&Path)>>;

    thread_local! {
        /// run just before the walk descends into a folder it has checked: a test plants a link there
        static BEFORE_DESCEND: std::cell::RefCell<Hook> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn before_descend(folder: &Path) {
        BEFORE_DESCEND.with(|hook| if let Some(f) = hook.borrow().as_ref() { f(folder) });
    }

    fn microspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("m");
        std::fs::create_dir_all(root.join(".microspace")).unwrap();
        (dir, root)
    }

    /// `rel` with the test suffix for `.agent` (`locations::package_suffix`: no inside test makes a real package)
    fn t(rel: &str) -> String {
        rel.replace(".agent", &locations::package_suffix())
    }

    /// a package at `rel` (a folder under the root, `.agent` included, made with the test suffix), with
    /// `agent.json` for `stamp` and a meta
    fn package(root: &Path, rel: &str, agent: Option<&str>, meta: Option<&str>) -> PathBuf {
        let path = root.join(t(rel));
        std::fs::create_dir_all(path.join("conversation")).unwrap();
        if let Some(agent) = agent {
            std::fs::write(path.join("agent.json"), agent).unwrap();
        }
        if let Some(meta) = meta {
            std::fs::write(path.join("conversation/meta.json"), meta).unwrap();
        }
        path
    }

    fn agent_json(stamp: &str, name: Option<&str>) -> String {
        match name {
            Some(name) => format!("{{\"format\":\"fx-agent\",\"version\":1,\"stamp\":\"{stamp}\",\"name\":\"{name}\"}}"),
            None => format!("{{\"format\":\"fx-agent\",\"version\":1,\"stamp\":\"{stamp}\"}}"),
        }
    }

    /// the packages' ids, spelt with `.agent` for the test suffix
    fn ids(packages: &[Package]) -> Vec<String> {
        packages.iter().map(|p| p.id.replace(&locations::package_suffix(), ".agent")).collect()
    }

    #[test]
    fn a_scan_finds_packages_anywhere_and_skips_what_it_must() {
        let (_d, root) = microspace();
        package(&root, "engineer.agent", Some(&agent_json(A, Some("engineer"))), None);
        package(&root, "docs/deep/notes.agent", Some(&agent_json(B, None)), None);
        package(&root, ".hidden.agent", Some(&agent_json("2026-11-27-120000+0800", None)), None);
        // never entered: skipped names, a nested microspace, a package's insides (a hidden folder and `.microspace/` are entered)
        package(&root, "target/x.agent", Some(&agent_json("2026-01-01-000001+0800", None)), None);
        package(&root, "node_modules/x.agent", Some(&agent_json("2026-01-01-000002+0800", None)), None);
        package(&root, ".git/x.agent", Some(&agent_json("2026-01-01-000003+0800", None)), None);
        package(&root, ".hiddendir/x.agent", Some(&agent_json("2026-01-01-000004+0800", None)), None);
        package(&root, ".microspace/x.agent", Some(&agent_json("2026-01-01-000005+0800", None)), None);
        package(&root, ".microspace/agents/x.agent", Some(&agent_json("2026-01-01-000009+0800", None)), None);
        package(&root, ".microspace/mail/x.agent", Some(&agent_json("2026-01-01-000010+0800", None)), None);
        package(&root, "tmp/x.agent", Some(&agent_json("2026-01-01-000006+0800", None)), None);
        std::fs::create_dir_all(root.join("sub/.microspace")).unwrap();
        package(&root, "sub/x.agent", Some(&agent_json("2026-01-01-000007+0800", None)), None);
        package(&root, "engineer.agent/inner.agent", Some(&agent_json("2026-01-01-000008+0800", None)), None);
        let found = scan(&root);
        assert_eq!(ids(&found), [".hidden.agent", ".hiddendir/x.agent", ".microspace/x.agent", "docs/deep/notes.agent", "engineer.agent"]);
        assert!(found.iter().all(|p| !p.archived && !p.copy && !p.lost && !p.rebuilt));
    }

    #[test]
    fn a_scan_does_not_follow_a_symbolic_link() {
        let (d, root) = microspace();
        let outside = d.path().join("outside");
        package(&outside, "x.agent", Some(&agent_json(A, None)), None);
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
        package(&root, "real.agent", Some(&agent_json(B, None)), None);
        std::os::unix::fs::symlink(root.join(t("real.agent")), root.join(t("alias.agent"))).unwrap();
        assert_eq!(ids(&scan(&root)), ["real.agent"]);
    }

    #[test]
    fn a_folder_swapped_for_a_link_after_its_check_is_not_walked() {
        let (d, root) = microspace();
        let outside = d.path().join("outside");
        package(&outside, "x.agent", Some(&agent_json(A, None)), None);
        std::fs::create_dir_all(root.join("docs")).unwrap();
        let docs = locations::realpath(&root).join("docs");
        let (at, to) = (docs.clone(), outside.clone());
        BEFORE_DESCEND.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |folder: &Path| {
                if folder == at {
                    std::fs::remove_dir(&at).unwrap();
                    std::os::unix::fs::symlink(&to, &at).unwrap();
                }
            }))
        });
        let found = package_folders(&locations::realpath(&root));
        BEFORE_DESCEND.with(|hook| *hook.borrow_mut() = None);
        assert!(found.is_empty(), "walked through the link: {found:?}");
    }

    #[test]
    fn a_package_with_a_meta_stamp_and_no_agent_json_is_adopted_and_one_with_no_stamp_is_ignored() {
        let (_d, root) = microspace();
        let meta = format!("{{\"format\":\"mica-conversation-meta\",\"version\":2,\"stamp\":\"{A}\",\"name\":\"Engineer\"}}");
        package(&root, "engineer.agent", None, Some(&meta));
        package(&root, "agent-110000.agent", None, Some(&format!("{{\"stamp\":\"{B}\"}}")));
        package(&root, "nothing.agent", None, Some("{\"format\":\"mica-conversation-meta\"}"));
        package(&root, "empty.agent", None, None);
        package(&root, "unreadable.agent", Some("not json"), Some(&meta));
        package(&root, "newer.agent", Some(&format!("{{\"format\":\"fx-agent\",\"version\":2,\"stamp\":\"{B}\"}}")), None);
        let found = scan(&root);
        assert_eq!(ids(&found), ["agent-110000.agent", "engineer.agent"]);
        assert!(found.iter().all(|p| p.rebuilt));
        assert_eq!((found[1].stamp(), found[1].name_slug().as_deref()), (A, Some("engineer")));
        assert_eq!((found[0].agent.name.as_deref(), found[0].name_slug().as_deref()), (None, Some("agent-110000")), "the folder is the name");
        assert!(!root.join(t("engineer.agent/agent.json")).exists(), "a scan writes nothing");
    }

    #[test]
    fn a_rebuilt_file_agent_names_its_file_from_the_folder() {
        let (_d, root) = microspace();
        std::fs::write(root.join("notes.md"), "x").unwrap();
        package(&root, "notes.md.agent", None, Some(&format!("{{\"stamp\":\"{A}\",\"kind\":\"editor\"}}")));
        let found = scan(&root);
        assert_eq!(found[0].agent.about.as_deref(), Some("notes.md"));
        assert!(!found[0].lost);
        assert_eq!(found[0].file_path(&root).as_deref(), Some("notes.md"));
    }

    #[test]
    fn archived_and_lost_are_flagged() {
        let (_d, root) = microspace();
        package(&root, "z_archive/old.agent", Some(&agent_json(A, Some("old"))), None);
        package(&root, "docs/z_archive/deeper/old2.agent", Some(&agent_json(B, None)), None);
        let file_agent = r#"{"format":"fx-agent","version":1,"stamp":"2026-11-27-120000+0800","about":"gone.md"}"#;
        package(&root, "docs/gone.md.agent", Some(file_agent), None);
        let found = scan(&root);
        let flags: Vec<(String, bool, bool)> = ids(&found).into_iter().zip(&found).map(|(id, p)| (id, p.archived, p.lost)).collect();
        let want = [("docs/gone.md.agent", false, true), ("docs/z_archive/deeper/old2.agent", true, false), ("z_archive/old.agent", true, false)];
        assert_eq!(flags, want.map(|(id, a, l)| (id.to_string(), a, l)));
        std::fs::write(root.join("docs/gone.md"), "x").unwrap();
        assert!(!scan(&root)[0].lost);
        assert_eq!(scan(&root)[0].file_path(&root).as_deref(), Some("docs/gone.md"));
    }

    #[test]
    fn two_packages_with_one_stamp_are_both_copies() {
        let (_d, root) = microspace();
        package(&root, "a/engineer.agent", Some(&agent_json(A, Some("engineer"))), Some("{}"));
        package(&root, "b/engineer.agent", Some(&agent_json(A, Some("engineer"))), None);
        package(&root, "c.agent", Some(&agent_json(B, None)), None);
        let copies = || scan(&root).iter().filter(|p| p.copy).map(|p| p.id.clone()).collect::<Vec<_>>();
        // neither is the original, whichever has a meta.json
        assert_eq!(copies(), [t("a/engineer.agent"), t("b/engineer.agent")]);
        // an archived package of the stamp is neither a copy nor makes one
        std::fs::remove_dir_all(root.join(t("b/engineer.agent"))).unwrap();
        package(&root, "z_archive/old.agent", Some(&agent_json(A, Some("engineer"))), Some("{}"));
        assert!(copies().is_empty());
    }

    #[test]
    fn names_a_folder_agent_answers_to() {
        let (_d, root) = microspace();
        package(&root, "x/engineer.agent", Some(&agent_json(A, Some("Chief Engineer"))), None);
        package(&root, "agent-110000.agent", Some(&agent_json(B, None)), None);
        let found = scan(&root);
        assert_eq!(found[1].name_slug().as_deref(), Some("engineer"), "the folder's name, not the `name` in agent.json");
        assert_eq!(found[0].name_slug().as_deref(), Some("agent-110000"));
    }

    #[test]
    fn a_swapped_agent_json_gives_way_to_meta_json() {
        let (_d, root) = microspace();
        // git swapped in another agent's agent.json (stamp A): the package is still B, named as meta.json says
        package(&root, "engineer.agent", Some(&agent_json(A, Some("reviewer"))), Some(&format!("{{\"stamp\":\"{B}\",\"name\":\"engineer\"}}")));
        let found = scan(&root);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].stamp(), found[0].name_slug().as_deref(), found[0].rebuilt), (B, Some("engineer"), true));
        assert!(!found[0].copy);
        assert_eq!(found[0].agent.name, None, "a rebuilt agent.json holds no name");
        assert!(std::fs::read_to_string(root.join(t("engineer.agent/agent.json"))).unwrap().contains(A), "a scan writes nothing");
    }

    #[test]
    fn the_folder_is_the_name_whatever_meta_json_and_agent_json_say() {
        let (_d, root) = microspace();
        package(&root, "a.agent", Some(&agent_json(A, Some("old"))), Some(&format!("{{\"stamp\":\"{A}\",\"name\":\"tester\"}}")));
        package(&root, "b.agent", Some(&agent_json(B, Some("writer"))), Some("{\"name\":\"ignored\"}"));
        let found = scan(&root);
        let got: Vec<(&str, Option<String>, bool)> = found.iter().map(|p| (p.stamp(), p.name_slug(), p.rebuilt)).collect();
        assert_eq!(got, [(A, Some("a".to_string()), false), (B, Some("b".to_string()), false)]);
    }
}
