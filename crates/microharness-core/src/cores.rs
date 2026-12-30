//! Cores: the processes that run a conversation's agent loop.
//!
//! - **micro** (`fx-microloop`, the fx-microloop repo): the loop against an
//!   LLM API provider. Every conversation from before cores is a micro one.
//! - **claude** (`fx-microclaude`, the fx-microclaude repo): drives the
//!   Claude Code CLI on the user's subscription.
//!
//! microharness owns the human side --- the REPL, gates, conversations, config
//! --- and spawns one core for the current conversation, speaking the core
//! protocol to it (microprotocol::core_wire); tools reach the core through
//! the long-lived toolbox (toolhost.rs). The core follows the provider: a
//! `protocol = "claude-code"` provider table runs the claude core with its
//! `model`, any other the micro core (`core_of`). `/provider NAME` moves a
//! conversation between them, and the next prompt stops the one core and
//! starts the other on the record. See docs/core-design.md.

mod cage;
pub mod beacon;
pub mod cold;
pub mod compacting;
pub mod context_size;
pub mod direct;
pub mod harness_note;
pub mod limited;
pub mod idle;
pub mod limits;
pub mod link;
pub mod output;
pub mod prepare_cold;
pub mod prompt_frame;
pub mod spend;
pub mod stop_pending;
pub mod toolhost;
pub mod urgent;
pub mod usage_line;
pub mod instructions;

use std::sync::Mutex;

use microprotocol as tp;
use microprotocol::core_wire::Status;
use microharness_events::record;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Core {
    Micro,
    Claude,
}

impl Core {
    pub fn name(self) -> &'static str {
        match self {
            Core::Micro => "micro",
            Core::Claude => "claude",
        }
    }

    /// the core's binary, a sibling of this one
    pub fn bin(self) -> &'static str {
        match self {
            Core::Micro => tp::MICRO_CORE_BIN,
            Core::Claude => tp::CLAUDE_CORE_BIN,
        }
    }
}

/// what the REPL knows of the conversation: the core's last report
#[derive(Debug, Default)]
pub struct Session {
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// the model's plain-text answer ended the run
    Answered,
    /// a request or reply failed; the run so far is kept
    Failed,
    /// Ctrl-C while awaiting the model
    Interrupted,
    /// a queued slash tool switched conversations
    Repointed,
}
/// tests stand in for an installed (or missing) core
static INSTALLED_OVERRIDE: Mutex<Option<bool>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_installed(installed: Option<bool>) {
    *INSTALLED_OVERRIDE.lock().expect("installed lock") = installed;
}

/// the core's binary sits beside this one
pub fn installed(core: Core) -> bool {
    INSTALLED_OVERRIDE.lock().expect("installed lock").unwrap_or_else(|| microharness_config::exe::sibling(core.bin()).is_some())
}

/// the core a provider runs on: a `claude-code` one the claude core, any other
/// the micro core
pub fn core_of(provider: &microharness_config::config::inference::ApiProvider) -> Core {
    if microharness_config::config::inference::is_claude_code(provider) { Core::Claude } else { Core::Micro }
}

/// the core the conversation runs on now: the bound provider's. The
/// provider is the one setting --- the flag, the conversation's pin, or the
/// config's pick --- so the core follows it
pub fn current() -> Core {
    core_of(&microharness_config::config::inference::provider())
}

/// the session entry for a move across cores: the core taking over can tell the
/// other's turns from its own, so it is written first. true when it moved
/// (`from` is the core before the provider switch)
pub fn moved(from: Core) -> bool {
    if current() == from {
        return false;
    }
    record_session();
    true
}

/// the `session` entry: this session's MICA, core and provider, at its start
/// and on each switch
pub fn record_session() {
    let provider = microharness_config::config::inference::provider().name;
    record::record(&microprotocol::entry::Body::Session { mica: microharness_config::VERSION.into(), core: current().name().into(), provider });
}

/// a deleted conversation takes its core and its toolbox with it: the fresh
/// one after it can take the same name (stamps are to the second), and
/// `link::ensure` would keep the old core, its messages loaded, for a path it
/// already knows
pub fn forget_conversation() {
    crate::tools::chrome::end_session();
    link::stop();
    toolhost::stop();
}

/// how long the core, the toolbox and the proxy have, all together, to end
/// after their stdin closes, before their process groups are killed: the core's old wait
/// (micl's Claude Code is not known to shut down faster); a healthy stop returns as soon as
/// all three are gone, so only a stuck child costs it
pub const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// shut the core, the toolbox and the session proxy down (the session is
/// ending): all three are told at once (stdin closed), wait on one shared
/// deadline, and what is left is killed with its process group, so a stuck
/// child costs the session's end one wait, not each child's wait in turn
pub fn stop() {
    crate::tools::chrome::end_session(); // the Chrome session is the agent session's: its broker and read pass end with it
    let core = link::begin_stop();
    let toolbox = toolhost::begin_stop();
    let proxy = crate::tools::netproxy::begin_stop();
    let (toolbox, run_dir) = match toolbox {
        Some((child, dir)) => (Some(child), Some(dir)),
        None => (None, None),
    };
    let names = [("core", core.is_some()), (microprotocol::TOOLBOX_BIN, toolbox.is_some()), (microprotocol::PROXY_BIN, proxy.is_some())];
    let ended = microharness_config::exe::reap_together([core, toolbox, proxy].into_iter().flatten().collect(), STOP_GRACE);
    // how each ended, so a non-zero status at this planned stop reads as such
    for ((name, _), ended) in names.into_iter().filter(|(_, there)| *there).zip(&ended) {
        link::log_stopped(name, ended, true);
    }
    if let Some(dir) = run_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// stopping with nothing running is quick and harmless, and repeats
    #[test]
    fn stop_with_nothing_running_returns_at_once() {
        let _serial = microprotocol_testkit::serial();
        let started = std::time::Instant::now();
        stop();
        stop();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
    use microharness_config::config::inference::{claude_code_binding, ApiProvider};

    fn api(protocol: &str) -> ApiProvider {
        ApiProvider { protocol: protocol.into(), ..claude_code_binding("x", "m", "medium".into()) }
    }

    #[test]
    fn the_core_follows_the_provider_s_protocol() {
        assert_eq!(core_of(&claude_code_binding("claude-code-opus", "claude-opus-5-5", "medium".into())), Core::Claude);
        assert_eq!(core_of(&api("anthropic-messages")), Core::Micro);
        assert_eq!(core_of(&api("openai-chat-completions")), Core::Micro);
        assert_eq!((Core::Micro.name(), Core::Claude.name()), ("micro", "claude"));
    }
}
