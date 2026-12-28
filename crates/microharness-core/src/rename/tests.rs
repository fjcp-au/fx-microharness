//! `rename-agent`: applied at once at the prompt, held mid-turn until the loop comes round, and
//! the refusals made now.

use super::*;
use crate::conversation::meta::Meta;
use crate::tools::tests::{ctx, Ctx};
use microharness_events::record;

const STAMP: &str = "2026-11-22-125933+0800";
const OTHER: &str = "2026-11-21-101500+0800";

/// a test with a current conversation, and everything back to rest on drop
struct Fx {
    _ctx: Ctx,
}

impl Drop for Fx {
    fn drop(&mut self) {
        reset();
        crate::file_mode::reset_for_tests();
        microharness_events::audit::use_dir(None);
    }
}

fn fx() -> Fx {
    let ctx = ctx();
    reset();
    let current = conversation::agents_dir().join(STAMP);
    std::fs::create_dir_all(&current).unwrap();
    conversation::set_current_path(current);
    record::create(&conversation::current_path()).unwrap();
    Fx { _ctx: ctx }
}

fn dir(name: &str) -> std::path::PathBuf {
    conversation::agents_dir().join(name)
}

/// the answer's fields: ok, pending, conversation, detail
fn fields(event: Event) -> (bool, bool, String, String) {
    match event {
        Event::AgentRenamed { ok, pending, conversation, detail, .. } => (ok, pending, conversation, detail),
        other => panic!("not an answer: {other:?}"),
    }
}

/// the answer to a request, the lock let go again before the caller goes on
fn answered(req: &str, name: &str) -> Event {
    let mut held = state();
    answer(&mut held, req, name)
}

fn ask(name: &str) -> (bool, bool, String, String) {
    fields(answered("r1", name))
}

fn held() -> bool {
    pending()
}

#[test]
fn idle_at_the_prompt_it_renames_now_and_answers_the_new_directory_name() {
    let _fx = fx();
    enter_prompt();
    let (ok, is_pending, conversation, detail) = ask("Scratch Pad");
    assert_eq!((ok, is_pending, conversation.as_str(), detail.as_str()), (true, false, "2026-11-22-125933+0800-scratch-pad", ""));
    assert!(dir("2026-11-22-125933+0800-scratch-pad").is_dir() && !dir(STAMP).exists());
    assert_eq!(conversation::current_path(), dir("2026-11-22-125933+0800-scratch-pad"));
    // the name as typed is kept, as /rename-agent keeps it
    assert_eq!(Meta::read(&conversation::current_path()).name.as_deref(), Some("Scratch Pad"));
    assert!(!held());
}

#[test]
fn the_answer_carries_the_reqs_own_id() {
    let _fx = fx();
    enter_prompt();
    let event = answered("r42", "scratch");
    match event {
        Event::AgentRenamed { req, .. } => assert_eq!(req, "r42"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn mid_turn_it_is_held_and_answered_pending_and_nothing_moves() {
    let _fx = fx();
    let (ok, is_pending, conversation, detail) = ask("Scratch Pad");
    assert_eq!((ok, is_pending, conversation.as_str(), detail.as_str()), (true, true, "", ""));
    assert!(held());
    assert!(dir(STAMP).is_dir(), "the files stay where they are under a running turn");
    assert_eq!(conversation::current_path(), dir(STAMP));
}

#[test]
fn a_held_rename_is_applied_as_the_prompt_loop_comes_round() {
    let _fx = fx();
    ask("Scratch Pad");
    let (_, out) = events::intercept(enter_prompt);
    assert!(dir("2026-11-22-125933+0800-scratch-pad").is_dir() && !dir(STAMP).exists());
    assert_eq!(conversation::current_path(), dir("2026-11-22-125933+0800-scratch-pad"));
    assert!(out.contains("[renamed to scratch-pad]"), "{out}"); // its display name, not the stamp
    assert!(!held());
    // and the loop is at the prompt now: the next request is applied at once
    let (ok, is_pending, conversation, _) = ask("Other Name");
    assert_eq!((ok, is_pending, conversation.as_str()), (true, false, "2026-11-22-125933+0800-other-name"));
}

#[test]
fn leaving_the_prompt_makes_the_next_request_held_again() {
    let _fx = fx();
    enter_prompt();
    leave_prompt();
    assert!(ask("scratch").1, "pending");
    assert!(dir(STAMP).is_dir());
}

#[test]
fn a_second_held_request_replaces_the_first() {
    let _fx = fx();
    ask("First");
    ask("Second");
    enter_prompt();
    assert!(dir("2026-11-22-125933+0800-second").is_dir() && !dir("2026-11-22-125933+0800-first").exists());
}

#[test]
fn an_empty_slug_is_refused_now_with_a_detail_and_nothing_is_held() {
    let _fx = fx();
    for at_prompt in [true, false] {
        if at_prompt {
            enter_prompt();
        }
        let (ok, is_pending, conversation, detail) = ask("!!!");
        assert_eq!((ok, is_pending, conversation.as_str()), (false, false, ""));
        assert!(detail.contains("nothing to make a slug from"), "{detail}");
        assert!(!held() && dir(STAMP).is_dir());
    }
}

#[test]
fn a_name_another_conversation_has_is_refused_now() {
    let _fx = fx();
    std::fs::create_dir_all(dir(&format!("{OTHER}-scratch"))).unwrap();
    for at_prompt in [true, false] {
        if at_prompt {
            enter_prompt();
        }
        let (ok, is_pending, _, detail) = ask("Scratch");
        assert_eq!((ok, is_pending), (false, false));
        assert!(detail.contains("scratch") && detail.contains("taken") && detail.contains(&format!("{OTHER}-scratch")), "{detail}");
        assert!(!held() && dir(STAMP).is_dir());
    }
}

#[test]
fn the_name_this_agent_already_has_is_not_a_clash() {
    let _fx = fx();
    enter_prompt();
    ask("Scratch");
    let (ok, is_pending, conversation, _) = ask("SCRATCH!");
    assert_eq!((ok, is_pending, conversation.as_str()), (true, false, "2026-11-22-125933+0800-scratch"));
    assert!(dir("2026-11-22-125933+0800-scratch").is_dir());
}

#[test]
fn an_agent_with_a_file_attached_is_refused() {
    let _fx = fx();
    crate::file_mode::start("docs/notes.md".into(), microprotocol::file_session::View::Editor);
    enter_prompt();
    let (ok, is_pending, conversation, detail) = ask("scratch");
    assert_eq!((ok, is_pending, conversation.as_str()), (false, false, ""));
    assert_eq!(detail, "an agent with a file attached is named by its file, so it cannot be renamed: rename the file instead");
    assert!(dir(STAMP).is_dir());
}

#[test]
fn a_held_rename_whose_name_was_taken_meanwhile_is_a_notice_only() {
    let _fx = fx();
    ask("Scratch");
    std::fs::create_dir_all(dir(&format!("{OTHER}-scratch"))).unwrap();
    let (_, out) = events::intercept(enter_prompt);
    assert!(dir(STAMP).is_dir(), "nothing moved");
    assert!(out.contains("refused") && out.contains("taken"), "{out}");
    assert!(!held());
}

#[test]
fn a_held_rename_for_a_conversation_since_left_is_dropped() {
    let _fx = fx();
    ask("Scratch");
    let other = dir(OTHER);
    std::fs::create_dir_all(&other).unwrap();
    conversation::set_current_path(other.clone());
    let (_, out) = events::intercept(enter_prompt);
    assert_eq!(conversation::current_path(), other, "the other conversation is not renamed");
    assert!(dir(STAMP).is_dir() && !out.contains("renamed"), "{out}");
    assert!(!held());
}

#[test]
fn the_audit_log_names_the_agent_by_its_new_name_after_a_rename() {
    let _fx = fx();
    let dotdir = microharness_config::config::cfg().microspace_dotdir.clone();
    std::fs::create_dir_all(&dotdir).unwrap();
    std::fs::write(dotdir.join("config.toml"), "[mail]\naddress = \"miha\"\n").unwrap();
    let log = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(log.path().to_path_buf()));
    enter_prompt();
    ask("Scratch Pad");
    microharness_events::audit::tool_call(serde_json::Map::new());
    let file = std::fs::read_dir(log.path()).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".jsonl")).expect("an entry");
    let text = std::fs::read_to_string(file.path()).unwrap();
    let entry: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(entry["agent"], "miha/scratch-pad", "{entry}");
    assert_eq!(entry["conversation"], "2026-11-22-125933+0800-scratch-pad", "{entry}");
}

#[test]
fn a_notice_loses_its_brackets_and_label_in_the_detail() {
    assert_eq!(plain("[ERROR: name 'x' is taken by y --- rename that one first]"), "name 'x' is taken by y --- rename that one first");
    assert_eq!(plain("[abc is active in another window]"), "abc is active in another window");
    assert_eq!(plain("plain"), "plain");
}
