//! File mode: its path, its tools in each view, `about` on start and on a
//! move from either side, the toolbox's flags, and the prompt's section.
//! A fake toolbox (`tools::tests::ctx`) stands in for fx-microtoolbox.

use std::path::{Path, PathBuf};

use microprotocol::file_session::{About, View};
use serde_json::{json, Map, Value};

use super::*;
use crate::cores::Session;
use crate::tools::dispatch;
use crate::tools::tests::{ctx, Ctx};
use crate::workdir::start_at_home;

/// a test in file mode: the context, a conversation dir, and file mode off
/// again on drop
pub(crate) struct Fx {
    pub ctx: Ctx,
    pub conversation: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        reset_for_tests();
        view::test_view::clear();
    }
}

pub(crate) fn root() -> PathBuf {
    PathBuf::from(microprotocol_util::locations::microspace_root())
}

/// a microspace with `docs/notes.md`, a conversation, and file mode on for it, as launched with `--file` and `--view`
pub(crate) fn fx(view: View) -> Fx {
    let ctx = ctx();
    std::fs::create_dir_all(root().join("docs")).unwrap();
    std::fs::write(root().join("docs/notes.md"), "# My notes\nHello, world\n").unwrap();
    let conversation = conversation::agents_dir().join("2026-11-14-090000+1100");
    std::fs::create_dir_all(&conversation).unwrap();
    conversation::set_current_path(conversation.clone());
    launch("docs/notes.md".into(), view);
    Fx { ctx, conversation }
}

fn names(tools: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = tools.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect();
    names.sort();
    names
}

fn about_in(conversation: &Path) -> About {
    let text = std::fs::read_to_string(conversation.join("meta.json")).unwrap();
    About::of_meta(&serde_json::from_str(&text).unwrap())
}

pub(crate) fn call(name: &str, args: Value) -> String {
    let Value::Object(args) = args else { panic!("args") };
    dispatch::run_tool(&mut Session::default(), name, &args).map(|o| o.text()).unwrap_or_else(|_| "failed".into())
}

#[test]
fn a_path_is_made_relative_to_the_root_or_refused() {
    let root = Path::new("/ms");
    assert_eq!(relative_path(root, "docs/notes.md"), Ok("docs/notes.md".into()));
    assert_eq!(relative_path(root, "./docs/notes.md"), Ok("docs/notes.md".into()));
    assert_eq!(relative_path(root, "$/docs/notes.md"), Ok("docs/notes.md".into()));
    assert_eq!(relative_path(root, "/ms/docs/notes.md"), Ok("docs/notes.md".into()));
    assert!(relative_path(root, "/elsewhere/notes.md").unwrap_err().contains("outside the microspace"));
    assert!(relative_path(root, "docs/../../x.md").is_err());
    assert!(relative_path(root, ".").is_err());
}

#[test]
fn the_view_flag_takes_editor_or_viewer() {
    assert_eq!(parse_view("editor"), Ok(View::Editor));
    assert_eq!(parse_view("viewer"), Ok(View::Viewer));
    assert!(parse_view("terminal").unwrap_err().contains("choose from 'editor', 'viewer'"));
}

#[test]
fn an_editor_session_offers_the_folder_session_s_tools_and_the_editor_s_own() {
    let _f = fx(View::Editor);
    let mut expected = folder_names();
    expected.extend(["editor-edit", "editor-read", "editor-select", "file-create", "file-duplicate", "file-list", "file-rename",
                     "file-search"].map(String::from));
    expected.sort();
    fx_again(View::Editor);
    assert_eq!(names(&dispatch::model_tools()), expected);
}

/// the folder session's tool names (file mode off)
fn folder_names() -> Vec<String> {
    reset_for_tests();
    names(&dispatch::model_tools())
}

/// file mode on again, after `folder_names`
fn fx_again(view: View) {
    launch("docs/notes.md".into(), view);
}

#[test]
fn a_viewer_session_offers_the_folder_session_s_tools_and_the_file_primitives() {
    let _f = fx(View::Viewer);
    let mut expected = folder_names();
    expected.extend(["file-create", "file-duplicate", "file-list", "file-rename", "file-search"].map(String::from));
    expected.sort();
    fx_again(View::Viewer);
    assert_eq!(names(&dispatch::model_tools()), expected);
    assert!(expected.contains(&"write-file".to_string()) && expected.contains(&"edit-file".to_string()));
}

#[test]
fn an_attached_agent_keeps_the_unsandboxed_only_tools_and_the_unsandboxed_parameter() {
    let has_unsandboxed = |tools: &[Value]| tools.iter().any(|t| {
        t["function"]["parameters"]["properties"].get(microprotocol_sandbox::scripts::UNSANDBOXED_PARAM).is_some()
    });
    for view in [View::Editor, View::Viewer] {
        let _f = fx(view);
        let folder = dispatch::model_tools();
        assert!(names(&folder).contains(&"render-web-page".to_string()) && has_unsandboxed(&folder));
        fx_again(view);
        let attached = dispatch::model_tools();
        assert!(names(&attached).contains(&"render-web-page".to_string()), "{:?}", names(&attached));
        assert!(has_unsandboxed(&attached));
        let out = call("read-file-unsandboxed", json!({"path": "docs/notes.md"}));
        assert!(!out.contains("file agent"), "the folder agent's refusal, if any: {out}");
    }
}

#[test]
fn file_list_and_file_search_run_sandboxed_under_their_own_banners() {
    let f = fx(View::Viewer);
    microharness_events::events::test_record_on();
    f.ctx.toolbox_ok("docs/\nREADME.md");
    assert_eq!(call("file-list", json!({})), "docs/\nREADME.md");
    let request = f.ctx.request();
    assert_eq!((request["tool"].as_str(), request["sandboxed"].as_bool()), (Some("file-list"), Some(true)));
    f.ctx.toolbox_ok("$/docs/notes.md:2: Hello, world");
    assert_eq!(call("file-search", json!({"pattern": "Hello", "path": "docs"})), "$/docs/notes.md:2: Hello, world");
    let request = f.ctx.request();
    assert_eq!((request["tool"].as_str(), request["sandboxed"].as_bool()), (Some("file-search"), Some(true)));
    let recorded = microharness_events::events::test_recorded().join("\n");
    microharness_events::events::test_record_off();
    assert!(recorded.contains("LIST FILES") && recorded.contains("SEARCH FILES") && recorded.contains("Hello in docs"),
            "{recorded}");
    reset_for_tests();
    assert!(call("file-list", json!({})).contains("needs a file attached"), "a folder agent with none has neither");
}

#[test]
fn a_folder_session_offers_no_file_primitives_and_they_never_have_twins() {
    let _c = ctx();
    let names = names(&dispatch::model_tools());
    // /file-view and /file-edit are slash commands, a folder agent's own: not file primitives
    let slash = |n: &str| ["file-view", "file-edit"].contains(&n);
    assert!(names.iter().all(|n| slash(n) || (!n.starts_with("file-") && !n.starts_with("editor-"))), "{names:?}");
    assert!(names.contains(&"read-file".to_string()) && !names.iter().any(|n| n.ends_with("-unsandboxed")), "no twins: {names:?}");
    assert!(call("file-create", json!({"path": "x.md", "content": ""})).contains("needs a file attached"));
    assert!(call("editor-read", json!({})).contains("no script tool named"), "no editor tools either");
}

#[test]
fn a_file_primitive_has_no_twin_and_is_no_script() {
    let f = fx(View::Editor);
    f.ctx.no_gate();
    let twin = call("file-create-unsandboxed", json!({"path": "x.md", "content": ""}));
    assert!(twin.starts_with("error: nothing ran --- 'file-create' has no unsandboxed form"), "{twin}");
    reset_for_tests();
    let twin = call("file-create-unsandboxed", json!({"path": "x.md", "content": ""}));
    assert!(twin.starts_with("error: nothing ran --- 'file-create' has no unsandboxed form"), "{twin}");
    assert!(call("file-create", json!({"path": "x.md", "content": ""})).contains("needs a file attached"));
    let runner = call("run-unsafe-script", json!({"name": "file-create", "arguments": {"path": "x.md", "content": ""}}));
    assert_eq!(runner, "error: file-create is an attached agent's own tool, never a script");
    assert!(!f.ctx.spawned());
}

#[test]
fn a_file_session_refuses_nothing_a_folder_session_allows() {
    let f = fx(View::Editor);
    f.ctx.toolbox_ok("fetched");
    assert_eq!(call("fetch-url", json!({"url": "https://x"})), "fetched");
    assert_eq!(f.ctx.request()["tool"], "fetch-url");
    f.ctx.toolbox_ok("wrote docs/other.md");
    assert_eq!(call("write-file", json!({"path": "docs/other.md", "content": "x"})), "wrote docs/other.md");
    assert_eq!(f.ctx.request()["tool"], "write-file", "other files are written as usual");
}

#[test]
fn a_viewer_session_writes_its_own_file_as_usual() {
    let f = fx(View::Viewer);
    f.ctx.toolbox_ok("wrote docs/notes.md");
    assert_eq!(call("write-file", json!({"path": "$/docs/notes.md", "content": "x"})), "wrote docs/notes.md");
    assert_eq!(f.ctx.request()["tool"], "write-file");
}

#[test]
fn the_toolbox_is_spawned_with_the_session_s_files() {
    let f = fx(View::Editor);
    f.ctx.toolbox_ok("# My notes");
    call("read-file", json!({"path": "docs/notes.md"}));
    let argv = f.ctx.argv();
    let at = argv.iter().position(|a| a == "--file").expect("--file");
    assert_eq!(argv[at + 1], "docs/notes.md");
    assert!(!argv.contains(&"--file-made".to_string()));
}

#[test]
fn a_file_primitive_runs_sandboxed_and_the_files_it_made_ride_the_next_spawn() {
    let f = fx(View::Editor);
    f.ctx.toolbox(&json!({"ok": true, "result": "created docs/summary.md",
                          "file_mode": {"file": "docs/notes.md", "made": ["docs/summary.md"]}}).to_string(), "", 0);
    assert_eq!(call("file-create", json!({"path": "docs/summary.md", "content": "x"})), "created docs/summary.md");
    let request = f.ctx.request();
    assert_eq!((request["tool"].as_str(), request["sandboxed"].as_bool()), (Some("file-create"), Some(true)));
    f.ctx.toolbox_ok("ok");
    call("read-file", json!({"path": "docs/summary.md"}));
    let argv = f.ctx.argv().join(" ");
    assert!(argv.contains("--file docs/notes.md --file-made docs/summary.md"), "{argv}");
}

#[test]
fn about_is_written_on_start_with_the_file_s_identity() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    let id = microprotocol::file_session::FileId::of(&root().join("docs/notes.md")).expect("the file has an ID");
    let About::File { path, file_id, orphaned, hash, candidates } = about_in(&f.conversation) else { panic!("a file conversation") };
    assert_eq!((path.as_str(), orphaned, candidates.len()), ("docs/notes.md", false, 0));
    assert!(file_id.expect("an ID").same_file(&id));
    let hash = hash.expect("a hash");
    assert!(hash.is_usable());
    assert_eq!((hash.size, hash.value.as_str()), (24, crate::pairing::hash_file(&root().join("docs/notes.md")).unwrap().value.as_str()));
    assert!(hash.at.contains('T'), "{}", hash.at);
}

#[test]
fn about_records_the_volume_where_the_platform_has_one() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    let About::File { file_id, .. } = about_in(&f.conversation) else { panic!("a file conversation") };
    let volume = file_id.expect("an ID").volume;
    assert_eq!(volume.is_some(), cfg!(target_os = "macos"), "{volume:?}");
    if let Some(volume) = volume {
        assert_eq!(volume.len(), 36, "{volume}");
    }
}

#[test]
fn a_rename_keeps_about_and_tells_the_harness() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    let feed = f.ctx.feed();
    std::fs::rename(root().join("docs/notes.md"), root().join("docs/meeting-notes.md")).unwrap(); // as the toolbox would
    f.ctx.toolbox(&json!({"ok": true, "result": "renamed docs/notes.md to docs/meeting-notes.md",
                          "file_mode": {"file": "docs/meeting-notes.md", "made": []},
                          "file_moved": {"from": "docs/notes.md", "to": "docs/meeting-notes.md"}}).to_string(), "", 0);
    let result = call("file-rename", json!({"path": "docs/notes.md", "to": "docs/meeting-notes.md"}));
    assert_eq!(result, "renamed docs/notes.md to docs/meeting-notes.md");
    assert_eq!(file().as_deref(), Some("docs/meeting-notes.md"));
    let About::File { path, file_id, .. } = about_in(&f.conversation) else { panic!("a file conversation") };
    assert_eq!(path, "docs/meeting-notes.md");
    let now = microprotocol::file_session::FileId::of(&root().join("docs/meeting-notes.md")).unwrap();
    assert!(file_id.unwrap().same_file(&now), "the same file");
    assert!(feed.lines().contains(&r#"{"type":"file-moved","from":"docs/notes.md","to":"docs/meeting-notes.md"}"#.to_string()),
            "{:?}", feed.lines());
    // the next spawn works on the new path
    f.ctx.toolbox_ok("ok");
    call("read-file", json!({"path": "docs/meeting-notes.md"}));
    assert!(f.ctx.argv().join(" ").contains("--file docs/meeting-notes.md"));
}

#[test]
fn the_agent_s_own_file_rename_to_another_directory_takes_the_working_directory_along() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    start_at_home(false);
    assert_eq!(crate::workdir::current(), "docs");
    std::fs::create_dir_all(root().join("archive")).unwrap();
    std::fs::rename(root().join("docs/notes.md"), root().join("archive/notes.md")).unwrap(); // as the toolbox would
    f.ctx.toolbox(&json!({"ok": true, "result": "renamed docs/notes.md to archive/notes.md",
                          "file_mode": {"file": "archive/notes.md", "made": []},
                          "file_moved": {"from": "docs/notes.md", "to": "archive/notes.md"}}).to_string(), "", 0);
    call("file-rename", json!({"path": "docs/notes.md", "to": "archive/notes.md"}));
    assert_eq!(file().as_deref(), Some("archive/notes.md"));
    assert_eq!(crate::workdir::current(), "archive", "the agent was in the file's old directory");
}

#[test]
fn a_move_found_at_launch_takes_the_working_directory_along_unless_the_agent_was_elsewhere() {
    let f = fx(View::Editor);
    std::fs::write(root().join("docs/notes.md"), LONG).unwrap();
    write_about(&f.conversation);
    start_at_home(false);
    assert_eq!(crate::workdir::current(), "docs");
    std::fs::remove_file(root().join("docs/notes.md")).unwrap();
    std::fs::create_dir_all(root().join("archive")).unwrap();
    std::fs::write(root().join("archive/notes-2026.md"), LONG).unwrap(); // found by its content
    pair_at_start(&f.conversation);
    assert_eq!(file().as_deref(), Some("archive/notes-2026.md"));
    assert_eq!(crate::workdir::current(), "archive");
    // an agent that had `cd`'d elsewhere stays there
    crate::workdir::store("elsewhere");
    std::fs::rename(root().join("archive/notes-2026.md"), root().join("docs/notes.md")).unwrap();
    crate::conversation::replay::answer(microprotocol::ui_events::Request::FileMoved {
        from: "archive/notes-2026.md".into(), to: "docs/notes.md".into() });
    assert_eq!(crate::workdir::current(), "elsewhere");
}

#[test]
fn a_move_from_the_harness_is_followed_and_about_written() {
    let f = fx(View::Viewer);
    write_about(&f.conversation);
    std::fs::rename(root().join("docs/notes.md"), root().join("docs/moved.md")).unwrap();
    crate::conversation::replay::answer(microprotocol::ui_events::Request::FileMoved {
        from: "docs/notes.md".into(), to: "docs/moved.md".into() });
    assert_eq!(file().as_deref(), Some("docs/moved.md"));
    assert_eq!(about_in(&f.conversation).live_file(), Some("docs/moved.md"));
}

fn moved_to(dir: &str, name: &str) {
    std::fs::create_dir_all(root().join(dir)).unwrap();
    let to = if dir == "." { name.to_string() } else { format!("{dir}/{name}") };
    std::fs::rename(root().join("docs/notes.md"), root().join(&to)).unwrap();
    crate::conversation::replay::answer(microprotocol::ui_events::Request::FileMoved { from: "docs/notes.md".into(), to });
}

#[test]
fn a_file_session_starts_in_its_file_s_directory_and_every_resume_does_too() {
    let _f = fx(View::Editor);
    assert_eq!(crate::workdir::current(), ".");
    start_at_home(false);
    assert_eq!(crate::workdir::current(), "docs");
    assert_eq!(crate::workdir::turn_line(), "[cwd: $/docs/ (home)]");
    crate::workdir::store("elsewhere"); // the agent had cd'd away before it slept
    start_at_home(false);
    assert_eq!(crate::workdir::current(), "docs");
}

#[test]
fn a_file_at_the_root_starts_at_the_root() {
    let f = fx(View::Editor);
    std::fs::rename(root().join("docs/notes.md"), root().join("top.md")).unwrap();
    start("top.md".into(), View::Editor);
    crate::workdir::store("docs");
    start_at_home(false);
    assert_eq!(crate::workdir::current(), ".");
    drop(f);
}

#[test]
fn a_launch_cwd_outranks_the_file_s_directory_and_a_missing_directory_starts_at_the_root() {
    let _f = fx(View::Editor);
    crate::workdir::store("elsewhere");
    start_at_home(true);
    assert_eq!(crate::workdir::current(), "elsewhere");
    start("gone/notes.md".into(), View::Editor);
    start_at_home(false);
    assert_eq!(crate::workdir::current(), ".", "the home is gone: the shells run at the root");
    assert!(crate::workdir::turn_line().contains("home $/gone/ missing"), "{}", crate::workdir::turn_line());
}

#[test]
fn the_working_directory_follows_a_moved_file_unless_the_agent_has_cd_d_elsewhere() {
    let _f = fx(View::Viewer);
    start_at_home(false);
    moved_to("archive/2026", "notes.md");
    assert_eq!(file().as_deref(), Some("archive/2026/notes.md"));
    assert_eq!(crate::workdir::current(), "archive/2026");
    // an agent that moved itself elsewhere stays where it is
    crate::workdir::store("elsewhere");
    std::fs::rename(root().join("archive/2026/notes.md"), root().join("docs/notes.md")).unwrap();
    crate::conversation::replay::answer(microprotocol::ui_events::Request::FileMoved {
        from: "archive/2026/notes.md".into(), to: "docs/notes.md".into() });
    assert_eq!(crate::workdir::current(), "elsewhere");
}

const LONG: &str = "# Long notes\nThese notes are long enough, at more than sixty-four bytes, to be searched for by their content.\n";

#[test]
fn a_session_started_on_a_file_not_yet_recorded_just_writes_about() {
    let f = fx(View::Editor);
    let feed = f.ctx.feed();
    pair_at_start(&f.conversation);
    assert_eq!(about_in(&f.conversation).live_file(), Some("docs/notes.md"));
    assert!(!feed.lines().iter().any(|l| l.contains("file-moved")), "{:?}", feed.lines());
}

#[test]
fn a_session_started_where_the_file_still_is_rewrites_about_with_what_it_is_now() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    std::fs::write(root().join("docs/notes.md"), LONG).unwrap(); // edited while no session ran
    pair_at_start(&f.conversation);
    let About::File { path, hash, orphaned, .. } = about_in(&f.conversation) else { panic!("a file conversation") };
    assert_eq!((path.as_str(), orphaned, hash.map(|h| h.size)), ("docs/notes.md", false, Some(LONG.len() as u64)));
}

#[cfg(target_os = "macos")]
#[test]
fn a_file_renamed_while_no_session_ran_is_found_by_its_id() {
    let f = fx(View::Editor);
    write_about(&f.conversation);
    std::fs::rename(root().join("docs/notes.md"), root().join("docs/renamed.md")).unwrap();
    let feed = f.ctx.feed();
    pair_at_start(&f.conversation);
    assert_eq!(file().as_deref(), Some("docs/renamed.md"));
    assert_eq!(about_in(&f.conversation).live_file(), Some("docs/renamed.md"));
    let lines = feed.lines();
    assert!(lines.contains(&r#"{"type":"file-moved","from":"docs/notes.md","to":"docs/renamed.md"}"#.to_string()), "{lines:?}");
}

#[test]
fn a_file_replaced_while_no_session_ran_is_found_by_its_content() {
    let f = fx(View::Editor);
    std::fs::write(root().join("docs/notes.md"), LONG).unwrap();
    write_about(&f.conversation);
    std::fs::remove_file(root().join("docs/notes.md")).unwrap();
    std::fs::create_dir_all(root().join("archive")).unwrap();
    std::fs::write(root().join("archive/notes-2026.md"), LONG).unwrap(); // a new file: another ID
    let feed = f.ctx.feed();
    pair_at_start(&f.conversation);
    assert_eq!(file().as_deref(), Some("archive/notes-2026.md"));
    assert_eq!(about_in(&f.conversation).live_file(), Some("archive/notes-2026.md"));
    assert_eq!(feed.lines(), [r#"{"type":"file-moved","from":"docs/notes.md","to":"archive/notes-2026.md"}"#]);
}

#[test]
fn a_file_that_is_gone_and_nowhere_is_orphaned_and_its_record_is_kept() {
    let f = fx(View::Editor);
    std::fs::write(root().join("docs/notes.md"), LONG).unwrap();
    write_about(&f.conversation);
    std::fs::remove_file(root().join("docs/notes.md")).unwrap();
    let feed = f.ctx.feed();
    pair_at_start(&f.conversation);
    assert!(feed.lines().is_empty(), "{:?}", feed.lines());
    assert_eq!(file().as_deref(), Some("docs/notes.md"), "nothing is followed");
    let About::File { path, orphaned, hash, candidates, .. } = about_in(&f.conversation) else { panic!("a file conversation") };
    assert_eq!((path.as_str(), orphaned, candidates.len()), ("docs/notes.md", true, 0));
    assert_eq!(hash.map(|h| h.size), Some(LONG.len() as u64), "the old content stays on record");
    assert_eq!(about_in(&f.conversation).live_file(), None);
}

#[test]
fn several_copies_leave_the_file_orphaned_with_candidates() {
    let f = fx(View::Editor);
    std::fs::write(root().join("docs/notes.md"), LONG).unwrap();
    write_about(&f.conversation);
    std::fs::remove_file(root().join("docs/notes.md")).unwrap();
    std::fs::write(root().join("docs/copy-a.md"), LONG).unwrap();
    std::fs::write(root().join("docs/copy-b.md"), LONG).unwrap();
    pair_at_start(&f.conversation);
    let About::File { orphaned, candidates, .. } = about_in(&f.conversation) else { panic!("a file conversation") };
    assert!(orphaned);
    assert_eq!(candidates, ["docs/copy-a.md", "docs/copy-b.md"]);
}

#[test]
fn about_keeps_the_meta_s_other_fields() {
    let f = fx(View::Editor);
    crate::conversation::meta::Meta::update(&f.conversation, |m| m.provider = Some("fake".into())).unwrap();
    write_about(&f.conversation);
    let meta = crate::conversation::meta::Meta::read(&f.conversation);
    assert_eq!(meta.provider.as_deref(), Some("fake"));
    assert!(meta.about.is_some());
}

#[test]
fn outside_file_mode_nothing_changes() {
    let _c = ctx();
    reset_for_tests();
    assert!(!active());
    assert!(toolbox_args().is_empty());
    assert!(prompt_note().is_none());
    let mut reply = Map::new();
    reply.insert("file_moved".into(), json!({"from": "a", "to": "b"}));
    took_reply(&reply); // ignored
    assert!(file().is_none());
}

#[test]
fn the_prompt_has_a_file_session_section_naming_no_path() {
    let _f = fx(View::Editor);
    let prompt = crate::conversation::rules::build_system_prompt("base");
    let section = prompt.split("== File session").nth(1).expect("the section");
    assert!(section.contains("the file is in front of you") && section.contains("editor-edit") && section.contains("Everything a folder agent has is yours"),
            "{section}");
    assert!(!section.contains("an editor for one file") && !section.contains("No shell"), "{section}");
    assert!(section.contains("`file-list`") && section.contains("`file-search`"), "{section}");
    assert!(!section.contains("docs/notes.md"), "the file can move: the messages name it");
    assert!(section.contains("`[file: …]` line") && section.contains("\"this document\""), "{section}");
    // what the editor's cursor and selection mean
    assert!(section.contains("**`[editor: …]` on a message**") && section.contains("`cursor at LINE:COLUMN`"), "{section}");
    assert!(section.contains("\"here\" means the cursor") && section.contains("\"the selection\" means the selected text"), "{section}");
    assert!(section.contains("unsaved edits included") && section.contains("\"this file\" still means the file"), "{section}");
}

#[test]
fn a_viewer_s_prompt_says_the_editor_positions_may_differ_from_the_saved_file() {
    let _f = fx(View::Viewer);
    let section = prompt_note().expect("the section");
    assert!(section.contains("**`[editor: …]` on a message**") && section.contains("which may hold unsaved edits"), "{section}");
    assert!(section.contains("`read-file` gives the saved file") && !section.contains("`editor-read`"), "{section}");
}

#[test]
fn every_message_names_the_file_even_when_the_editor_sends_no_context() {
    use crate::cores::link::{context_lines, resend_session_line};
    use microprotocol::ui_events::{ContextKind, EditorContext};
    let _f = fx(View::Viewer);
    resend_session_line();
    let _ = context_lines("[session: S]");
    assert_eq!(context_line().as_deref(), Some("[file: $/docs/notes.md]"));
    assert!(context_lines("[session: S]").starts_with("[file: $/docs/notes.md]\n[cwd: "));
    // again on the next message, and after a move
    assert!(context_lines("[session: S]").contains("[file: $/docs/notes.md]\n[cwd: "));
    follow("docs/notes.md", "docs/renamed.md");
    assert!(context_lines("[session: S]").contains("[file: $/docs/renamed.md]\n[cwd: "));
    // the editor's own context says it already
    let viewer = EditorContext { kind: ContextKind::Viewer, path: "docs/renamed.md".into(), ..EditorContext::default() };
    crate::editor_context::arrived(Some(viewer));
    let line = context_lines("[session: S]");
    assert!(line.contains("[viewer: $/docs/renamed.md]\n[cwd: ") && !line.contains("[file:"), "{line}");
}

#[test]
fn outside_file_mode_no_message_carries_a_file_line() {
    use crate::cores::link::{context_lines, resend_session_line};
    let _c = ctx();
    reset_for_tests();
    resend_session_line();
    let _ = context_lines("[session: S]");
    assert_eq!(context_line(), None);
    assert!(!context_lines("[session: S]").contains("[file:"));
}

#[test]
fn no_slash_command_is_refused_for_having_a_file_attached() {
    use crate::ui::slash_commands::handle;
    let _f = fx(View::Editor);
    let mut session = Session::default();
    for line in ["/switch-convo", "/convo", "/convo switch nobody-by-this-name", "/version"] {
        let (_, out) = microharness_events::events::intercept(|| handle(line, &mut session));
        assert!(!out.contains("file agent"), "{line}: {out}");
    }
}

#[test]
fn the_attachment_is_read_from_the_package() {
    let _c = ctx();
    let package = root().join("docs").join(format!("notes.md{}", microprotocol_util::locations::package_suffix()));
    let conversation = package.join(microprotocol_util::locations::PACKAGE_CONVERSATION_DIR);
    std::fs::create_dir_all(&conversation).unwrap();
    assert_eq!(attachment_of(&conversation), None, "no agent.json: no package to read");
    std::fs::write(package.join("agent.json"), r#"{"stamp": "2026-12-02-180000+0800", "about": "notes.md"}"#).unwrap();
    assert_eq!(attachment_of(&conversation), None, "its file is gone: a lost agent has none");
    std::fs::write(root().join("docs/notes.md"), "# Notes\n").unwrap();
    assert_eq!(attachment_of(&conversation), Some(("docs/notes.md".into(), View::Viewer)));
    std::fs::write(conversation.join("meta.json"), r#"{"kind": "editor"}"#).unwrap();
    assert_eq!(attachment_of(&conversation), Some(("docs/notes.md".into(), View::Editor)));
    assert!(attach_from_package(&conversation));
    assert_eq!((file(), view()), (Some("docs/notes.md".into()), Some(View::Editor)));
    took_reply(json!({"file_mode": {"file": "docs/notes.md", "made": ["docs/summary.md"]}}).as_object().unwrap());
    assert_eq!(files().unwrap().made, vec!["docs/summary.md".to_string()]);
    assert!(!attach_from_package(&conversation), "no change the second time");
    assert!(files().unwrap().made.is_empty(), "another agent on the same file: the files made are the last one's, not its");
    std::fs::remove_file(root().join("docs/notes.md")).unwrap();
    assert!(attach_from_package(&conversation));
    assert!(!active());
    reset_for_tests();
}
