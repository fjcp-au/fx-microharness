//! The working directory's harness side: kept per conversation, taken from
//! run-shell's reply, shown on the result and the turn line, announced.

use std::path::PathBuf;
use std::sync::MutexGuard;

use serde_json::{json, Map, Value};

use super::*;
use microharness_events::events;

/// a frozen microspace in a temp dir, a current conversation in it, events recorded
struct Space {
    _lock: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Space {
    fn new() -> Self {
        let lock = microprotocol_testkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join(".microspace/convos")).unwrap();
        std::fs::create_dir_all(root.join("docs/fixtures")).unwrap();
        microprotocol_util::freeze_microspace(Some(&root.display().to_string()));
        let current = root.join(".microspace/convos/2026-11-07-010203+1100");
        std::fs::create_dir_all(&current).unwrap();
        conversation::set_current_path(current);
        events::test_record_on();
        *BACK_FROM.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *TURN_START.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Space { _lock: lock, _dir: dir, root }
    }

    /// the current agent becomes a package in `folder` (made; relative to the root): its home is that folder
    fn package_in(&self, folder: &str) {
        let package = format!("a{}", microprotocol_util::locations::package_suffix()); // `a.agent-test` in a debug build
        let conversation = self.root.join(folder).join(package).join("conversation");
        std::fs::create_dir_all(&conversation).unwrap();
        conversation::set_current_path(conversation);
    }

    /// another agent's folder, made (a write never makes one)
    fn convo(&self, name: &str) -> PathBuf {
        let path = self.root.join(".microspace/convos").join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        events::test_record_off();
        conversation::reset();
    }
}

fn reply(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn cwd_events() -> Vec<String> {
    events::test_recorded().into_iter().filter(|l| l.contains("cwd-changed")).collect()
}

#[test]
fn a_conversation_starts_at_the_root_and_keeps_its_directory_in_meta() {
    let s = Space::new();
    assert_eq!(current(), ".");

    assert_eq!(turn_line(), "[cwd: $/ (home)]");
    let text = take_reply(&reply(json!({"ok": true, "cwd": "docs"})), format!("cwd: {}\nexit code: 0\n", s.root.display()));
    assert_eq!(text, "cwd: $/\nexit code: 0\nworking directory is now $/docs/ (it persists)");
    assert_eq!(current(), "docs");
    assert_eq!(Meta::read(&conversation::current_path()).cwd.as_deref(), Some("docs"));
    assert_eq!(turn_line(), "[cwd: $/docs/ (home $/)]");
    assert_eq!(cwd_events(), [r#"{"type":"cwd-changed","cwd":"docs","home":"."}"#]);
}

#[test]
fn a_switch_brings_the_other_conversation_s_own_directory() {
    let s = Space::new();
    Meta::update(&s.convo("2026-11-07-020000+1100"), |m| m.cwd = Some("docs/fixtures".into())).unwrap();
    conversation::set_current_path(s.convo("2026-11-07-020000+1100"));
    assert_eq!(current(), "docs/fixtures");
    conversation::sync_id();
    assert_eq!(cwd_events(), [r#"{"type":"cwd-changed","cwd":"docs/fixtures","home":"."}"#]);
    // a value not in the form (hand-edited, say) reads as the root
    Meta::update(&s.convo("2026-11-07-020000+1100"), |m| m.cwd = Some("../elsewhere".into())).unwrap();
    assert_eq!(current(), ".");
}

#[test]
fn the_same_directory_says_nothing_and_none_reported_changes_nothing() {
    let _s = Space::new();
    assert_eq!(take_reply(&reply(json!({"ok": true, "cwd": "."})), "exit code: 0".into()), "exit code: 0");
    assert_eq!(take_reply(&reply(json!({"ok": true})), "error: command timed out after 5s".into()),
               "error: command timed out after 5s");
    // a malformed one from the toolbox is not taken
    assert_eq!(take_reply(&reply(json!({"ok": true, "cwd": "/abs"})), "exit code: 0".into()), "exit code: 0");
    assert_eq!(current(), ".");
    assert!(cwd_events().is_empty());
}

#[test]
fn a_cd_outside_the_microspace_is_refused_and_said() {
    let _s = Space::new();
    Meta::update(&conversation::current_path(), |m| m.cwd = Some("docs".into())).unwrap();
    let text = take_reply(&reply(json!({"ok": true, "cwd_outside": "/tmp"})), "exit code: 0\n".into());
    assert_eq!(text, "exit code: 0\nrefused: /tmp is outside the microspace, and a cd outside it isn't allowed \
                      --- the working directory stays $/docs/");
    assert_eq!(current(), "docs");
    assert!(cwd_events().is_empty());
}

#[test]
fn the_cwd_row_is_shown_relative_to_the_root() {
    let s = Space::new();
    let row = |dir: &str| shown_row(format!("cwd: {dir}\nexit code: 0"));
    assert_eq!(row(&s.root.display().to_string()), "cwd: $/\nexit code: 0");
    assert_eq!(row(&s.root.join("docs/fixtures").display().to_string()), "cwd: $/docs/fixtures/\nexit code: 0");
    assert_eq!(row("/etc"), "cwd: /etc\nexit code: 0");
    assert_eq!(shown_row(format!("cwd: {}", s.root.join("docs").display())), "cwd: $/docs/");
    assert_eq!(shown_row("no row here".into()), "no row here");
}

#[test]
fn the_turn_line_ends_the_turn_context_and_the_session_line_comes_when_it_is_news() {
    use crate::cores::link::{context_lines, resend_session_line};
    let s = Space::new();
    resend_session_line();
    Meta::update(&conversation::current_path(), |m| m.cwd = Some("docs".into())).unwrap();
    let (a, b) = ("[agent: 2026-11-07-010203+1100]", "[agent: 2026-11-07-030000+1100]");
    assert_eq!(context_lines("[session: S]"), format!("[session: S]\n{a}\n[cwd: $/docs/ (home $/)]"));
    assert_eq!(context_lines("[session: S]"), "[cwd: $/docs/ (home $/)]"); // once is enough
    assert_eq!(context_lines("[session: T]"), format!("[session: T]\n{a}\n[cwd: $/docs/ (home $/)]")); // a provider change
    conversation::set_current_path(s.convo("2026-11-07-030000+1100"));
    assert_eq!(context_lines("[session: T]"), format!("[session: T]\n{b}\n[cwd: $/ (home)]")); // another conversation
    resend_session_line(); // a retracted message may have taken it
    assert_eq!(context_lines("[session: T]"), format!("[session: T]\n{b}\n[cwd: $/ (home)]"));
}

#[test]
fn the_editor_context_goes_before_the_turn_line_and_a_message_without_it_has_none() {
    use crate::cores::link::{context_lines, resend_session_line};
    use microprotocol::ui_events::{EditorContext, TextPosition};
    let _s = Space::new();
    resend_session_line();
    let _ = context_lines("[session: S]");
    assert_eq!(context_lines("[session: S]"), "[cwd: $/ (home)]");
    let viewer = EditorContext { kind: microprotocol::ui_events::ContextKind::Viewer, path: "docs/c1.svg".into(),
                                 ..EditorContext::default() };
    crate::editor_context::arrived(Some(viewer));
    assert_eq!(context_lines("[session: S]"), "[viewer: $/docs/c1.svg]\n[cwd: $/ (home)]");
    let editor = EditorContext { path: "a.rs".into(), cursor: Some(TextPosition { line: 3, column: 1 }), ..EditorContext::default() };
    crate::editor_context::arrived(Some(editor));
    resend_session_line();
    assert_eq!(context_lines("[session: S]"), "[session: S]\n[agent: 2026-11-07-010203+1100]\n[editor: $/a.rs, cursor at 3:1]\n[cwd: $/ (home)]");
    assert_eq!(context_lines("[session: S]"), "[cwd: $/ (home)]"); // taken once
}

#[test]
fn the_shells_resumed_note_comes_once_before_the_turn_line_and_follows_a_switch() {
    use crate::cores::link::{context_lines, resend_session_line};
    use crate::tools::shells::resumed;
    use microprotocol::ui_events::{Request, ResumedShell};
    let s = Space::new();
    resend_session_line();
    let _ = context_lines("[session: S]");
    let shell = |label: &str, command: &str| ResumedShell { label: label.into(), command: command.into() };
    // a harness's own `shells-resumed` line is ignored now: the toolbox's word, over the shell link, is the one heard
    crate::conversation::replay::answer(Request::ShellsResumed { shells: vec![shell("old", "make")] });
    assert_eq!(context_lines("[session: S]"), "[cwd: $/ (home)]");
    // two before a turn make one note
    resumed::heard(vec![shell("now-wave", "while true; do sleep 300; done")]);
    resumed::heard(vec![shell("b", "make")]);
    assert_eq!(context_lines("[session: S]"),
               "[shells resumed: now-wave (while true; do sleep 300; done); b (make)]\n[cwd: $/ (home)]");
    assert_eq!(context_lines("[session: S]"), "[cwd: $/ (home)]"); // once
    // none at all is no note
    resumed::heard(Vec::new());
    assert_eq!(context_lines("[session: S]"), "[cwd: $/ (home)]");
    // a switch before the turn keeps it: the shells run on in the session, now the new agent's
    resumed::heard(vec![shell("now-wave", "x")]);
    conversation::set_current_path(s.convo("2026-11-07-030000+1100"));
    let lines = context_lines("[session: S]");
    assert!(lines.contains("[shells resumed: now-wave (x)]\n"), "{lines}");
    assert!(!context_lines("[session: S]").contains("[shells resumed"), "once");
}

/// `MICA_TEST_NOW` set for a test, taken away after
struct FixedNow;

impl FixedNow {
    fn is(text: &str) -> Self {
        std::env::set_var(NOW_FOR_TESTS, text);
        FixedNow
    }
}

impl Drop for FixedNow {
    fn drop(&mut self) {
        std::env::remove_var(NOW_FOR_TESTS);
    }
}

fn local(year: i64, month: u32, day: u32, offset: i64) -> LocalTime {
    LocalTime { year, month, day, hour: 23, minute: 41, second: 7, millis: 0, offset, epoch: 0 }
}

#[test]
fn the_now_text_is_the_aware_local_time_with_the_weekday() {
    assert_eq!(now_text(&local(2026, 11, 18, 39_600)), "2026-11-18 23:41:07+11:00 (Wed)");
    assert_eq!(now_text(&local(2026, 6, 28, 36_000)), "2026-06-28 23:41:07+10:00 (Sun)");
    assert_eq!(now_text(&local(1970, 1, 1, 0)), "1970-01-01 23:41:07+00:00 (Thu)");
    assert_eq!(now_text(&local(2024, 2, 29, -18_000)), "2024-02-29 23:41:07-05:00 (Thu)");
    assert_eq!(now_line_for(None, &local(2026, 11, 18, 39_600)).as_deref(), Some("[now: 2026-11-18 23:41:07+11:00 (Wed)]"));
    assert_eq!(now_line_for(Some("T"), &local(2026, 11, 18, 0)).as_deref(), Some("[now: T]"));
    assert_eq!(now_line_for(Some(""), &local(2026, 11, 18, 0)), None);
}

#[test]
fn the_real_clock_gives_a_line_of_that_shape() {
    let _s = Space::new();
    let _now = FixedNow::is("fixed");
    assert_eq!(now_line().as_deref(), Some("[now: fixed]"));
    std::env::remove_var(NOW_FOR_TESTS);
    // no override, but a unit test: no line
    assert_eq!(now_line(), None);
    let real = now_line_for(None, &LocalTime::now()).unwrap();
    let re = regex::Regex::new(r"^\[now: \d{4}-\d\d-\d\d \d\d:\d\d:\d\d[+-]\d\d:\d\d \((Mon|Tue|Wed|Thu|Fri|Sat|Sun)\)\]$").unwrap();
    assert!(re.is_match(&real), "{real}");
}

#[test]
fn the_now_line_is_directly_above_the_turn_line_below_the_session_editor_and_file_lines() {
    use crate::cores::link::{context_lines, resend_session_line};
    use microprotocol::ui_events::{EditorContext, TextPosition};
    let _s = Space::new();
    let _now = FixedNow::is("2026-11-18 23:41:07+11:00 (Wed)");
    resend_session_line();
    let now = "[now: 2026-11-18 23:41:07+11:00 (Wed)]";
    let agent = "[agent: 2026-11-07-010203+1100]";
    // the session and agent lines, when they are news, then now, then cwd
    assert_eq!(context_lines("[session: S]"), format!("[session: S]\n{agent}\n{now}\n[cwd: $/ (home)]"));
    assert_eq!(context_lines("[session: S]"), format!("{now}\n[cwd: $/ (home)]"));
    // the editor's lines sit between the session line and now
    let editor = EditorContext { path: "a.rs".into(), cursor: Some(TextPosition { line: 3, column: 1 }), ..EditorContext::default() };
    crate::editor_context::arrived(Some(editor));
    resend_session_line();
    assert_eq!(context_lines("[session: S]"), format!("[session: S]\n{agent}\n[editor: $/a.rs, cursor at 3:1]\n{now}\n[cwd: $/ (home)]"));
}

#[test]
fn a_harness_started_turn_has_the_now_line_in_its_context_too() {
    let _s = Space::new();
    let _now = FixedNow::is("2026-11-18 23:41:07+11:00 (Wed)");
    crate::cores::link::resend_session_line();
    // mail arriving, a late tool result: `submit_from` gives them the context as it does a typed message,
    // through `turn_context`, which is `context_lines` with the session line
    let turn = crate::cores::link::context_lines("[session: S]");
    assert_eq!(turn, "[session: S]\n[agent: 2026-11-07-010203+1100]\n[now: 2026-11-18 23:41:07+11:00 (Wed)]\n[cwd: $/ (home)]");
}

#[test]
fn a_file_session_s_message_carries_its_editor_with_the_revision() {
    use crate::cores::link::{context_lines, resend_session_line};
    use microprotocol::ui_events::{EditorContext, GateReply, TextPosition, TextSelection};
    let _s = Space::new();
    resend_session_line();
    let _ = context_lines("[session: S]");
    let at = |line, column| TextPosition { line, column };
    let context = EditorContext { path: "docs/notes.md".into(), selection: Some(TextSelection { from: at(2, 1), to: at(2, 13) }),
                                  cursor: Some(at(2, 13)), text: Some("Hello, world".into()), rev: Some(7),
                                  ..EditorContext::default() };
    let line = GateReply::Line { text: "make this friendlier".into(), editor_context: Some(context), shell: None, origin: None,
                                 reminder: None, by: None, mail_ids: Vec::new() };
    let _ = crate::ui::jsonl::prompted_from_wire(line);
    assert_eq!(context_lines("[session: S]"), "[editor: $/docs/notes.md, rev 7, line 2 (2:1–2:13) selected:\n«Hello, world»]\n[cwd: $/ (home)]");
}

#[test]
fn the_session_line_names_the_build_and_the_provider() {
    microharness_config::config::inference::restore_provider(microharness_config::config::inference::claude_code_binding("claude-code-opus", "claude-opus-5-5", "medium".into()),
                                               Default::default());
    let line = crate::cores::link::session_line(crate::cores::Core::Claude);
    let build = format!("[session: fx-microharness v{} ({}/{}), provider claude-code-opus (", microharness_config::VERSION, std::env::consts::OS,
                        std::env::consts::ARCH);
    assert!(line.starts_with(&build) && line.ends_with(")]"), "{line}");
}

#[test]
fn the_line_after_a_result_is_its_own() {
    assert_eq!(with_line(String::new(), "x"), "x");
    assert_eq!(with_line("a".into(), "x"), "a\nx");
    assert_eq!(with_line("a\n".into(), "x"), "a\nx");
}

#[test]
fn a_dollar_line_s_cd_moves_it_and_one_outside_is_told_to_the_human() {
    let _s = Space::new();
    let ((), drawn) = events::intercept(|| take_shell(Some("docs"), None, None));
    assert_eq!(current(), "docs");
    assert_eq!(drawn, "", "a move is the event, not a notice");
    assert_eq!(cwd_events(), [r#"{"type":"cwd-changed","cwd":"docs","home":"."}"#]);
    let ((), drawn) = events::intercept(|| take_shell(None, Some("/tmp"), None));
    assert!(drawn.contains("[cd refused: /tmp is outside the microspace --- the working directory stays $/docs/]"), "{drawn}");
    assert_eq!(current(), "docs");
    let ((), drawn) = events::intercept(|| take_shell(None, None, None));
    assert_eq!((drawn.as_str(), current().as_str()), ("", "docs"));
}

#[test]
fn the_shell_gate_runs_in_it_and_takes_the_reply() {
    use crate::ui::jsonl::{Jsonl, Link};
    use microprotocol::ui_events::GateReply;
    let _s = Space::new();
    Meta::update(&conversation::current_path(), |m| m.cwd = Some("docs".into())).unwrap();
    let (link, (lines, replies)) = Link::channel();
    replies.send(GateReply::Shell { command: "cd fixtures".into(), output: String::new(), code: 0,
                                    cwd: Some("docs/fixtures".into()), cwd_outside: None }).unwrap();
    let out = events::Frontend::shell(&Jsonl::over(link), "cd fixtures", false).ok().unwrap();
    assert_eq!(out.command, "cd fixtures");
    let request: Value = serde_json::from_str(&lines.try_recv().unwrap()).unwrap();
    assert_eq!(request, json!({"type": "shell", "command": "cd fixtures", "shared": false, "cwd": "docs"}));
    assert_eq!(current(), "docs/fixtures");
}

fn cwd_id_in_meta() -> Option<microprotocol::repair::CwdId> {
    let text = std::fs::read_to_string(conversation::current_path().join("meta.json")).ok()?;
    microprotocol::repair::CwdId::of_meta(&serde_json::from_str(&text).unwrap())
}

#[test]
fn a_directory_below_the_root_is_recorded_with_its_identity_and_names() {
    let s = Space::new();
    std::fs::write(s.root.join("docs/fixtures/b.txt"), "b").unwrap();
    std::fs::write(s.root.join("docs/fixtures/a.txt"), "a").unwrap();
    store("docs/fixtures");
    write_cwd_id();
    let record = cwd_id_in_meta().expect("a record");
    assert_eq!(record.children, ["a.txt", "b.txt"]);
    assert!(record.dir_id.same_file(&microprotocol::file_session::FileId::of(&s.root.join("docs/fixtures")).unwrap()));
    assert_eq!(record.dir_id.volume.is_some(), cfg!(target_os = "macos"));
    assert_eq!(Meta::read(&conversation::current_path()).cwd.as_deref(), Some("docs/fixtures"), "cwd is untouched");
}

#[test]
fn a_cd_records_the_new_directory_and_going_home_drops_the_record() {
    let s = Space::new();
    take_reply(&reply(json!({"ok": true, "cwd": "docs"})), format!("cwd: {}\nexit code: 0\n", s.root.display()));
    let record = cwd_id_in_meta().expect("recorded by the cd");
    assert!(record.children.contains(&"fixtures".to_string()), "{record:?}");
    take_reply(&reply(json!({"ok": true, "cwd": "."})), format!("cwd: {}\nexit code: 0\n", s.root.display()));
    assert_eq!(cwd_id_in_meta(), None, "the root has no record");
    assert_eq!(current(), ".");
}

#[test]
fn a_command_that_ends_where_it_began_moves_nothing_though_the_directory_moved_meanwhile() {
    let s = Space::new();
    let root = format!("cwd: {}\nexit code: 0\n", s.root.display());
    // another shell's `cd docs` finished while this command (begun at the root) ran
    take_reply(&reply(json!({"ok": true, "cwd": "docs"})), root.clone());
    assert_eq!(current(), "docs");
    let text = take_reply_from(&reply(json!({"ok": true, "cwd": "."})), root.clone(), Some("."));
    assert_eq!(current(), "docs", "it ended where it began: no move");
    assert!(!text.contains("working directory is now"), "{text}");
    // without the start (the toolbox's path) the old rule stands: it moves back
    take_reply(&reply(json!({"ok": true, "cwd": "."})), root);
    assert_eq!(current(), ".");
}

#[test]
fn a_cd_in_a_command_still_moves_it_and_a_file_agent_s_move_during_a_command_is_kept() {
    let s = Space::new();
    let root = format!("cwd: {}\nexit code: 0\n", s.root.display());
    let text = take_reply_from(&reply(json!({"ok": true, "cwd": "docs"})), root.clone(), Some("."));
    assert!(text.contains("working directory is now $/docs/"), "{text}");
    assert_eq!(current(), "docs");
    // the file moved to docs/fixtures while a command begun in docs ran: it ended in docs
    store("docs/fixtures");
    let text = take_reply_from(&reply(json!({"ok": true, "cwd": "docs"})), root, Some("docs"));
    assert_eq!(current(), "docs/fixtures");
    assert!(!text.contains("working directory is now"), "{text}");
}

#[test]
fn a_directory_that_is_gone_keeps_its_old_record() {
    let s = Space::new();
    store("docs/fixtures");
    write_cwd_id();
    let before = cwd_id_in_meta().expect("a record");
    std::fs::remove_dir_all(s.root.join("docs/fixtures")).unwrap();
    write_cwd_id();
    assert_eq!(cwd_id_in_meta(), Some(before), "a search for the folder goes by it");
}

#[test]
fn a_file_conversation_writes_no_folder_record() {
    let _s = Space::new();
    store("docs/fixtures");
    crate::file_mode::start("docs/a.md".into(), microprotocol::file_session::View::Editor);
    write_cwd_id();
    crate::file_mode::reset_for_tests();
    assert_eq!(cwd_id_in_meta(), None);
}

// --- the agent's home (docs/agent-home.md) ---------------------------------------------------

#[test]
fn the_home_is_the_folder_of_the_agents_package_and_the_root_for_an_agent_of_the_old_store() {
    let s = Space::new();
    assert_eq!(home(), ".", "an agent of the old store has no folder of its own");
    assert!(!home_missing());
    s.package_in("docs");
    assert_eq!(home(), "docs");
    // the home is kept beside the working directory: a write of either keeps the other
    store("docs/fixtures");
    assert_eq!((current().as_str(), home().as_str()), ("docs/fixtures", "docs"));
    // a home that is gone is still the home, named, and shells run at the root
    std::fs::remove_dir_all(s.root.join("docs")).unwrap();
    assert_eq!(home(), "docs");
    assert!(home_missing());
}

#[test]
fn a_package_in_an_agents_folder_has_the_folder_above_as_its_home() {
    let s = Space::new();
    s.package_in("docs/agents");
    assert_eq!(home(), "docs");
    s.package_in("agents");
    assert_eq!(home(), ".");
}

#[test]
fn a_file_agents_home_is_its_files_folder_which_is_where_its_package_sits() {
    let s = Space::new();
    s.package_in("docs/fixtures");
    assert_eq!(home(), "docs/fixtures");
}

#[test]
fn the_turn_line_says_where_the_agent_is_and_where_home_is() {
    let s = Space::new();
    assert_eq!(turn_line(), "[cwd: $/ (home)]");
    store("docs");
    assert_eq!(turn_line(), "[cwd: $/docs/ (home $/)]");
    s.package_in("docs");
    store("docs");
    assert_eq!(turn_line(), "[cwd: $/docs/ (home)]");
    store("docs/fixtures");
    assert_eq!(turn_line(), "[cwd: $/docs/fixtures/ (home $/docs/)]");
    std::fs::remove_dir_all(s.root.join("docs/fixtures")).unwrap();
    std::fs::remove_dir_all(s.root.join("docs")).unwrap();
    assert!(home_missing());
    // the package went with its folder, and its record of the working directory with it
    assert_eq!(turn_line(), "[cwd: $/ (home $/docs/ missing)]");
}

#[test]
fn a_turn_ends_at_home_and_the_next_turn_says_where_it_came_back_from_once() {
    let _s = Space::new();
    take_shell(Some("docs"), None, None);
    return_home();
    assert_eq!(current(), ".");
    assert_eq!(turn_line(), "[cwd: $/ (home); back from $/docs/ at turn end]");
    assert_eq!(turn_line(), "[cwd: $/ (home)]", "once is enough");
    assert_eq!(cwd_events().last().map(String::as_str), Some(r#"{"type":"cwd-changed","cwd":".","home":"."}"#));
    // already home: nothing moves, nothing is said
    let before = cwd_events().len();
    return_home();
    assert_eq!((cwd_events().len(), turn_line().as_str()), (before, "[cwd: $/ (home)]"));
}

#[test]
fn a_turn_undoes_only_the_move_it_made_and_the_humans_own_cd_stands() {
    let _s = Space::new();
    // the human cd'd between turns; the turn leaves it where it found it
    store("docs");
    turn_started();
    return_home();
    assert_eq!((current().as_str(), turn_line().as_str()), ("docs", "[cwd: $/docs/ (home $/)]"));
    // a turn that moves it is taken home, and the start is forgotten
    turn_started();
    take_shell(Some("docs/fixtures"), None, None);
    return_home();
    assert_eq!(current(), ".");
    assert_eq!(turn_line(), "[cwd: $/ (home); back from $/docs/fixtures/ at turn end]");
}

#[test]
fn a_home_swapped_for_a_link_out_of_the_microspace_lands_at_the_root() {
    let s = Space::new();
    s.package_in("docs");
    assert_eq!(landing(), "docs");
    let outside = tempfile::tempdir().unwrap();
    std::fs::remove_dir_all(s.root.join("docs/fixtures")).unwrap();
    std::fs::remove_dir_all(s.root.join("docs")).unwrap();
    std::os::unix::fs::symlink(outside.path(), s.root.join("docs")).unwrap();
    assert_eq!(landing(), ".", "the swap is not followed out");
    assert_eq!(home_path(), s.root);
}

#[test]
fn a_turn_ends_at_an_explicit_home_and_at_the_root_when_it_is_gone() {
    let s = Space::new();
    s.package_in("docs");
    store("docs/fixtures");
    return_home();
    assert_eq!(current(), "docs");
    std::fs::remove_dir_all(s.root.join("docs/fixtures")).unwrap();
    std::fs::remove_dir_all(s.root.join("docs")).unwrap();
    return_home();
    assert_eq!(current(), ".", "the shells run at the root");
    assert_eq!(home(), "docs", "nothing is rewritten");
    assert_eq!(home_path(), s.root, "MICA_HOME is a directory that is there");
}

#[test]
fn the_launch_flags_name_their_flag_in_a_refusal() {
    let _s = Space::new();
    assert_eq!(resolve_launch("--home", "docs"), Ok("docs".to_string()));
    assert_eq!(resolve_launch("--cwd", "docs/fixtures"), Ok("docs/fixtures".to_string()));
    assert_eq!(resolve_launch("--home", "nope"), Err("argument --home: no such directory: nope".to_string()));
    assert!(resolve_launch("--cwd", "/usr").unwrap_err().starts_with("argument --cwd: /usr is outside the microspace"));
}

#[test]
fn a_start_puts_the_agent_at_its_home_unless_the_launch_named_a_directory() {
    let s = Space::new();
    s.package_in("docs");
    store("docs/fixtures");
    start_at_home(true);
    assert_eq!(current(), "docs/fixtures", "--cwd outranks it");
    start_at_home(false);
    assert_eq!(current(), "docs");
}

#[test]
fn the_agent_s_command_environment_carries_its_home_as_an_absolute_path() {
    let s = Space::new();
    let home_var = |s: &Space| conversation::env_vars().into_iter().find(|(k, _)| *k == HOME_ENV_VAR).map(|(_, v)| v).unwrap_or_else(|| format!("no {} in {}", HOME_ENV_VAR, s.root.display()));
    assert_eq!(home_var(&s), s.root.display().to_string().trim_end_matches('/'));
    s.package_in("docs/fixtures");
    assert_eq!(home_var(&s), s.root.join("docs/fixtures").display().to_string());
}
