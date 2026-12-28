//! `/send-command`: what it takes, what it says of the harness's answer, and the target's side (which lines are sent
//! commands, and the sender the notice names)

use microprotocol::agents::{Command, CommandKind, CommandOutcome, CommandResult, HARNESS_FEATURE_AGENT_COMMAND};
use microprotocol::ui_events::{Event as WireEvent, Request};

use super::*;
use crate::ui::slash_commands::tests::{ecap, Fx};

/// the harness offers these features, as FXMacroscope's does
fn offer(features: &[&str]) {
    crate::ui::viewer::heard(Request::Harness { features: features.iter().map(|f| f.to_string()).collect(),
                                                version: "8.17.0".into(), fenced_links: vec![] });
}

fn result(agent: &str, outcome: CommandOutcome, detail: &str) -> CommandResult {
    CommandResult { agent: agent.into(), outcome, detail: detail.into() }
}

#[test]
fn the_last_two_words_are_the_command_and_its_name_and_the_rest_the_agents() {
    let (agents, command) = parse(&["miha/engineer", "reviewer", "/model", "opus"]).unwrap();
    assert_eq!(agents, ["miha/engineer", "reviewer"]);
    assert_eq!(command, Command { kind: CommandKind::Model, name: "opus".into() });
    let (_, command) = parse(&["a", "Provider", "default"]).unwrap();
    assert_eq!(command.line().as_deref(), Some("/provider default"));
    let (_, command) = parse(&["a", "tier", "high"]).unwrap();
    assert_eq!(command.kind, CommandKind::Tier);
}

#[test]
fn a_send_without_agents_to_all_or_of_another_command_is_refused() {
    for (args, says) in [(&["model", "opus"][..], "name the agents"), (&["opus"][..], "name the agents"), (&[][..], "name the agents"),
                         (&["a", "ALL", "model", "opus"][..], "name the agents"), (&["a", "/help", "x"][..], "only provider, model and tier"),
                         (&["a", "model", "two words"][..], "is not a name")] {
        let why = parse(args).unwrap_err();
        assert!(why.contains(says), "{args:?}: {why}");
    }
}

#[test]
fn the_tool_is_refused_and_unlisted_without_the_harness_s_feature() {
    let _fx = Fx::new();
    crate::ui::viewer::reset();
    assert!(check(&["a", "model", "opus"]).unwrap_err().contains("needs FXMacroscope"));
    let named = |tools: Vec<serde_json::Value>| tools.iter().any(|t| t["function"]["name"] == COMMAND);
    assert!(!named(crate::tools::slash_tools::tools(vec![])), "not listed");
    assert!(!crate::tools::slash_tools::commands().iter().any(|c| c.name == COMMAND), "not offered as a command");
    let (_, out) = ecap(|| slash(&["a", "model", "opus"]));
    assert!(out.contains("needs FXMacroscope"), "{out}");

    offer(&[HARNESS_FEATURE_AGENT_COMMAND]);
    assert_eq!(check(&["a", "model", "opus"]), Ok(()));
    assert!(named(crate::tools::slash_tools::tools(vec![])), "listed once offered");
    crate::ui::viewer::reset();
}

#[test]
fn a_send_goes_to_the_harness_and_its_answer_is_a_line_for_each_agent() {
    let _fx = Fx::new();
    offer(&[HARNESS_FEATURE_AGENT_COMMAND]);
    let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = std::sync::Arc::clone(&asked);
    crate::tools::shells::test_harness::set(move |line| match line {
        WireEvent::AgentCommand { req, agents, command } => {
            *seen.lock().unwrap() = Some((agents.clone(), command.clone()));
            vec![Request::AgentCommandResult { req: req.clone(), detail: String::new(),
                                               results: vec![result("miha/reviewer", CommandOutcome::Sent, ""),
                                                             result("macs/engineer", CommandOutcome::TooOld, "")] }]
        }
        _ => vec![],
    });
    let (_, out) = ecap(|| slash(&["reviewer", "macs/engineer", "provider", "glm"]));
    crate::tools::shells::test_harness::clear();
    crate::ui::viewer::reset();
    assert_eq!(*asked.lock().unwrap(), Some((vec!["reviewer".to_string(), "macs/engineer".to_string()],
                                             Command { kind: CommandKind::Provider, name: "glm".into() })));
    assert!(out.contains("miha/reviewer: sent; it runs at the agent's next prompt"), "{out}");
    assert!(out.contains("macs/engineer: not sent: its harness is too old"), "{out}");
}

#[test]
fn the_report_warns_of_any_agent_not_sent_and_gives_the_harness_s_reason() {
    let (text, severity) = report("/model opus", &[result("a/x", CommandOutcome::Sent, "")], "");
    assert_eq!((text.as_str(), severity), ("[/model opus:\n  a/x: sent; it runs at the agent's next prompt]", Severity::Info));
    let (text, severity) = report("/model opus", &[result("a/x", CommandOutcome::Sent, ""), result("b/y", CommandOutcome::NotActive, ""),
                                                   result("c/z", CommandOutcome::Refused, "c/z is the asker")], "");
    assert_eq!(severity, Severity::Warning);
    assert!(text.contains("b/y: not sent: no session runs it"), "{text}");
    assert!(text.contains("c/z: not sent: c/z is the asker"), "{text}");
    let (text, severity) = report("/tier low", &[], "no such agent: q");
    assert_eq!((text.as_str(), severity), ("[ERROR: /tier low was not sent: no such agent: q]", Severity::Error));
}

#[test]
fn a_sent_command_is_provider_model_or_tier_with_one_name() {
    for line in ["/provider glm", "/model opus", " /tier high "] {
        assert!(is_sent_command(line), "{line}");
    }
    for line in ["/model", "/model a b", "/help model", "model opus", "/emergency-on all", ""] {
        assert!(!is_sent_command(line), "{line}");
    }
}

#[test]
fn the_notice_names_the_sender_by_its_address() {
    let tmp = tempfile::tempdir().unwrap();
    let (mailed, plain) = (tmp.path().join("fx-microharness"), tmp.path().join("notes"));
    for root in [&mailed, &plain] {
        std::fs::create_dir_all(root.join(".microspace")).unwrap();
    }
    std::fs::write(mailed.join(".microspace/config.toml"), "[mail]\naddress = \"miha\"\n").unwrap();
    let agent = |root: &Path, name: &str| {
        let conversation = Store::for_microspace(root).new_named_agent(root, None, Some(name), |_| false).unwrap();
        Meta::read(&conversation).stamp().unwrap().to_string()
    };
    let (reviewer, writer) = (agent(&mailed, "reviewer"), agent(&plain, "writer"));
    let roots = [mailed.clone(), plain.clone()];
    assert_eq!(sender_in(&format!("miha/{reviewer}"), &roots), "miha/reviewer", "by its mail address");
    assert_eq!(sender_in(&format!("notes/{writer}"), &roots), "notes/writer", "by its folder's name");
    assert_eq!(sender_in("miha/2026-01-01-000000+1100", &roots), "miha/2026-01-01-000000+1100", "an agent not found");
    assert_eq!(sender_in(&format!("fx-microharness/{reviewer}"), &roots), format!("fx-microharness/{reviewer}"),
               "a microspace with mail is named by its address");
    assert_eq!(sender_in("alice", &roots), "alice");
}

#[test]
fn announcing_says_who_sent_the_line() {
    let _fx = Fx::new();
    let (_, out) = ecap(|| announce(" /model opus ", "nobody/2026-01-01-000000+1100"));
    assert!(out.contains("[nobody/2026-01-01-000000+1100 sent /model opus]"), "{out}");
}

#[test]
fn the_sender_is_taken_once_and_every_line_replaces_it() {
    arrived(Some("miha/2026-01-01-000000+1100".into()));
    arrived(None);
    assert_eq!(take_by(), None);
    arrived(Some("miha/x".into()));
    assert_eq!(take_by().as_deref(), Some("miha/x"));
    assert_eq!(take_by(), None);
}
