//! A role's config (135630; docs/roles.md), read from each level's `roles/<role>/` and `roles.local/<role>/`: the tier
//! the role runs and the tools it sees in full. The harness keeps the agent's role and reads its config through
//! `microharness_core::roles`; a microspace that is not running (`inference::starts_with`) reads it here from that
//! microspace's own levels.

use std::path::{Path, PathBuf};

use microprotocol_util::locations::{self, DEFAULT_DOTDIR};

/// what a role's `config.toml` files say, merged
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoleConfig {
    /// the tier the role runs, below the agent's own tier pin
    pub tier: Option<String>,
    /// the tools (or `*` globs) the role sees in full, added to the config's `[tools] always`
    pub always: Vec<String>,
    /// what was wrong with a file, each naming it
    pub warnings: Vec<String>,
}

/// the config folders of the microspace at `root`, broadest first: the user's, its macrospace's (none for the scratch
/// macrospace, or outside one), its own
pub fn levels_of(root: &Path) -> Vec<PathBuf> {
    let dotdir = root.join(DEFAULT_DOTDIR);
    let macrospace = locations::macrospace_of(&root.to_string_lossy())
        .and_then(|macrospace| locations::macrospace_level_dir_in(&macrospace, &locations::state_dir()));
    // each level's packages load before the level's own folders
    let packages = super::packages::load(&dotdir, macrospace.as_deref()).unwrap_or_default();
    let mut dirs = super::packages::with_packages(&packages, "user", &super::config_dir());
    if let Some(dir) = &macrospace {
        dirs.extend(super::packages::with_packages(&packages, "macrospace", dir));
    }
    dirs.extend(super::packages::with_packages(&packages, "microspace", &dotdir));
    dirs
}

/// a role's folders, broadest first: each level's `roles/<role>/`, then its `roles.local/<role>/`
pub fn folders_in(levels: &[PathBuf], role: &str) -> Vec<PathBuf> {
    levels.iter().flat_map(|dir| ["roles", "roles.local"].map(|sub| dir.join(sub).join(role))).collect()
}

/// `role`'s config in `levels`' folders, broadest first: the last `tier` set wins, every `[tools] always` adds
pub fn config_in(levels: &[PathBuf], role: &str) -> RoleConfig {
    let mut out = RoleConfig::default();
    for file in folders_in(levels, role).into_iter().map(|d| d.join("config.toml")) {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let table = match text.parse::<toml::Table>() {
            Ok(table) => table,
            Err(e) => {
                out.warnings.push(format!("{} is left out: it is not TOML: {}", file.display(), e.message()));
                continue;
            }
        };
        // the tier sits where the config's own does: `[inference] tier`
        if table.contains_key("tier") {
            out.warnings.push(format!("{}: a bare `tier` is left out: write it as `[inference] tier`", file.display()));
        }
        match table.get("inference").and_then(|t| t.get("tier")) {
            None => {}
            Some(toml::Value::String(tier)) if !tier.trim().is_empty() => out.tier = Some(tier.trim().to_string()),
            Some(_) => out.warnings.push(format!("{}: [inference] tier is left out: it should be a tier's name", file.display())),
        }
        match table.get("tools").and_then(|t| t.get("always")) {
            None => {}
            Some(toml::Value::Array(items)) => {
                for item in items {
                    match item.as_str().filter(|s| !s.is_empty()) {
                        Some(name) if !out.always.iter().any(|a| a == name) => out.always.push(name.to_string()),
                        Some(_) => {}
                        None => out.warnings.push(format!("{}: [tools] always: {item} is left out: it should be a tool's name",
                                                          file.display())),
                    }
                }
            }
            Some(_) => out.warnings.push(format!("{}: [tools] always is left out: it should be a list of tool names", file.display())),
        }
    }
    out
}
