//! An agent's role (135630; docs/roles.md): one open name, kept in its `agent.json`. A role adds its own folders to the
//! system prompt (the recipe's `$(role)`), and its `config.toml` sets the agent's tier (below the agent's own tier pin)
//! and adds to the tools it sees in full (`[tools] always`).
//!
//! - **Folders:** `roles/<role>/` and `roles.local/<role>/` in each level's config folder: the user's, the macrospace's
//!   and the microspace's
//! - **Config:** each level's `config.toml`, broadest first, a level's `roles.local/` one after its `roles/` one: a
//!   later `tier` wins, the `always` lists add up
//! - **Read once per role:** the config is kept until the role changes (the `role` command) or the session state is
//!   reset, so an edit mid-run never changes a live agent's tool list (which would lose its prompt cache)
//! - **Set** at the start (`--role`) or by the `role` command, which rebuilds the prompt and restarts the core

use std::path::PathBuf;
use std::sync::Mutex;

use microharness_config::config;
use microharness_convos::meta::ROLE_KEY;
use microharness_convos::store::{agent_field, remove_agent_field, set_agent_field};
use microharness_events::events::{self, Event, Severity, Voice};
use microprotocol_util::pyfmt::repr_str;

use crate::conversation;
use crate::cores::{self, Session};

pub use microharness_config::config::roles::{config_in, folders_in, RoleConfig};

/// the `role` command's word that removes the agent's role
pub const NONE: &str = "default";

/// a role's name: one folder's name (ASCII letters, digits, `-` and `_`, starting with a letter or digit, at most 64),
/// so never `..` or a path; the recipe's `$(role)` takes the same names. `default` is the word for none, never a role
pub fn valid(name: &str) -> bool {
    microprotocol_util::roots::is_role_name(name) && !name.eq_ignore_ascii_case(NONE)
}

/// a role's name as it is kept: trimmed and in lower case, so `Coding` and `coding` are one role on every file
/// system; None for one that can be no role's name
pub fn name_of(text: &str) -> Option<String> {
    let name = text.trim().to_ascii_lowercase();
    valid(&name).then_some(name)
}

/// the refusals for `role`'s rules and skills defined at a second place (`config::clashes`): a common one of its
/// name, or its own role's at another level
pub fn clashes(role: &str) -> Vec<String> {
    if !config::is_loaded() {
        return Vec::new();
    }
    config::clashes::current_role(&config::cfg().microspace_dotdir, microharness_config::anonymous::active(), role)
}

/// the role `--check --role R` reports as (161731), ahead of any agent's: the check reads no agent
static CHECK_ROLE: Mutex<Option<String>> = Mutex::new(None);

/// report as an agent with `role` would load (`--check --role R`), or as one with none (None)
pub fn set_check_role(role: Option<&str>) {
    *CHECK_ROLE.lock().unwrap_or_else(|e| e.into_inner()) = role.map(str::to_string);
    forget();
}

/// the role `--check` was asked to report as
pub fn check_role() -> Option<String> {
    CHECK_ROLE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// the folders of `role` that exist, broadest first (`--check` lists them)
pub fn existing_folders(role: &str) -> Vec<PathBuf> {
    folders_in(&level_dirs(), role).into_iter().filter(|d| d.is_dir()).collect()
}

/// the current agent's role; None when it has none, or one that is no role's name, or before the microspace is
/// frozen (nothing loaded: no agent's files to read)
pub fn current() -> Option<String> {
    if let Some(role) = check_role() {
        return Some(role); // `--check --role R`: no agent holds it, so it is the role of the report
    }
    if !microprotocol_util::locations::microspace_frozen() {
        return None;
    }
    agent_field(&conversation::current_path(), ROLE_KEY).filter(|r| valid(r))
}

/// give the current agent `role`, or take its role away (None); the role's config is read afresh after
pub fn set(role: Option<&str>) -> std::io::Result<()> {
    let path = conversation::current_path();
    let result = match role {
        Some(role) => set_agent_field(&path, ROLE_KEY, role),
        None => remove_agent_field(&path, ROLE_KEY),
    };
    forget();
    result
}

/// each level's config folder, broadest first: the user's, the macrospace's (none when anonymous), the microspace's
fn level_dirs() -> Vec<PathBuf> {
    let user = config::config_dir();
    if !config::is_loaded() {
        return vec![user];
    }
    // each level's packages load before the level's own folders
    let anonymous = microharness_config::anonymous::active();
    let dotdir = config::cfg().microspace_dotdir.clone();
    let packages = config::packages::session_or_none(&dotdir, anonymous);
    let mut dirs = config::packages::with_packages(&packages, "user", &user);
    if !anonymous {
        if let Some(dir) = microprotocol_util::macrospace_level_dir() {
            dirs.extend(config::packages::with_packages(&packages, "macrospace", &dir));
        }
    }
    dirs.extend(config::packages::with_packages(&packages, "microspace", &dotdir));
    dirs
}

/// the role last read, and its config
static CACHE: Mutex<Option<(String, RoleConfig)>> = Mutex::new(None);

/// the current role's config, read once per role (see the module's notes); the default for an agent with no role
pub fn config() -> RoleConfig {
    let Some(role) = current() else { return RoleConfig::default() };
    if !config::is_loaded() {
        // the user level alone, read again once the config is loaded: never kept
        return config_in(&level_dirs(), &role);
    }
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, config)) = cache.as_ref().filter(|(r, _)| *r == role) {
        return config.clone();
    }
    let config = config_in(&level_dirs(), &role);
    for warning in &config.warnings {
        tracing::warn!(target: "roles", "role {role}: {warning}");
    }
    *cache = Some((role, config.clone()));
    config
}

/// read the role's config afresh at its next use
pub fn forget() {
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `/role [name|default]`: bare, the agent's role and the roles there are; with a name, give the agent that role (refused
/// when no level has a folder for it, except `other`), or take its role away (`default`). The prompt is built again, the binding follows the role's tier, and the core takes
/// the new prompt: the micro core in `configure`, the claude core by starting again as the next turn begins (its
/// `run_key` holds the role). The agent's own call is queued to the turn's end (`run_for_tool`)
pub fn slash(rest: &str, session: &mut Session) {
    let rest = rest.trim();
    if rest.is_empty() {
        let roles = known();
        let roles = if roles.is_empty() { "none".to_string() } else { roles.join(", ") };
        say(format!("[role: {} --- the roles with a folder: {roles}]", current().unwrap_or_else(|| "none".into())), Severity::Info);
        return;
    }
    let named = name_of(rest);
    let role = if rest.eq_ignore_ascii_case(NONE) {
        None
    } else if let Some(name) = named.as_deref() {
        Some(name)
    } else {
        say(format!("[ERROR: {} is no role's name: letters, digits, '-' and '_', starting with a letter or digit]", repr_str(rest)),
            Severity::Error);
        return;
    };
    // a role whose rule or skill is defined twice is refused, as a start would be; the role stays as it was
    let refused = role.map(clashes).unwrap_or_default();
    if !refused.is_empty() {
        say(format!("[ERROR: role {} not taken --- its names clash:\n{}]", role.unwrap_or_default(), refused.join("\n")), Severity::Error);
        return;
    }
    // 001219: a role no level has a folder for adds nothing, and a warning was too easy to miss: refused, naming the
    // roles there are; `other` (the word for no particular role) stays allowed
    if let Some(role) = role.filter(|r| *r != "other" && !folders_in(&level_dirs(), r).iter().any(|d| d.is_dir())) {
        let roles = known();
        let roles = if roles.is_empty() { "none".to_string() } else { roles.join(", ") };
        say(format!("[ERROR: role {role} not taken --- no level has a roles/{role}/ folder; the roles with a folder: {roles}]"),
            Severity::Error);
        return;
    }
    if let Err(e) = set(role) {
        say(format!("[ERROR: the role could not be kept in the agent's files: {e}]"), Severity::Error);
        return;
    }
    conversation::providers::reapply();
    conversation::system_prompt::rebuild();
    cores::link::reconfigure(session);
    cores::limited::lift_if_off_provider();
    let (text, severity) = match role {
        None => ("[role: none --- the prompt is built again without a role's files]".to_string(), Severity::Info),
        Some(role) if !folders_in(&level_dirs(), role).iter().any(|d| d.is_dir()) => (
            format!("[role: {role} --- no level has a roles/{role}/ folder, so it adds nothing to the prompt]"), Severity::Warning),
        Some(role) => (format!("[role: {role} --- the prompt is built again with its files]"), Severity::Info),
    };
    say(text, severity);
}

fn say(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
}

/// the roles any level has a folder for, sorted
pub fn known() -> Vec<String> {
    let mut names: Vec<String> = level_dirs().iter()
        .flat_map(|dir| ["roles", "roles.local"].map(|sub| dir.join(sub)))
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| valid(n))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests;
