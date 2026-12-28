//! The config core: the frozen microspace, XDG paths, credentials, the
//! config's four tiers, and harness assets (system prompt, tool schemas). Each
//! top-level table is policed in its own submodule: inference, conversation,
//! toolbox (with warnings over its frozen result), over the tiers' merged
//! settings (`tiers`; docs/config-tiers-design.md):
//!
//!   1  $(user-config)/microspace.toml           the release's shipped defaults
//!   2  $(user-config)/microspace.local.toml     your own settings, per machine
//!   3  $(microspace-config)/config.toml         the microspace's, in its repo
//!   4  $(microspace-config)/config.local.toml   the microspace's, per machine (gitignored)
//!
//! (`$(user-config)` is `~/.config/fx-agents/`, `$(microspace-config)` the
//! microspace's `.microspace/`.) Every file is config version 2: it starts
//! with its `format` and `version` lines. A later tier overrides an earlier
//! one key by key; [toolbox] rules run from tier 4 to tier 1 (first match
//! wins). API keys live apart, in `$(user-config)/secrets/credentials.toml`,
//! never in a tier. The system prompt is a shipped file too
//! (`prompt_file`).
//!
//! Everything is validated eagerly, once, at startup: invalid config refuses
//! to start with a message naming the file, table and fix; the process never
//! starts half-configured. The result is frozen in a process-wide `Config`.

pub mod check_data;
pub mod clashes;
pub mod conversation;
pub mod diagnose;
pub mod inference;
pub mod links;
pub mod packages;
pub mod prompt_file;
pub mod roles;
pub mod safe_mode;
pub mod tier_names;
pub mod tiers;
pub mod tool_gates;
pub mod toolbox;
pub mod tools;
pub mod unknown_keys;
pub mod warnings;

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use microprotocol as tp;
use microprotocol_sandbox::config_tiers;
use microprotocol_util::locations::AGENTS_DIR;
use serde_json::{Map, Value};

use crate::config;

// the config files and the TOML reading are fx-microprotocol's, shared with
// every process that loads a microspace's [toolbox] rules
pub use microprotocol_sandbox::toolbox_config::{credentials_file, environ, toml_error, toml_to_json};

/// tier 1's file: `$(user-config)/microspace.toml`, a link into microskills; a process that runs from last known good reads it
/// through the reroute to last known good's microskills, so production's newer file can't stop it
pub fn global_config_file() -> PathBuf {
    crate::install::defaults_file(crate::install::root(), &microprotocol_util::home_dir(), microprotocol_sandbox::toolbox_config::global_config_file)
}

/// the tier files of `dotdir` (None: the user level alone), with tier 1 as `global_config_file` names it
pub fn tier_files(dotdir: Option<&Path>) -> Vec<config_tiers::TierFile> {
    own_tier1(config_tiers::tier_files(dotdir))
}

/// [`tier_files`] with the macrospace's config folder given
pub fn tier_files_in(dotdir: Option<&Path>, macrospace_config: Option<&Path>) -> Vec<config_tiers::TierFile> {
    own_tier1(config_tiers::tier_files_in(dotdir, macrospace_config))
}

fn own_tier1(mut files: Vec<config_tiers::TierFile>) -> Vec<config_tiers::TierFile> {
    for file in files.iter_mut().filter(|f| f.source == config_tiers::TIER_GLOBAL) {
        file.path = global_config_file();
    }
    files
}

pub use tp::{APP_NAME, APP_NAME_ABBR};
pub const MAX_TOOL_RESULT_CHARS: usize = microprotocol_util::MAX_TOOL_RESULT_CHARS;

/// a startup refusal: the message goes to stderr and the process exits 1
/// (`Message`), or a bare exit code (`Code`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fatal {
    Message(String),
    Code(i32),
}

impl From<String> for Fatal {
    fn from(m: String) -> Self {
        Fatal::Message(m)
    }
}

impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fatal::Message(m) => f.write_str(m),
            Fatal::Code(c) => write!(f, "{c}"),
        }
    }
}

pub type Fallible<T> = Result<T, Fatal>;

pub struct Config {
    pub microspace: String,
    pub microspace_dotdir: PathBuf,
    pub agents_dir: PathBuf,
    pub microspace_config_file: PathBuf,
    pub microspace_local_config_file: PathBuf,
    /// the config files read, most specific first (the log's start line names them)
    pub config_files: Vec<PathBuf>,
    pub credentials: Value,
    /// the tiers' merged settings (all but [toolbox] rules and env)
    pub settings: Map<String, Value>,
    /// what the startup check found tier 1 to be
    pub defaults: tiers::Defaults,
    /// the system prompt's body: `$(user-config)/SYSTEM-PROMPT.md`'s, or the
    /// binary's copy when it is missing
    pub system_prompt: String,
    /// what the startup check found that file to be
    pub system_prompt_state: prompt_file::State,
    pub builtins: Vec<Value>,
    pub inference: config::inference::Inference,
    pub conversation: config::conversation::Conversation,
    pub toolbox: config::toolbox::Toolbox,
    /// which tools the model sees in full and which it finds by name (tool search)
    pub tools: config::tools::Tools,
    /// the [tools] ask and allow lists of the guarded files: which slash commands an agent's call asks for, which run at once
    pub tool_gates: config::tool_gates::ToolGates,
    /// the MCP servers the tiers define, frozen (the toolbox runs them; see
    /// microharness-core's `mcp`)
    pub mcp: microprotocol_sandbox::mcp_config::McpLoad,
    pub warnings: config::warnings::Warnings,
    /// what refuses the start (a secret allow with no OK, an MCP server defined at two levels or un-OK'd, a clash of rules,
    /// skills or scripts): `entry` stops on them, `--check` lists them; a safe-mode session starts past them
    pub refusals: Vec<String>,
    /// a `--safe-mode` session's record: what was left out, what stands in
    pub safe_mode: Option<safe_mode::SafeMode>,
}

/// the frozen configuration. a session loads it once; `reload` replaces it
/// (tests, which run many configurations in one process --- each replaced
/// value is leaked, so outstanding `&'static` borrows stay valid).
static CONFIG: RwLock<Option<&'static Config>> = RwLock::new(None);

/// the frozen configuration (load() ran at startup)
pub fn cfg() -> &'static Config {
    CONFIG.read().expect("config lock").expect("config not loaded --- config::load() must run at startup")
}

pub fn is_loaded() -> bool {
    CONFIG.read().expect("config lock").is_some()
}

pub fn config_dir() -> PathBuf {
    microprotocol_util::config_dir()
}

pub fn state_dir() -> PathBuf {
    microprotocol_util::state_dir()
}

/// a config file as a JSON map: {} when it is missing or unreadable, a
/// refusal when it is malformed (the shared loader's message; the credentials
/// file's lines are located, never quoted)
pub fn load_toml(path: &Path) -> Fallible<Map<String, Value>> {
    Ok(microprotocol_sandbox::toolbox_config::load_toml(path)?)
}

/// look up an api-key by credentials.toml section --- dotted sections parse as
/// nested tables ([inference.providers.<name>]); tools use their own flat name.
pub fn credential(section: &str) -> Option<String> {
    let mut node = &cfg().credentials;
    for part in section.split('.') {
        node = node.as_object()?.get(part)?;
    }
    // every falsy value (0, "", [], {}) is absent
    let key = node.as_object()?.get("api-key")?;
    crate::truthy(key).then(|| microprotocol_util::pyfmt::py_str(key))
}

pub const SYSTEM_PROMPT_ASSET: &str = prompt_file::SHIPPED;
pub const BUILTINS_ASSET: &str = include_str!("../assets/builtins.json");

/// the primitive tool schemas (builtins.json)
pub fn builtins_asset() -> Vec<Value> {
    let tools: Vec<Value> = serde_json::from_str(BUILTINS_ASSET).expect("builtins.json is valid JSON");
    for tool in &tools {
        assert!(tool["function"]["name"].as_str().is_some_and(|n| !n.is_empty()), "bad builtin tool in builtins.json: {tool}");
    }
    tools
}

/// load and validate everything, in this order:
/// the frozen microspace and the tiers, then [inference], [agent],
/// [toolbox], and the start-up warnings over the frozen result.
pub fn load() -> Fallible<()> {
    if is_loaded() {
        return Ok(());
    }
    reload()
}

/// what `reload` calls once the new config is frozen, to return every piece of
/// session state keyed on it to its start-of-session value: set by the hub
/// (`microharness-core`), which owns that state
pub static ON_RELOAD: OnceLock<fn()> = OnceLock::new();

/// build the configuration afresh from the current directory and environment,
/// replace the frozen one, and reset every piece of session state keyed on it.
/// a real session calls this once (through `load`); tests call it per case.
pub fn reload() -> Fallible<()> {
    let config = build()?;
    *CONFIG.write().expect("config lock") = Some(Box::leak(Box::new(config)));
    inference::note_loaded();
    if let Some(hook) = ON_RELOAD.get() {
        hook();
    }
    Ok(())
}

/// the terminal UI's settings, from this config: the hello's `ui` field when
/// the client owns the terminal (phase 6)
pub fn tui_settings() -> microprotocol::ui_events::UiSettings {
    let c = cfg();
    microprotocol::ui_events::UiSettings {
        prompt_template: c.conversation.prompt_template.clone(),
        tab_title_template: c.conversation.tab_title_template.clone(),
        alert_sound: c.conversation.alert_sound.clone(),
        microspace: c.microspace.to_string(),
        history_file: state_dir().join("readline-history").to_string_lossy().into_owned(),
        // the commands, then the short forms that are for good
        completions: microharness_events::COMMANDS.iter().chain(&microharness_events::SHORT_FORMS).map(|c| c.to_string()).collect(),
        // each command's first-argument values: the core fills them in when it sends the hello (`ui::slash_completions`)
        arguments: Default::default(),
    }
}

fn build() -> Fallible<Config> {
    // the launch directory IS the microspace; every microspace-relative value
    // expands against this one frozen value, pinned into the environment
    // unconditionally (a lying inherited value must not redirect grants)
    let microspace = microprotocol_util::freeze_microspace(None);
    // `$/.microspace/`, or a plain folder's anonymous state dir (the freeze
    // pins it for every child, as microprotocol resolves it for the toolbox)
    let dotdir = microprotocol_util::microspace_dotdir();
    let anonymous = crate::anonymous::active();
    let microspace_config_file = dotdir.join("config.toml");
    let microspace_local_config_file = dotdir.join("config.local.toml");
    // each step either loads, or (--safe-mode) records its error and is
    // replaced; without --safe-mode its error stands, located where it can be
    let mut problems = safe_mode::notes();
    let credentials = Value::Object(safe_mode::attempt(load_toml(&credentials_file()), &[], &mut problems)?.unwrap_or_default());
    // an anonymous session reads tiers 1 and 2 alone: no microspace tiers
    let problems_before = problems.len();
    let (tiers, defaults) = tiers::load((!anonymous).then_some(dotdir.as_path()), &mut problems)?;
    // safe mode left a broken tier out: its `[toolbox.chrome] deny` is missing from the merge, so Chrome stays off
    let a_tier_was_left_out = problems.len() > problems_before;
    let settings = config_tiers::merge_settings(&tiers);
    // a `[table] key` error is located in the most specific file that has it
    let paths = tiers::files_most_specific_first(&tiers);
    let files: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();

    let (inference, provider) = match safe_mode::attempt(config::inference::load(&settings, &credentials), &files, &mut problems)? {
        Some(i) => (i, safe_mode::Provider::Configured),
        None => safe_mode::inference(&settings, &credentials, &problems)?,
    };
    let mut conversation = match safe_mode::attempt(config::conversation::load(&settings), &files, &mut problems)? {
        Some(c) => c,
        None => {
            let template = Map::from_iter([("agent".to_string(), safe_mode::template_table("agent"))]);
            config::conversation::load(&template)?
        }
    };
    let (mut toolbox, mut default_toolbox) =
        match safe_mode::attempt(config::toolbox::load(&settings, &tiers, &dotdir, anonymous), &files, &mut problems)? {
            Some(t) => (t, false),
            None => (safe_mode::default_toolbox(&settings, &dotdir, anonymous)?, true),
        };
    toolbox.chrome_enabled &= !a_tier_was_left_out;
    let tools = safe_mode::attempt(config::tools::load(&settings), &files, &mut problems)?.unwrap_or_default();
    let mut mcp = safe_mode::attempt(microprotocol_sandbox::mcp_config::mcp_servers(&tiers, &environ()).map_err(Fatal::from), &files, &mut problems)?
        .unwrap_or_default();
    let (mcp_refusals, mcp_warnings): (Vec<String>, Vec<String>) =
        std::mem::take(&mut mcp.warnings).into_iter().partition(|w| w.contains("which nothing OKs"));
    let mut refusals = toolbox.refusals.clone();
    refusals.extend(mcp.clashes.iter().cloned());
    refusals.extend(clashes::current(&dotdir, anonymous));
    refusals.extend(mcp_refusals.into_iter().map(|w| format!("error: {w}")));
    let mut writable = warnings::writable_servers(&toolbox, &mcp, &dotdir);
    refusals.extend(writable.iter().map(|(_, message)| message.clone()));
    if safe_mode::armed() && !refusals.is_empty() {
        // safe mode starts past a refusal, never with what was refused live: the shipped chain stands in for one that holds a
        // secret allow, and an OK'd server whose file a command could write is not run (an un-OK'd or clashing server or script is
        // left out already by mitp; a rule or skill name defined at two levels is text for the model, which runs nothing, so it stands)
        if !toolbox.refusals.is_empty() {
            toolbox = safe_mode::default_toolbox(&settings, &dotdir, anonymous)?;
            default_toolbox = true;
            // the shipped chain is the last stand: when it too is refused (a config folder linked into a tree it lets a command
            // write), nothing is left to fall back on, and the start fails
            if !toolbox.refusals.is_empty() {
                return Err(Fatal::Message(format!("{}\n(the shipped toolbox, which safe mode falls back on, is refused too)", toolbox.refusals.join("\n"))));
            }
            // and the servers are judged by the chain that stands, which may open what the user's own kept shut
            for found in warnings::writable_servers(&toolbox, &mcp, &dotdir) {
                if !writable.iter().any(|(name, _)| *name == found.0) {
                    refusals.push(found.1.clone());
                    writable.push(found);
                }
            }
        }
        for (name, _) in &writable {
            mcp.servers.remove(name);
        }
        problems.extend(refusals.iter().map(|r| format!("{r} (left out in safe mode)")));
    }
    let safe = safe_mode::armed().then_some(safe_mode::SafeMode { problems, provider, default_toolbox });
    if safe.is_some() {
        safe_mode::tag(&mut conversation);
    }
    let mut warnings = config::warnings::load(&toolbox, &dotdir)?;
    warnings.unknown_keys = config::unknown_keys::find(&tiers);
    warnings.mcp = mcp_warnings;
    let tool_gates = config::tool_gates::load(&tiers, &config::tool_gates::counted_files());
    let (system_prompt_state, system_prompt) = prompt_file::load();

    Ok(Config {
        microspace,
        agents_dir: dotdir.join(AGENTS_DIR),
        microspace_dotdir: dotdir,
        microspace_config_file,
        microspace_local_config_file,
        config_files: paths,
        credentials,
        settings,
        defaults,
        system_prompt,
        system_prompt_state,
        builtins: builtins_asset(),
        inference,
        conversation,
        toolbox,
        tools,
        tool_gates,
        mcp,
        warnings,
        refusals,
        safe_mode: safe,
    })
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests;
