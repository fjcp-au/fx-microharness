//! The editor tools against a stand-in view (`test_view`): a text and its
//! revision, answering each frame as the editor's process does
//! (fx-microprotocol's docs/fixtures/editor.jsonl). A read, an edit, a stale
//! edit retried, a selection, the view's refusal, and no answer at all.

use std::sync::{Arc, Mutex};

use microprotocol::editor::{self, Event as Frame, Input};
use microprotocol::file_session::View;
use serde_json::{json, Value};

use super::*;
use crate::file_mode::tests::{call, fx};

fn frame(v: Value) -> Frame {
    serde_json::from_value(v).expect("a frame")
}

/// the stand-in editor's text, revision and selection
struct Editor {
    text: String,
    rev: u64,
    selection: Option<(u64, u64)>,
    /// every frame it got, as the wire spells it
    got: Vec<Value>,
}

type Shared = Arc<Mutex<Editor>>;

fn content(e: &Editor, tag: &str) -> Frame {
    frame(json!({"type": "editor-content", "rev": e.rev, "path": "docs/notes.md", "media_type": "text/markdown",
                 "length": editor::utf16_len(&e.text), "size": e.text.len(), "sha256": "", "modified": "",
                 "chunk": 0, "chunks": 1, "data": e.text, "tag": tag}))
}

/// the editor's answers, as its process gives them
fn answer(e: &mut Editor, input: &Input) -> Vec<Frame> {
    e.got.push(serde_json::to_value(input).unwrap());
    match input {
        Input::Refresh { tag } => {
            let mut out = vec![frame(json!({"type": "editor-state", "state": "ok", "rev": e.rev, "saved_rev": e.rev, "tag": tag})),
                               content(e, tag)];
            if let Some((from, to)) = e.selection {
                out.push(frame(json!({"type": "editor-selection", "rev": e.rev, "selection": {"from": from, "to": to},
                                      "origin": "writer", "tag": tag})));
            }
            out.push(frame(json!({"type": "editor-refreshed", "rev": e.rev, "tag": tag})));
            out
        }
        Input::Edit { base_rev, tag, .. } if *base_rev != e.rev => {
            vec![frame(json!({"type": "editor-edit-refused", "reason": "stale", "base_rev": base_rev, "rev": e.rev, "tag": tag}))]
        }
        Input::Edit { base_rev, changes, .. } => {
            e.text = editor::apply_changes(&e.text, changes).unwrap();
            e.rev += 1;
            vec![frame(json!({"type": "editor-changes", "rev": e.rev, "base_rev": base_rev, "changes": changes,
                              "origin": "conversation"}))]
        }
        Input::Selection { rev, selection, .. } => {
            e.selection = Some((selection.from, selection.to));
            vec![frame(json!({"type": "editor-selection", "rev": rev, "selection": selection, "origin": "conversation"}))]
        }
        _ => Vec::new(),
    }
}

/// the stand-in editor at rev 7, answering
fn editor_view() -> Shared {
    let shared = Arc::new(Mutex::new(Editor { text: "# My notes\nHello, world\n".into(), rev: 7, selection: None, got: Vec::new() }));
    let view = Arc::clone(&shared);
    test_view::set(move |input| answer(&mut view.lock().unwrap(), input));
    shared
}

/// the human types in the editor: its change reaches every watcher, MICA too
fn human_types(shared: &Shared, old: &str, new: &str) {
    let changes = {
        let mut e = shared.lock().unwrap();
        let at = e.text.find(old).unwrap();
        let from = editor::utf16_len(&e.text[..at]);
        let changes = vec![editor::Change { from, to: from + editor::utf16_len(old), text: new.into() }];
        e.text = editor::apply_changes(&e.text, &changes).unwrap();
        e.rev += 1;
        json!({"type": "editor-changes", "rev": e.rev, "base_rev": e.rev - 1, "changes": changes, "origin": "writer"})
    };
    heard(frame(changes));
}

fn kinds(shared: &Shared) -> Vec<String> {
    shared.lock().unwrap().got.iter().map(|g| g["type"].as_str().unwrap_or("").to_string()).collect()
}

#[test]
fn a_read_shows_the_revision_the_selection_and_the_numbered_lines() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    shared.lock().unwrap().selection = Some((11, 23));
    let read = call("editor-read", json!({}));
    assert_eq!(read, "docs/notes.md --- rev 7, 2 lines\nthe human's selection: 2:1–2:13\n«Hello, world»\n     1\t# My notes\n     2\tHello, world");
    let got = shared.lock().unwrap().got.clone();
    assert_eq!(got, vec![json!({"type": "editor-refresh", "tag": got[0]["tag"]})]);
    assert!(call("editor-read", json!({"offset": 2, "limit": 1})).ends_with("     2\tHello, world"));
}

#[test]
fn a_read_goes_out_as_view_input() {
    let f = fx(View::Editor);
    let _shared = editor_view();
    let feed = f.ctx.feed();
    call("editor-read", json!({}));
    assert!(feed.lines().iter().any(|l| l.starts_with(r#"{"type":"view-input","payload":{"type":"editor-refresh","tag":"f"#)),
            "{:?}", feed.lines());
}

#[test]
fn an_edit_is_made_by_the_editor_against_the_revision_read() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    let result = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert_eq!(result, "edited docs/notes.md --- rev 7 → 8; the changed lines now:\n     2\tHello, everyone");
    let e = shared.lock().unwrap();
    assert_eq!(e.text, "# My notes\nHello, everyone\n");
    assert_eq!(e.got[1], json!({"type": "editor-edit", "base_rev": 7, "changes": [{"from": 18, "to": 23, "text": "everyone"}],
                                "tag": e.got[1]["tag"]}), "MICA's frame carries no origin: the harness sets it");
}

#[test]
fn an_edit_with_nothing_read_yet_reads_first() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let result = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "# My", "new_string": "# Our"}]}));
    assert!(result.starts_with("edited docs/notes.md --- rev 7 → 8"), "{result}");
    assert_eq!(kinds(&shared), ["editor-refresh", "editor-edit"]);
}

#[test]
fn a_stale_edit_is_refused_with_the_fresh_text_and_retried() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    human_types(&shared, "Hello", "Hi"); // rev 8, heard by MICA
    let stale = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert!(stale.starts_with("error: stale --- the text is at rev 8 now, not base_rev 7"), "{stale}");
    assert!(stale.contains("nothing was changed") && stale.contains("     2\tHi, world"), "the fresh text: {stale}");
    assert_eq!(kinds(&shared), ["editor-refresh"], "nothing stale was sent");
    let retried = call("editor-edit", json!({"base_rev": 8, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert_eq!(retried, "edited docs/notes.md --- rev 8 → 9; the changed lines now:\n     2\tHi, everyone");
    assert_eq!(shared.lock().unwrap().text, "# My notes\nHi, everyone\n");
}

#[test]
fn an_edit_the_editor_finds_stale_returns_the_fresh_text() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    // a change MICA never heard: the editor alone knows the text moved on
    {
        let mut e = shared.lock().unwrap();
        e.text = "# My notes\nHello there, world\n".into();
        e.rev = 8;
    }
    let stale = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert!(stale.starts_with("error: stale --- the text is at rev 8 now, not base_rev 7"), "{stale}");
    assert!(stale.contains("Hello there, world"), "{stale}");
    assert_eq!(kinds(&shared), ["editor-refresh", "editor-edit", "editor-refresh"]);
    let retried = call("editor-edit", json!({"base_rev": 8, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert!(retried.starts_with("edited docs/notes.md --- rev 8 → 9"), "{retried}");
}

#[test]
fn an_old_string_must_be_there_once() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    shared.lock().unwrap().text = "a\na\n".into();
    call("editor-read", json!({}));
    let twice = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "a", "new_string": "b"}]}));
    assert!(twice.contains("is in the text 2 times"), "{twice}");
    let missing = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "z", "new_string": "b"}]}));
    assert!(missing.contains("isn't in the text"), "{missing}");
    let none = call("editor-edit", json!({"base_rev": 7, "changes": []}));
    assert!(none.starts_with("error: `changes` must be a non-empty array"), "{none}");
    let no_rev = call("editor-edit", json!({"changes": [{"old_string": "a\na", "new_string": "b"}]}));
    assert!(no_rev.starts_with("error: `base_rev` is required"), "{no_rev}");
    assert_eq!(kinds(&shared), ["editor-refresh"], "no edit was sent");
}

#[test]
fn several_changes_apply_in_order_as_one_step() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    let result = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "My", "new_string": "Our"},
                                                                       {"old_string": "Our notes", "new_string": "Our notes!"}]}));
    assert!(result.starts_with("edited docs/notes.md --- rev 7 → 8"), "{result}");
    assert_eq!(shared.lock().unwrap().text, "# Our notes!\nHello, world\n");
}

#[test]
fn a_selection_is_shown_to_the_human() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    assert_eq!(call("editor-select", json!({"text": "world"})), "selected 2:8–2:13 in docs/notes.md for the human");
    assert_eq!(shared.lock().unwrap().selection, Some((18, 23)));
    assert_eq!(call("editor-select", json!({"from": "2", "to": "2"})), "selected 2:1–2:13 in docs/notes.md for the human");
    assert_eq!(call("editor-select", json!({"from": "1:3"})), "selected the cursor at 1:3 in docs/notes.md for the human");
    assert!(call("editor-select", json!({})).starts_with("error: give `text`"));
    assert!(call("editor-select", json!({"from": "9"})).contains("past the text's end"));
}

#[test]
fn the_view_s_refusal_is_the_tool_s_error_at_once() {
    let _f = fx(View::Editor);
    set_timeout_ms(60_000); // a wait would fail the test's own budget
    test_view::set(|input| {
        let tag = serde_json::to_value(input).unwrap()["tag"].as_str().unwrap_or("").to_string();
        vec![frame(json!({"type": "diagnostic", "text": "no view is running for this session", "tag": tag}))]
    });
    let started = Instant::now();
    let read = call("editor-read", json!({}));
    assert_eq!(read, "error: the view refused the read: no view is running for this session");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(editor_open(), "the view's own refusal: a view answered, so one is open");
    set_timeout_ms(0);
}

const NOT_OPEN: &str = "error: no editor is open on docs/notes.md --- the human hasn't opened it, or has closed it; \
                        read-file, write-file and edit-file work on the file itself";

#[test]
fn the_editor_is_open_when_launched_with_view_editor_and_closed_otherwise() {
    let _f = fx(View::Editor);
    assert!(editor_open(), "--view editor");
    crate::file_mode::stop();
    assert!(!editor_open(), "file mode off");
    crate::file_mode::launch("docs/notes.md".into(), View::Viewer);
    assert!(!editor_open(), "--view viewer");
    crate::file_mode::start("docs/notes.md".into(), View::Editor);
    assert!(!editor_open(), "attached from the package, no view heard yet");
}

#[test]
fn with_no_editor_open_the_editor_tools_are_refused_and_the_file_is_written_as_usual_until_a_view_is_heard() {
    let f = fx(View::Editor);
    crate::file_mode::start("docs/notes.md".into(), View::Editor); // as `attach_from_package` does: no `--view editor`
    let shared = editor_view();
    assert_eq!(call("editor-read", json!({})), NOT_OPEN);
    assert_eq!(call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "x"}]})), NOT_OPEN);
    assert_eq!(call("editor-select", json!({"text": "world"})), NOT_OPEN);
    f.ctx.toolbox_ok("edited docs/notes.md");
    let edited = call("edit-file", json!({"path": "$/docs/notes.md", "old_string": "world", "new_string": "everyone"}));
    assert_eq!(edited, "edited docs/notes.md");
    assert_eq!(f.ctx.request()["tool"], "edit-file", "written as usual");
    f.ctx.toolbox_ok("wrote docs/notes.md");
    assert_eq!(call("write-file", json!({"path": "$/docs/notes.md", "content": "x"})), "wrote docs/notes.md");
    assert_eq!(f.ctx.request()["tool"], "write-file");
    assert!(shared.lock().unwrap().got.is_empty(), "nothing was sent to a view");
    // the editor opens: its first frame is heard, and the editor tools work
    heard(frame(json!({"type": "editor-selection", "rev": 7, "selection": {"from": 0, "to": 0}, "origin": "writer"})));
    assert!(editor_open());
    let read = call("editor-read", json!({}));
    assert!(read.contains("Hello, world"), "{read}");
}

#[test]
fn the_harness_s_refusal_of_a_frame_is_the_tool_s_error_and_the_editor_stays_open() {
    // a bad frame (fx-macroharness's `view_input`), never a closed editor: writing the file behind an open editor
    // would lose its unsaved edits
    let f = fx(View::Editor);
    set_timeout_ms(60_000); // a wait would fail the test's own budget
    test_view::set(|input| {
        let tag = serde_json::to_value(input).unwrap()["tag"].as_str().unwrap_or("").to_string();
        vec![frame(json!({"type": "diagnostic", "text": "the view refused the file's agent's frame: a bad frame", "tag": tag}))]
    });
    let refused = "error: the view refused the read: the view refused the file's agent's frame: a bad frame";
    assert_eq!(call("editor-read", json!({})), refused);
    assert!(editor_open());
    let edited = call("edit-file", json!({"path": "$/docs/notes.md", "old_string": "world", "new_string": "everyone"}));
    assert_eq!(edited, refused, "the write-through's error, not a write behind the editor");
    assert!(!f.ctx.spawned(), "nothing went to the toolbox");
    assert!(editor_open());
    set_timeout_ms(0);
}

#[test]
fn editor_refreshed_ends_a_read_at_once_and_a_view_without_it_still_answers() {
    let _f = fx(View::Editor);
    set_timeout_ms(60_000); // a wait would fail the test's own budget
    let shared = editor_view();
    let started = Instant::now();
    assert!(call("editor-read", json!({})).starts_with("docs/notes.md --- rev 7, 2 lines\n"));
    assert!(started.elapsed() < Duration::from_secs(5));
    // an older view, with no editor-refreshed: the whole text answers once the wait runs out
    set_timeout_ms(150);
    let view = Arc::clone(&shared);
    test_view::set(move |input| {
        let mut out = answer(&mut view.lock().unwrap(), input);
        out.retain(|f| !matches!(f, Frame::Refreshed { .. }));
        out
    });
    assert!(call("editor-read", json!({})).starts_with("docs/notes.md --- rev 7, 2 lines\n"));
    // and editor-refreshed with no text before it is the read's error
    test_view::set(|input| {
        let tag = serde_json::to_value(input).unwrap()["tag"].as_str().unwrap_or("").to_string();
        vec![frame(json!({"type": "editor-refreshed", "rev": 7, "tag": tag}))]
    });
    assert_eq!(call("editor-read", json!({})), "error: the editor sent no text");
    set_timeout_ms(0);
}

#[test]
fn a_view_that_never_answers_ends_the_wait() {
    let _f = fx(View::Editor);
    set_timeout_ms(150);
    test_view::set(|_| Vec::new());
    let read = call("editor-read", json!({}));
    assert!(read.starts_with("error: the editor didn't answer the read within 0.15s"), "{read}");
    // and an edit's or a selection's wait ends as well
    let shared = editor_view();
    call("editor-read", json!({}));
    test_view::set(|_| Vec::new());
    let edit = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "x"}]}));
    assert!(edit.starts_with("error: the editor didn't answer the edit within"), "{edit}");
    let select = call("editor-select", json!({"text": "world"}));
    assert!(select.starts_with("error: the editor didn't answer the selection within"), "{select}");
    assert_eq!(shared.lock().unwrap().text, "# My notes\nHello, world\n");
    set_timeout_ms(0);
}

#[test]
fn a_file_the_editor_cannot_hold_says_why() {
    let _f = fx(View::Editor);
    test_view::set(|input| {
        let tag = serde_json::to_value(input).unwrap()["tag"].as_str().unwrap_or("").to_string();
        vec![frame(json!({"type": "editor-state", "state": "not-text", "detail": {"message": "not UTF-8 text: open it in a viewer"},
                          "rev": 0, "saved_rev": 0, "tag": tag}))]
    });
    let read = call("editor-read", json!({}));
    assert_eq!(read, "error: the editor holds no text of docs/notes.md: not text (not UTF-8 text: open it in a viewer)");
}

#[test]
fn the_text_arrives_in_chunks_and_follows_every_change_heard() {
    let _f = fx(View::Editor);
    for (chunk, data) in ["# My ", "notes\n"].iter().enumerate() {
        heard(frame(json!({"type": "editor-content", "rev": 3, "path": "docs/notes.md", "media_type": "text/markdown",
                           "length": 11, "size": 11, "sha256": "", "modified": "", "chunk": chunk, "chunks": 2, "data": data})));
    }
    assert_eq!(snapshot().0.map(|t| (t.rev, t.text)), Some((3, "# My notes\n".to_string())));
    heard(frame(json!({"type": "editor-changes", "rev": 4, "base_rev": 3, "changes": [{"from": 2, "to": 4, "text": "Our"}],
                       "origin": "disk"})));
    assert_eq!(snapshot().0.map(|t| (t.rev, t.text)), Some((4, "# Our notes\n".to_string())));
    // a gap (a change against a revision not known) forgets the text: the next edit reads again
    heard(frame(json!({"type": "editor-changes", "rev": 9, "base_rev": 8, "changes": [], "origin": "disk"})));
    assert!(snapshot().0.is_none());
}

#[test]
fn a_retargeted_editor_keeps_the_text_and_its_revision_under_the_new_path() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    heard(frame(json!({"type": "editor-retargeted", "from": "docs/notes.md", "path": "docs/meeting-notes.md", "rev": 7})));
    assert_eq!(snapshot().0.map(|t| (t.rev, t.path)), Some((7, "docs/meeting-notes.md".to_string())));
    let result = call("editor-edit", json!({"base_rev": 7, "changes": [{"old_string": "world", "new_string": "everyone"}]}));
    assert!(result.starts_with("edited docs/meeting-notes.md --- rev 7 → 8"), "{result}");
    assert_eq!(kinds(&shared), ["editor-refresh", "editor-edit"], "no read again: the text is the same");
}

#[test]
fn a_frame_for_nobody_waiting_is_only_learnt_from() {
    let _f = fx(View::Editor);
    heard(frame(json!({"type": "editor-selection", "rev": 1, "selection": {"from": 0, "to": 2}, "origin": "writer"})));
    heard(frame(json!({"type": "diagnostic", "text": "late", "tag": "f999"})));
    assert_eq!(snapshot().2, Some((1, Span { from: 0, to: 2 })));
}

#[test]
fn edit_file_on_the_attached_file_is_an_editor_edit() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let result = call("edit-file", json!({"path": "$/docs/notes.md", "old_string": "world", "new_string": "everyone"}));
    assert!(result.starts_with("edited docs/notes.md --- rev 7 → 8; the changed lines now:\n     2\tHello, everyone\nnow 2 lines, sha="), "{result}");
    let e = shared.lock().unwrap();
    assert_eq!(e.text, "# My notes\nHello, everyone\n");
    assert_eq!(kinds(&shared_of(&e)), ["editor-refresh", "editor-edit"]);
}

/// a copy of the editor's record, for `kinds`
fn shared_of(e: &Editor) -> Shared {
    Arc::new(Mutex::new(Editor { text: e.text.clone(), rev: e.rev, selection: e.selection, got: e.got.clone() }))
}

#[test]
fn edit_file_with_several_edits_is_one_editor_edit() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let result = call("edit-file", json!({"path": "docs/notes.md",
                                          "edits": [{"old_string": "My", "new_string": "Our"}, {"old_string": "world", "new_string": "all"}]}));
    assert!(result.starts_with("edited docs/notes.md --- rev 7 → 8"), "{result}");
    assert_eq!(shared.lock().unwrap().text, "# Our notes\nHello, all\n");
}

#[test]
fn write_file_on_the_attached_file_replaces_or_appends_through_the_editor() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let result = call("write-file", json!({"path": "docs/notes.md", "content": "new\n"}));
    assert!(result.starts_with("edited docs/notes.md --- rev 7 → 8"), "{result}");
    assert_eq!(shared.lock().unwrap().text, "new\n");
    call("write-file", json!({"path": "docs/notes.md", "content": "more\n", "append": true}));
    assert_eq!(shared.lock().unwrap().text, "new\nmore\n");
}

#[test]
fn a_failed_edit_file_through_the_editor_says_why() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let result = call("edit-file", json!({"path": "docs/notes.md", "old_string": "absent", "new_string": "x"}));
    assert!(result.contains("old_string isn't in the text"), "{result}");
    assert_eq!(shared.lock().unwrap().text, "# My notes\nHello, world\n");
}

#[test]
fn a_stale_expected_sha_on_the_attached_file_is_refused_and_a_right_one_chains() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let sha = |t: &str| microprotocol_sandbox::config_tiers::sha256_hex(t)[..12].to_string();
    let before = sha("# My notes\nHello, world\n");
    let stale = call("write-file", json!({"path": "docs/notes.md", "content": "gone\n", "expected_sha": "000000000000"}));
    assert_eq!(stale, format!("error: sha mismatch on 'docs/notes.md': file is currently sha={before}, you passed sha=000000000000 --- \
                               re-read the file with read-file, or take the sha from the latest write/edit receipt, then retry"));
    assert_eq!(kinds(&shared), ["editor-refresh"], "nothing but the read reached the editor");
    assert_eq!(shared.lock().unwrap().text, "# My notes\nHello, world\n");
    let first = call("write-file", json!({"path": "docs/notes.md", "content": "one\n", "expected_sha": before}));
    let after = sha("one\n");
    assert!(first.ends_with(&format!("\nnow 1 lines, sha={after}")), "{first}");
    let second = call("edit-file", json!({"path": "docs/notes.md", "old_string": "one", "new_string": "two", "expected_sha": after}));
    assert!(second.ends_with(&format!("sha={}", sha("two\n"))), "{second}");
}

#[test]
fn a_read_of_text_not_yet_known_says_so_and_a_cursor_and_a_page_are_shown() {
    forget_text();
    assert_eq!(shown(1, 10), "error: the editor sent no text");
    known(|k| {
        k.text = Some(Text { rev: 3, path: "a.md".into(), text: "one\ntwo\nthree\n".into() });
        k.state = Some((State::ReadOnly, json!({"message": "locked by git"})));
        k.selection = Some((3, Span { from: 4, to: 4 }));
    });
    assert_eq!(shown(1, 2), "a.md --- rev 3, read-only (locked by git), 3 lines\nthe human's cursor: 2:1\n     1\tone\n     2\ttwo\n\
                             [showing lines 1-2 of 3 --- call again with offset=3]");
    known(|k| k.selection = Some((2, Span { from: 0, to: 3 })));
    assert!(!shown(1, 10).contains("selection"), "a selection of an older revision is not shown");
    assert_eq!(at("one\n", 99), "@99");
    forget_text();
}

#[test]
fn every_state_has_its_word() {
    let words: Vec<&str> = [State::Ok, State::Missing, State::Refused, State::ReadOnly, State::NotText, State::TooLarge,
                            State::Merging, State::SaveFailed, State::Error].into_iter().map(state_word).collect();
    assert_eq!(words, ["ok", "missing", "refused", "read-only", "not text", "too large", "merging", "save failed", "error"]);
}

#[test]
fn a_change_badly_given_says_what_it_lacks() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    call("editor-read", json!({}));
    for (change, said) in [(json!({"old_string": "My"}), "change #1 has old_string but no new_string"),
                           (json!({"old_string": "", "new_string": "x"}), "change #1's old_string is empty"),
                           (json!({"from": 1}), "change #1 needs old_string and new_string"),
                           (json!({"from": 500, "to": 600, "text": "x"}), "error: ")] {
        let result = call("editor-edit", json!({"base_rev": 7, "changes": [change]}));
        assert!(result.contains(said), "{said}: {result}");
    }
    let by_offset = call("editor-edit", json!({"base_rev": 7, "changes": [{"from": 2, "to": 4, "text": "Your"}]}));
    assert!(by_offset.starts_with("edited docs/notes.md --- rev 7 → 8"), "{by_offset}");
    assert_eq!(shared.lock().unwrap().text, "# Your notes\nHello, world\n");
    assert_eq!(kinds(&shared), ["editor-refresh", "editor-edit"], "only the good change was sent");
}

#[test]
fn changes_may_come_as_json_text_and_a_long_run_of_changed_lines_is_cut_short() {
    let _f = fx(View::Editor);
    let shared = editor_view();
    let many: String = (1..=50).map(|n| format!("l{n}\n")).collect();
    shared.lock().unwrap().text = many.clone();
    call("editor-read", json!({}));
    let bad = call("editor-edit", json!({"base_rev": 7, "changes": "not json"}));
    assert!(bad.starts_with("error: `changes` must be a non-empty array"), "{bad}");
    let empty = call("editor-edit", json!({"base_rev": 7, "changes": "[]"}));
    assert!(empty.starts_with("error: `changes` must be a non-empty array"), "{empty}");
    let as_text = json!([{"old_string": "l1\n", "new_string": "one\n"}]).to_string();
    let small = call("editor-edit", json!({"base_rev": 7, "changes": as_text}));
    assert!(small.starts_with("edited docs/notes.md --- rev 7 → 8") && small.contains("     1\tone"), "{small}");
    let all = json!([{"from": 0, "to": editor::utf16_len(&shared.lock().unwrap().text), "text": many.replace('l', "L")}]);
    let long = call("editor-edit", json!({"base_rev": 8, "changes": all}));
    assert!(long.contains("     1\tL1") && long.contains("    40\tL40") && !long.contains("    41\tL41"), "{long}");
    assert!(long.ends_with("[11 more changed lines: editor-read shows them]"), "{long}");
}

#[test]
fn an_edit_the_editor_will_not_take_says_why() {
    let _f = fx(View::Editor);
    let state = Arc::new(Mutex::new(Editor { text: "a\n".into(), rev: 1, selection: None, got: Vec::new() }));
    let view = Arc::clone(&state);
    test_view::set(move |input| match input {
        Input::Edit { tag, base_rev, .. } if *base_rev == 1 => {
            vec![frame(json!({"type": "editor-edit-refused", "reason": "not-editable", "base_rev": 1, "rev": 1, "tag": tag}))]
        }
        other => answer(&mut view.lock().unwrap(), other),
    });
    let refused = call("editor-edit", json!({"base_rev": 1, "changes": [{"old_string": "a", "new_string": "b"}]}));
    assert!(refused.starts_with("error: the editor refused the edit: the file can't be edited now"), "{refused}");
    assert!(refused.ends_with("nothing was changed"), "{refused}");
}

#[test]
fn every_refusal_has_its_word() {
    let words: Vec<&str> = [Refusal::Stale, Refusal::Invalid, Refusal::NotEditable, Refusal::Error].into_iter().map(refusal_word).collect();
    assert_eq!(words, ["stale", "a change falls outside the text", "the file can't be edited now", "an error"]);
}
