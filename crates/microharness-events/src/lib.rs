//! The events seam, the bottom of the harness: every observable thing the
//! core does is an `events::Event` delivered to a `Frontend`; the gates are
//! the human's requests on the same trait; `record` writes the conversation's
//! segments (a notice and an approval are recorded as they pass), and `audit` writes the
//! audit log's entries of the agent's own. Every caller imports
//! from this crate.

pub mod audit;
pub mod events;
pub mod gates;
pub mod osc;
pub mod record;
pub mod shell_escape;

/// the slash commands' names: the completions the terminal UI is told, and
/// what `/` resolves a typed word against
pub const COMMANDS: [&str; 47] = ["agent", "agent-archive", "agent-delete", "agent-new", "agent-relink", "agent-rename", "agent-restart", "agent-sleep", "agent-sleep-idle", "agent-wake",
                                  "attachments", "big-red-button", "bigredbutton", "bye", "claude-account", "context-clear", "context-compact", "emergency-off", "emergency-on", "exit", "file-edit",
                                  "file-view", "goodbye", "mail-deliver", "mail-mover-restart", "mail-recipient", "mcp-login", "mcp-logout", "microspace-list", "microspace-new", "model", "provider",
                                  "quit", "red-alert", "redalert", "remember", "resume-start", "role", "send-command", "star-off", "star-on", "stay-awake-off", "stay-awake-on", "stop-everything", "stopeverything", "tier", "version"];

/// the short forms, which are for good: offered as completions after `COMMANDS` (each is in `ALIASES`)
pub const SHORT_FORMS: [&str; 6] = ["new", "rename", "delete", "restart", "compact", "clear"];

/// the other names of slash commands, and what each is now: (alias, canonical name). The short forms (`SHORT_FORMS`)
/// are for good; the old names (`/switch-agent`, `/star`, `/open-file-viewer` and the rest) stay for one release; the
/// one-letter forms keep what they meant (`/s` and `/d` the agent commands, `/n` `/agent-new`, `/e` `/exit`, `/m`
/// `/model`, `/st` `/star-on`). An alias matches only whole, never by prefix; only the short forms are offered as
/// completions, never an old name or a one-letter form; the resolver maps an alias to the canonical name before
/// anything else looks at the command
pub const ALIASES: [(&str, &str); 32] = [
    ("agents", "agent"),
    ("allow-sleep", "stay-awake-off"),
    ("clear", "context-clear"),
    ("compact", "context-compact"),
    ("compact-agent", "context-compact"),
    ("compact-convo", "context-compact"),
    ("convo", "agent"),
    ("d", "agent-delete"),
    ("de", "agent-delete"),
    ("delete", "agent-delete"),
    ("delete-agent", "agent-delete"),
    ("delete-convo", "agent-delete"),
    ("e", "exit"),
    ("m", "model"),
    ("microagents", "agent"),
    ("n", "agent-new"),
    ("new", "agent-new"),
    ("new-agent", "agent-new"),
    ("new-convo", "agent-new"),
    ("open-file-editor", "file-edit"),
    ("open-file-viewer", "file-view"),
    ("rename", "agent-rename"),
    ("rename-agent", "agent-rename"),
    ("rename-convo", "agent-rename"),
    ("restart", "agent-restart"),
    ("s", "agent"),
    ("st", "star-on"),
    ("star", "star-on"),
    ("stay-awake", "stay-awake-on"),
    ("switch-agent", "agent"),
    ("switch-convo", "agent"),
    ("unstar", "star-off"),
];

/// the old `/clear-*` commands, each now its setting's command with `default`: (alias, canonical name); they stay
/// for one release, and the resolver rewrites the line (`/clear-model` runs as `/model default`)
pub const DEFAULTING: [(&str, &str); 3] = [("clear-model", "model"), ("clear-provider", "provider"), ("clear-tier", "tier")];

/// the commands only the human types: no agent's tool runs them, by name or alias (the quit words end the
/// session; `/agent-new` starts another agent in this window; `/mcp-login` and `/mcp-logout` sign the human in to an
/// MCP server, or out; `/red-alert` and its other names (`/redalert`, `/stop-everything`, `/stopeverything`, `/big-red-button`, `/bigredbutton`) declare or end the user's Red Alert)
pub const HUMAN_ONLY: [&str; 13] = ["agent-new", "big-red-button", "bigredbutton", "bye", "exit", "goodbye", "mcp-login", "mcp-logout", "quit", "red-alert", "redalert", "stop-everything", "stopeverything"];

/// `line` (a slash command line) with an old `/clear-*` name rewritten to its command and `default`
/// (`/clear-tier` is `/tier default`); any other line as it is
pub fn expand_defaulting(line: &str) -> String {
    let Some(rest) = line.strip_prefix('/') else { return line.to_string() };
    let word = rest.split_whitespace().next().unwrap_or("").to_lowercase();
    match DEFAULTING.iter().find(|(alias, _)| *alias == word) {
        Some((_, canonical)) => format!("/{canonical} default"),
        None => line.to_string(),
    }
}
