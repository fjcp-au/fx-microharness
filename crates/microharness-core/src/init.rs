//! `fx-microharness --init USER|MICROSPACE|ALL [--force]`: create a fresh
//! global (user-level) or microspace dotdir from shipped templates. Config-free:
//! the fresh-machine case is exactly the one with no config to load. Existing
//! directories are refused unless --force (which overwrites the
//! template-owned files and leaves everything else alone).
//!
//! It never writes through a link (222751): a file that is a link (a dangling one too) is skipped, with a message naming
//! it and its target, and the run goes on; a config directory that is itself a link is refused. A link's target is
//! someone else's file (the user `AGENTS.md` is often fx-microskills' shipped one).
//!
//! The user level (`$(user-config)/`, `~/.config/fx-agents/`) gets
//! `microspace.toml`, tier 1, the shipped defaults with their header
//! (`config::tiers`), and `SYSTEM-PROMPT.md`, the shipped system prompt with
//! its own (`config::prompt_file`); beside them goes a commented
//! `microspace.local.toml` (tier 2), for the user's own settings --- written
//! only when missing, so --force never touches it. A microspace gets
//! `config.toml` (tier 3); when the directory holds a `Cargo.toml`, it ends
//! its `rules` with the commented cargo block (`assets::MICROSPACE_CARGO_RULES`).
//! Every config file starts with its `format` and `version = 2` lines.
//!
//! A microspace's dotdir sits in a repo, so it gets the `.gitignore` files
//! that keep the machine's own files out of it: `.microspace/.gitignore`
//! (the local config, `secrets/`, and `claude/`, the claude core's working
//! directory) and `agents/.gitignore` and `transfer/.gitignore` (everything
//! but themselves). Secrets live at the user level, so a microspace gets no
//! `secrets/` (an empty one only invites putting them in the repo); the
//! template still ignores one, for repos that have it.

use std::path::PathBuf;


use microharness_config::config::{Fallible, Fatal};

use microharness_config::assets::{MICROSPACE_AGENTS, MICROSPACE_CARGO_RULES, MICROSPACE_CONFIG, MICROSPACE_GITIGNORE, USER_AGENTS, USER_LOCAL_CONFIG};
/// a directory whose contents are the machine's, never the repo's: all but itself
const IGNORE_ALL_BUT_ITSELF: &str = "*\n!.gitignore\n";

const USAGE: &str = "usage: fx-microharness --init [-h] [--force] USER|MICROSPACE|ALL";

/// the end of the template's `rules` array, where a Rust project's block goes
const RULES_END: &str = "\n]\n";

/// the template's config, with the cargo block before the end of its rules when `rust`
fn microspace_config(rust: bool) -> String {
    match MICROSPACE_CONFIG.find(RULES_END) {
        Some(at) if rust => format!("{}\n{}{}", &MICROSPACE_CONFIG[..at], MICROSPACE_CARGO_RULES.trim_end(), &MICROSPACE_CONFIG[at..]),
        _ => MICROSPACE_CONFIG.to_string(),
    }
}

fn level_dir(level: &str) -> PathBuf {
    match level {
        "user" => microprotocol_util::config_dir(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")).join(microprotocol_util::DEFAULT_DOTDIR),
    }
}

pub fn main(argv: &[String]) -> Fallible<()> {
    let mut force = false;
    let mut level = None;
    for arg in argv {
        match arg.as_str() {
            "--force" => force = true,
            "-h" | "--help" => {
                println!("{USAGE}\n\ncreate a fresh MICA config directory from shipped templates\n\npositional arguments:\n  \
                          USER|MICROSPACE|ALL\n\noptions:\n  -h, --help  show this help message and exit\n  --force     \
                          overwrite the template-owned files in an existing directory (AGENTS.md; the user level's \
                          microspace.toml and SYSTEM-PROMPT.md; a microspace's config.toml and .gitignore files); \
                          everything else is left alone (the .local files included); \
                          a file that is a link is skipped, never written through");
                return Ok(());
            }
            other if level.is_none() && !other.starts_with('-') => level = Some(other.to_string()),
            other => return Err(usage_error(&format!("unrecognized arguments: {other}"))),
        }
    }
    let Some(level) = level else { return Err(usage_error("the following arguments are required: USER|MICROSPACE|ALL")) };
    let levels: Vec<&str> = match level.as_str() {
        "user" => vec!["user"],
        "microspace" => vec!["microspace"],
        "all" => vec!["user", "microspace"],
        other => return Err(usage_error(&format!("argument USER|MICROSPACE|ALL: invalid choice: '{other}' (choose from user, microspace, all)"))),
    };
    for level in levels {
        init_level(level, force)?;
    }
    Ok(())
}

fn usage_error(message: &str) -> Fatal {
    eprintln!("{USAGE}\nfx-microharness --init: error: {message}");
    Fatal::Code(2)
}

/// write `content` to `path`, unless `path` is a link (a dangling one included): then say so and leave it, since a write
/// follows the link and changes the file it leads to (222751)
fn put(path: &std::path::Path, content: &str) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        let target = std::fs::read_link(path).map(|t| t.display().to_string()).unwrap_or_default();
        println!("skipped {}: it is a link to {target}, and --init never writes through a link", path.file_name().unwrap_or_default().to_string_lossy());
        return Ok(());
    }
    std::fs::write(path, content)
}

fn init_level(level: &str, force: bool) -> Fallible<()> {
    let dotdir = level_dir(level);
    let existed = dotdir.is_dir();
    if existed && !force {
        return Err(Fatal::Message(format!("error: {} already exists --- use --force to refresh the template files", dotdir.display())));
    }
    let io = |e: std::io::Error| Fatal::Message(format!("error: {e}"));
    // a microspace at the root of a Rust project gets the cargo rules, commented, at the end of its config
    let rust = level == "microspace" && dotdir.parent().is_some_and(|project| project.join("Cargo.toml").is_file());
    // 222751: never write through a link (a linked AGENTS.md is fx-microskills' own shipped file)
    if std::fs::symlink_metadata(&dotdir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Fatal::Message(format!("error: {} is a link: --init never writes through a link", dotdir.display())));
    }
    std::fs::create_dir_all(&dotdir).map_err(io)?;
    if level == "user" {
        put(&dotdir.join("AGENTS.md"), USER_AGENTS).map_err(io)?;
        put(&dotdir.join("microspace.toml"), &microharness_config::config::tiers::shipped_defaults()).map_err(io)?;
        put(&dotdir.join(microharness_config::config::prompt_file::FILE_NAME), &microharness_config::config::prompt_file::shipped_file())
            .map_err(io)?;
        let local = dotdir.join("microspace.local.toml");
        if std::fs::symlink_metadata(&local).is_err() {
            put(&local, USER_LOCAL_CONFIG).map_err(io)?;
        }
    } else {
        put(&dotdir.join("AGENTS.md"), MICROSPACE_AGENTS).map_err(io)?;
        put(&dotdir.join("config.toml"), &microspace_config(rust)).map_err(io)?;
    }
    for subdir in ["transfer", "agents", "safe-scripts", "unsafe-scripts", "rules", "skills"] {
        let _ = std::fs::create_dir(dotdir.join(subdir));
    }
    if level == "user" {
        let _ = std::fs::create_dir(dotdir.join("secrets"));
    }
    put(&dotdir.join("transfer").join(".gitignore"), IGNORE_ALL_BUT_ITSELF).map_err(io)?;
    if level == "microspace" {
        put(&dotdir.join(".gitignore"), MICROSPACE_GITIGNORE).map_err(io)?;
        put(&dotdir.join(microprotocol_util::locations::AGENTS_DIR).join(".gitignore"), IGNORE_ALL_BUT_ITSELF).map_err(io)?;
    }
    println!("{} {level} config: {}", if existed { "refreshed" } else { "created" }, dotdir.display());
    if level == "microspace" {
        println!("the folder is read-only to the sandbox beyond its common files (docs/, README.md, tmp/, .gitignore); add the rules for the rest to config.toml");
    }
    if rust {
        println!("a Cargo.toml is here: config.toml ends with commented rules for cargo; uncomment them to build in the sandbox");
    }
    if level == "user" && !existed {
        println!("add your provider's api-key to secrets/credentials.toml, e.g.\n  [inference.providers.example-provider]\n  api-key = \"...\"\n\
                  and your own settings to microspace.local.toml (microspace.toml is the shipped defaults, and \
                  SYSTEM-PROMPT.md the shipped system prompt: leave them as they are)");
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> usize {
        let table: toml::Table = toml::from_str(text).unwrap();
        table["toolbox"]["rules"].as_array().unwrap().len()
    }

    #[test]
    fn a_project_without_cargo_gets_the_template_as_it_is() {
        assert_eq!(microspace_config(false), MICROSPACE_CONFIG);
    }

    #[test]
    fn the_cargo_block_goes_at_the_end_of_the_rules_and_is_commented() {
        let config = microspace_config(true);
        assert!(config.contains("\n    # Rust: "));
        // the end of the rules array follows the block; nothing else moved
        assert!(config.ends_with(&format!("{}\n]\n", MICROSPACE_CARGO_RULES.trim_end())));
        assert_eq!(rules(&config), rules(MICROSPACE_CONFIG), "commented out: no rule added");
    }

    #[test]
    fn uncommented_the_block_is_valid_rules() {
        let block_rules = MICROSPACE_CARGO_RULES.lines().filter(|l| l.starts_with("    # {")).count();
        assert!(block_rules > 0);
        let uncommented: String = microspace_config(true).lines()
            .map(|l| if l.starts_with("    # {") { l.replacen("# ", "", 1) } else { l.to_string() })
            .collect::<Vec<_>>().join("\n");
        assert_eq!(rules(&uncommented), rules(MICROSPACE_CONFIG) + block_rules);
    }
}
