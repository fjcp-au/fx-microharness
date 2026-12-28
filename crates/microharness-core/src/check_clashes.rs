//! `fx-microharness --check-clashes [--microspace PATH]...`: the refusals of a start that are about names
//! (a rule, a skill, a script or an MCP server defined at two levels, and a server nothing OKs), for each
//! microspace given, with no session, no provider and nothing written. A name at a broad level (the user's, the
//! macrospace's) stops every microspace that has it, so the installer asks this of the macrospace's microspaces
//! before it puts one in. It prints one line per refusal, `ROOT: MESSAGE`, and exits 0 when there is none, 1 when it
//! printed any, 2 for a usage error. The microspaces are the PATHs given, or with none the current directory's.

use std::path::{Path, PathBuf};

use microharness_config::config::{self, clashes, Fallible};
use microprotocol_sandbox::config_tiers;
use microprotocol_sandbox::scripts;

const USAGE: &str = "usage: fx-microharness --check-clashes [--microspace PATH]...";

/// the refusals of the microspace at `root`, each as its message
pub fn refusals_of(root: &Path) -> Vec<String> {
    let dotdir = microprotocol_util::find_microspace_dotdir(&root.to_string_lossy());
    let macrospace = microprotocol_util::locations::find_macrospace(root)
        .and_then(|m| microprotocol_util::locations::macrospace_level_dir_in(&m, &microprotocol_util::locations::state_dir()));
    let user = config::config_dir();
    let mut levels: Vec<clashes::Level> = vec![("user", user.as_path())];
    if let Some(dir) = &macrospace {
        levels.push(("macrospace", dir.as_path()));
    }
    levels.push(("microspace", dotdir.as_path()));
    let (packages, mut out) = match config::packages::load(&dotdir, macrospace.as_deref()) {
        Ok(packages) => (packages, Vec::new()),
        Err(e) => (Default::default(), vec![e]),
    };
    out.extend(clashes::asset_clashes(&levels, &packages));
    for subdir in ["safe-scripts", "unsafe-scripts", "reported-scripts"] {
        match scripts::script_dirs_loading(subdir, &user, &dotdir, macrospace.as_deref()) {
            Ok(dirs) => {
                if let Err(e) = scripts::load_scripts(&dirs) {
                    out.push(format!("error: {}", e.0));
                }
            }
            Err(e) => {
                if !out.contains(&e) {
                    out.push(e);
                }
            }
        }
    }
    let files = config::tier_files_in(Some(&dotdir), macrospace.as_deref());
    match config_tiers::load_tiers(&files) {
        Ok(tiers) => {
            let mut env = config::environ();
            env.insert(microprotocol_util::MICROSPACE_ENV_VAR.to_string(), root.to_string_lossy().into_owned());
            match microprotocol_sandbox::mcp_config::mcp_servers(&tiers, &env) {
                Ok(load) => {
                    out.extend(load.clashes.iter().cloned());
                    out.extend(load.warnings.iter().filter(|w| w.contains("which nothing OKs")).map(|w| format!("error: {w}")));
                }
                Err(e) => out.push(format!("error: {e}")),
            }
        }
        Err(e) => out.push(format!("error: {e}")),
    }
    out
}

/// the command: `args` follow `--check-clashes`
pub fn main(args: &[String]) -> Fallible<i32> {
    let mut roots = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let value = match arg.as_str() {
            "--microspace" => rest.next().cloned(),
            other => other.strip_prefix("--microspace=").map(String::from),
        };
        match value {
            Some(path) => roots.push(PathBuf::from(path)),
            None => {
                eprintln!("{USAGE}");
                return Ok(2);
            }
        }
    }
    if roots.is_empty() {
        let here = std::env::current_dir().ok().and_then(|d| d.canonicalize().ok());
        roots.extend(here.filter(|d| d.join(".microspace").is_dir()));
    }
    let mut any = false;
    for root in &roots {
        for message in refusals_of(root) {
            any = true;
            println!("{}: {}", root.display(), message.trim_start_matches("error: "));
        }
    }
    Ok(i32::from(any))
}

#[cfg(test)]
mod tests;
