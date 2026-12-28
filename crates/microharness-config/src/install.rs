//! Which install this process runs from: production, or last known good (backlog 164851, 175401).
//!
//! - **One rule:** the install is found from the real path of this process's own executable (as `exe::sibling` does),
//!   never from an environment variable, which anything that starts the process could set
//! - **Last known good** is the folder `.local/share/fx-agents/last-known-good/` of the home folder; an executable in its
//!   `bin/` runs as last known good
//! - **Anything else behaves as production does today:** a candidate in a scratch space, a development build in `target/`,
//!   a test home under `--prefix`
//! - **What last known good changes:**
//!   - the skills, rules, roles and script folders of the user config are read through the `last-known-good` link of
//!     `~/.local/share/fx-microskills/`, not `current`
//!   - so are its shipped `microspace.toml` and `SYSTEM-PROMPT.md`, below the same link (`defaults_file`)
//!   - the macrospace's `AGENTS.md`, `roles/` and `rules/`, when they link into wow's release (`~/.local/share/fx-agents/wow/`), are read from its own `wow/`
//!   - no link under `~/.config/fx-agents/` is re-pointed: the reads are re-routed (`reroutes`)

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use microprotocol_sandbox::links::{INSTALLER_LINKS, LAST_KNOWN_GOOD_LINK, SKILLS_SHARE};

/// last known good's folder, under the home folder
pub const LAST_KNOWN_GOOD: &str = ".local/share/fx-agents/last-known-good";

/// wow's release folder of production, under the home folder (`~/.local/share/fx-agents/wow/`, inside the installer's own
/// folder): the macrospace's `AGENTS.md`, `roles/` and `rules/` link into it, and its `current` is declared by the `within`
/// form (`config::links::within_verdict`). It is fx-microprotocol's constant (014536)
pub use microprotocol_sandbox::links::WOW_SHARE;

/// the macrospace entries wow's release holds
pub const WOW_ENTRIES: [&str; 3] = ["AGENTS.md", "roles", "rules"];

/// last known good's root when the executable at `exe` (its real path) runs from it, else none: it must be directly in the
/// root's `bin/`, and the root must be `home`'s
pub fn root_of(exe: &Path, home: &Path) -> Option<PathBuf> {
    let root = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()).join(LAST_KNOWN_GOOD);
    let bin = exe.parent()?;
    (bin.file_name()? == "bin" && bin.parent()? == root).then_some(root)
}

/// last known good's root when this process runs from it, else none (production, and every other place)
pub fn root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let me = std::env::current_exe().ok()?;
        let me = std::fs::canonicalize(&me).unwrap_or(me);
        root_of(&me, &microprotocol_util::home_dir())
    }).as_deref()
}

/// one read that is sent elsewhere: the link `from`, when it leads into `lead`, is read from `to`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reroute {
    /// the entry in a config folder (`~/.config/fx-agents/rules`)
    pub from: PathBuf,
    /// the folder the link must lead into for the reroute to apply (production's `current`, or wow's release)
    pub lead: PathBuf,
    /// where to read instead
    pub to: PathBuf,
}

/// the reroutes of a process in the last known good `root`, for the user config folder `user_config` and the macrospace's
/// `.macrospace/` (none when there is no macrospace); empty for production
pub fn reroutes(root: Option<&Path>, home: &Path, user_config: &Path, macrospace_config: Option<&Path>) -> Vec<Reroute> {
    let Some(root) = root else { return Vec::new() };
    let share = home.join(SKILLS_SHARE);
    let mut out: Vec<Reroute> = INSTALLER_LINKS.iter().map(|(name, _)| Reroute {
        from: user_config.join(name),
        lead: share.join("current"),
        to: share.join(LAST_KNOWN_GOOD_LINK).join(name),
    }).collect();
    if let Some(macrospace) = macrospace_config {
        out.extend(WOW_ENTRIES.iter().map(|name| Reroute { from: macrospace.join(name), lead: home.join(WOW_SHARE), to: root.join("wow").join(name) }));
    }
    out
}

/// `path` as it is to be read: below a reroute's `from` that is a link into its `lead`, the same place below its `to`; else
/// `path` itself
pub fn apply(routes: &[Reroute], path: &Path) -> PathBuf {
    // matched lexically, so `rules/../../x` is never taken for a file below `rules`; a path that is not matched is returned as given
    let flat = lexical(path);
    for r in routes {
        let Ok(rest) = flat.strip_prefix(&r.from) else { continue };
        let Ok(target) = std::fs::read_link(&r.from) else { continue };
        let target = lexical(&match r.from.parent() {
            Some(dir) => dir.join(target),
            None => target,
        });
        if target.starts_with(&r.lead) {
            return r.to.join(rest);
        }
    }
    path.to_path_buf()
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

/// how to put a shipped file (tier 1, the system prompt) back: microskills ships both, and its installer links them (041502);
/// last known good reads microskills' `last-known-good` copy, which a promotion sets
pub fn reinstall_advice(root: Option<&Path>) -> String {
    match root {
        Some(_) => "run a microskills install, then promote it to last known good".to_string(),
        None => "run a microskills install".to_string(),
    }
}

/// a shipped file (`microspace.toml`, `SYSTEM-PROMPT.md`) as this process reads it (041502): production's path; in last known good,
/// when it is a link into microskills' `current`, the same place below `last-known-good` (whatever folder it leads into), else
/// the file as it is
pub fn defaults_file(root: Option<&Path>, home: &Path, production: impl FnOnce() -> PathBuf) -> PathBuf {
    let path = production();
    let (Some(_), Some(dir), Ok(target)) = (root, path.parent(), std::fs::read_link(&path)) else { return path };
    let target = lexical(&dir.join(target));
    let share = home.join(SKILLS_SHARE);
    match target.strip_prefix(share.join("current")) {
        Ok(rest) => share.join(LAST_KNOWN_GOOD_LINK).join(rest),
        Err(_) => path,
    }
}

#[cfg(test)]
mod tests;
