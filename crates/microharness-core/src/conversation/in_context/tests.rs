//! What is in context, and the rules on demand: the glob subject, the
//! attachment, its once-only rule, and what resets it.

use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use microharness_config::config::tests::{obj, write};
use crate::ui::slash_commands::tests::{Fx, STAMP_A};

/// a microspace with a scoped rule for `*.py` and an unscoped one, a skill,
/// and a conversation open on a fresh record
fn fx() -> (Fx, PathBuf) {
    let fx = Fx::new();
    let dotdir = config::cfg().microspace_dotdir.clone();
    write(&dotdir.join("rules/py.md"), "---\npaths: ['**/*.py']\n---\npy body\n");
    write(&dotdir.join("rules/always.md"), "always body\n");
    write(&dotdir.join("skills/ship/SKILL.md"), "---\nname: ship\ndescription: ships\n---\nsteps\n");
    let conversation = fx.convos().join(STAMP_A);
    record::create(&conversation).unwrap();
    crate::conversation::set_current_path(conversation);
    core_started();
    (fx, dotdir)
}

fn rule_path(dotdir: &Path, name: &str) -> PathBuf {
    std::fs::canonicalize(dotdir.join("rules").join(name)).unwrap()
}

fn read(path: &str) -> Map<String, Value> {
    obj(json!({"path": path}))
}

#[test]
fn a_file_tool_on_a_matching_path_brings_the_rule_once() {
    let (_fx, dotdir) = fx();
    let first = attach("read-file", &read("src/a.py"), "1 x\n".into());
    let py = rule_path(&dotdir, "py.md");
    assert_eq!(first, format!("1 x\n{}", attachment(&rules::load_rules().into_iter().find(|r| r.name == "py.md").unwrap())));
    assert!(first.contains(&format!("== rule py.md (applies to: **/*.py) --- {}", py.display())), "{first}");
    assert!(first.contains("py body") && !first.contains("always body"), "{first}");
    // in context now: the next touch, by any file tool, brings nothing
    assert_eq!(attach("edit-file-unsandboxed", &read("b.py"), "ok".into()), "ok");
    assert_eq!(loaded().rules, [py].into());
}

#[test]
fn other_paths_tools_and_failures_bring_nothing() {
    let (_fx, _dotdir) = fx();
    assert_eq!(attach("read-file", &read("notes.md"), "x".into()), "x");
    assert_eq!(attach("run-shell", &read("a.py"), "x".into()), "x");
    assert_eq!(attach("write-file", &read("a.py"), "error: denied".into()), "error: denied");
    assert_eq!(attach("write-file", &read("a.py"), "declined by the human".into()), "declined by the human");
    assert!(loaded().rules.is_empty());
}

#[test]
fn a_recorded_attachment_counts_and_a_new_core_sees_none_of_it() {
    let (_fx, dotdir) = fx();
    let text = attach("write-file", &read("a.py"), "wrote".into());
    record::record(&Body::ToolCall { call_id: "c1".into(), tool: "write-file".into(), arguments: read("a.py") });
    record::record(&Body::ToolResult { call_id: "c1".into(), tool: "write-file".into(), ok: true, content: text, attachments: vec![], show: None,
                                       direct: false });
    VIEW.lock().unwrap().seen.clear(); // only the record says so now
    assert_eq!(loaded().rules, [rule_path(&dotdir, "py.md")].into());
    core_started();
    assert!(attach("read-file", &read("a.py"), "x".into()).contains("py body"));
}

#[test]
fn a_compaction_starts_the_view_over() {
    let (_fx, _dotdir) = fx();
    assert!(attach("read-file", &read("a.py"), "x".into()).contains("py body"));
    record::compacted("summary", "micro", 0, None, None);
    assert!(loaded().rules.is_empty());
    assert!(attach("read-file", &read("a.py"), "x".into()).contains("py body"));
}

#[test]
fn reading_a_rule_or_a_skill_file_puts_it_in_context() {
    let (_fx, dotdir) = fx();
    let py = rule_path(&dotdir, "py.md");
    let skill = std::fs::canonicalize(dotdir.join("skills/ship/SKILL.md")).unwrap();
    assert_eq!(attach("read-file", &read(&py.display().to_string()), "1 ---".into()), "1 ---");
    attach("read-file", &read(".microspace/skills/ship/SKILL.md"), "1 ---".into());
    assert_eq!(loaded(), Loaded { rules: [py].into(), skills: [skill].into() });
    assert_eq!(attach("read-file", &read("a.py"), "x".into()), "x");
}

fn entry(body: Body, seq: u64) -> Entry {
    Entry::new(&body, "t").with_seq(seq)
}

#[test]
fn from_entries_reads_calls_results_and_retracts() {
    let (_fx, dotdir) = fx();
    let rules = rules::load_rules();
    let skills = rules::load_skills();
    let py = rule_path(&dotdir, "py.md");
    let always = rule_path(&dotdir, "always.md");
    let call = |id: &str, tool: &str, path: &Path| entry(Body::ToolCall { call_id: id.into(), tool: tool.into(),
                                                                          arguments: read(&path.display().to_string()) }, 0);
    let result = |id: &str, content: &str, seq: u64| entry(Body::ToolResult { call_id: id.into(), tool: "read-file".into(), ok: true,
                                                                              content: content.into(), attachments: vec![], show: None,
                                                                              direct: false }, seq);
    let entries = vec![
        call("c1", "read-file-unsandboxed", &always), result("c1", "1 always body", 1),
        call("c2", "read-file", &py), result("c2", "error: no such file", 2), // a failed read
        call("c3", "write-file", &py), result("c3", "wrote", 3), // not a read
        result("c4", "x\n== rule other.md (applies to: *) --- /elsewhere/other.md\n", 4),
        result("c5", &format!("x\n== rule py.md (applies to: **/*.py) --- {}\n", py.display()), 5),
        entry(Body::Retract { of: 5, reason: "r".into() }, 6),
    ];
    let loaded = from_entries(&entries, &rules, &skills, &|p| PathBuf::from(p));
    assert_eq!(loaded.rules, [always, PathBuf::from("/elsewhere/other.md")].into());
    assert!(loaded.skills.is_empty());
}

#[test]
fn a_path_resolves_under_the_working_directory_and_matches_relative_to_the_root() {
    let (_fx, _dotdir) = fx();
    let root = microprotocol_util::realpath(Path::new(&config::cfg().microspace));
    assert_eq!(resolve_tool_path("src/a.py"), root.join("src/a.py"));
    assert_eq!(resolve_tool_path("/abs/b.py"), PathBuf::from("/abs/b.py"));
    assert_eq!(glob_subject(&root.join("src/a.py")), "src/a.py");
    assert_eq!(glob_subject(Path::new("/abs/b.py")), "/abs/b.py");
    // outside the microspace, `**/*.py` still applies
    assert!(attach("read-file", &read("/abs/b.py"), "x".into()).contains("py body"));
}

/// read-only calls run beside each other: reads under one rule, at the same moment, deliver it once
#[test]
fn concurrent_reads_under_one_rule_deliver_it_once() {
    let (_fx, _dotdir) = fx();
    let delivered = std::thread::scope(|scope| {
        let reads: Vec<_> = (0..8).map(|i| scope.spawn(move || attach("read-file", &read(&format!("src/{i}.py")), "x".into()))).collect();
        reads.into_iter().map(|r| r.join().unwrap()).filter(|text| text.contains("py body")).count()
    });
    assert_eq!(delivered, 1);
}
