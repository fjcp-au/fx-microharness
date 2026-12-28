use super::*;
use std::fs;
use std::path::PathBuf;

const T0: &str = "2026-12-15T22:00:00+08:00";
const T1: &str = "2026-12-15T22:42:00+08:00";

fn at(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("fx-agents").join(FILE_NAME)
}

/// the reply to `/red-alert ARGS` as the parser reads it: nothing is status, `off` ends, any other words declare
fn run(path: &Path, args: &str, by: &str, now: (&str, i64)) -> String {
    let line = match args.trim().to_lowercase().as_str() {
        "status" => Line::Status,
        "off" => Line::Off,
        _ => Line::Declare { topic: args.to_string() },
    };
    run_at(path, &line, by, now)
}

fn epoch(t: &str) -> i64 {
    microharness_convos::store::iso_epoch(t).unwrap()
}

#[test]
fn declaring_writes_the_record_and_replies_with_topic_and_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = at(&dir);
    let reply = run(&path, "fix the mail cap", "agent-x", (T0, epoch(T0)));
    assert!(reply.contains("fix the mail cap") && reply.contains(T0), "{reply}");
    assert_eq!(read_at(&path), Some(Alert { topic: "fix the mail cap".into(), started: T0.into(), by: "agent-x".into(), builds: None }));
}

#[test]
fn declaring_again_replaces_the_topic_and_keeps_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = at(&dir);
    run(&path, "one", "a", (T0, epoch(T0)));
    run(&path, "two", "b", (T1, epoch(T1)));
    assert_eq!(read_at(&path), Some(Alert { topic: "two".into(), started: T0.into(), by: "a".into(), builds: None }));
}

#[test]
fn off_deletes_the_record_and_says_how_long_it_lasted() {
    let dir = tempfile::tempdir().unwrap();
    let path = at(&dir);
    run(&path, "one", "a", (T0, epoch(T0)));
    let reply = run(&path, "OFF", "a", (T1, epoch(T1)));
    assert!(reply.contains("42m"), "{reply}");
    assert!(!path.exists());
    assert!(run(&path, "off", "a", (T1, epoch(T1))).contains("no Red Alert"));
}

#[test]
fn status_says_whether_an_alert_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = at(&dir);
    assert!(run(&path, "status", "a", (T1, epoch(T1))).contains("no Red Alert"));
    run(&path, "one", "a", (T0, epoch(T0)));
    let reply = run(&path, "status", "a", (T1, epoch(T1)));
    assert!(reply.contains("one") && reply.contains("42m"), "{reply}");
}

#[test]
fn a_garbled_or_topicless_record_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = at(&dir);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "not [ toml").unwrap();
    assert_eq!(read_at(&path), None);
    fs::write(&path, "topic = \"\"\nstarted = \"x\"\n").unwrap();
    assert_eq!(read_at(&path), None);
}

#[test]
fn the_path_comes_from_the_password_database_not_the_environment() {
    let path = record_path().unwrap();
    assert!(path.ends_with(".local/state/fx-agents/red-alert.toml"));
}

#[test]
fn a_typed_command_is_taken_and_an_agent_s_call_is_refused() {
    assert_eq!(crate::ui::slash_commands::command_of("/red-alert off"), Some("red-alert"));
    assert!(microharness_events::HUMAN_ONLY.contains(&"red-alert"));
    assert!(crate::tools::slash_tools::human_only("red-alert").is_some_and(|e| e.contains("the human's own command")));
    assert!(!crate::tools::slash_tools::is_slash_tool("red-alert"));
}

#[test]
fn send_command_takes_only_provider_model_and_tier() {
    let usage = crate::ui::slash_commands::usage_of("send-command").unwrap();
    assert!(usage.contains("provider|model|tier"), "{usage}");
    assert!(!usage.contains("red-alert"), "{usage}");
}

#[test]
fn the_red_alert_words_in_commands_are_exactly_mitps_names() {
    let others = ["agent-new", "bye", "exit", "goodbye", "mcp-login", "mcp-logout", "quit"];
    let mut ours: Vec<&str> = microharness_events::COMMANDS.iter().copied()
        .filter(|c| microharness_events::HUMAN_ONLY.contains(c) && !others.contains(c)).collect();
    ours.sort();
    let mut theirs: Vec<String> = microprotocol::red_alert::NAMES.iter().flat_map(|(name, _)| [name.to_string(), name.replace('-', "")]).collect();
    theirs.sort();
    assert_eq!(ours, theirs.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn each_prefix_the_parser_accepts_matches_nothing_but_the_red_alert_words() {
    for (name, prefix) in microprotocol::red_alert::NAMES {
        for end in prefix.len()..=name.len() {
            let word = &name[..end];
            let found = microharness_events::COMMANDS.iter().filter(|c| c.starts_with(word)).collect::<Vec<_>>();
            assert!(!found.is_empty() && found.iter().all(|c| c.replace('-', "") == name.replace('-', "")), "{word}: {found:?}");
        }
    }
}

#[test]
fn every_form_of_human_s_line_parses_and_a_sentence_about_it_does_not() {
    use microprotocol::red_alert::parse_line;
    for line in ["/red", "/red-alert", "/redalert", "/red alert", "/stop-everything", "/sto", "/bi", "red alert", "Stop everything.", "big red button"] {
        assert!(parse_line(line).is_some(), "{line}");
    }
    for line in ["red alert?", "I'm glad we built the red alert mechanism", "please stop everything now"] {
        assert!(parse_line(line).is_none(), "{line}");
    }
    // a bare name declares, with the line as typed (mitp's rule); `status` and `off` are the words
    assert!(matches!(parse_line("/red"), Some(Line::Declare { .. })));
    assert!(matches!(parse_line("/red status"), Some(Line::Status)));
    assert!(matches!(parse_line("/red off"), Some(Line::Off)));
    assert!(matches!(parse_line("/red fix mail"), Some(Line::Declare { topic }) if topic == "fix mail"));
}

#[test]
fn the_tool_is_refused_unless_human_s_words_reached_the_turn() {
    line_began(false); // a mail, a reminder or a task began the turn
    assert!(declare_tool("x").starts_with("error: nothing declared"));
    line_began(true); // his typed line began it
    assert!(human_spoke());
    line_began(false);
    human_answered(); // his answer to an ask-human
    assert!(human_spoke());
    line_began(false);
}

#[test]
fn only_a_line_with_no_origin_no_reminder_and_no_sender_is_human_s() {
    assert!(is_human_typed(None, None, false));
    assert!(!is_human_typed(Some("mail"), None, false), "a mail");
    assert!(!is_human_typed(Some("harness"), None, false), "a harness line");
    assert!(!is_human_typed(None, Some("rem-1"), false), "a reminder's prompt");
    assert!(!is_human_typed(None, None, true), "another agent's sent command");
}

#[test]
fn the_one_predicate_names_exactly_the_red_alert_commands() {
    let found: Vec<&str> = microharness_events::COMMANDS.iter().copied().filter(|c| is_red_alert_command(c)).collect();
    assert_eq!(found.len(), NAMES.len() * 2, "{found:?}");
    assert!(!is_red_alert_command("quit") && !is_red_alert_command("star-on"));
}
