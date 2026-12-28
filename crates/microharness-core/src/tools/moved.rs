//! The harness's tools that moved into the toolbox (fx-agents-arch's `docs/2026-12-03-tools-in-the-toolbox-design.md`;
//! miha-13 and miha-14). Each is now a toolbox built-in that asks this harness (`tool_asks`):
//!
//! - **The line tools:** `start-agent`, `list-agents`, `stop-agent-after-turn`, `carry-on-agent`, `set-pacing` and the
//!   macro harness's lines' tools ask for their line
//! - **The human tools:** `ask-human`, `set-progress` and `end-agent` ask with their own kinds
//! - **The command tools:** a slash command's tool runs the toolbox's `harness-command`, which asks for the command;
//!   it runs on the session, which the call lends its exec (`toolhost::exec_lending`)
//!   - **A command that ends the conversation** (`agent-delete current`) stops the toolbox from inside its own exec
//!     (`cores::forget_conversation`, on the call's thread): it costs the stop's wait and the exec ends as lost, as the
//!     old path's stopped core did mid-call; nothing deadlocks, since `reap_together` kills after its wait
//!
//! How they go:
//!
//! - **Only to a toolbox that has them:** at control protocol 12 or later (`toolhost::holds_tools`), a call goes to
//!   the toolbox as one exec, and the built-in's ask comes back here
//! - **Only when offered:** a tool the harness doesn't offer here takes its old path, which refuses it with today's
//!   text and sends nothing; so does a command tool's call that doesn't hold the session (one run beside others)
//! - **The old path stays one minor,** for an older toolbox (protocol 11 or below); then `agents.rs`, `pacing.rs`,
//!   `macro_lines.rs`, `slash_tools.rs` and `dispatch`'s own human tools lose their calls
//! - **The model's tool list is unchanged:** the definitions stay this harness's, byte for byte, so no prompt cache is
//!   lost
//! - **Outside the sandbox** (`runs_unsandboxed`): each built-in's only work is to ask this harness over fd 3, so it
//!   never needed a sandbox; they ran unsandboxed in this harness before the move, and under `--serve` the toolbox
//!   itself isn't sandboxed. The call goes with `sandboxed: false`, which the toolbox keeps, and the audit records it so
//!   (`dispatch::Normal::sandboxed`); no gate, as before. Tests that run inside the sandbox no longer nest one

use serde_json::{Map, Value};

use super::{agents, macro_lines, pacing, slash_tools, ToolResult};

/// the exec's own budget, in seconds: the time its asks take (a start's wait, the human's y/N or answer) is added to it
const MOVED_WAIT: u64 = 60;

/// the tools that ask with kinds of their own (`human`, `yes-no`, `progress`, `end`)
const HUMAN_TOOLS: [&str; 4] = ["ask-human", microprotocol::limits::YES_NO_TOOL, crate::progress::TOOL, crate::end_agent::TOOL];

/// whether `name` is a slash command's own tool, run by `harness-command` (the macro harness's lines are not commands)
fn is_command_tool(name: &str) -> bool {
    slash_tools::is_slash_tool(name) && !macro_lines::is_macro_command(name)
}

/// whether `name` is one of the moved tools. A new table here must be added to the candidates of
/// `the_tools_that_run_unsandboxed_are_these_and_no_more` too: the pin test can't see a table it doesn't read
pub fn is_moved(name: &str) -> bool {
    agents::TOOLS.contains(&name) || agents::STOP_TOOLS.contains(&name) || name == pacing::TOOL
        || macro_lines::is_macro_command(name) || HUMAN_TOOLS.contains(&name) || is_command_tool(name)
}

/// whether `name` runs outside the sandbox: every moved tool, and only those. A fixed list in code: the tables
/// `is_moved` reads, each pinned name by name by `the_tools_that_run_unsandboxed_are_these_and_no_more`, so a tool
/// joins it only through review. Each must be a built-in that only asks this harness over fd 3 (no file, network or
/// process of its own); every other tool keeps its own flag
pub fn runs_unsandboxed(name: &str) -> bool {
    is_moved(name)
}

/// whether the harness offers `name` here (its old path refuses it otherwise); `held` is whether the call holds the
/// session, which a command needs
fn offered(name: &str, held: bool) -> bool {
    if HUMAN_TOOLS.contains(&name) {
        return true;
    }
    if is_command_tool(name) {
        return held;
    }
    if name == pacing::TOOL {
        return pacing::refusal().is_none();
    }
    if macro_lines::is_macro_command(name) {
        return macro_lines::offered(name);
    }
    agents::unavailable(name).is_none()
}

/// a moved tool's call, run by the toolbox: None when it isn't one, the toolbox doesn't have it, or it isn't offered
/// (the old path takes it). `session` is lent to the exec, for a command the built-in asks for
pub fn run_tool(name: &str, args: &Map<String, Value>, session: Option<&mut crate::cores::Session>) -> Option<ToolResult> {
    let routed = is_moved(name) && crate::cores::toolhost::holds_tools() && offered(name, session.is_some());
    // no gate here: a gated tool's line, or a gated command, asks the human when the built-in asks for it
    // (`tool_asks::approve_line`, `slash_tools::call`). Unsandboxed (`runs_unsandboxed`), and never gated for it
    routed.then(|| super::spawn_executor_lending(name, args, !runs_unsandboxed(name), Some(false), MOVED_WAIT, session))
}

#[cfg(test)]
mod tests;
