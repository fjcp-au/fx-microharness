//! What the hello tells a client to complete after a slash command (fx-agents-arch's
//! `docs/2026-12-02-slash-tab-completion-design.md`): `UiSettings.arguments`, each command's first-argument values as
//! MICA knows them when the hello is sent. The command names themselves are `tui_settings`'s `completions`.
//!
//! - **Settings:** `default`, then the names, for `provider`, `model` (the active provider's models), `tier`,
//!   `claude-account` and `role` (the roles any level has a folder for)
//! - **The emergency provider:** `all`, then the agents, for `emergency-on` and `emergency-off`
//! - **An MCP sign-in:** the servers that sign in with OAuth, for `mcp-login` and `mcp-logout`
//! - **An agent:** `current`, then the microspace's agents, for every command that takes one; `/agent` lists its verbs
//!   first, since its first word is a verb or a target
//! - **A sent command:** the microspace's agents, for `send-command` (no `current`: an agent sends itself nothing)
//! - **A short form** takes its command's list (`rename` as `agent-rename`)
//! - **An agent started later** is offered after a restart: the list is the one at the hello

use std::collections::BTreeMap;

/// `/agent`'s verbs, as `convo_repoints` in `slash_commands.rs` reads them
const AGENT_VERBS: [&str; 4] = ["new", "switch", "rename", "delete"];

/// the commands whose first argument is an agent
const TAKE_AN_AGENT: [&str; 6] = ["agent-archive", "agent-delete", "agent-rename", "agent-sleep", "agent-wake", "mail-recipient"];

/// the short forms that take their command's list: (short form, canonical name)
const SHORT_FORMS_WITH_VALUES: [(&str, &str); 2] = [("rename", "agent-rename"), ("delete", "agent-delete")];

/// what the lists are made from, read when the hello is built
pub(crate) struct Known {
    pub providers: Vec<String>,
    pub models: Vec<String>,
    pub tiers: Vec<String>,
    pub accounts: Vec<String>,
    pub agents: Vec<String>,
    pub oauth_servers: Vec<String>,
    pub roles: Vec<String>,
}

impl Known {
    /// the lists as they stand now: the config's providers, the active provider's models, the tiers, the Claude
    /// accounts, the microspace's agents, the MCP servers that sign in with OAuth and the roles
    fn now() -> Known {
        use microharness_config::config::inference;
        let provider = inference::binding().provider;
        Known {
            providers: crate::conversation::providers::names(),
            models: inference::models_of(&provider).into_iter().map(|m| m.name).collect(),
            tiers: inference::tier_names(),
            accounts: crate::claude_account::completion_names(),
            agents: crate::conversation::agent_names(),
            oauth_servers: microharness_config::config::cfg().mcp.enabled().filter(|s| s.oauth.is_some())
                                                                  .map(|s| s.name.clone()).collect(),
            roles: crate::roles::known(),
        }
    }
}

/// the hello's `arguments`, from what MICA knows now
pub fn arguments() -> BTreeMap<String, Vec<String>> {
    arguments_from(&Known::now())
}

/// `first`, then `rest`, each once, in that order
fn list(first: &[&str], rest: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in first.iter().map(|s| s.to_string()).chain(rest.iter().cloned()) {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// the hello's `arguments` from `known`
pub(crate) fn arguments_from(known: &Known) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (command, values) in [("provider", &known.providers), ("model", &known.models), ("tier", &known.tiers),
                              ("claude-account", &known.accounts), ("role", &known.roles)] {
        out.insert(command.to_string(), list(&["default"], values));
    }
    for command in ["emergency-on", "emergency-off"] {
        out.insert(command.to_string(), list(&[microprotocol::emergency_provider::ALL_AGENTS], &known.agents));
    }
    for command in ["mcp-login", "mcp-logout"] {
        out.insert(command.to_string(), known.oauth_servers.clone());
    }
    let agent_first: Vec<&str> = AGENT_VERBS.iter().copied().chain(["current"]).collect();
    out.insert("agent".to_string(), list(&agent_first, &known.agents));
    for command in TAKE_AN_AGENT {
        out.insert(command.to_string(), list(&["current"], &known.agents));
    }
    out.insert(crate::agent_command::COMMAND.to_string(), known.agents.clone());
    for (short, canonical) in SHORT_FORMS_WITH_VALUES {
        let values = out[canonical].clone();
        out.insert(short.to_string(), values);
    }
    out
}

#[cfg(test)]
mod tests;
