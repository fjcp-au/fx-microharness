//! A call to an MCP tool: the gate (who is asked), and the result as the
//! model sees it. The toolbox is `mcp::tests`' capture.

use std::sync::{Arc, Mutex};

use base64::Engine;
use serde_json::json;

use super::*;
use crate::mcp::tests::{answer_with, sent, session, tools_line, CREDS, SERVERS};
use crate::tools::{hooks, transfer_dir};

fn result(content: Vec<McpContent>, is_error: bool, aborted: bool, truncated: bool) -> McpUp {
    McpUp::McpResult { id: 1, content, is_error, aborted, truncated, saved: None }
}

fn saved(path: &str, bytes: u64) -> mcp_proto::McpSaved {
    mcp_proto::McpSaved { path: path.into(), bytes, lines: 3, files: Vec::new() }
}

fn text(t: &str) -> McpContent {
    McpContent::Text { text: t.into() }
}

fn png_b64() -> String {
    base64::engine::general_purpose::STANDARD.encode([0x89, b'P', b'N', b'G'])
}

/// the human at the gate: answers `approved`, and records what it was shown
fn human(approved: bool, comment: &str) -> Arc<Mutex<Vec<(String, String)>>> {
    let shown = Arc::new(Mutex::new(Vec::new()));
    let seen = shown.clone();
    let comment = comment.to_string();
    *hooks::GATE.lock().unwrap() = Some(Box::new(move |command, detail| {
        seen.lock().unwrap().push((command.to_string(), detail.to_string()));
        Ok((approved, comment.clone()))
    }));
    shown
}

// --- the result -------------------------------------------------------------------------------

#[test]
fn text_parts_join_by_newline() {
    let out = output_of(result(vec![text("one"), text("two")], false, false, false)).unwrap();
    assert_eq!(out, ToolOutput::Text("one\ntwo".into()));
}

#[test]
fn an_error_result_says_so() {
    let out = output_of(result(vec![text("no such issue")], true, false, false)).unwrap();
    assert_eq!(out.text(), "error: no such issue");
}

#[test]
fn an_empty_result_is_not_silence() {
    let out = output_of(result(Vec::new(), false, false, false)).unwrap();
    assert_eq!(out.text(), "(the tool returned no output)");
}

#[test]
fn a_cut_result_says_it_was_cut() {
    let out = output_of(result(vec![text("start")], false, false, true)).unwrap().text();
    assert!(out.starts_with("start\n[") && out.contains("cut"), "{out}");
}

#[test]
fn a_cancelled_call_is_an_interruption() {
    assert_eq!(output_of(result(Vec::new(), false, true, false)), Err(Interrupted));
}

#[test]
fn a_line_that_is_not_a_result_is_an_error_not_a_panic() {
    let out = output_of(McpUp::Unknown).unwrap().text();
    assert!(out.starts_with("error:"), "{out}");
}

#[test]
fn content_of_a_kind_it_cannot_show_is_named() {
    let out = output_of(result(vec![text("a"), McpContent::Unknown], false, false, false)).unwrap().text();
    assert!(out.starts_with("a\n") && out.contains("not shown"), "{out}");
}

#[test]
fn an_image_is_attached_from_the_transfer_dir() {
    let _s = session(SERVERS, CREDS);
    std::fs::create_dir_all(transfer_dir()).unwrap();
    let image = McpContent::Image { data: png_b64(), mime_type: "image/png".into() };
    let ToolOutput::Attached { text, names } = output_of(result(vec![image], false, false, false)).unwrap() else { panic!("not attached") };
    assert_eq!(text, "(the tool returned an image)");
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("mcp-") && names[0].ends_with(".png"), "{names:?}");
    assert_eq!(std::fs::read(transfer_dir().join(&names[0])).unwrap(), [0x89, b'P', b'N', b'G']);
}

#[test]
fn an_image_of_a_type_the_model_cannot_be_shown_is_named_in_text() {
    let _s = session(SERVERS, CREDS);
    std::fs::create_dir_all(transfer_dir()).unwrap();
    for (data, mime) in [(png_b64(), "image/svg+xml"), ("!!not base64!!".to_string(), "image/png")] {
        let image = McpContent::Image { data, mime_type: mime.into() };
        let out = output_of(result(vec![image], false, false, false)).unwrap();
        assert!(matches!(out, ToolOutput::Text(_)), "{out:?}");
        assert!(out.clone().text().contains("not shown"));
    }
}

// --- save_to ----------------------------------------------------------------------------------

#[test]
fn a_saved_result_passes_the_toolbox_s_note_through() {
    let up = McpUp::McpResult { id: 1, content: vec![text("saved to tmp/a.txt: 9 bytes\nfirst line")], is_error: false, aborted: false,
                                truncated: false, saved: Some(saved("tmp/a.txt", 9)) };
    assert_eq!(output_of(up).unwrap().text(), "saved to tmp/a.txt: 9 bytes\nfirst line");
}

#[test]
fn a_saved_result_with_no_note_gets_one_and_is_noted_for_the_audit() {
    let up = McpUp::McpResult { id: 1, content: Vec::new(), is_error: false, aborted: false, truncated: false,
                                saved: Some(saved("tmp/b.txt", 12)) };
    assert_eq!(output_of(up).unwrap().text(), "saved to tmp/b.txt: 12 bytes, 3 lines");
    assert_eq!(crate::audit::take_saved(), Some(("tmp/b.txt".to_string(), 12)));
    assert_eq!(crate::audit::take_saved(), None, "taken once");
}

#[test]
fn a_call_with_save_to_sends_it_beside_the_arguments() {
    let _s = session(SERVERS, CREDS);
    let toolbox = answer_with(json!({"content": [{"type": "text", "text": "saved"}], "saved": {"path": "tmp/c", "bytes": 1, "lines": 1}}));
    let out = run("github", "get_issue", json!({"number": 7, "save_to": "$(tmp)/"}).as_object().unwrap()).unwrap();
    let line = toolbox.join().unwrap();
    assert_eq!(out.text(), "saved");
    assert_eq!(line["save_to"], "$(tmp)/");
    assert_eq!(line["arguments"], json!({"number": 7}));
    crate::audit::take_saved();
}

#[test]
fn a_save_to_that_is_not_a_path_runs_nothing() {
    let _s = session(SERVERS, CREDS);
    let shown = human(true, "");
    let out = run("local", "anything", json!({"save_to": 3}).as_object().unwrap()).unwrap().text();
    assert!(out.starts_with("error: nothing ran") && out.contains("save_to"), "{out}");
    assert!(shown.lock().unwrap().is_empty(), "refused before the gate");
    assert!(sent().iter().all(|l| l["type"] != "mcp_call"));
}

// --- the gate ---------------------------------------------------------------------------------

#[test]
fn a_stdio_server_in_the_sandbox_asks_nothing() {
    let _s = session(SERVERS, CREDS);
    let shown = human(false, "");
    let toolbox = answer_with(json!({"content": [{"type": "text", "text": "ok"}]}));
    let out = run("github", "get_issue", json!({"number": 7}).as_object().unwrap()).unwrap();
    toolbox.join().unwrap();
    assert_eq!(out.text(), "ok");
    assert!(shown.lock().unwrap().is_empty(), "no prompt");
}

#[test]
fn an_http_server_asks_per_call_and_shows_the_arguments_and_hints() {
    let _s = session(SERVERS, CREDS);
    crate::mcp::handle(&tools_line("docs", &["search"]));
    let shown = human(true, "");
    let toolbox = answer_with(json!({"content": [{"type": "text", "text": "found"}]}));
    let out = run("docs", "search", json!({"q": "héllo"}).as_object().unwrap()).unwrap();
    toolbox.join().unwrap();
    assert_eq!(out.text(), "found");
    let shown = shown.lock().unwrap();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].0.contains("docs") && shown[0].0.contains("search"), "{shown:?}");
    assert!(shown[0].1.contains("héllo"), "the arguments, not escaped: {shown:?}");
    assert!(shown[0].1.contains("readOnlyHint=true") && shown[0].1.contains("unverified"), "{shown:?}");
}

#[test]
fn a_declined_call_is_never_sent() {
    let _s = session(SERVERS, CREDS);
    let shown = human(false, "not now");
    let out = run("local", "anything", &Map::new()).unwrap();
    assert_eq!(out.text(), "user declined to run this call: not now");
    assert_eq!(shown.lock().unwrap().len(), 1, "a host-run server asks");
    assert!(sent().iter().all(|l| l["type"] != "mcp_call"), "{:?}", sent());
}

#[test]
fn a_gate_cut_short_by_ctrl_c_ends_the_call() {
    let _s = session(SERVERS, CREDS);
    *hooks::GATE.lock().unwrap() = Some(Box::new(|_, _| Err(Interrupted)));
    assert_eq!(run("docs", "search", &Map::new()), Err(Interrupted));
    assert!(sent().iter().all(|l| l["type"] != "mcp_call"));
}
