//! A rule or a skill defined at two levels (the user's, the macrospace's, the microspace's) refuses the
//! start, as a script or an MCP server does: the name is the one place to see what it means, so a
//! second definition is never silently the one that wins. A `.local` file replacing its shared twin
//! at one level is not a clash (`--check` lists it). Pure over the folders given, so `--check-clashes`
//! can ask the same of every microspace of a macrospace.
//!
//! A role's folders (`roles/<role>/` and `roles.local/<role>/` in each level's folder) load after the common ones for an
//! agent of that role, so a role's rule or skill clashes with a common one of its name at any level, and with its own
//! role's at another level; two roles never load together, so two roles may share a name. A start asks only of the
//! agent's own role (a clash in another role's folders is no reason to refuse it); `--check-clashes` asks of every role.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::packages::LevelPackages;

/// one level's name and its config folder
pub type Level<'a> = (&'a str, &'a Path);

/// the rule files (`.md`) a folder's `rules/` and `rules.local/` hold, and the skills (a folder with a
/// `SKILL.md`) its `skills/` and `skills.local/` hold, as `(kind, name, path)`
fn entries(dir: &Path) -> Vec<(&'static str, String, PathBuf)> {
    let mut out = Vec::new();
    for sub in ["rules", "rules.local"] {
        for item in names_in(&dir.join(sub)) {
            if item.extension().is_some_and(|e| e == "md") && item.is_file() {
                out.push(("rule", file_name(&item), item));
            }
        }
    }
    for sub in ["skills", "skills.local"] {
        for item in names_in(&dir.join(sub)) {
            if item.join("SKILL.md").is_file() {
                out.push(("skill", file_name(&item), item));
            }
        }
    }
    out
}

fn names_in(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| !file_name(p).starts_with('.')).collect())
        .unwrap_or_default();
    paths.sort();
    paths
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// each definition of a name: where it is (`the user level`), its path, the file it really is, and whether a role's
/// folder holds it
type Definitions = Vec<(String, PathBuf, PathBuf, bool)>;

/// the definitions of each name in `groups`, a group being one place's folders (a level's, or a level's for one role),
/// whose `.local` twins replace each other rather than clash
fn definitions(groups: &[(String, Vec<PathBuf>, bool)]) -> BTreeMap<(&'static str, String), Definitions> {
    let mut seen: BTreeMap<(&'static str, String), Definitions> = BTreeMap::new();
    for (place, dirs, role) in groups {
        for (kind, name, path) in dirs.iter().flat_map(|d| entries(d)) {
            let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let found = seen.entry((kind, name)).or_default();
            // the same place's `.local` twin, or a second path to the same file, is no new definition
            if !found.iter().any(|(p, _, r, _)| p == place || *r == real) {
                found.push((place.clone(), path, real, *role));
            }
        }
    }
    seen
}

/// the role names any level's `roles/` or `roles.local/` holds (a folder each)
fn role_names(levels: &[Level]) -> BTreeSet<String> {
    levels.iter()
        .flat_map(|(_, dir)| ["roles", "roles.local"].map(|sub| dir.join(sub)))
        .flat_map(|dir| names_in(&dir))
        .filter(|p| p.is_dir())
        .map(|p| file_name(&p))
        .collect()
}

fn refusal(kind: &str, name: &str, found: &Definitions) -> String {
    let places: Vec<String> = found.iter().map(|(place, path, _, _)| format!("{place} ({})", path.display())).collect();
    format!("error: {kind} {name} is defined at {}; rename or remove all but one", places.join(" and "))
}

/// each level's common folder, as a group of [`definitions`]
fn common_groups(levels: &[Level]) -> Vec<(String, Vec<PathBuf>, bool)> {
    levels.iter().map(|(level, dir)| (format!("the {level} level"), vec![dir.to_path_buf()], false)).collect()
}

/// the refusals for a name defined at more than one of `levels`, broadest first; two paths to one file count once
pub fn common_clashes(levels: &[Level]) -> Vec<String> {
    definitions(&common_groups(levels)).into_iter()
        .filter(|(_, found)| found.len() > 1)
        .map(|((kind, name), found)| refusal(kind, &name, &found))
        .collect()
}

/// the refusals for `role`'s names defined at a second place for an agent of that role (a common one, or its own at
/// another level); a clash among the common folders alone is [`common_clashes`]'s
pub fn role_clashes(levels: &[Level], role: &str) -> Vec<String> {
    let mut groups = common_groups(levels);
    groups.extend(levels.iter().map(|(level, dir)| {
        (format!("the {level} level's role {role}"), vec![dir.join("roles").join(role), dir.join("roles.local").join(role)], true)
    }));
    definitions(&groups).into_iter()
        .filter(|(_, found)| found.len() > 1 && found.iter().any(|d| d.3))
        .map(|((kind, name), found)| refusal(kind, &name, &found))
        .collect()
}

/// [`common_clashes`], then [`role_clashes`] of every role any level holds: what `--check-clashes` reports
pub fn asset_clashes(plain: &[Level], packages: &LevelPackages) -> Vec<String> {
    let owned = with_package_levels(plain, packages);
    let levels: Vec<Level> = owned.iter().map(|(l, p)| (l.as_str(), p.as_path())).collect();
    let levels = levels.as_slice();
    let mut out = common_clashes(levels);
    for role in role_names(levels) {
        out.extend(role_clashes(levels, &role));
    }
    out
}

/// the folders to ask of: the user's, the macrospace's (none when anonymous or in the scratch macrospace) and the
/// microspace's, as `(level, folder)`
fn plain_levels(dotdir: &Path, anonymous: bool) -> Vec<(&'static str, PathBuf)> {
    let mut levels = vec![("user", crate::config::config_dir())];
    if !anonymous && microprotocol_util::microspace_frozen() {
        if let Some(dir) = microprotocol_util::macrospace_level_dir() {
            levels.push(("macrospace", dir));
        }
    }
    levels.push(("microspace", dotdir.to_path_buf()));
    levels
}

/// `plain` levels, each level's packages (050101) listed before it as `("<level> package <folder>", folder)`
fn with_package_levels(plain: &[Level], packages: &LevelPackages) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for (level, dir) in plain {
        out.extend(super::packages::of(packages, level).iter().map(|p| (format!("{level} package {}", p.display()), p.clone())));
        out.push((level.to_string(), dir.to_path_buf()));
    }
    out
}

/// [`plain_levels`] with their packages
fn session_levels(dotdir: &Path, anonymous: bool) -> Vec<(String, PathBuf)> {
    let plain = plain_levels(dotdir, anonymous);
    let borrowed: Vec<Level> = plain.iter().map(|(l, p)| (*l, p.as_path())).collect();
    with_package_levels(&borrowed, &super::packages::session_or_none(dotdir, anonymous))
}

/// [`common_clashes`] of this session's levels: a start's refusals (its role's are [`current_role`]'s), and a package key
/// that names a folder that is not there
pub fn current(dotdir: &Path, anonymous: bool) -> Vec<String> {
    let owned = session_levels(dotdir, anonymous);
    let levels: Vec<Level> = owned.iter().map(|(l, p)| (l.as_str(), p.as_path())).collect();
    let mut out = super::packages::refusals(dotdir, anonymous);
    out.extend(common_clashes(&levels));
    out
}

/// [`role_clashes`] of this session's levels, for an agent of `role`
pub fn current_role(dotdir: &Path, anonymous: bool, role: &str) -> Vec<String> {
    let owned = session_levels(dotdir, anonymous);
    let levels: Vec<Level> = owned.iter().map(|(l, p)| (l.as_str(), p.as_path())).collect();
    role_clashes(&levels, role)
}

/// what a level's folder holds of each kind of asset, as the cell of [`levels_table`]: the file names present
/// (`config.toml, config.local.toml`) or a count of entries, `-` for none
fn cell(dir: &Path, row: &str) -> String {
    let present = |names: &[&str]| -> String {
        let found: Vec<&str> = names.iter().copied().filter(|n| dir.join(n).is_file()).collect();
        if found.is_empty() { "-".to_string() } else { found.join(", ") }
    };
    let counted = |subs: &[&str]| -> String {
        let n: usize = subs.iter().map(|s| names_in(&dir.join(s)).len()).sum();
        if n == 0 { "-".to_string() } else { n.to_string() }
    };
    match row {
        "config" => present(&["microspace.toml", "microspace.local.toml", "config.toml", "config.local.toml"]),
        "instructions" => present(&["AGENTS.md", "AGENTS.local.md"]),
        "memory" => present(&["MEMORY.md", "MEMORY.local.md"]),
        "system prompt" => present(&["SYSTEM-PROMPT.md", "SYSTEM-PROMPT.local.md"]),
        "rules" => counted(&["rules", "rules.local"]),
        "skills" => counted(&["skills", "skills.local"]),
        "scripts" => counted(&["safe-scripts", "safe-scripts.local", "unsafe-scripts", "unsafe-scripts.local", "reported-scripts", "reported-scripts.local"]),
        _ => "-".to_string(),
    }
}

/// a GFM table of what each of `levels` holds, for `--check`: a row per kind of asset, a column per level
pub fn levels_table(levels: &[Level]) -> Vec<String> {
    const ROWS: [&str; 7] = ["config", "instructions", "memory", "system prompt", "rules", "skills", "scripts"];
    let mut cells: Vec<Vec<String>> = vec![std::iter::once("asset".to_string()).chain(levels.iter().map(|(l, _)| l.to_string())).collect()];
    for row in ROWS {
        cells.push(std::iter::once(row.to_string()).chain(levels.iter().map(|(_, d)| cell(d, row))).collect());
    }
    let widths: Vec<usize> = (0..cells[0].len()).map(|i| cells.iter().map(|r| r[i].chars().count()).max().unwrap_or(0)).collect();
    let line = |r: &Vec<String>| format!("| {} |", r.iter().zip(&widths).map(|(c, w)| format!("{c:<w$}")).collect::<Vec<_>>().join(" | "));
    let mut out = vec![line(&cells[0]), format!("| {} |", widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join(" | "))];
    out.extend(cells[1..].iter().map(line));
    out
}

/// [`levels_table`] of this session's levels
pub fn current_levels_table(dotdir: &Path, anonymous: bool) -> Vec<String> {
    let owned = session_levels(dotdir, anonymous);
    let levels: Vec<Level> = owned.iter().map(|(l, p)| (l.as_str(), p.as_path())).collect();
    levels_table(&levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }

    #[test]
    fn a_name_at_two_levels_clashes_and_one_level_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, micro) = (tmp.path().join("user"), tmp.path().join("micro"));
        touch(&user.join("rules/a.md"));
        touch(&micro.join("rules/a.md"));
        touch(&user.join("rules/only-user.md"));
        touch(&user.join("skills/s/SKILL.md"));
        touch(&micro.join("skills.local/s/SKILL.md"));
        let found = asset_clashes(&[("user", &user), ("microspace", &micro)], &LevelPackages::default());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].starts_with("error: rule a.md is defined at the user level (") && found[0].contains("the microspace level ("), "{found:?}");
        assert!(found[1].starts_with("error: skill s is defined at "), "{found:?}");
    }

    /// a role's rule clashes with a common one of its name, and with its own role's at another level; two roles
    /// may share a name, and a role's `.local` twin replaces its shared one (135630)
    #[test]
    fn a_role_s_name_clashes_with_a_common_one_and_its_own_role_s_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, micro) = (tmp.path().join("user"), tmp.path().join("micro"));
        touch(&user.join("rules/common.md"));
        touch(&micro.join("roles/designer/rules/common.md"));
        touch(&user.join("roles/designer/skills/s/SKILL.md"));
        touch(&micro.join("roles/designer/skills/s/SKILL.md"));
        touch(&user.join("roles/engineer/rules/shared.md"));
        touch(&user.join("roles/designer/rules/shared.md"));
        touch(&user.join("roles/engineer/rules/twin.md"));
        touch(&user.join("roles.local/engineer/rules/twin.md"));
        let found = asset_clashes(&[("user", &user), ("microspace", &micro)], &LevelPackages::default());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].starts_with("error: rule common.md is defined at the user level (")
                && found[0].contains("and the microspace level's role designer ("), "{found:?}");
        assert!(found[1].starts_with("error: skill s is defined at the user level's role designer (")
                && found[1].contains("and the microspace level's role designer ("), "{found:?}");
        // a start asks of the common folders and its own role alone: designer's clashes never refuse an engineer
        let levels = [("user", user.as_path()), ("microspace", micro.as_path())];
        assert!(common_clashes(&levels).is_empty());
        assert!(role_clashes(&levels, "engineer").is_empty());
        assert_eq!(role_clashes(&levels, "designer"), found);
    }

    #[test]
    fn a_local_twin_at_one_level_and_a_second_path_to_one_file_are_no_clash() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, micro) = (tmp.path().join("user"), tmp.path().join("micro"));
        touch(&micro.join("rules/b.md"));
        touch(&micro.join("rules.local/b.md"));
        touch(&user.join("rules/real.md"));
        std::fs::create_dir_all(micro.join("rules")).unwrap();
        std::os::unix::fs::symlink(user.join("rules/real.md"), micro.join("rules/real.md")).unwrap();
        assert!(asset_clashes(&[("user", &user), ("microspace", &micro)], &LevelPackages::default()).is_empty());
    }

    #[test]
    fn the_levels_table_has_a_row_per_asset_and_a_column_per_level() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, micro) = (tmp.path().join("user"), tmp.path().join("micro"));
        touch(&user.join("rules/a.md"));
        touch(&user.join("AGENTS.md"));
        touch(&micro.join("config.toml"));
        touch(&micro.join("config.local.toml"));
        let table = levels_table(&[("user", &user), ("microspace", &micro)]);
        assert_eq!(table.len(), 9, "{table:?}");
        assert!(table[0].starts_with("| asset ") && table[0].contains("| microspace "), "{table:?}");
        let row = |name: &str| table.iter().find(|l| l.starts_with(&format!("| {name} "))).cloned().unwrap_or_default();
        assert!(row("rules").contains("| 1 "), "{table:?}");
        assert!(row("config").contains("config.toml, config.local.toml"), "{table:?}");
        assert!(row("instructions").contains("AGENTS.md"), "{table:?}");
        assert!(row("skills").contains("| - "), "{table:?}");
    }
}
