//! The shipped files the harness writes into a new user or microspace
//! (`--init`), kept as plain files under `assets/init/`.

pub const USER_AGENTS: &str = include_str!("../assets/init/user/AGENTS.md");
pub const USER_LOCAL_CONFIG: &str = include_str!("../assets/init/user/microspace.local.toml");
pub const MICROSPACE_AGENTS: &str = include_str!("../assets/init/microspace/AGENTS.md");
pub const MICROSPACE_CONFIG: &str = include_str!("../assets/init/microspace/config.toml");
/// commented rules for a Rust project, which `--init` inserts at the end of a microspace config's `rules` when a
/// `Cargo.toml` is at the root (and the config reference shows)
pub const MICROSPACE_CARGO_RULES: &str = include_str!("../assets/init/microspace/cargo-rules.toml");
pub const MICROSPACE_GITIGNORE: &str = include_str!("../assets/init/microspace/gitignore");
