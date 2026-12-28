//! The move from the old store to packages (`docs/agent-packages.md` in fx-microprotocol, the design's "Migration"):
//! each agent of `$(microspace-config)/agents/` becomes a package, where its home (a folder agent) or its file (a file
//! agent) is; the archived ones go to `$/z_archive/`. Idempotent: what is moved is gone from the old place, and an
//! agent that can't be moved (a live session holds it, a move that fails) stays, for the next try.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use microprotocol::file_session::About;
use microprotocol::packages::AgentJson;
use microprotocol_util::locations::{package_conversation, ARCHIVE_DIR};
use microprotocol_util::workdir;
use serde_json::Value;

use super::package::{free_package_name, write_agent_json, NEW_AGENT_NAME};
use super::{lock_for_move, probe_one, Store};
use crate::meta::{Meta, FILE_ID_KEY, HOME_KEY, RESUME_NOTE_KEY, ROLE_KEY, ROOT_KEY, STAMP_KEY, STARTED_KEY, STARTER_KEY};
use crate::names;
use crate::placement;

/// the root's `.gitignore` line that keeps every package's conversation out of git: `**/` so that it matches in any
/// folder (a pattern with a slash inside it is anchored to the `.gitignore`'s own folder)
pub const PACKAGE_GITIGNORE_LINE: &str = "**/*.agent/conversation/";

/// every `.gitignore` line a package needs, in the order they are added: its conversation, and the files the
/// toolbox writes in it (`shells.json`, `stopped.json` and `reminders.json`, with their lock and temp files:
/// fx-microprotocol's docs/agent-shells.md and docs/scheduled-prompts.md)
pub const PACKAGE_GITIGNORE_LINES: &[&str] =
    &[PACKAGE_GITIGNORE_LINE, "**/*.agent/shells.json*", "**/*.agent/stopped.json*", "**/*.agent/reminders.json*"];

/// the line the first phase wrote, which anchors to the root and so misses a package in a folder
const OLD_GITIGNORE_LINE: &str = "*.agent/conversation/";

/// the old store's note after a migration, in its `agents/`
pub const MOVED_FILE: &str = "MOVED";

/// the old store's index of file agents, retired with the move
const FILES_INDEX: &str = "files.toml";

/// one agent moved
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    pub stamp: String,
    /// its folder in the old store
    pub from: PathBuf,
    /// its package's folder
    pub to: PathBuf,
    /// it was archived
    pub archived: bool,
    /// set when its package could not go where it was asked: where it went and why (also its note for the next resume)
    pub note: Option<String>,
}

/// what a migration did
#[derive(Debug, Default)]
pub struct Migration {
    pub moved: Vec<Migrated>,
    /// agents left where they were, with why (held by a live session, a move that failed)
    pub left: Vec<(PathBuf, String)>,
}

impl Migration {
    pub fn is_empty(&self) -> bool {
        self.moved.is_empty() && self.left.is_empty()
    }
}

impl Store {
    /// whether the old store holds any agent to move (an archived one too)
    pub fn needs_migration(&self) -> bool {
        self.root.is_some() && (!self.movable(self.old_paths()).is_empty() || !self.movable(self.old_archived()).is_empty())
    }

    /// the folders that read as agents (a `segments/` folder): one that does not stays where it is, named and
    /// skipped by the store's scan as it always was
    fn movable(&self, folders: Vec<PathBuf>) -> Vec<PathBuf> {
        folders.into_iter().filter(|p| p.join("segments").is_dir()).collect()
    }

    /// whether a live session holds any agent of this microspace, old or package (a migration by a harness that
    /// is not the macro one waits until none does)
    pub fn any_live(&self) -> bool {
        self.old_paths().iter().any(|p| probe_one(p, &mut |_, _| {}))
            || self.packages(true).iter().any(|p| probe_one(&p.conversation(), &mut |_, _| {}))
    }

    /// the archived agents of the old store: folders of `agents/z_archive/` named with a stamp
    fn old_archived(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(self.dir.join(ARCHIVE_DIR)) else { return Vec::new() };
        let mut found: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path())
            .filter(|p| p.is_dir() && names::stamp_of(p).is_some()).collect();
        found.sort();
        found
    }

    /// the root's `.gitignore` given the package lines it lacks, at every start: a microspace already on packages
    /// gets a line added since it moved (`reminders.json*`). Only a `.gitignore` that has the conversation line (or
    /// the first phase's) is touched; a store with no root does nothing
    pub fn top_up_gitignore(&self) {
        let Some(root) = self.root.as_deref() else { return };
        let text = std::fs::read_to_string(root.join(".gitignore")).unwrap_or_default();
        if text.lines().any(|l| [PACKAGE_GITIGNORE_LINE, OLD_GITIGNORE_LINE].contains(&l.trim())) {
            add_gitignore_lines(root);
        }
    }

    /// move the old store's agents into packages. `release` names the release in the `MOVED` note; `on_moved` is told
    /// each agent as it moves (the audit trail's entry). A store with no root does nothing
    pub fn migrate(&self, release: &str, mut on_moved: impl FnMut(&Migrated)) -> Migration {
        let mut done = Migration::default();
        let Some(root) = self.root.clone() else { return done };
        let live = self.movable(self.old_paths());
        let archived = self.movable(self.old_archived());
        if live.is_empty() && archived.is_empty() {
            return done;
        }
        let mut taken: BTreeSet<String> = self.packages(true).iter().filter(|p| !p.archived && !p.agent.is_file_agent())
            .filter_map(|p| p.name_slug()).collect();
        let mut every: Vec<(PathBuf, bool)> = live.into_iter().map(|p| (p, false)).chain(archived.into_iter().map(|p| (p, true))).collect();
        every.sort_by_key(|(p, archived)| (*archived, names::stamp_of(p).unwrap_or_default(), p.clone()));
        for (old, archived) in every {
            match self.migrate_one(&root, &old, archived, &mut taken) {
                Ok(moved) => {
                    on_moved(&moved);
                    done.moved.push(moved);
                }
                Err(why) => done.left.push((old, why)),
            }
        }
        if !done.moved.is_empty() {
            add_gitignore_lines(&root);
        }
        if !done.moved.is_empty() && done.left.is_empty() {
            self.finish_migration(release);
        }
        self.rescan();
        done
    }

    /// one agent: made a package, its record split
    fn migrate_one(&self, root: &Path, old: &Path, archived: bool, taken: &mut BTreeSet<String>) -> Result<Migrated, String> {
        let stamp = names::stamp_of(old).ok_or("no stamp")?;
        let _guard = lock_for_move(old)?;
        let meta = Meta::read(old);
        let about = meta.about.as_ref().map(|v| About::of_meta(&serde_json::json!({ "about": v }))).unwrap_or_default();
        let (folder, name, file_id) = match &about {
            About::File { path, file_id, .. } => {
                let file = root.join(path);
                let beside = file.parent().filter(|d| d.is_dir()).unwrap_or(root).to_path_buf();
                let file_name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                (beside, file_name, file_id.clone())
            }
            About::Folder => {
                let slug = names::slug_of(old);
                let stem = slug.clone().unwrap_or_else(|| NEW_AGENT_NAME.to_string());
                let home = meta.old_home().and_then(workdir::normalise).map(|h| workdir::resolve(root, &h))
                    .filter(|d| d.is_dir() && d.canonicalize().ok().zip(root.canonicalize().ok()).is_some_and(|(d, r)| d.starts_with(r)));
                (home.unwrap_or_else(|| root.to_path_buf()), stem, None)
            }
        };
        let mut file_agent = matches!(about, About::File { .. });
        let (mut folder, mut name, mut file_id) = (folder, name, file_id);
        // a package can't live where the scan for packages doesn't look: it goes to the nearest folder that does, a
        // file agent there becoming a folder agent (its stamp and history kept), and the agent's note says so
        let mut note = None;
        if !archived {
            let placed = placement::place(root, &folder);
            if let Some(why) = placed.why {
                note = Some(match &about {
                    About::File { path, .. } => {
                        file_agent = false;
                        file_id = None;
                        name = NEW_AGENT_NAME.to_string();
                        format!("this agent was the file agent of {}; {why}; it is now a folder agent", placement::dollar(root, &root.join(path)))
                    }
                    About::Folder => why,
                });
                folder = placed.folder;
            }
        }
        let about_name = file_agent.then(|| name.clone());
        // a folder agent's name is unique in the microspace, an archived one holds none
        let mut typed = meta.name.clone();
        let mut stem = name;
        if !file_agent && !archived && slug_given(old) {
            let mut slug = stem.clone();
            if taken.contains(&slug) {
                slug = (2..).map(|n| format!("{stem}-{n}")).find(|s| !taken.contains(s)).expect("a free name");
                typed = Some(format!("{}-{}", typed.as_deref().unwrap_or(&stem), &slug[stem.len() + 1..]));
                stem = slug.clone();
            }
            taken.insert(slug);
        }
        let folder = if archived { root.join(ARCHIVE_DIR) } else { folder };
        let folder_was_there = folder.exists();
        std::fs::create_dir_all(&folder).map_err(|e| format!("making {}: {e}", folder.display()))?;
        let package = folder.join(free_package_name(&folder, &stem));
        let conversation = package_conversation(&package);
        std::fs::create_dir_all(&package).map_err(|e| format!("making {}: {e}", package.display()))?;
        // the record splits: `agent.json` (who it is) and `meta.json` (what it keeps), both written before the move, so a
        // failure at any step leaves the old folder as it was (its meta.json put back as it was)
        let old_meta = std::fs::read(old.join("meta.json")).ok();
        let undo = |why: String| {
            let _ = std::fs::remove_file(package.join("agent.json"));
            // the empty folders this attempt made go too (none that held anything before: `remove_dir` leaves a full one)
            let _ = std::fs::remove_dir(&conversation);
            let _ = std::fs::remove_dir(&package);
            if !folder_was_there {
                let _ = std::fs::remove_dir(&folder);
            }
            match &old_meta {
                Some(bytes) => {
                    let _ = std::fs::write(old.join("meta.json"), bytes);
                }
                None => {
                    let _ = std::fs::remove_file(old.join("meta.json"));
                }
            }
            why
        };
        let mut agent = AgentJson::new(&stamp);
        agent.name = typed;
        agent.role = meta.extra(ROLE_KEY).and_then(|r| serde_json::from_value(Value::String(r.into())).ok());
        agent.starter = meta.extra(STARTER_KEY).map(str::to_string);
        agent.started = meta.extra(STARTED_KEY).map(str::to_string);
        agent.about = about_name;
        write_agent_json(&package, &agent).map_err(|e| undo(format!("writing agent.json: {e}")))?;
        let root_text = root.to_string_lossy().into_owned();
        Meta::update(old, |m| {
            m.about = None;
            for key in [HOME_KEY, ROLE_KEY, STARTER_KEY, STARTED_KEY] {
                m.other.remove(key);
            }
            m.set_extra(STAMP_KEY, &stamp);
            m.set_extra(ROOT_KEY, &root_text);
            if let Some(id) = file_id.as_ref().and_then(|id| serde_json::to_value(id).ok()) {
                m.other.insert(FILE_ID_KEY.into(), id);
            }
            if let Some(note) = &note {
                m.set_extra(RESUME_NOTE_KEY, note);
            }
        }).map_err(|e| undo(format!("writing meta.json: {e}")))?;
        if let Err(e) = std::fs::rename(old, &conversation) {
            return Err(undo(format!("moving to {}: {e}", package.display())));
        }
        Ok(Migrated { stamp, from: old.to_path_buf(), to: package, archived, note })
    }

    /// after every agent has moved (none is left behind): the `MOVED` note, the retired index, the empty archive folder.
    /// With one left, the index stays and no note claims all moved: the next start tries again
    fn finish_migration(&self, release: &str) {
        let _ = std::fs::remove_file(self.dir.join(FILES_INDEX));
        let _ = std::fs::remove_dir(self.dir.join(ARCHIVE_DIR));
        let note = format!("The agents that were kept here moved to packages (`<name>.agent/` folders, where each agent's home or file is, and `z_archive/` folders for the archived) in {release}.\nSee docs/agent-packages.md in fx-microprotocol.\n");
        let _ = std::fs::write(self.dir.join(MOVED_FILE), note);
    }
}

/// whether the old agent has a name (a slug in its folder's name)
fn slug_given(old: &Path) -> bool {
    names::slug_of(old).is_some()
}

/// each of `PACKAGE_GITIGNORE_LINES` in the root's `.gitignore` that it lacks, as a line of its own (the file made when
/// there is none); the first phase's anchored line, `*.agent/conversation/`, is replaced by `**/*.agent/conversation/`.
/// A file that has them all is left as it is
pub fn add_gitignore_lines(root: &Path) {
    let path = root.join(".gitignore");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    // the old line is swapped only when the new one is not there already, so it is never there twice
    let swap = !text.lines().any(|l| l.trim() == PACKAGE_GITIGNORE_LINE) && text.lines().any(|l| l.trim() == OLD_GITIGNORE_LINE);
    let mut lines: Vec<&str> = text.lines().map(|l| if swap && l.trim() == OLD_GITIGNORE_LINE { PACKAGE_GITIGNORE_LINE } else { l }).collect();
    let missing: Vec<&str> = PACKAGE_GITIGNORE_LINES.iter().copied().filter(|want| !lines.iter().any(|l| l.trim() == *want)).collect();
    if missing.is_empty() && !swap {
        return;
    }
    lines.extend(missing);
    let _ = std::fs::write(&path, format!("{}\n", lines.join("\n")));
}
