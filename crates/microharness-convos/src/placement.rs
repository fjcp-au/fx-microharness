//! Where a package may live (fx-microprotocol's docs/agent-packages.md, "Where a package may not live"): not in a
//! folder the scan for packages skips, nor under one. Those are `.git`, `tmp`, `target`, `build`, `.build` and
//! `node_modules` anywhere, `agents` and `mail` of `.microspace/` (the old store, the mail), a package, and a nested
//! microspace (an outer microspace never puts an agent inside one).
//!
//! A folder agent started or migrated in such a folder takes the nearest folder above it the scan reaches, and says
//! so. A file agent can't live beside a file in one: a new one is refused, a migrated one becomes a folder agent in
//! the nearest folder the scan reaches. `locations::scan_step` decides for one folder; this walks down from the root.

use std::path::{Component, Path, PathBuf};

use microprotocol_util::locations::{self, package_slug, scan_step, ScanStep, DEFAULT_DOTDIR, SCAN_SKIPS};

/// where a package goes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// the folder the package is made in: the one asked for, or the nearest the scan reaches above it
    pub folder: PathBuf,
    /// when the folder differs from the one asked for: where it was and why not (a sentence for the agent's note)
    pub why: Option<String>,
}

/// the first folder on the way from `root` down to `wanted` that the scan does not enter, with why; None when the
/// way is clear (or `wanted` is not inside the root, which is not this module's to judge)
pub fn blocker(root: &Path, wanted: &Path) -> Option<(PathBuf, String)> {
    let real = locations::realpath(root);
    let inside = wanted.strip_prefix(root).or_else(|_| wanted.strip_prefix(&real)).ok()?;
    let mut here = real.clone();
    let mut shown = root.to_path_buf();
    for part in inside.components() {
        let Component::Normal(name) = part else { continue };
        here.push(name);
        shown.push(name);
        if scan_step(&real, &here) != ScanStep::Descend {
            return Some((shown, reason(&here, name.to_string_lossy().as_ref())));
        }
    }
    None
}

/// what the folder `dir` (named `name`) is, that the scan does not enter it, as the end of a sentence's "is ..."
fn reason(dir: &Path, name: &str) -> String {
    if package_slug(name).is_some() {
        "an agent's package".to_string()
    } else if dir.join(DEFAULT_DOTDIR).is_dir() {
        "a nested microspace".to_string()
    } else if name == ".git" {
        "git's own".to_string()
    } else if SCAN_SKIPS.contains(&name) {
        "generated".to_string()
    } else {
        "not scanned for agents".to_string()
    }
}

/// where an agent whose folder would be `wanted` goes: `wanted` when the scan reaches it, else the folder holding the
/// first one it does not (the nearest it reaches), with the reason
pub fn place(root: &Path, wanted: &Path) -> Placement {
    let Some((blocked, why)) = blocker(root, wanted) else { return Placement { folder: wanted.to_path_buf(), why: None } };
    let folder = blocked.parent().map_or_else(|| root.to_path_buf(), Path::to_path_buf);
    let text = format!("{} is not a place for an agent: {} is {why}; its home is {}", dollar(root, wanted), dollar(root, &blocked), dollar(root, &folder));
    Placement { folder, why: Some(text) }
}

/// `path` as `$/...` under `root` (as it is, when it is not under it)
pub fn dollar(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rest) if rest.as_os_str().is_empty() => "$/".to_string(),
        Ok(rest) => format!("$/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// the refusal for a new file agent beside `file` (a path inside the root) when no package may live in its folder
pub fn refuse_file_agent(root: &Path, file: &Path) -> Option<String> {
    let (blocked, why) = blocker(root, file.parent()?)?;
    Some(format!("file agents can't live under {} ({why}); open a folder agent instead", dollar(root, &blocked)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".microspace")).unwrap();
        (dir, root)
    }

    fn folder(root: &Path, rel: &str) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn a_folder_the_scan_reaches_is_where_the_package_goes() {
        let (_dir, root) = space();
        for rel in ["", "docs", "docs/deep", ".cache", ".hidden/inner", ".microspace", ".microspace/skills"] {
            let wanted = folder(&root, rel);
            assert_eq!(place(&root, &wanted), Placement { folder: wanted.clone(), why: None }, "{rel}");
        }
    }

    #[test]
    fn a_skipped_folder_gives_the_nearest_folder_the_scan_reaches_and_says_why() {
        let (_dir, root) = space();
        for (rel, nearest) in [
            ("tmp", ""), ("tmp/a/b", ""), ("docs/target", "docs"), ("build", ""), (".build/x", ""), ("node_modules/p", ""),
            (".git", ""), ("a/b/.git/hooks", "a/b"), (".microspace/agents", ".microspace"), (".microspace/mail/in", ".microspace"),
            (".microspace/tmp", ".microspace"),
        ] {
            let wanted = folder(&root, rel);
            let placed = place(&root, &wanted);
            assert_eq!(placed.folder, root.join(nearest), "{rel}");
            let why = placed.why.unwrap_or_else(|| panic!("{rel} has no reason"));
            assert!(why.starts_with(&format!("$/{rel} is not a place for an agent: $/")), "{why}");
            assert!(why.ends_with(&format!("home is {}", dollar(&root, &root.join(nearest)))), "{why}");
        }
    }

    #[test]
    fn the_old_stores_and_the_mails_folders_are_skipped_only_in_dot_microspace() {
        let (_dir, root) = space();
        for rel in ["agents", "docs/mail", "docs/agents/x"] {
            let wanted = folder(&root, rel);
            assert_eq!(place(&root, &wanted).why, None, "{rel}");
        }
    }

    #[test]
    fn a_nested_microspace_is_never_a_place_and_the_folder_holding_it_is() {
        let (_dir, root) = space();
        folder(&root, "tools/inner/.microspace");
        let deep = folder(&root, "tools/inner/src");
        let placed = place(&root, &deep);
        assert_eq!(placed.folder, root.join("tools"));
        assert!(placed.why.unwrap().contains("nested microspace"));
        let inner = root.join("tools/inner");
        assert_eq!(place(&root, &inner).folder, root.join("tools"), "the nested microspace's own root too");
    }

    #[test]
    fn a_package_is_not_a_place_for_another() {
        let (_dir, root) = space();
        let inside = folder(&root, &format!("docs/x{}/conversation", locations::package_suffix()));
        let placed = place(&root, &inside);
        assert_eq!(placed.folder, root.join("docs"));
        assert!(placed.why.unwrap().contains("is an agent's package"));
    }

    #[test]
    fn a_folder_that_does_not_exist_yet_is_judged_by_its_path() {
        let (_dir, root) = space();
        assert_eq!(place(&root, &root.join("docs/new")).why, None);
        assert_eq!(place(&root, &root.join("tmp/new/er")).folder, root);
    }

    #[test]
    fn a_folder_outside_the_root_is_left_alone() {
        let (_dir, root) = space();
        let other = tempfile::tempdir().unwrap();
        assert_eq!(place(&root, other.path()), Placement { folder: other.path().to_path_buf(), why: None });
    }

    #[test]
    fn a_file_agent_is_refused_under_a_skipped_folder_with_the_reason() {
        let (_dir, root) = space();
        folder(&root, "tmp/gen");
        let refused = refuse_file_agent(&root, &root.join("tmp/gen/out.md")).unwrap();
        assert_eq!(refused, "file agents can't live under $/tmp (generated); open a folder agent instead");
        assert!(refuse_file_agent(&root, &root.join("docs/out.md")).is_none());
        assert!(refuse_file_agent(&root, &root.join("out.md")).is_none());
        folder(&root, "sub/.microspace");
        assert!(refuse_file_agent(&root, &root.join("sub/out.md")).unwrap().contains("nested microspace"));
    }
}
