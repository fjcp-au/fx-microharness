use super::*;
use microharness_events::{ALIASES, COMMANDS, SHORT_FORMS};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| s.to_string()).collect()
}

fn known() -> Known {
    Known {
        providers: strings(&["anthropic", "claude-code"]),
        models: strings(&["opus", "sonnet"]),
        tiers: strings(&["heavy", "light"]),
        accounts: strings(&["anthropic1", "work"]),
        agents: strings(&["engineer", "reviewer"]),
        oauth_servers: strings(&["notion"]),
        roles: strings(&["designer", "engineer"]),
    }
}

#[test]
fn each_short_form_is_an_alias_of_a_command_and_resolves_to_it() {
    for short in SHORT_FORMS {
        let canonical = ALIASES.iter().find(|(alias, _)| *alias == short).map(|(_, c)| *c);
        assert!(canonical.is_some_and(|c| COMMANDS.contains(&c)), "{short} -> {canonical:?}");
        assert!(!COMMANDS.contains(&short), "{short}");
    }
    assert_eq!(crate::ui::slash_commands::resolve("rename", &COMMANDS), Some("agent-rename"));
}

#[test]
fn a_setting_offers_default_then_its_names() {
    let args = arguments_from(&known());
    assert_eq!(args["provider"], strings(&["default", "anthropic", "claude-code"]));
    assert_eq!(args["model"], strings(&["default", "opus", "sonnet"]));
    assert_eq!(args["tier"], strings(&["default", "heavy", "light"]));
    assert_eq!(args["claude-account"], strings(&["default", "anthropic1", "work"]));
    assert_eq!(args["role"], strings(&["default", "designer", "engineer"]));
}

#[test]
fn an_mcp_sign_in_offers_the_oauth_servers() {
    let args = arguments_from(&known());
    for command in ["mcp-login", "mcp-logout"] {
        assert_eq!(args[command], strings(&["notion"]), "{command}");
    }
}

#[test]
fn the_emergency_provider_offers_all_then_the_agents() {
    let args = arguments_from(&known());
    for command in ["emergency-on", "emergency-off"] {
        assert_eq!(args[command], strings(&["all", "engineer", "reviewer"]), "{command}");
    }
}

#[test]
fn a_sent_command_offers_the_agents_without_current() {
    assert_eq!(arguments_from(&known())["send-command"], strings(&["engineer", "reviewer"]));
}

#[test]
fn a_command_that_takes_an_agent_offers_current_then_the_agents_and_agent_its_verbs_first() {
    let args = arguments_from(&known());
    for command in ["agent-archive", "agent-delete", "agent-rename", "agent-sleep", "agent-wake", "mail-recipient"] {
        assert_eq!(args[command], strings(&["current", "engineer", "reviewer"]), "{command}");
    }
    assert_eq!(args["agent"], strings(&["new", "switch", "rename", "delete", "current", "engineer", "reviewer"]));
    assert_eq!(args["rename"], args["agent-rename"]);
    assert_eq!(args["delete"], args["agent-delete"]);
}

#[test]
fn every_key_is_a_command_or_a_short_form_and_a_value_comes_once() {
    let mut twice = known();
    twice.providers.push("default".into());
    let args = arguments_from(&twice);
    assert_eq!(args["provider"], strings(&["default", "anthropic", "claude-code"]));
    for key in args.keys() {
        assert!(COMMANDS.contains(&key.as_str()) || SHORT_FORMS.contains(&key.as_str()), "{key}");
    }
    let none = Known { agents: Vec::new(), ..known() };
    assert_eq!(arguments_from(&none)["agent-wake"], strings(&["current"]));
}
