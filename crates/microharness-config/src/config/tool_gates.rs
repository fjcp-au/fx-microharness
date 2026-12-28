//! The [tools] `ask` and `allow` lists: which slash commands an agent's call waits for the human's y/N, and which run at
//! once (docs/config-design.md, "Slash command gates"). They count only in the guarded `microspace.local.toml` files, the
//! user's and the macrospace's, which no command may write (`toolbox::guarded_files`); anywhere else they are ignored. A
//! mistake never refuses the start: each is a warning, and the gates in code stand where a list can't be read. A command
//! in no list keeps its gate in code (microharness-core's `slash_tools`, which also warns about an unknown name).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use microprotocol_sandbox::config_tiers::Tier;
use serde_json::Value;

/// the two lists, as the setting names them
pub const KEYS: [&str; 2] = ["ask", "allow"];

/// what a list says of a command
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// in `ask`: the human's y/N first
    Ask,
    /// in `allow`: runs at once
    Allow,
}

/// the merged lists of the guarded files, and what was wrong with them
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolGates {
    /// each listed command: what the lists say, and the file whose list set it
    listed:       BTreeMap<String, (Listed, PathBuf)>,
    /// one message per mistake, for the log and `--check`
    pub warnings: Vec<String>,
}

impl ToolGates {
    /// what the lists say of `command`, and the file that said it; None when no list names it
    pub fn get(&self, command: &str) -> Option<(Listed, &Path)> {
        self.listed.get(command).map(|(l, p)| (*l, p.as_path()))
    }

    /// every listed command's name
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.listed.keys().map(String::as_str)
    }
}

/// the files the lists count in: the guarded files named `microspace.local.toml`
pub fn counted_files() -> Vec<PathBuf> {
    super::toolbox::guarded_files().into_iter().filter(|f| f.file_name().is_some_and(|n| n == "microspace.local.toml")).collect()
}

/// a file's two lists, or the warning that it can't be read
fn lists_of(tools: &serde_json::Map<String, Value>, path: &Path) -> Result<Vec<(String, Listed)>, String> {
    let mut out = Vec::new();
    for (key, listed) in [("ask", Listed::Ask), ("allow", Listed::Allow)] {
        let Some(value) = tools.get(key) else { continue };
        let names = value.as_array().and_then(|items| items.iter().map(|i| i.as_str().filter(|s| !s.trim().is_empty())).collect::<Option<Vec<_>>>());
        let Some(names) = names else {
            return Err(format!("[tools] {key} in {} is not a list of command names: that file's ask and allow lists are ignored, so \
                                the gates in code stand", path.display()));
        };
        out.extend(names.into_iter().map(|n| (n.trim().to_string(), listed)));
    }
    Ok(out)
}

/// the lists of `tiers`, read only from `counted` (the guarded files) and only when the file is no link
pub fn load(tiers: &[Tier], counted: &[PathBuf]) -> ToolGates {
    let mut gates = ToolGates::default();
    // each command's entries, in tier order: (what, file)
    let mut seen: BTreeMap<String, Vec<(Listed, PathBuf)>> = BTreeMap::new();
    for tier in tiers {
        let Some(Value::Object(tools)) = tier.table.get("tools") else { continue };
        let keys: Vec<&str> = KEYS.into_iter().filter(|k| tools.contains_key(*k)).collect();
        if keys.is_empty() {
            continue;
        }
        let keys = keys.iter().map(|k| format!("[tools] {k}")).collect::<Vec<_>>().join(" and ");
        if !counted.contains(&tier.path) {
            gates.warnings.push(format!("{keys} in {} is ignored: the lists count only in {}", tier.path.display(),
                                        counted.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" and ")));
            continue;
        }
        if std::fs::symlink_metadata(&tier.path).is_ok_and(|m| m.file_type().is_symlink()) {
            gates.warnings.push(format!("{keys} in {} is ignored: the file is a link, and the lists count only in the file itself",
                                        tier.path.display()));
            continue;
        }
        match lists_of(tools, &tier.path) {
            Ok(lists) => {
                for (name, listed) in lists {
                    seen.entry(name).or_default().push((listed, tier.path.clone()));
                }
            }
            Err(warning) => gates.warnings.push(warning),
        }
    }
    for (name, entries) in seen {
        let ask = entries.iter().find(|(l, _)| *l == Listed::Ask);
        if ask.is_some() && entries.iter().any(|(l, _)| *l == Listed::Allow) {
            let files: Vec<String> = entries.iter().map(|(l, p)| format!("{} in {}", if *l == Listed::Ask { "ask" } else { "allow" },
                                                                         p.display())).collect();
            gates.warnings.push(format!("[tools] {name} is in both ask and allow ({}): it asks", files.join(", ")));
        }
        let (listed, path) = ask.unwrap_or(&entries[0]).clone();
        gates.listed.insert(name, (listed, path));
    }
    gates
}

#[cfg(test)]
mod tests;
