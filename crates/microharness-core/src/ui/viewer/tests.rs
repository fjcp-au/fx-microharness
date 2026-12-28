//! `/file-view` and `/file-edit`: the path checks, the editor's
//! text checks, the refusal without a harness that starts them, the events a
//! harness reads, and the note on a write to a file open in an editor.

use std::path::PathBuf;
use std::sync::MutexGuard;


use super::*;
use crate::conversation;

/// a frozen microspace in a temp dir with a current conversation, events recorded
struct Space {
    _lock: MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Space {
    fn new() -> Self {
        let lock = microprotocol_testkit::serial();
        let dir = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(dir.path()).unwrap();
        let root = top.join("space");
        std::fs::create_dir_all(root.join(".microspace/convos")).unwrap();
        std::fs::create_dir_all(root.join("docs/images")).unwrap();
        std::fs::write(root.join("docs/images/concepts.svg"), "<svg/>").unwrap();
        std::fs::write(root.join("README.md"), "# hi\n").unwrap();
        let outside = top.join("secret.txt");
        std::fs::write(&outside, "no").unwrap();
        microprotocol_util::freeze_microspace(Some(&root.display().to_string()));
        let current = root.join(".microspace/convos/2026-11-10-010203+1100");
        std::fs::create_dir_all(&current).unwrap();
        conversation::set_current_path(current);
        reset();
        events::test_record_on();
        Space { _lock: lock, _dir: dir, root, outside }
    }

    fn under_a_harness_with(self, features: &[&str]) -> Self {
        heard(Request::Harness { features: features.iter().map(|f| f.to_string()).collect(), version: "0.17.0".into(),
                                 fenced_links: vec![] });
        self
    }

    fn under_a_viewer_harness(self) -> Self {
        self.under_a_harness_with(&[HARNESS_FEATURE_VIEWER])
    }

    fn under_an_editor_harness(self) -> Self {
        self.under_a_harness_with(&[HARNESS_FEATURE_VIEWER, HARNESS_FEATURE_EDITOR])
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        events::test_record_off();
        reset();
        conversation::reset();
    }
}

/// run `/file-view arg` or `/file-edit arg`: what it printed, and the `open-file-<kind>` events it sent
fn run_kind(kind: Kind, arg: &str) -> (String, Vec<String>) {
    let before = events::test_recorded().len();
    let ((), printed) = events::intercept(|| open(kind, arg));
    let wanted = format!(r#""type":"{}""#, kind.event_type());
    let sent = events::test_recorded()[before..].iter().filter(|l| l.contains(&wanted)).cloned().collect();
    (printed.trim().to_string(), sent)
}

fn run(arg: &str) -> (String, Vec<String>) {
    run_kind(Kind::Viewer, arg)
}

fn edit(arg: &str) -> (String, Vec<String>) {
    run_kind(Kind::Editor, arg)
}

fn event(path: &str) -> Vec<String> {
    vec![format!(r#"{{"type":"open-file-viewer","path":"{path}"}}"#)]
}

fn editor_event(path: &str) -> Vec<String> {
    vec![format!(r#"{{"type":"open-file-editor","path":"{path}"}}"#)]
}

#[test]
fn window_opens_it_in_a_new_window_under_a_harness_that_can() {
    let _s = Space::new().under_a_harness_with(&[HARNESS_FEATURE_VIEWER, HARNESS_FEATURE_VIEWER_WINDOW]);
    let (printed, sent) = run("--window docs/images/concepts.svg");
    // the transcript's line keeps its words: both scopes find the path by them
    assert_eq!(printed, "Opened a viewer: docs/images/concepts.svg");
    assert_eq!(sent, vec![r#"{"type":"open-file-viewer","path":"docs/images/concepts.svg","window":true}"#.to_string()]);
    // without it, beside the transcript: the line as before, with no `window`
    assert_eq!(run("docs/images/concepts.svg").1, event("docs/images/concepts.svg"));
}

#[test]
fn window_is_refused_under_a_harness_without_viewer_window() {
    let _s = Space::new().under_a_viewer_harness();
    let (printed, sent) = run("--window docs/images/concepts.svg");
    assert!(printed.contains(NO_WINDOW) && sent.is_empty(), "{printed}");
    // a bare --window is the usage, as a bare /file-view is
    assert!(run("--window").0.starts_with("usage: /file-view [--window] <path>"));
}

#[test]
fn window_and_path_reads_only_a_leading_window_word() {
    assert_eq!(window_and_path("  --window   docs/a.svg "), (true, "docs/a.svg"));
    assert_eq!(window_and_path("docs/a.svg"), (false, "docs/a.svg"));
    assert_eq!(window_and_path("--windows"), (false, "--windows"));
    assert_eq!(window_and_path("docs/--window"), (false, "docs/--window"));
}

#[test]
fn an_editor_takes_no_window_word() {
    let _s = Space::new().under_a_harness_with(&[HARNESS_FEATURE_VIEWER, HARNESS_FEATURE_EDITOR, HARNESS_FEATURE_VIEWER_WINDOW]);
    let (printed, sent) = edit("--window README.md");
    assert!(printed.contains("no such file: --window README.md") && sent.is_empty(), "{printed}");
}

#[test]
fn it_opens_a_file_relative_to_the_microspace_root() {
    let _s = Space::new().under_a_viewer_harness();
    let (printed, sent) = run("docs/images/concepts.svg");
    assert_eq!(printed, "Opened a viewer: docs/images/concepts.svg");
    assert_eq!(sent, event("docs/images/concepts.svg"));
}

#[test]
fn a_relative_path_is_relative_to_the_working_directory() {
    let _s = Space::new().under_a_viewer_harness();
    crate::workdir::store("docs");
    assert_eq!(run("images/concepts.svg").1, event("docs/images/concepts.svg"));
    assert_eq!(run("../README.md").1, event("README.md")); // no `..` parts on the wire
    assert_eq!(run("./images/../images/concepts.svg").1, event("docs/images/concepts.svg"));
    let (printed, sent) = run("docs/images/concepts.svg"); // not relative to the root any more
    assert!(printed.contains("no such file: docs/images/concepts.svg") && sent.is_empty(), "{printed}");
}

#[test]
fn absolute_and_root_paths_inside_the_microspace_open() {
    let s = Space::new().under_a_viewer_harness();
    crate::workdir::store("docs");
    assert_eq!(run(&s.root.join("README.md").display().to_string()).1, event("README.md"));
    assert_eq!(run("$/docs/images/concepts.svg").1, event("docs/images/concepts.svg"));
    assert_eq!(run("  images/concepts.svg  ").1, event("docs/images/concepts.svg"));
}

#[test]
fn the_long_forms_expand_and_an_unknown_root_is_the_error() {
    let s = Space::new().under_an_editor_harness();
    std::fs::write(s.root.join(".microspace/AGENTS.md"), "# agents\n").unwrap();
    // a macrospace around the microspace: its files expand, and are outside the microspace
    let top = s.root.parent().unwrap();
    std::fs::create_dir_all(top.join(".macrospace")).unwrap();
    std::fs::create_dir_all(top.join("docs")).unwrap();
    std::fs::write(top.join("docs/x.md"), "x").unwrap();
    let (printed, sent) = run("$(macrospace)/docs/x.md");
    assert!(printed.contains("$(macrospace)/docs/x.md is outside the microspace") && sent.is_empty(), "{printed}");
    assert_eq!(run("$(microspace)/docs/images/concepts.svg").1, event("docs/images/concepts.svg"));
    assert_eq!(edit("$(microspace-config)/AGENTS.md").1, editor_event(".microspace/AGENTS.md"));
    for (arg, why) in [("$(microspce)/README.md", "unknown root $(microspce) (did you mean $(microspace)?)"),
                       ("$(nowhere", "unterminated '$('"),
                       ("$$/AGENTS.md", "$$/")] {
        let (printed, sent) = run(arg);
        assert!(printed.starts_with("[ERROR: /file-view: ") && printed.contains(why) && sent.is_empty(), "{printed}");
        let (printed, sent) = edit(arg);
        assert!(printed.starts_with("[ERROR: /file-edit: ") && printed.contains(why) && sent.is_empty(), "{printed}");
    }
}

#[test]
fn a_path_with_spaces_opens() {
    let s = Space::new().under_a_viewer_harness();
    std::fs::write(s.root.join("docs/my notes.md"), "x").unwrap();
    assert_eq!(run("docs/my notes.md").1, event("docs/my notes.md"));
}

#[test]
fn a_file_outside_the_microspace_is_refused() {
    let s = Space::new().under_an_editor_harness();
    for arg in [s.outside.display().to_string(), "../secret.txt".to_string()] {
        let (printed, sent) = run(&arg);
        assert!(printed.starts_with("[ERROR: /file-view: ") && printed.contains("is outside the microspace"), "{printed}");
        assert!(sent.is_empty());
        let (printed, sent) = edit(&arg);
        assert!(printed.starts_with("[ERROR: /file-edit: ") && printed.contains("is outside the microspace"), "{printed}");
        assert!(sent.is_empty());
    }
}

#[test]
fn an_undeclared_symlink_is_refused_with_the_line_that_would_declare_it() {
    let s = Space::new().under_a_viewer_harness();
    std::os::unix::fs::symlink(&s.outside, s.root.join("docs/link.txt")).unwrap();
    let (printed, sent) = run("docs/link.txt");
    assert!(printed.contains("is a link to") && printed.contains("under [toolbox.links]") && sent.is_empty(), "{printed}");
}

#[test]
fn a_missing_file_and_a_directory_are_refused() {
    let _s = Space::new().under_an_editor_harness();
    let (printed, sent) = run("docs/nope.svg");
    assert!(printed.starts_with("[ERROR: /file-view: no such file: docs/nope.svg") && sent.is_empty(), "{printed}");
    let (printed, sent) = run("docs/images");
    assert!(printed.contains("docs/images is a directory") && sent.is_empty(), "{printed}");
    let (printed, sent) = run(".");
    assert!(printed.contains("is a directory") && sent.is_empty(), "{printed}");
    let (printed, sent) = edit("docs/nope.md");
    assert!(printed.starts_with("[ERROR: /file-edit: no such file: docs/nope.md") && sent.is_empty(), "{printed}");
    let (printed, sent) = edit("docs");
    assert!(printed.contains("docs is a directory --- an editor opens one file") && sent.is_empty(), "{printed}");
}

#[test]
fn bare_it_shows_its_usage() {
    let _s = Space::new().under_an_editor_harness();
    let (printed, sent) = run("  ");
    assert!(printed.starts_with("usage: /file-view [--window] <path>") && sent.is_empty(), "{printed}");
    let (printed, sent) = edit("");
    assert!(printed.starts_with("usage: /file-edit <path>") && sent.is_empty(), "{printed}");
}

#[test]
fn without_a_harness_it_is_refused() {
    let _s = Space::new();
    let (printed, sent) = run("README.md");
    assert!(printed.starts_with("[ERROR: /file-view: viewers need the macro harness") && sent.is_empty(), "{printed}");
    let (printed, sent) = edit("README.md");
    assert!(printed.starts_with("[ERROR: /file-edit: editors need the macro harness") && sent.is_empty(), "{printed}");
}

#[test]
fn under_a_harness_without_the_kind_it_is_refused() {
    let _s = Space::new().under_a_harness_with(&["something-else"]);
    let (printed, sent) = run("README.md");
    assert!(printed.contains("has no viewers") && sent.is_empty(), "{printed}");
    reset();
    heard(Request::Harness { features: vec![HARNESS_FEATURE_VIEWER.into()], version: String::new(), fenced_links: vec![] });
    let (printed, sent) = edit("README.md"); // a viewer harness that has no editors
    assert!(printed.contains("has no editors") && sent.is_empty(), "{printed}");
    assert_eq!(run("README.md").1, event("README.md"));
}

#[test]
fn the_harness_line_is_heard_through_the_inbound_requests() {
    let _s = Space::new();
    let line: Request = serde_json::from_str(r#"{"type":"harness","features":["viewer","editor"],"version":"0.17.0"}"#).unwrap();
    conversation::replay::answer(line);
    assert_eq!(run("README.md").1, event("README.md"));
    assert_eq!(edit("README.md").1, editor_event("README.md"));
    reset(); // a new session is under no harness until told
    assert!(run("README.md").1.is_empty());
}

// --- editors ------------------------------------------------------------------------------

#[test]
fn an_editor_opens_a_text_file() {
    let _s = Space::new().under_an_editor_harness();
    crate::workdir::store("docs");
    let (printed, sent) = edit("../README.md");
    assert_eq!(printed, "Opened an editor: README.md");
    assert_eq!(sent, editor_event("README.md"));
    assert_eq!(edit("images/concepts.svg").1, editor_event("docs/images/concepts.svg")); // SVG is text
}

#[test]
fn an_editor_opens_an_empty_file_and_one_with_a_byte_order_mark() {
    let s = Space::new().under_an_editor_harness();
    std::fs::write(s.root.join("empty.txt"), "").unwrap();
    std::fs::write(s.root.join("bom.txt"), "\u{feff}hello\n").unwrap();
    assert_eq!(edit("empty.txt").1, editor_event("empty.txt"));
    assert_eq!(edit("bom.txt").1, editor_event("bom.txt"));
}

#[test]
fn an_editor_refuses_what_is_not_utf8_text_and_points_at_a_viewer() {
    let s = Space::new().under_an_editor_harness();
    std::fs::write(s.root.join("image.png"), [0x89, b'P', b'N', b'G', 0, 0, 0, 13]).unwrap();
    std::fs::write(s.root.join("latin1.txt"), [b'c', b'a', b'f', 0xe9]).unwrap();
    for name in ["image.png", "latin1.txt"] {
        let (printed, sent) = edit(name);
        assert!(printed.starts_with("[ERROR: /file-edit: ") && printed.contains("is not UTF-8 text")
                && printed.contains("/file-view shows it") && sent.is_empty(), "{printed}");
        assert_eq!(run(name).1, event(name)); // a viewer still shows it
    }
}

#[test]
fn an_editor_refuses_a_file_over_5_mb() {
    let s = Space::new().under_an_editor_harness();
    std::fs::write(s.root.join("big.txt"), "a".repeat(EDITOR_MAX_BYTES as usize)).unwrap();
    assert_eq!(edit("big.txt").1, editor_event("big.txt"));
    std::fs::write(s.root.join("bigger.txt"), "a".repeat(EDITOR_MAX_BYTES as usize + 1)).unwrap();
    let (printed, sent) = edit("bigger.txt");
    assert!(printed.contains("over an editor's 5 MB") && printed.contains("/file-view shows it") && sent.is_empty(),
            "{printed}");
}

fn args(path: &str) -> Map<String, Value> {
    json!({"path": path}).as_object().unwrap().clone()
}

#[test]
fn a_write_to_a_file_open_in_an_editor_gets_the_note_and_no_other_does() {
    let s = Space::new().under_an_editor_harness();
    std::fs::write(s.root.join("docs/other.md"), "x").unwrap();
    let written = "wrote README.md (updated): now 1 lines\n".to_string();
    // no editors open: nothing
    assert_eq!(editor_note("write-file", &args("README.md"), written.clone()), written);
    let line: Request = serde_json::from_str(r#"{"type":"editors","paths":["README.md"]}"#).unwrap();
    conversation::replay::answer(line);
    for tool in ["write-file", "edit-file", "edit-file-unsandboxed", "write-file-unsandboxed"] {
        assert_eq!(editor_note(tool, &args("README.md"), written.clone()),
                   format!("wrote README.md (updated): now 1 lines\n{EDITOR_NOTE}"), "{tool}");
    }
    crate::workdir::store("docs");
    assert!(editor_note("edit-file", &args("../README.md"), written.clone()).ends_with(EDITOR_NOTE)); // the same file
    assert!(editor_note("edit-file", &args(&s.root.join("README.md").display().to_string()), written.clone())
        .ends_with(EDITOR_NOTE));
    // another file, another tool, a file that is not there: nothing
    assert_eq!(editor_note("edit-file", &args("other.md"), written.clone()), written);
    assert_eq!(editor_note("read-file", &args("../README.md"), written.clone()), written);
    assert_eq!(editor_note("edit-file", &args("nope.md"), written.clone()), written);
    // the editor closed: nothing
    conversation::replay::answer(serde_json::from_str(r#"{"type":"editors","paths":[]}"#).unwrap());
    assert_eq!(editor_note("edit-file", &args("../README.md"), written.clone()), written);
}

#[test]
fn a_new_session_has_no_editors_open() {
    let _s = Space::new().under_an_editor_harness();
    editors_open(vec!["README.md".into()]);
    assert!(editor_note("write-file", &args("README.md"), String::new()).ends_with(EDITOR_NOTE));
    reset();
    assert_eq!(editor_note("write-file", &args("README.md"), String::new()), "");
}
