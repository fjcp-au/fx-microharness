//! The harness's own log, and what it tells its children about theirs (docs/logging.md; fx-microprotocol's
//! docs/logging.md has the scheme).
//!
//! - **The file:** `$(user-state)/logs/fx-microharness/`, for every binary of this repo; `init` first in `main`
//! - **The level:** `--log-level`, else `[harness] log-level`, else info (`configure`, once the config is loaded); a
//!   one-shot command that loads no config logs at info
//! - **The agent:** each line names it once the session has one (`follow`): its macromail address, else its name
//! - **The children** (the core, the toolbox and its one-shot runs, the proxy) get the level and the agent in
//!   `FX_LOG_LEVEL` and `FX_LOG_AGENT` (`child_env`, `apply`); the harness never reads them from its own environment,
//!   so a harness started in an agent's shell never takes that agent's

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use microprotocol_log::{Level, LogLayer, Options};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{reload, Registry};

/// the folder every binary of this repo logs to
pub const PROGRAM: &str = "fx-microharness";
/// a child's level, a level's name
pub const LEVEL_ENV: &str = "FX_LOG_LEVEL";
/// a child's agent: its macromail address, or its name when it has none
pub const AGENT_ENV: &str = "FX_LOG_AGENT";

struct State {
    level: Level,
    /// the current agent's package, once the session has one
    conversation: Option<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State { level: Level::DEFAULT, conversation: None });
static HANDLE: OnceLock<reload::Handle<LogLayer, Registry>> = OnceLock::new();
/// the folder `init` logs to
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// first in `main`: the log at info, with no agent, until `configure` and `follow` say more; a second call, or a
/// folder that can't be named, changes nothing (a failed log is never the program's error)
pub fn init() {
    if let Ok(dir) = microprotocol_log::log_dir(PROGRAM) {
        init_at(&dir);
    }
}

/// `init`, logging to `dir` (the tests' seam)
fn init_at(dir: &Path) {
    let (layer, handle) = reload::Layer::new(LogLayer::to_dir(dir, Options::new(Level::DEFAULT)));
    if tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer)).is_ok() {
        let _ = DIR.set(dir.to_path_buf());
        let _ = HANDLE.set(handle);
        microprotocol_log::install_panic_hook();
    }
}

/// the level, once the config is loaded: the flag's, else the config's
pub fn configure(flag: Option<Level>, config: Level) {
    state().level = flag.unwrap_or(config);
    refresh();
}

/// the start line, once `configure` has run: the version, the level and the config files read; a session that
/// started says so again when it stops (`stopped`), and a one-shot command neither
pub fn started(config_files: &[PathBuf]) {
    STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
    let files: Vec<String> = config_files.iter().map(|f| f.display().to_string()).collect();
    tracing::info!(target: "session", "started: version {}, log level {}, config {}", microharness_config::VERSION,
                   level().as_str(), if files.is_empty() { "(none)".to_string() } else { files.join(", ") });
}

/// the stop line, for a session that logged its start
pub fn stopped(code: i32) {
    if STARTED.load(std::sync::atomic::Ordering::Relaxed) {
        tracing::info!(target: "session", "stopped: exit code {code}");
    }
}

/// a `critical` message of several lines, a log line each (the log escapes a line break as `\n`, which reads badly
/// in a long message): the first as it is, the rest indented under it
pub fn critical(message: &str) {
    for (i, line) in message.lines().enumerate() {
        let indent = if i == 0 { "" } else { "  " };
        microprotocol_log::critical!("{indent}{line}");
    }
}

static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// the session's agent is now the one at `conversation` (`conversation::set_current_path`)
pub fn follow(conversation: &Path) {
    state().conversation = Some(conversation.to_path_buf());
    refresh();
}

/// the level the harness logs at, and passes on
pub fn level() -> Level {
    state().level
}

/// how the lines name the agent: its macromail address, else its name; none before the session has one
pub fn agent() -> Option<String> {
    let conversation = state().conversation.clone()?;
    crate::audit::current_address(&conversation).or_else(|| {
        let name = crate::conversation::file_name(&conversation);
        (!name.is_empty()).then_some(name)
    })
}

/// a child's `FX_LOG_LEVEL`, and its `FX_LOG_AGENT` when the session has an agent
pub fn child_env() -> Vec<(&'static str, String)> {
    let agent = agent();
    refresh_with(agent.clone()); // a rename since the last line: the harness's own lines follow too
    let mut pairs = vec![(LEVEL_ENV, level().as_str().to_string())];
    pairs.extend(agent.map(|a| (AGENT_ENV, a)));
    pairs
}

/// `child_env` on a command that inherits the harness's environment: an inherited agent it has none for is removed
pub fn apply(command: &mut Command) -> &mut Command {
    command.env_remove(AGENT_ENV);
    command.envs(child_env())
}

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn refresh() {
    if HANDLE.get().is_some() {
        refresh_with(agent());
    }
}

/// the harness's own layer, at the level and for `agent`; nothing before `init` (a test, a one-shot)
fn refresh_with(agent: Option<String>) {
    let (Some(handle), Some(dir)) = (HANDLE.get(), DIR.get()) else { return };
    let wanted = (level(), agent);
    let mut last = LAYER.lock().unwrap_or_else(|e| e.into_inner());
    if *last == wanted {
        return;
    }
    let options = Options { level: wanted.0, agent: wanted.1.clone(), stderr: false };
    if handle.reload(LogLayer::to_dir(dir, options)).is_ok() {
        *last = wanted;
    }
}

/// what the installed layer was made with: `init`'s at first
static LAYER: Mutex<(Level, Option<String>)> = Mutex::new((Level::DEFAULT, None));

#[cfg(test)]
mod tests;
