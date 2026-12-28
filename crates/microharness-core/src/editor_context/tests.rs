use microprotocol::ui_events::{GateReply, TextPosition, EDITOR_CONTEXT_TEXT_CAP};

use super::*;

fn at(line: u32, column: u32) -> TextPosition {
    TextPosition { line, column }
}

fn selected(text: &str) -> EditorContext {
    EditorContext {
        path: "Sources/App/EditorViews.swift".into(),
        selection: Some(TextSelection { from: at(42, 5), to: at(48, 20) }),
        cursor: Some(at(48, 20)),
        text: Some(text.into()),
        also_open: vec!["docs/README.md".into(), "Package.swift".into()],
        ..EditorContext::default()
    }
}

#[test]
fn a_selection_shows_its_range_and_text_then_the_other_open_editors() {
    assert_eq!(lines(&selected("the selected text")),
               "[editor: $/Sources/App/EditorViews.swift, lines 42–48 (42:5–48:20) selected:\n«the selected text»]\n\
                [also open: $/docs/README.md, $/Package.swift]");
    let one = EditorContext { selection: Some(TextSelection { from: at(7, 1), to: at(7, 9) }), also_open: vec![], ..selected("fn main") };
    assert_eq!(lines(&one), "[editor: $/Sources/App/EditorViews.swift, line 7 (7:1–7:9) selected:\n«fn main»]");
    let no_text = EditorContext { text: None, also_open: vec![], ..selected("") };
    assert_eq!(lines(&no_text), "[editor: $/Sources/App/EditorViews.swift, lines 42–48 (42:5–48:20) selected]");
}

#[test]
fn the_cursor_alone_a_viewer_and_a_bare_path() {
    let cursor = EditorContext { path: "src/editor.rs".into(), cursor: Some(at(120, 1)), ..EditorContext::default() };
    assert_eq!(lines(&cursor), "[editor: $/src/editor.rs, cursor at 120:1]");
    let viewer = EditorContext { kind: ContextKind::Viewer, path: "./docs/c1.svg".into(), ..EditorContext::default() };
    assert_eq!(lines(&viewer), "[viewer: $/docs/c1.svg]");
    let bare = EditorContext { path: "/elsewhere/x\n.md".into(), ..EditorContext::default() };
    assert_eq!(lines(&bare), "[editor: /elsewhere/x .md]");
}

#[test]
fn past_the_cap_the_text_is_left_out_and_its_lines_counted_and_it_is_taken_once() {
    let long = "x\n".repeat(EDITOR_CONTEXT_TEXT_CAP); // over the cap: a front end that did not cap it
    arrived(Some(EditorContext { also_open: vec![], ..selected(&long) }));
    assert_eq!(take_lines().unwrap(),
               format!("[editor: $/Sources/App/EditorViews.swift, lines 42–48 (42:5–48:20) selected (text not included: {} lines)]",
                       EDITOR_CONTEXT_TEXT_CAP));
    assert_eq!(take_lines(), None);
}

#[test]
fn a_prompt_line_s_context_is_held_and_the_next_line_replaces_it() {
    let reply = GateReply::Line { text: "make this uppercase".into(), editor_context: Some(selected("abc")), shell: None, origin: None,
                                 reminder: None, by: None, mail_ids: Vec::new() };
    assert!(matches!(crate::ui::jsonl::prompted_from_wire(reply), Ok(microharness_events::gates::Prompted::Line(t)) if t == "make this uppercase"));
    let _ = crate::ui::jsonl::prompted_from_wire(GateReply::Line { text: "/help".into(), editor_context: None, shell: None, origin: None,
                                                                   reminder: None, by: None, mail_ids: Vec::new() });
    assert_eq!(take_lines(), None);
    let _ = crate::ui::jsonl::prompted_from_wire(GateReply::Line { text: "this".into(), editor_context: Some(selected("abc")), shell: None,
                                                                   origin: None, reminder: None, by: None, mail_ids: Vec::new() });
    assert_eq!(take_lines(), Some(lines(&selected("abc"))));
}
