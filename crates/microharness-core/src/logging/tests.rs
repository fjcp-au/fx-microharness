//! The level and the agent the harness passes to its children, and its own layer's reload.
//!
//! These tests share the module's statics (and one installs the global subscriber): they rely on nextest's one
//! process per test, and would race under a plain `cargo test`.

use super::*;

fn envs(command: &Command) -> Vec<(String, Option<String>)> {
    command.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect()
}

#[test]
fn the_flag_beats_the_config_and_the_children_get_the_level() {
    configure(None, Level::Warning);
    assert_eq!(level(), Level::Warning);
    configure(Some(Level::Debug), Level::Warning);
    assert_eq!(level(), Level::Debug);
    assert!(child_env().contains(&(LEVEL_ENV, "debug".to_string())));
}

#[test]
fn before_the_session_has_an_agent_a_child_gets_none_and_an_inherited_one_is_removed() {
    assert_eq!(agent(), None);
    assert!(!child_env().iter().any(|(k, _)| *k == AGENT_ENV));
    let mut command = Command::new("true");
    apply(&mut command);
    assert!(envs(&command).contains(&(AGENT_ENV.to_string(), None)), "{:?}", envs(&command));
}

#[test]
fn the_own_layer_follows_the_level_and_then_the_agent() {
    let dir = tempfile::tempdir().unwrap();
    init_at(dir.path());
    let read = || std::fs::read_to_string(dir.path().join("current.log")).unwrap_or_default();
    tracing::debug!("first-debug");
    tracing::info!("first-info");
    assert!(read().contains("first-info") && !read().contains("first-debug"), "{}", read());
    configure(Some(Level::Debug), Level::Info);
    tracing::debug!("second-debug");
    assert!(read().contains("second-debug"), "{}", read());
    let conversation = Path::new("/nowhere/2026-12-05-001200+0800-designer");
    follow(conversation);
    tracing::info!("third-info");
    let name = crate::conversation::file_name(conversation);
    let line = read().lines().find(|l| l.contains("third-info")).map(str::to_string).unwrap_or_default();
    assert!(line.contains(&format!("agent {name}")), "{line}");
    assert!(!read().lines().any(|l| l.contains("first-info") && l.contains("agent ")), "{}", read());
}

#[test]
fn a_critical_message_of_several_lines_logs_a_line_each() {
    let dir = tempfile::tempdir().unwrap();
    init_at(dir.path());
    critical("cannot go on: error: the old store\nQuit every session\n(or a straggler)");
    let log = std::fs::read_to_string(dir.path().join("current.log")).unwrap_or_default();
    assert!(!log.contains("\\n"), "{log}");
    let lines: Vec<&str> = log.lines().filter(|l| l.contains(" critical ")).collect();
    assert_eq!(lines.len(), 3, "{log}");
    assert!(lines[0].ends_with("cannot go on: error: the old store"), "{log}");
    assert!(lines[1].ends_with("  Quit every session") && lines[2].ends_with("  (or a straggler)"), "{log}");
}

#[test]
fn an_agent_without_a_mail_address_goes_by_its_name() {
    // no config is loaded, so there is no address: the name stands in
    let conversation = Path::new("/nowhere/2026-12-05-001200+0800-designer");
    follow(conversation);
    let name = crate::conversation::file_name(conversation);
    assert!(!name.is_empty());
    assert_eq!(agent().as_deref(), Some(name.as_str()));
    assert!(child_env().contains(&(AGENT_ENV, name.clone())));
    let mut command = Command::new("true");
    apply(&mut command);
    assert!(envs(&command).contains(&(AGENT_ENV.to_string(), Some(name))), "{:?}", envs(&command));
}
