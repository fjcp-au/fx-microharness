//! The one scratch microspace (`--scratch [NAME]`). The scratch macrospace, `$(user-state)/scratch/`, holds a single
//! microspace, `scratch/`, made on first use; each scratch start is a new agent in it, named by NAME when one is given.
//! The templates and the macrospace are fx-microprotocol's (`microprotocol::scratch`). Older per-start folders in the
//! macrospace are left as they are: the macro harness merges them into `scratch/`.

use std::io;
use std::path::{Path, PathBuf};

use microprotocol::scratch;
use microprotocol_util::locations;

/// the one scratch microspace's folder name, in the scratch macrospace
pub const FOLDER: &str = scratch::WORD;

/// a refusal's `bad-name`, `name-taken` or `failed` word, and what to tell the human
pub type Refused = (&'static str, String);

/// the one scratch microspace of the scratch macrospace `root`, made if need be (and the macrospace with it), for a
/// new agent called `name`, if one is given. What is there is left as it is: its config is its own, to edit freely.
/// Refused before anything is made for a name that slugs to nothing (by the agents' own slug, which keeps ASCII letters
/// and digits only: not mitp's folder slug), and for one an agent of it already has. Two starts with one name at the
/// same moment can both pass; the second's rename (`conversation::name_as`) then finds the slug taken and says so
pub fn open(root: &Path, name: Option<&str>) -> Result<PathBuf, Refused> {
    let failed = |e: io::Error| ("failed", e.to_string());
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    if let Some(name) = name {
        if microharness_convos::names::slug(name).is_empty() {
            return Err(("bad-name", format!("{name:?} makes no agent name")));
        }
    }
    scratch::ensure_macrospace(root).map_err(failed)?;
    let folder = root.join(FOLDER);
    make(&folder).map_err(failed)?;
    if let Some(name) = name {
        if let Some(holder) = microharness_convos::Store::for_microspace(&folder).holder_of_name(name) {
            return Err(("name-taken", format!("the name {name:?} is taken by {holder} in the scratch microspace")));
        }
    }
    Ok(folder)
}

/// the microspace's files, each written only where it is missing
fn make(folder: &Path) -> io::Result<()> {
    let dotdir = folder.join(locations::DEFAULT_DOTDIR);
    std::fs::create_dir_all(&dotdir)?;
    for (file, text) in [("config.toml", scratch::MICROSPACE_CONFIG), ("AGENTS.md", scratch::AGENTS)] {
        let path = dotdir.join(file);
        if !path.exists() {
            std::fs::write(path, text)?;
        }
    }
    std::fs::create_dir_all(folder.join(locations::TMP_DIR))
}

#[cfg(test)]
mod tests;
