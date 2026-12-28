//! Packages: folders a level loads as part of itself (050101; the design's "the harness loads an installed folder").
//!
//! - **The key:** `[level] packages = ["PATH", ...]`, read by microprotocol (`config_tiers::level_packages`), never here
//! - **Per level,** never merged; a package folder is laid out as a level folder is, and loads before the level's own files
//! - **A missing folder** refuses the start, naming the key and the file: [`refusals`]
//! - **A name in a package and in any level** (or two packages) refuses the start: [`super::clashes`] asks of packages as of levels
//! - **A level's label** is `user`, `macrospace` or `microspace`, as the clash code names the levels

use std::path::{Path, PathBuf};

pub use microprotocol_sandbox::config_tiers::LevelPackages;
use microprotocol_sandbox::config_tiers;

/// the packages of the microspace whose config folder is `dotdir`, in a macrospace whose config folder is
/// `macrospace_config` (none when anonymous or outside one); an unreadable tier file gives none here (its own load reports it)
pub fn load(dotdir: &Path, macrospace_config: Option<&Path>) -> Result<LevelPackages, String> {
    // a tier file that does not parse is the config load's to report (safe mode leaves it out): none is told twice here
    if config_tiers::load_tiers(&super::tier_files_in(Some(dotdir), macrospace_config)).is_err() {
        return Ok(LevelPackages::default());
    }
    config_tiers::level_packages(&super::config_dir(), macrospace_config, dotdir)
}

/// [`load`] for this session's levels: no macrospace when anonymous or in the scratch macrospace
pub fn session(dotdir: &Path, anonymous: bool) -> Result<LevelPackages, String> {
    let macrospace = (!anonymous && microprotocol_util::microspace_frozen()).then(microprotocol_util::macrospace_level_dir).flatten();
    load(dotdir, macrospace.as_deref())
}

/// [`session`], with no packages when the key is wrong (the start refuses it, by [`refusals`])
pub fn session_or_none(dotdir: &Path, anonymous: bool) -> LevelPackages {
    session(dotdir, anonymous).unwrap_or_default()
}

/// the package folders of the level labeled `level`
pub fn of<'a>(packages: &'a LevelPackages, level: &str) -> &'a [PathBuf] {
    match level {
        "user" => &packages.user,
        "macrospace" => &packages.macrospace,
        "microspace" => &packages.microspace,
        _ => &[],
    }
}

/// a level's folders in load order: its packages, then the level itself
pub fn with_packages(packages: &LevelPackages, level: &str, dir: &Path) -> Vec<PathBuf> {
    let mut out = of(packages, level).to_vec();
    out.push(dir.to_path_buf());
    out
}

/// what is wrong with the package keys of this session, as start refusals
pub fn refusals(dotdir: &Path, anonymous: bool) -> Vec<String> {
    session(dotdir, anonymous).err().into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_loads_its_packages_before_itself() {
        let packages = LevelPackages { macrospace: vec!["/p/a".into(), "/p/b".into()], ..Default::default() };
        assert_eq!(with_packages(&packages, "macrospace", Path::new("/m")), vec![PathBuf::from("/p/a"), "/p/b".into(), "/m".into()]);
        assert_eq!(with_packages(&packages, "user", Path::new("/u")), vec![PathBuf::from("/u")]);
        assert!(of(&packages, "other").is_empty());
    }
}
