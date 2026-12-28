//! fx-microharness: the user's minimal agentic coding harness --- the harness
//! process (config, model loop, conversation state, approval gates).
//!
//! The harness touches no files on the model's behalf and performs no policy
//! checks of its own: every effect goes through the sibling `fx-microtoolbox`
//! (the sandbox authority), and every child's network traffic through the
//! sibling `fx-microproxy` (the session proxy). This crate shares only
//! `microprotocol` with them.
//! See docs/technical-design.md.

/// whether this build can run a provider on a Unix socket (`http+unix://`): the cargo feature `unix-endpoint`,
/// which the tests switch on and no shipped build has (docs/testing.md)
pub const UNIX_ENDPOINT: bool = cfg!(feature = "unix-endpoint");

pub mod agent_command;
pub mod archive_convo;
pub mod audit;
pub mod check_clashes;
pub mod check_data;
pub mod claude_account;
pub mod conversation;
pub mod copy_convo;
pub mod cores;
pub mod default_provider;
pub mod delete_convo;
pub mod list_convos;
pub mod list_tools;
pub mod editor_context;
pub mod end_agent;
pub mod emergency;
pub mod emergency_provider;
pub mod entry;
pub mod fenced_record;
pub mod file_mode;
pub mod gitignore;
pub mod init;
pub mod instruction_files;
pub mod logging;
pub mod mail_check;
pub mod mail_prompt;
pub mod mcp;
pub mod old_session_yaml;
pub mod pairing;
pub mod place;
pub mod progress;
pub mod prompt_change;
pub mod rename;
pub mod red_alert;
pub mod reminder_run;
pub mod rename_convo;
pub mod restart;
pub mod roles;
pub mod resume;
pub mod scratch;
pub mod shell_link;
pub mod start_phases;
pub mod start_window;
pub mod startup;
pub mod sweep_archive;
pub mod switch;
pub mod tool_budget;
pub mod tools;
pub mod transfer;
pub mod wall_instant;
pub mod ui;
pub mod waiter;
pub mod workdir;

/// return every piece of process-wide session state to its start-of-session
/// value: the conversation, screen, prompt, gates, pins, services and logs.
/// `reload_config` has the config call it; a real session starts in this state anyway.
pub fn reset_session_state() {
    conversation::system_prompt::reset();
    roles::forget();
    microharness_events::record::reset();
    resume::reset();
    conversation::reset();
    conversation::recipient::reset();
    ui::slash_commands::reset();
    ui::viewer::reset();
    place::reset();
    tools::set_slash_live(false);
    microharness_config::config::inference::set_flag_provider(None);
    microharness_config::config::inference::set_flag_model(None);
    microharness_events::gates::reset();
    cores::stop();
    cores::idle::reset();
    cores::link::resend_session_line();
    microprotocol_util::take_abort();
}

/// the config's reload hook: a reload returns the session state to its start-of-session value
fn install_reload_hook() {
    microharness_config::config::ON_RELOAD.get_or_init(|| reset_session_state);
}

/// load and validate everything, once (`microharness_config::config::load`), with the reload hook installed
pub fn load_config() -> microharness_config::config::Fallible<()> {
    install_reload_hook();
    microharness_config::config::load()
}

/// build the configuration afresh, and reset the session state keyed on it
/// (`microharness_config::config::reload`)
pub fn reload_config() -> microharness_config::config::Fallible<()> {
    install_reload_hook();
    microharness_config::config::reload()
}

/// the config crate's test fixtures that start a config, with the reload hook installed first
#[cfg(test)]
pub(crate) mod test_config {
    use microharness_config::config::tests::Micro;

    /// enter a fresh environment without loading its config
    pub fn micro_unloaded() -> Micro {
        super::install_reload_hook();
        microharness_config::config::tests::micro_unloaded()
    }

    /// enter a fresh environment and load its (valid, default) config
    pub fn micro() -> Micro {
        super::install_reload_hook();
        microharness_config::config::tests::micro()
    }
}

/// the tests' view of the log: the lines logged while a closure runs, at debug, from any thread. The subscriber is
/// the process's global one, set once: nextest runs a test to a process, so a test sees its own lines alone
#[cfg(test)]
pub(crate) mod test_log {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use microprotocol_log::{Level, Options, CURRENT};

    static DIR: OnceLock<PathBuf> = OnceLock::new();

    fn dir() -> &'static PathBuf {
        DIR.get_or_init(|| {
            let dir = tempfile::tempdir().expect("a log folder").keep();
            let _ = tracing::subscriber::set_global_default(microprotocol_log::subscriber(&dir, Options::new(Level::Debug)));
            dir
        })
    }

    fn text() -> String {
        std::fs::read_to_string(dir().join(CURRENT)).unwrap_or_default()
    }

    /// what `f` returns, and the log's lines written while it ran
    pub fn logged<T>(f: impl FnOnce() -> T) -> (T, String) {
        let start = text().len();
        let out = f();
        (out, text().get(start..).unwrap_or_default().to_string())
    }
}

#[cfg(test)]
mod config_hub_tests;
