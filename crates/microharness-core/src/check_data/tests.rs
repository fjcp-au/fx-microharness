use super::*;

use microharness_convos::meta::META_FILE;
use microharness_events::record;
use microprotocol::segment::SEGMENTS_DIR;

const STAMP: &str = "2026-11-16-100000+1100";

/// a current conversation of the microspace in `m`: a segment and a meta.json
fn conversation_of(convos: &Path, name: &str) -> PathBuf {
    let path = convos.join(name);
    std::fs::create_dir_all(&path).unwrap();
    record::create(&path).unwrap();
    record::close();
    record::reset();
    Meta::default().write(&path).unwrap();
    path
}

#[test]
fn current_data_has_no_findings() {
    let m = crate::test_config::micro();
    let convos = m.dotdir().join(AGENTS_DIR);
    conversation_of(&convos, STAMP);
    assert_eq!(check(&[m.dotdir().parent().unwrap().to_path_buf()]).unwrap(), vec![]);
    assert!(lines(&[]).is_empty());
}

#[test]
fn an_old_meta_a_damaged_segment_and_a_flat_file_are_each_listed() {
    let m = crate::test_config::micro();
    let convos = m.dotdir().join(AGENTS_DIR);
    let old = conversation_of(&convos, STAMP);
    std::fs::write(old.join(META_FILE), "{\"format\": \"mica-conversation-meta\", \"version\": 1}").unwrap();
    let headless = conversation_of(&convos, "2026-11-16-100100+1100");
    let segment = std::fs::read_dir(headless.join(SEGMENTS_DIR)).unwrap().next().unwrap().unwrap().path();
    std::fs::write(&segment, "not a header\n").unwrap();
    let flat = convos.join("2026-11-16-100200+1100.json");
    std::fs::write(&flat, "[]").unwrap();
    let found = check(&[m.dotdir().parent().unwrap().to_path_buf()]).unwrap();
    let paths: Vec<&PathBuf> = found.iter().map(|f| &f.path).collect();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(paths.contains(&&old.join(META_FILE)) && paths.contains(&&segment) && paths.contains(&&flat), "{paths:?}");
    // each line is one JSON object with a path and a reason
    for line in lines(&found) {
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(v["path"].is_string() && v["reason"].is_string());
    }
}

#[test]
fn a_folder_holding_only_a_claude_session_is_no_finding() {
    let m = crate::test_config::micro();
    let convos = m.dotdir().join(AGENTS_DIR);
    let ghost = convos.join("2026-11-16-100300+1100-gone");
    std::fs::create_dir_all(&ghost).unwrap();
    std::fs::write(ghost.join("claude-session"), "abc").unwrap();
    std::fs::write(ghost.join(".DS_Store"), "").unwrap();
    assert_eq!(check(&[m.dotdir().parent().unwrap().to_path_buf()]).unwrap(), vec![]);
    // with anything else in it, it is an agent that does not read
    std::fs::write(ghost.join("notes.txt"), "x").unwrap();
    assert!(!check(&[m.dotdir().parent().unwrap().to_path_buf()]).unwrap().is_empty());
}

#[test]
fn findings_inside_agents_are_split_from_the_rest() {
    let agents = Path::new("/ms/.microspace/agents");
    let finding = |p: &str| DataFinding { path: PathBuf::from(p), reason: "r".into() };
    let (fatal, skipped) = split_agent_findings(
        vec![finding("/ms/.microspace/agents/2026-11-16-100000+1100/segments"), finding("/home/u/limits.json")], agents);
    assert_eq!(fatal, vec![finding("/home/u/limits.json")]);
    assert_eq!(skipped, vec![finding("/ms/.microspace/agents/2026-11-16-100000+1100/segments")]);
    let lines = skipped_lines(&skipped);
    assert!(lines[0].contains("left alone and skipped") && lines[0].contains("2026-11-16-100000+1100/segments"), "{lines:?}");
}

#[test]
fn an_old_usage_limits_file_is_listed() {
    let _m = crate::test_config::micro();
    let file = limits::path();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{\"claude\": {\"old\": true}}").unwrap();
    let found = check(&[]).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].path, file);
    std::fs::write(&file, "[]").unwrap();
    assert_eq!(check(&[]).unwrap().len(), 1);
}

#[test]
fn an_old_session_log_is_no_finding() {
    // the session log is lines of the plain logs now: a YAML one left in the state dir from before is not checked
    let m = crate::test_config::micro();
    let root = m.dotdir().parent().unwrap().to_path_buf();
    conversation_of(&m.dotdir().join(AGENTS_DIR), STAMP);
    let state = microprotocol_util::state_dir();
    std::fs::create_dir_all(&state).unwrap();
    for name in ["session-log.yaml".to_string(), format!("ms-{STAMP}.yaml")] {
        std::fs::write(state.join(name), "---\nlog-entry: {}\n").unwrap();
    }
    assert_eq!(check(&[root]).unwrap(), vec![]);
}

#[test]
fn a_directory_that_is_no_microspace_is_skipped() {
    let _m = crate::test_config::micro();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(check(&[dir.path().to_path_buf()]).unwrap(), vec![]);
}

#[test]
fn the_startup_check_lists_what_the_command_does_and_the_refusal_says_where_to_go() {
    let m = crate::test_config::micro();
    let convos = m.dotdir().join(AGENTS_DIR);
    let old = conversation_of(&convos, STAMP);
    std::fs::write(old.join(META_FILE), "[]").unwrap();
    let found = startup(&m.dotdir(), false, true).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let Fatal::Message(text) = refusal(&found) else { panic!("not a message") };
    assert!(text.contains(&old.join(META_FILE).display().to_string()) && text.contains("fx-agents-install") && text.contains("--safe-mode"), "{text}");
    // current data starts
    std::fs::remove_dir_all(&old).unwrap();
    assert_eq!(startup(&m.dotdir(), false, true).unwrap(), vec![]);
}

#[test]
fn the_command_takes_only_its_own_flags() {
    assert_eq!(main(&["--bogus".to_string()]).ok(), Some(2));
    assert_eq!(main(&["--microspace".to_string()]).ok(), Some(2));
}

#[test]
fn an_un_upgraded_convos_folder_lists_nothing() {
    // the installer runs --check-data before installing and archives what it lists: a store the upgrade
    // script has not moved yet must not be read (as damaged, or at all)
    let m = crate::test_config::micro();
    let convos = m.dotdir().join("convos");
    let old = conversation_of(&convos, STAMP);
    std::fs::write(old.join(META_FILE), "[]").unwrap();
    std::fs::write(convos.join("2026-11-16-100200+1100.json"), "[]").unwrap();
    assert!(!m.dotdir().join(AGENTS_DIR).exists());
    assert_eq!(check(&[m.dotdir().parent().unwrap().to_path_buf()]).unwrap(), vec![]);
    assert_eq!(startup(&m.dotdir(), false, true).unwrap(), vec![]);
}

#[test]
fn a_refused_link_is_told_the_line_to_add_and_not_to_run_the_installer() {
    let finding = DataFinding::new(PathBuf::from("/x/microspace.toml"), "error: /x/microspace.toml is read through /x/l, a link to /y/m, which is not declared; if you made it on purpose, add \"/x/l\" = { target = \"/y/m\" } under [toolbox.links] in /c/microspace.local.toml");
    let text = refusal(&[finding]).to_string();
    assert!(text.contains("add ") && text.contains("under [toolbox.links]"), "{text}");
    assert!(!text.contains("fx-agents-install") && !text.contains("current format"), "{text}");
}
