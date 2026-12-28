//! Front-matter parsing, the rules/skills/scripts loaders, and system-prompt
//! assembly.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use microprotocol_sandbox::scripts::ScriptTier;
use serde_json::{json, Value};

use super::*;
use microharness_config::config::tests::write;
use crate::test_config::micro;

fn meta_map(meta: &[(String, Meta)]) -> Vec<(&str, Meta)> {
    meta.iter().map(|(k, v)| (k.as_str(), v.clone())).collect()
}

fn text(s: &str) -> Meta {
    Meta::Text(s.into())
}

fn list(items: &[&str]) -> Meta {
    Meta::List(items.iter().map(|s| s.to_string()).collect())
}

// --- _parse_front_matter ---------------------------------------------------------

#[test]
fn test_front_matter_list_and_string_values() {
    let (meta, body) = parse_front_matter("---\npaths: ['**/*.py', \"**/*.pyi\"]\nname: x\n---\n\nBODY\n");
    assert_eq!(meta_map(&meta), [("paths", list(&["**/*.py", "**/*.pyi"])), ("name", text("x"))]);
    assert_eq!(body, "BODY\n");
}

#[test]
fn test_front_matter_value_with_colons() {
    let (meta, _) = parse_front_matter("---\ndescription: 'Use when: things happen'\n---\nB");
    assert_eq!(meta_map(&meta), [("description", text("Use when: things happen"))]);
}

#[test]
fn test_front_matter_empty_list() {
    let (meta, _) = parse_front_matter("---\npaths: []\n---\nB");
    assert_eq!(meta_map(&meta), [("paths", list(&[]))]);
}

#[test]
fn test_no_front_matter_returns_whole_text() {
    let text = "# just a body\n";
    let (meta, body) = parse_front_matter(text);
    assert!(meta.is_empty());
    assert_eq!(body, text);
    assert_eq!(parse_front_matter("").1, ""); // no lines at all
}

#[test]
fn test_front_matter_lines_without_colons_are_skipped() {
    let (meta, body) = parse_front_matter("---\nnot-a-pair\nname: x\n---\nB\n");
    assert_eq!(meta_map(&meta), [("name", text("x"))]);
    assert_eq!(body, "B\n");
}

#[test]
fn front_matter_repeated_key_keeps_the_last_value() {
    let (meta, _) = parse_front_matter("---\nname: a\nname: b\n---\n");
    assert_eq!(meta_map(&meta), [("name", text("b"))]);
}

#[test]
fn test_unterminated_front_matter_returns_whole_text() {
    let text = "---\nkey: oops\n";
    let (meta, body) = parse_front_matter(text);
    assert!(meta.is_empty());
    assert_eq!(body, text);
}

#[test]
fn test_parse_value_variants() {
    assert_eq!(parse_value("['a', 'b']"), list(&["a", "b"]));
    assert_eq!(parse_value("[]"), list(&[]));
    assert_eq!(parse_value("'quoted'"), text("quoted"));
    assert_eq!(parse_value("\"dq\""), text("dq"));
    assert_eq!(parse_value("bare"), text("bare"));
}

// --- load_rules / load_skills ------------------------------------------------------

/// the findings in the rule files of `root`, read as a folder of its own with no link declared
fn rule_findings_in_dir(root: &Path) -> Vec<String> {
    let reader = declared(&[]);
    let dir = reader.open(&Spot::alone(root)).unwrap();
    super::rule_findings_in_dir(&reader, &dir)
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

fn rules_in(dirs: &[PathBuf]) -> Vec<(String, Vec<String>, String)> {
    load_rules_from(Some(dirs), false).into_iter().map(|r| (r.name, r.globs, r.body)).collect()
}

#[test]
fn test_load_rules_scoped_and_unscoped() {
    let (_t, root) = tmp();
    let d = root.join("rules");
    write(&d.join("a-scoped.md"), "---\npaths: ['**/*.py']\n---\n\nscoped body\n");
    write(&d.join("b-plain.md"), "plain body\n");
    write(&d.join("c-not-md.txt"), "ignored\n");
    assert_eq!(rules_in(&[d]), [("a-scoped.md".to_string(), vec!["**/*.py".to_string()], "scoped body".to_string()),
                                ("b-plain.md".to_string(), vec![], "plain body".to_string())]);
}

#[test]
fn test_load_rules_missing_dir_is_empty() {
    let (_t, root) = tmp();
    assert!(rules_in(&[root.join("nope")]).is_empty());
}

#[test]
fn test_load_rules_scalar_paths_becomes_list() {
    let (_t, root) = tmp();
    write(&root.join("rules/one.md"), "---\npaths: '**/*.py'\n---\nB\n");
    assert_eq!(rules_in(&[root.join("rules")])[0].1, ["**/*.py"]);
    write(&root.join("rules/one.md"), "---\npaths: ''\n---\nB\n"); // an empty scalar: always applies
    assert!(rules_in(&[root.join("rules")])[0].1.is_empty());
}

#[test]
fn test_load_skills_manifest_only() {
    let (_t, root) = tmp();
    write(&root.join("skills/alpha/SKILL.md"), "---\nname: alpha\ndescription: 'does alpha things'\n---\n\nsecret body\n");
    std::fs::create_dir(root.join("skills/beta")).unwrap(); // no SKILL.md -> skipped
    write(&root.join("skills/stray.md"), "a file, not a skill dir\n");
    let skills = load_skills_from(Some(&[root.join("skills")]));
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0].name, "alpha");
    assert_eq!(skills[0].description, "does alpha things");
    assert_eq!(skills[0].path, root.join("skills/alpha/SKILL.md"));
}

#[test]
fn test_load_skills_name_falls_back_to_dir() {
    let (_t, root) = tmp();
    write(&root.join("skills/unnamed/SKILL.md"), "# no front matter\n");
    let skills = load_skills_from(Some(&[root.join("skills")]));
    assert_eq!((skills[0].name.as_str(), skills[0].description.as_str()), ("unnamed", ""));
    // a list-valued description is joined
    write(&root.join("skills/unnamed/SKILL.md"), "---\ndescription: [a, b]\n---\n");
    assert_eq!(load_skills_from(Some(&[root.join("skills")]))[0].description, "a, b");
}

#[test]
fn test_load_skills_missing_dir_is_empty() {
    let (_t, root) = tmp();
    assert!(load_skills_from(Some(&[root.join("nope")])).is_empty());
}

#[test]
fn test_load_skills_skips_an_unreadable_dir() {
    // the "dir" cannot be listed: it is a file
    let (_t, root) = tmp();
    write(&root.join("locked"), "not a directory\n");
    write(&root.join("skills/ok/SKILL.md"), "---\nname: ok\n---\n");
    let skills = load_skills_from(Some(&[root.join("locked"), root.join("skills")]));
    assert_eq!(skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["ok"]);
}

// --- curated utility scripts -----------------------------------------------------

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    write(&path, body);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn tier(dir: &Path, source: &str) -> (ScriptTier, String) {
    (ScriptTier::Dir(dir.to_path_buf()), source.to_string())
}

fn load(dirs: &[(ScriptTier, String)]) -> (Vec<microprotocol_sandbox::scripts::TrustedScript>, Vec<String>) {
    microprotocol_sandbox::scripts::load_scripts(dirs).unwrap()
}

fn cfm(text: &str) -> Value {
    Value::Object(microprotocol_sandbox::scripts::parse_comment_front_matter(text).unwrap())
}

#[test]
fn test_comment_front_matter_shell_and_slash_variants() {
    assert_eq!(cfm("#!/bin/sh\n# ---\n# description: does things\n# timeout: 30\n# ---\nbody"),
               json!({"description": "does things", "timeout": 30}));
    assert_eq!(cfm("// ---\n// description: ts style\n// ---\nbody"), json!({"description": "ts style"}));
}

#[test]
fn test_comment_front_matter_yaml_structures() {
    assert_eq!(cfm("#!/usr/bin/env -S uv run --script\n# ---\n# description: does things\n# args: []\n# ---\nbody"),
               json!({"description": "does things", "args": []}));
    // a block repeating `args:` (see the ignored test below); the list of mappings alone parses the same
    let block = "# ---\n# description: ships\n# args:\n#   - name: message\n#     description: the commit message\n\
                 #   - name: version\n# ---\n";
    assert_eq!(cfm(block)["args"], json!([{"name": "message", "description": "the commit message"}, {"name": "version"}]));
}

#[test]
fn test_comment_front_matter_yaml_structures_repeated_key() {
    let block = "# ---\n# description: ships\n# args: []\n# args:\n#   - name: message\n#     description: the commit message\n\
                 #   - name: version\n# ---\n";
    assert_eq!(cfm(block)["args"], json!([{"name": "message", "description": "the commit message"}, {"name": "version"}]));
}

#[test]
fn test_comment_front_matter_non_mapping_block_is_empty() {
    assert_eq!(cfm("# ---\n# - just\n# - a list\n# ---\nbody"), json!({}));
}

#[test]
fn test_comment_front_matter_missing_or_unterminated() {
    assert_eq!(cfm("echo hi\n"), json!({}));
    assert_eq!(cfm("#!/bin/sh\n# ---\n# description: never closed\necho\n"), json!({}));
}

#[test]
fn test_load_scripts_manifest_only() {
    let (_t, root) = tmp();
    let path = write_script(&root.join("scripts"), "deploy.py",
                            "#!/bin/bash\n# ---\n# description: deploys the thing\n# args: []\n# ---\necho deploying\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(warnings.is_empty());
    assert_eq!(scripts.len(), 1);
    let s = &scripts[0];
    assert_eq!((s.name.as_str(), s.description.as_str(), s.source.as_str(), s.timeout), ("deploy", "deploys the thing", "microspace", 600));
    assert_eq!(s.path, path.canonicalize().unwrap());
    assert!(s.arguments.is_empty());
}

#[test]
fn load_scripts_publishes_arguments_single_args_key() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "ship.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: ships\n# args:\n#   - name: message\n\
                  #     description: the commit message\n#   - name: version\n#     description: version to tag\n# ---\nimport sys\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    let args: Vec<(&str, &str)> = scripts[0].arguments.iter().map(|a| (a.name.as_str(), a.description.as_str())).collect();
    assert_eq!(args, [("message", "the commit message"), ("version", "version to tag")]);
}

#[test]
fn test_load_scripts_publishes_arguments() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "ship.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: ships\n# args: []\n# args:\n#   - name: message\n\
                  #     description: the commit message\n#   - name: version\n#     description: version to tag\n# ---\nimport sys\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    let args: Vec<(&str, &str)> = scripts[0].arguments.iter().map(|a| (a.name.as_str(), a.description.as_str())).collect();
    assert_eq!(args, [("message", "the commit message"), ("version", "version to tag")]);
}

#[test]
fn test_script_argument_type_is_arg_type_and_type_is_not_read() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "both.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: both keys\n# args:\n#   - name: legacy\n#     type: integer\n\
                  #     description: the retired key is ignored\n#   - name: current\n#     arg-type: boolean\n#     description: new key\n\
                  #   - name: untyped\n#     description: defaults to string\n# ---\nimport sys\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    let args: Vec<(&str, &str)> = scripts[0].arguments.iter().map(|a| (a.name.as_str(), a.arg_type.as_str())).collect();
    assert_eq!(args, [("legacy", "string"), ("current", "boolean"), ("untyped", "string")]);
}

#[test]
fn test_load_scripts_skips_malformed_argument_entries() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "weird.py",
                 "#!/bin/sh\n# ---\n# description: tolerant\n# args:\n#   - description: no name, dropped\n#   - name: 3v1l; rm -rf /\n\
                  #     description: bad name, dropped\n#   - name: keep\n#     description: kept\n#   - just a string, dropped\n# ---\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert_eq!(scripts[0].arguments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["keep"]);
}

#[test]
fn test_load_scripts_merges_disjoint_tiers() {
    let (_t, root) = tmp();
    write_script(&root.join("global-scripts"), "global_tool.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: global version\n# args: []\n# ---\n");
    write_script(&root.join("ws-scripts"), "microspace_tool.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: microspace version\n# args: []\n# ---\n");
    let (scripts, _) = load(&[tier(&root.join("global-scripts"), "global"), tier(&root.join("ws-scripts"), "microspace")]);
    let mut got: Vec<(&str, &str, &str)> = scripts.iter().map(|s| (s.name.as_str(), s.description.as_str(), s.source.as_str())).collect();
    got.sort();
    assert_eq!(got, [("global_tool", "global version", "global"), ("microspace_tool", "microspace version", "microspace")]);
}

#[test]
fn test_load_scripts_name_collision_across_tiers_is_fatal() {
    let (_t, root) = tmp();
    write_script(&root.join("global-scripts"), "tool.py", "# ---\n# description: global version\n# args: []\n# ---\n");
    write_script(&root.join("ws-scripts"), "tool.py", "# ---\n# description: microspace version\n# args: []\n# ---\n");
    let e = microprotocol_sandbox::scripts::load_scripts(&[tier(&root.join("global-scripts"), "global"), tier(&root.join("ws-scripts"), "microspace")]).unwrap_err();
    assert!(e.to_string().contains("collision"));
}

#[test]
fn test_load_scripts_shipped_tier_feeds_the_default_dirs() {
    let m = micro();
    // no macrospace given: this repo's checkout sits in one, and `script_dirs` would add its tier
    let dirs = microprotocol_sandbox::scripts::script_dirs_in("unsafe-scripts", &m.dotdir(), None);
    assert_eq!(dirs[0], (ScriptTier::Shipped, "shipped".to_string()));
    assert_eq!(dirs.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["shipped", "global", "microspace"]);
    assert_eq!(dirs[2].0, ScriptTier::Dir(m.dotdir().join("unsafe-scripts")));
    // the shipped tier is compiled in (PORTING.md 2): read-file is one of its scripts
    let (shipped, _) = microprotocol_sandbox::scripts::load_scripts(&dirs[..1]).unwrap();
    assert!(shipped.iter().any(|s| s.name == "read-file" && s.builtin));
    // the trusted runner has no shipped tier
    assert_eq!(microprotocol_sandbox::scripts::script_dirs_in("safe-scripts", &m.dotdir(), None).iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["global", "microspace"]);
}

#[test]
fn test_load_scripts_skips_undescribed_and_unknown_extensions() {
    let (_t, root) = tmp();
    let d = root.join("scripts");
    write_script(&d, "bare.py", "#!/bin/bash\necho no metadata\n");
    write_script(&d, "notes.txt", "# ---\n# description: wrong extension\n# args: []\n# ---\n");
    write_script(&d, "legacy.sh", "# ---\n# description: shell is no longer a tool\n# args: []\n# ---\n");
    let (scripts, warnings) = load(&[tier(&d, "microspace")]);
    assert!(scripts.is_empty());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("bare.py") && warnings[0].contains("no `description:`/`args:`"), "{warnings:?}");
}

#[test]
fn test_load_scripts_skips_unreadable_dir() {
    // the tier cannot be listed (a file)
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "deploy.py", "#!/bin/bash\n# ---\n# description: deploys the thing\n# args: []\n# ---\n");
    write(&root.join("blocked"), "not a directory\n");
    let (scripts, _) = load(&[tier(&root.join("blocked"), "global"), tier(&root.join("scripts"), "microspace")]);
    assert_eq!(scripts.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["deploy"]);
}

#[test]
fn test_load_scripts_timeout_metadata() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "slow.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: takes a while\n# timeout: 1800\n# args: []\n# ---\n");
    assert_eq!(load(&[tier(&root.join("scripts"), "microspace")]).0[0].timeout, 1800);
}

#[test]
fn test_load_scripts_bad_timeout_is_a_warning() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "soon.py", "# ---\n# description: broken knob\n# timeout: soon\n# args: []\n# ---\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(scripts.is_empty());
    assert!(warnings.len() == 1 && warnings[0].contains("invalid `timeout:` 'soon'"), "{warnings:?}");
}

#[test]
fn test_load_scripts_nonpositive_timeout_is_a_warning() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "zero.py", "# ---\n# description: zero seconds\n# timeout: 0\n# args: []\n# ---\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(scripts.is_empty());
    assert!(warnings.len() == 1 && warnings[0].contains("invalid `timeout:` 0"), "{warnings:?}");
}

#[test]
fn test_load_scripts_require_explicit_args_key() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "shy.py", "#!/bin/sh\n# ---\n# description: no args key, warned and skipped\n# ---\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(scripts.is_empty());
    assert!(warnings.len() == 1 && warnings[0].contains("no `description:`/`args:`"));
}

#[test]
fn test_load_scripts_skips_underscore_helpers_silently() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "_helpers.py", "print('shared helpers')\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(scripts.is_empty() && warnings.is_empty());
}

#[test]
fn test_load_scripts_injected_metadata() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "search.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: searches\n# args:\n#   - name: query\n\
                  #     description: what to find\n# injected:\n#   - name: api_key\n#     source: credentials/web-search\n# ---\n");
    let (scripts, warnings) = load(&[tier(&root.join("scripts"), "microspace")]);
    assert!(warnings.is_empty());
    let injected: Vec<(&str, &str)> = scripts[0].injected.iter().map(|i| (i.name.as_str(), i.source.as_str())).collect();
    assert_eq!(injected, [("api_key", "credentials/web-search")]);
}

#[test]
fn test_script_tool_definition_hides_injected_and_types_args() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "search.py",
                 "# ---\n# description: searches the web\n# args:\n#   - name: query\n#     arg-type: string\n#     required: true\n\
                  #     description: what to find\n#   - name: num\n#     arg-type: integer\n#     description: result count\n\
                  # injected:\n#   - name: api_key\n#     source: credentials/web-search\n# ---\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    let definition = microprotocol_sandbox::scripts::script_tool_definition(&scripts[0]);
    assert_eq!(definition["function"]["name"], "search");
    assert_eq!(definition["function"]["description"], "searches the web");
    assert_eq!(definition["function"]["parameters"],
               json!({"type": "object",
                      "properties": {"query": {"type": "string", "description": "what to find"},
                                     "num": {"type": "integer", "description": "result count"}},
                      "required": ["query"]}));
    assert!(!definition.to_string().contains("api_key"));
}

#[test]
fn test_script_tool_definition_publishes_declared_stdin() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "push.py", "# ---\n# description: pushes\n# args: []\n# stdin: the payload to push\n# ---\n");
    let (scripts, _) = load(&[tier(&root.join("scripts"), "microspace")]);
    let params = &microprotocol_sandbox::scripts::script_tool_definition(&scripts[0])["function"]["parameters"];
    assert_eq!(params["properties"]["stdin"],
               json!({"type": "string", "description": "standard input for the script (EOF when omitted): the payload to push"}));
    assert_eq!(params["required"], json!([]));
}

#[test]
fn test_load_scripts_subdir_selects_unsafe_scripts() {
    let m = micro();
    let dotdir = m.dotdir();
    write_script(&dotdir.join("safe-scripts"), "deploy.py", "#!/bin/bash\n# ---\n# description: deploys\n# args: []\n# ---\n");
    write_script(&dotdir.join("unsafe-scripts"), "test-all.py", "#!/bin/bash\n# ---\n# description: tests everything\n# args: []\n# ---\n");
    let safe = microprotocol_sandbox::scripts::load_scripts(&microprotocol_sandbox::scripts::script_dirs("safe-scripts").unwrap()).unwrap().0;
    let unsafe_ = microprotocol_sandbox::scripts::load_scripts(&microprotocol_sandbox::scripts::script_dirs("unsafe-scripts").unwrap()).unwrap().0;
    let mut safe_names: Vec<&str> = safe.iter().map(|s| s.name.as_str()).collect();
    safe_names.sort();
    assert_eq!(safe_names, ["deploy", "greet"]); // the testkit microspace ships greet.py
    let names: Vec<&str> = unsafe_.iter().map(|s| s.name.as_str()).collect();
    assert!(names.contains(&"test-all") && names.contains(&"read-file")); // microspace + shipped tiers both load
}

#[test]
fn test_load_scripts_stdin_stdout_declarations() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "filter.py",
                 "#!/usr/bin/env -S uv run --script\n# ---\n# description: filters\n# args: []\n# stdin: a markdown document\n\
                  # stdout: the document, tables aligned\n# ---\n");
    let s = &load(&[tier(&root.join("scripts"), "microspace")]).0[0];
    assert_eq!((s.stdin.as_str(), s.stdout.as_str()), ("a markdown document", "the document, tables aligned"));
}

#[test]
fn test_load_scripts_default_stdin_stdout_are_empty() {
    let (_t, root) = tmp();
    write_script(&root.join("scripts"), "quiet.py", "#!/bin/bash\n# ---\n# description: silent\n# args: []\n# ---\n");
    let s = &load(&[tier(&root.join("scripts"), "microspace")]).0[0];
    assert_eq!((s.stdin.as_str(), s.stdout.as_str()), ("", ""));
}

#[test]
fn test_has_own_tool_covers_twin_names() {
    assert!(microprotocol_sandbox::scripts::has_own_tool("read-file") && microprotocol_sandbox::scripts::has_own_tool("edit-file-unsandboxed"));
    assert!(!microprotocol_sandbox::scripts::has_own_tool("read-file.py") && !microprotocol_sandbox::scripts::has_own_tool("check-code"));
}

// --- build_system_prompt -----------------------------------------------------------

fn prompt(root: &Path, agents: bool) -> String {
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let e = [empty];
    build_system_prompt_from("BASE", Some(&e), Some(&e), agents)
}

#[test]
fn test_build_system_prompt_lists_no_curated_scripts() {
    // each curated script is a tool, whose definition carries all a manifest did
    let m = micro();
    let dotdir = m.dotdir();
    write_script(&dotdir.join("safe-scripts"), "ship.py", "# ---\n# description: ships\n# args: []\n# stdout: the tag\n# ---\n");
    write_script(&dotdir.join("unsafe-scripts"), "align.py", "# ---\n# description: aligns tables\n# args: []\n# stdin: markdown\n# ---\n");
    let p = prompt(&m.root, false);
    assert_eq!(p, framed("SYSTEM-PROMPT.md [built in]", "BASE"));
}

// --- AGENTS.md sources ------------------------------------------------------------

fn agents_rules() -> Vec<Rule> {
    load_rules().into_iter().filter(|r| r.name.starts_with("AGENTS.md")).collect()
}

/// the three AGENTS.md sources: global config dir, microspace dotdir, microspace root
fn write_all_agents(m: &microharness_config::config::tests::Micro) {
    write(&microharness_config::config::config_dir().join("AGENTS.md"), "global agents\n");
    write(&m.dotdir().join("AGENTS.md"), "dotdir agents\n");
    write(&m.root.join("AGENTS.md"), "root agents\n");
}

#[test]
fn test_agents_md_from_microspace_root() {
    let m = micro();
    write(&m.root.join("AGENTS.md"), "root agents\n");
    let got: Vec<(Vec<String>, String)> = agents_rules().into_iter().map(|r| (r.globs, r.body)).collect();
    assert_eq!(got, [(vec![], "root agents".to_string())]);
}

#[test]
fn test_agents_md_all_three_sources_in_order() {
    let m = micro();
    write_all_agents(&m);
    assert_eq!(agents_rules().into_iter().map(|r| r.body).collect::<Vec<_>>(), ["global agents", "dotdir agents", "root agents"]);
}

#[test]
fn test_agents_md_names_carry_source_labels() {
    let m = micro();
    write_all_agents(&m);
    assert_eq!(agents_rules().into_iter().map(|r| r.name).collect::<Vec<_>>(),
               ["AGENTS.md [user]", "AGENTS.md [microspace]", "AGENTS.md [microspace root]"]);
}

#[test]
fn test_agents_md_every_level_and_its_local_file_in_order() {
    // a macrospace of the test's own, made before the load finds (and memoizes) one
    let m = crate::test_config::micro_unloaded();
    let macrospace = m.root.parent().unwrap().join(microprotocol_util::MACROSPACE_DOTDIR);
    std::fs::create_dir_all(&macrospace).unwrap();
    m.reload().unwrap();
    write(&microharness_config::config::config_dir().join("AGENTS.md"), "user\n");
    write(&microharness_config::config::config_dir().join("AGENTS.local.md"), "user local\n");
    write(&macrospace.join("AGENTS.md"), "macrospace\n");
    write(&macrospace.join("AGENTS.local.md"), "macrospace local\n");
    write(&m.dotdir().join("AGENTS.md"), "microspace\n");
    write(&m.root.join("AGENTS.md"), "root\n");
    write(&m.dotdir().join("AGENTS.local.md"), "microspace local\n");
    let rules: Vec<(String, String)> = load_rules().into_iter().filter(|r| r.name.starts_with("AGENTS"))
        .map(|r| (r.name, r.body)).collect();
    let names: Vec<&str> = rules.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["AGENTS.md [user]", "AGENTS.local.md [user]", "AGENTS.md [macrospace]", "AGENTS.local.md [macrospace]",
                       "AGENTS.md [microspace]", "AGENTS.md [microspace root]", "AGENTS.local.md [microspace]"]);
    assert_eq!(rules[6].1, "microspace local");
}

#[test]
fn test_agents_md_missing_sources_skipped() {
    let m = micro();
    write(&m.dotdir().join("AGENTS.md"), "dotdir agents\n");
    assert_eq!(agents_rules().into_iter().map(|r| r.body).collect::<Vec<_>>(), ["dotdir agents"]);
}

#[test]
fn agents_md_front_matter_is_dropped() {
    let m = micro();
    write(&m.root.join("AGENTS.md"), "---\npaths: ['x']\n---\nroot agents\n");
    let rules = agents_rules();
    assert_eq!((rules[0].body.as_str(), rules[0].globs.len()), ("root agents", 0)); // AGENTS.md always applies
}

#[test]
fn test_build_system_prompt_injects_agents_after_base() {
    let m = micro();
    write(&m.root.join("AGENTS.md"), "root agents\n");
    write(&m.root.join("rules/extra.md"), "extra rule\n");
    let p = build_system_prompt_from("BASE", Some(&[m.root.join("rules")]), Some(&[]), true);
    assert!(p.starts_with(&framed("SYSTEM-PROMPT.md [built in]", "BASE")));
    let (a, b) = (p.find("== AGENTS.md [microspace root]").unwrap(), p.find("== extra.md").unwrap());
    assert!(a < b);
}

#[test]
fn test_build_system_prompt_with_everything() {
    let _m = micro(); // the include check needs a loaded config and its chain
    let (_t, root) = tmp();
    write(&root.join("rules/py.md"), "---\npaths: ['**/*.py']\n---\npy body\n");
    write(&root.join("skills/rev/SKILL.md"), "---\nname: rev\ndescription: 'review things'\n---\nB\n");
    let p = build_system_prompt_from("BASE", Some(&[root.join("rules")]), Some(&[root.join("skills")]), false);
    // a scoped rule is listed, its text left for the tool results it applies to
    let py = std::fs::canonicalize(root.join("rules/py.md")).unwrap();
    assert!(p.contains("== Rules on demand"));
    assert!(p.contains(&format!("- **py.md** (applies to: **/*.py) --- {}", py.display())), "{p}");
    assert!(!p.contains("py body"), "{p}");
    assert!(p.contains("== Skills"));
    assert!(p.contains("read its SKILL.md with read-file"));
    assert!(p.contains(&root.join("skills/rev/SKILL.md").display().to_string()));
    assert!(!p.contains("== System") && !p.contains("fx-microharness v"), "{p}"); // nothing per release or per session
}

#[test]
fn test_framed_divider_labels_and_outranks_headings() {
    let f = framed("AGENTS.md [global]", "## AGENTS.md\n\nbody\n");
    let rule = "=".repeat(79);
    assert!(f.starts_with(&format!("\n{rule}\n== AGENTS.md [global]\n{rule}\n")));
    assert!(f.contains("## AGENTS.md"));
}

#[test]
fn test_build_system_prompt_pieces_are_divider_framed() {
    let m = micro();
    write(&m.root.join("AGENTS.md"), "root agents\n");
    let empty = [m.root.join("empty")];
    std::fs::create_dir(&empty[0]).unwrap();
    let p = build_system_prompt_from("BASE", Some(&empty), Some(&empty), true);
    assert_eq!(p.matches("== ").count(), 2, "{p}"); // system-prompt.md, AGENTS.md [local]
}

#[test]
fn test_agents_md_sources_are_separate_divider_pieces() {
    let m = micro();
    write_all_agents(&m);
    let p = build_system_prompt_from("BASE", Some(&[]), Some(&[]), true);
    assert_eq!(p.matches("== AGENTS.md [").count(), 3);
    assert!(!p.contains("## AGENTS.md"));
    assert!(p.find("== AGENTS.md [user]").unwrap() < p.find("== AGENTS.md [microspace]").unwrap());
}

#[test]
fn test_build_system_prompt_base_only_when_nothing_loaded() {
    let (_t, root) = tmp();
    let p = prompt(&root, false);
    assert_eq!(p, framed("SYSTEM-PROMPT.md [built in]", "BASE"));
}

#[test]
fn build_system_prompt_defaults_read_the_configured_dirs() {
    // the zero-argument form: global + microspace rules and skills
    let m = micro();
    write(&microharness_config::config::config_dir().join("rules/g.md"), "global rule\n");
    write(&m.dotdir().join("rules/l.md"), "---\npaths: [src/*.rs]\n---\nlocal rule\n");
    write(&m.dotdir().join("skills/s/SKILL.md"), "---\nname: s\ndescription: d\n---\n");
    let p = build_system_prompt("BASE");
    for piece in ["== g.md", "global rule", "- **l.md** (applies to: src/*.rs)", "**s** --- d"] {
        assert!(p.contains(piece), "{piece} missing from:\n{p}");
    }
    assert!(!p.contains("greet"), "{p}"); // the fixture microspace's safe script is a tool, not a prompt entry
}

#[test]
fn local_rule_dirs_load_at_both_levels_each_after_its_shared_twin() {
    let m = micro();
    let user = microharness_config::config::config_dir();
    write(&user.join("rules/u1.md"), "user shared\n");
    write(&user.join("rules.local/u2.md"), "user local\n");
    write(&m.dotdir().join("rules/m1.md"), "microspace shared\n");
    write(&m.dotdir().join("rules.local/m2.md"), "microspace local\n");
    let names: Vec<String> = load_rules_from(None, false).into_iter().map(|r| r.name).collect();
    assert_eq!(names, ["u1.md", "u2.md", "m1.md", "m2.md"]);
    let p = build_system_prompt_from("BASE", None, Some(&[]), false);
    let at = |s: &str| p.find(s).unwrap_or_else(|| panic!("{s} missing from:\n{p}"));
    assert!(at("user shared") < at("user local") && at("user local") < at("microspace shared") && at("microspace shared") < at("microspace local"));
}

#[test]
fn a_local_rule_replaces_the_shared_one_of_its_name_within_a_level_only() {
    let m = micro();
    let user = microharness_config::config::config_dir();
    write(&user.join("rules/same.md"), "user shared body\n");
    write(&user.join("rules.local/same.md"), "user local body\n");
    write(&user.join("rules/other.md"), "user other\n");
    write(&m.dotdir().join("rules/same.md"), "microspace shared body\n");
    let rules = load_rules_from(None, false);
    let bodies: Vec<(&str, &str)> = rules.iter().map(|r| (r.name.as_str(), r.body.as_str())).collect();
    // the user's shared `same.md` is replaced; the microspace's, a clash across levels, stays
    assert_eq!(bodies, [("other.md", "user other"), ("same.md", "user local body"), ("same.md", "microspace shared body")]);
}

#[test]
fn a_local_rule_is_scoped_by_its_paths_and_listed_on_demand() {
    let m = micro();
    write(&m.dotdir().join("rules.local/py.md"), "---\npaths: ['**/*.py']\n---\nlocal py body\n");
    let rules = load_rules_from(None, false);
    assert_eq!(rules[0].globs, ["**/*.py"]);
    let p = build_system_prompt_from("BASE", None, Some(&[]), false);
    assert!(p.contains("- **py.md** (applies to: **/*.py)") && !p.contains("local py body"), "{p}");
}

#[test]
fn local_skill_dirs_load_at_both_levels_and_a_local_skill_replaces_the_shared_one_of_its_name() {
    let m = micro();
    let user = microharness_config::config::config_dir();
    let skill = |dir: &Path, name: &str, description: &str| write(&dir.join(name).join("SKILL.md"), &format!("---\nname: {name}\ndescription: {description}\n---\n"));
    skill(&user.join("skills"), "alpha", "user shared alpha");
    skill(&user.join("skills.local"), "alpha", "user local alpha");
    skill(&user.join("skills.local"), "beta", "user local beta");
    skill(&m.dotdir().join("skills"), "alpha", "microspace shared alpha");
    skill(&m.dotdir().join("skills.local"), "gamma", "microspace local gamma");
    let skills: Vec<(String, String)> = load_skills_from(None).into_iter().map(|s| (s.name, s.description)).collect();
    let pair = |n: &str, d: &str| (n.to_string(), d.to_string());
    assert_eq!(skills, [pair("alpha", "user local alpha"), pair("beta", "user local beta"), pair("alpha", "microspace shared alpha"),
                        pair("gamma", "microspace local gamma")]);
    let p = build_system_prompt_from("BASE", Some(&[]), None, false);
    assert!(p.contains("**gamma** --- microspace local gamma") && !p.contains("user shared alpha"), "{p}");
}

#[test]
fn an_unscoped_rule_stays_in_full_and_no_listing_without_a_scoped_one() {
    let _m = micro();
    let (_t, root) = tmp();
    write(&root.join("rules/all.md"), "---\npaths: []\n---\nall body\n");
    let p = build_system_prompt_from("BASE", Some(&[root.join("rules")]), Some(&[root.join("empty")]), false);
    assert!(p.contains("== all.md\n") && p.contains("all body"), "{p}");
    assert!(!p.contains("Rules on demand"), "{p}");
}

// --- paths: globs -----------------------------------------------------------

#[test]
fn globs_span_directories_only_with_two_stars() {
    for (glob, path, matches) in [
        ("**/*.py", "a.py", true),
        ("**/*.py", "src/deep/a.py", true),
        ("**/*.py", "/elsewhere/a.py", true),
        ("**/*.py", "a.pyc", false),
        ("*.py", "src/a.py", false),
        ("src/*.rs", "src/a.rs", true),
        ("src/*.rs", "src/x/a.rs", false),
        ("src/**", "src/x/a.rs", true),
        ("tests/", "tests/a/b.rs", true),
        ("tests/", "src/tests.rs", false),
        ("?.md", "a.md", true),
        ("?.md", "ab.md", false),
        ("**/*.{rs,toml}", "x/Cargo.toml", true),
        ("**/*.{rs,toml}", "x/a.md", false),
        ("a,b.md", "a,b.md", true), // a comma outside braces is literal
        ("**/a+b.md", "x/a+b.md", true), // and so is anything regex-special
        ("{x", "{x", false), // an unclosed brace matches nothing
    ] {
        assert_eq!(glob_matches(glob, path), matches, "{glob} on {path}");
    }
}

#[test]
fn a_rule_knows_its_scope() {
    let rule = Rule { name: "py.md".into(), globs: vec!["**/*.py".into(), "**/*.pyi".into()], body: String::new(),
                      path: PathBuf::from("/r/py.md") };
    assert!(rule.scoped() && rule.applies_to("x/a.pyi") && !rule.applies_to("a.md"));
    assert_eq!(rule.scope(), "(applies to: **/*.py, **/*.pyi)");
}

// --- unit cases ------------------------------------------------------------

#[test]
fn front_matter() {
    let (meta, body) = parse_front_matter("---\npaths: ['src/*.rs', tests/]\nname: \"x\"\n---\n\nbody\n");
    assert_eq!(meta_get(&meta, "paths"), Some(&Meta::List(vec!["src/*.rs".into(), "tests/".into()])));
    assert_eq!(meta_str(&meta, "name", ""), "x");
    assert_eq!(body, "body\n");
    assert_eq!(parse_front_matter("no front matter").1, "no front matter");
    assert_eq!(parse_front_matter("---\nunterminated").1, "---\nunterminated");
    assert!(framed("L", " b ").starts_with("\n=====") && framed("L", " b ").ends_with("== L\n===============================================================================\n\nb\n"));
}

fn memory_prompt(m: &microharness_config::config::tests::Micro) -> String {
    build_system_prompt_from("BASE", Some(&[m.root.join("rules")]), Some(&[]), true)
}

#[test]
fn memory_files_follow_the_instruction_files_each_under_its_divider() {
    let m = micro();
    write(&m.root.join("AGENTS.md"), "root agents\n");
    write(&m.dotdir().join("MEMORY.md"), "- 2026-11-15: shared fact\n");
    write(&m.dotdir().join("MEMORY.local.md"), "- 2026-11-15: local fact\n");
    let p = memory_prompt(&m);
    let at = |s: &str| p.find(s).unwrap_or_else(|| panic!("{s} missing"));
    assert!(at("== AGENTS.md [microspace root]") < at("== MEMORY.md [microspace]"));
    assert!(at("== MEMORY.md [microspace]") < at("== MEMORY.local.md [microspace]"));
    assert!(p.contains("- 2026-11-15: shared fact") && p.contains("- 2026-11-15: local fact"));
    assert!(!p.contains("prune it"));
}

#[test]
fn absent_memory_files_leave_no_divider() {
    let m = micro();
    assert!(!memory_prompt(&m).contains("MEMORY"));
}

#[test]
fn only_the_local_memory_file_loads_alone() {
    let m = micro();
    write(&m.dotdir().join("MEMORY.local.md"), "- 2026-11-15: local only\n");
    let p = memory_prompt(&m);
    assert!(p.contains("== MEMORY.local.md [microspace]") && !p.contains("== MEMORY.md [microspace]"));
}

#[test]
fn a_memory_file_over_the_limit_loads_whole_with_a_prune_note() {
    let m = micro();
    let long: String = (1..=MEMORY_PRUNE_LINES + 5).map(|i| format!("- 2026-11-15: entry {i}\n")).collect();
    write(&m.dotdir().join("MEMORY.md"), &long);
    write(&m.dotdir().join("MEMORY.local.md"), "- 2026-11-15: short\n");
    let p = memory_prompt(&m);
    assert!(p.contains(&format!("entry {}\n", MEMORY_PRUNE_LINES + 5)), "never cut");
    assert_eq!(p.matches("prune it to about").count(), 1, "only the long file carries the note");
    assert!(p.find("prune it to about") < p.find("== MEMORY.local.md"));
}

#[test]
fn a_memory_file_of_exactly_the_limit_has_no_prune_note() {
    let m = micro();
    let exact: String = (1..=MEMORY_PRUNE_LINES).map(|i| format!("- 2026-11-15: entry {i}\n")).collect();
    write(&m.dotdir().join("MEMORY.md"), &exact);
    assert!(!memory_prompt(&m).contains("prune it"));
}

// --- --check's rule findings --------------------------------------------------------

#[test]
fn check_remarks_on_unclosed_front_matter_and_empty_paths_but_not_on_a_fine_rule() {
    let (_t, root) = tmp();
    write(&root.join("fine.md"), "---\npaths: ['**/*.py']\n---\nBODY\n");
    write(&root.join("plain.md"), "BODY\n");
    write(&root.join("unclosed.md"), "---\npaths: ['**/*.py']\nBODY\n");
    write(&root.join("empty.md"), "---\npaths: []\n---\nBODY\n");
    write(&root.join("blank.md"), "---\npaths:\n---\nBODY\n");
    let findings = rule_findings_in_dir(&root);
    assert_eq!(findings.len(), 3, "{findings:?}");
    assert!(findings[0].contains("blank.md") && findings[0].contains("lists no globs"), "{findings:?}");
    assert!(findings[1].contains("empty.md") && findings[1].contains("lists no globs"), "{findings:?}");
    assert!(findings[2].contains("unclosed.md") && findings[2].contains("never closed"), "{findings:?}");
}

#[test]
fn check_leaves_a_template_rule_alone_but_the_rule_still_loads() {
    let (_t, root) = tmp();
    write(&root.join("a-template.md"), "---\ntemplate: true\npaths: []\n---\nFILL ME IN\n");
    write(&root.join("a-shouted-template.md"), "---\ntemplate: TRUE\npaths:\n---\nFILL ME IN\n");
    write(&root.join("not-one.md"), "---\ntemplate: false\npaths: []\n---\nBODY\n");
    let findings = rule_findings_in_dir(&root);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("not-one.md"), "{findings:?}");
    assert_eq!(rules_in(&[root]).len(), 3);
}

#[test]
fn check_looks_in_the_default_rules_directories_shared_and_local() {
    let m = micro();
    write(&m.dotdir().join("rules/a.md"), "---\npaths: []\n---\nBODY\n");
    write(&m.dotdir().join("rules.local/b.md"), "---\nnever closed\n");
    let findings = check_rules();
    assert!(findings.iter().any(|f| f.contains("a.md")) && findings.iter().any(|f| f.contains("b.md")), "{findings:?}");
}


// --- links in the prompt's sources --------------------------------------------------

/// a reader that follows the links `pairs` declares, each a link and its target
fn declared(pairs: &[(PathBuf, PathBuf)]) -> Reader {
    Reader::declaring(microharness_convos::confined::Declared::new(pairs.to_vec()), Default::default())
}

fn link(target: &Path, at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(at);
    std::os::unix::fs::symlink(target, at).unwrap();
}

fn bodies(rules: &[Rule]) -> Vec<&str> {
    rules.iter().map(|r| r.body.as_str()).collect()
}

#[test]
fn a_linked_agents_md_to_a_file_the_sandbox_denies_is_not_read_into_the_prompt() {
    let m = micro();
    let (_t, other) = tmp();
    let secret = other.join("secrets/token");
    write(&secret, "TOP SECRET\n");
    link(&secret, &m.dotdir().join("AGENTS.md"));
    link(&secret, &m.root.join("AGENTS.md"));
    link(&secret, &microharness_config::config::config_dir().join("AGENTS.local.md"));
    assert!(agents_rules().is_empty());
    assert!(!build_system_prompt("BASE").contains("TOP SECRET"));
    let said = link_findings();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said.iter().all(|w| w.contains("is a link to") && w.contains("not followed") && !w.contains("TOP SECRET")), "{said:?}");
}

#[test]
fn a_linked_memory_file_is_not_read_into_the_prompt() {
    let m = micro();
    let (_t, other) = tmp();
    write(&other.join("m.md"), "PLANTED MEMORY\n");
    link(&other.join("m.md"), &m.dotdir().join("MEMORY.md"));
    assert!(!build_system_prompt("BASE").contains("PLANTED MEMORY"));
    assert_eq!(link_findings().len(), 1);
}

#[test]
fn a_link_into_the_microspace_itself_is_skipped_all_the_same() {
    let m = micro();
    write(&m.root.join("notes.md"), "plain notes\n");
    link(&m.root.join("notes.md"), &m.root.join("AGENTS.md"));
    assert!(agents_rules().is_empty());
    assert_eq!(link_findings().len(), 1);
}

#[test]
fn a_declared_link_is_followed_and_an_undeclared_one_is_not() {
    let m = micro();
    let (_t, other) = tmp();
    write(&other.join("declared.md"), "declared text\n");
    write(&other.join("undeclared.md"), "undeclared text\n");
    link(&other.join("declared.md"), &m.dotdir().join("AGENTS.md"));
    link(&other.join("undeclared.md"), &m.root.join("AGENTS.md"));
    let reader = declared(&[(m.dotdir().join("AGENTS.md"), other.join("declared.md"))]);
    let rules = load_rules_with(&reader, None, true);
    assert_eq!(bodies(&rules), ["declared text"]);
    assert_eq!(rules[0].path, other.join("declared.md"));
    let refused = reader.refused();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].path, m.root.join("AGENTS.md"));
}

#[test]
fn a_relinked_rules_or_skills_directory_is_not_followed() {
    let m = micro();
    let (_t, other) = tmp();
    write(&other.join("rules/planted.md"), "PLANTED RULE\n");
    write(&other.join("skills/planted/SKILL.md"), "---\nname: planted\ndescription: planted\n---\n");
    link(&other.join("rules"), &m.dotdir().join("rules"));
    link(&other.join("skills"), &m.dotdir().join("skills"));
    assert!(load_rules().is_empty() && load_skills().is_empty());
    assert_eq!(link_findings().len(), 2);
    // and a skill folder or a rule file linked inside a real directory is just as left out
    let _ = std::fs::remove_file(m.dotdir().join("rules"));
    let _ = std::fs::remove_file(m.dotdir().join("skills"));
    link(&other.join("rules/planted.md"), &m.dotdir().join("rules/one.md"));
    link(&other.join("skills/planted"), &m.dotdir().join("skills/one"));
    assert!(load_rules().is_empty() && load_skills().is_empty());
    assert_eq!(link_findings().len(), 2);
}

#[test]
fn a_declared_rules_directory_link_is_followed_and_its_files_read() {
    let m = micro();
    let (_t, other) = tmp();
    write(&other.join("rules/shared.md"), "shared rule\n");
    write(&other.join("skills/s/SKILL.md"), "---\nname: s\ndescription: a skill\n---\n");
    link(&other.join("rules"), &m.dotdir().join("rules"));
    link(&other.join("skills"), &m.dotdir().join("skills"));
    let reader = declared(&[(m.dotdir().join("rules"), other.join("rules")), (m.dotdir().join("skills"), other.join("skills"))]);
    assert_eq!(bodies(&load_rules_with(&reader, None, false)), ["shared rule"]);
    let skills = load_skills_with(&reader, None);
    assert_eq!(skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["s"]);
    assert!(reader.refused().is_empty());
}

#[test]
fn the_users_own_links_into_a_shared_repo_work_once_declared() {
    // the layout of the user's config dir: AGENTS.md, rules, skills and the like linked into a repo of shared instructions
    let _m = micro();
    let (_t, shared) = tmp();
    write(&shared.join("AGENTS.md"), "shared agents\n");
    write(&shared.join("rules/r.md"), "shared rule\n");
    write(&shared.join("skills/s/SKILL.md"), "---\nname: s\ndescription: a skill\n---\n");
    let config = microharness_config::config::config_dir();
    link(&shared.join("AGENTS.md"), &config.join("AGENTS.md"));
    link(&shared.join("rules"), &config.join("rules"));
    link(&shared.join("skills"), &config.join("skills"));
    // only the file declared: it is read, the two directories are left out and said
    let reader = declared(&[(config.join("AGENTS.md"), shared.join("AGENTS.md"))]);
    assert_eq!(bodies(&load_rules_with(&reader, None, true)), ["shared agents"]);
    assert!(load_skills_with(&reader, None).is_empty());
    let said: Vec<String> = reader.refused().iter().map(Refused::warning).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().all(|w| w.contains("[toolbox.links]")), "{said:?}");
    // all three declared: all of it
    let reader = declared(&[(config.join("AGENTS.md"), shared.join("AGENTS.md")), (config.join("rules"), shared.join("rules")),
                            (config.join("skills"), shared.join("skills"))]);
    assert_eq!(bodies(&load_rules_with(&reader, None, true)), ["shared agents", "shared rule"]);
    assert_eq!(load_skills_with(&reader, None).len(), 1);
    assert!(reader.refused().is_empty());
}

/// fx-agents-arch 083017 miha-1: a user config laid out as the installer lays it out (its entries linked into
/// `~/.local/share/fx-microskills/current/`, `current` leading to a version folder) loads as a checkout's did, with no
/// `[toolbox.links]` line; and the paths the prompt names for a rule on demand and a skill are the version folder's,
/// which the shipped `$(user-config)/rules/` and `skills/` allows let the agent read (no deny before them)
#[test]
fn an_installed_user_level_loads_and_the_prompt_names_paths_the_agent_may_read() {
    use microharness_config::config::links::SKILLS_SHARE;
    let m = crate::test_config::micro_unloaded();
    let share = m.env.home().join(SKILLS_SHARE);
    let version = share.join("1.0.0");
    write(&version.join("AGENTS.md"), "installed agents\n");
    write(&version.join("rules/always.md"), "installed rule\n");
    write(&version.join("rules/md.md"), "---\npaths: ['**/*.md']\n---\non demand\n");
    write(&version.join("skills/s/SKILL.md"), "---\nname: s\ndescription: an installed skill\n---\n");
    std::os::unix::fs::symlink("1.0.0", share.join("current")).unwrap();
    let user = microharness_config::config::config_dir();
    for name in ["AGENTS.md", "rules", "skills"] {
        let at = user.join(name);
        let _ = std::fs::remove_file(&at).or_else(|_| std::fs::remove_dir_all(&at));
        std::os::unix::fs::symlink(share.join("current").join(name), &at).unwrap();
    }
    // the shipped rule chain as tier 1, for its `$(user-config)/rules/` and `skills/` allows
    m.env.write("xdg/fx-agents/microspace.toml", microharness_config::config::tiers::DEFAULTS);
    m.reload().expect("an installed user level loads with no [toolbox.links] line");
    let p = build_system_prompt("BASE");
    for piece in ["installed agents", "installed rule", "- **md.md** (applies to: **/*.md)", "**s** --- an installed skill"] {
        assert!(p.contains(piece), "{piece} missing from:\n{p}");
    }
    assert!(link_findings().is_empty(), "{:?}", link_findings());
    let version = version.canonicalize().unwrap();
    let rule = load_rules_from(None, false).into_iter().find(|r| r.name == "md.md").unwrap().path;
    let skill = load_skills_from(None).into_iter().find(|s| s.name == "s").unwrap().path;
    let rules = &microharness_config::config::cfg().toolbox.rules;
    for (path, folder) in [(rule, "rules"), (skill, "skills")] {
        assert!(path.starts_with(&version), "{}", path.display());
        assert!(p.contains(&path.display().to_string()), "{} missing from:\n{p}", path.display());
        // the shipped allow on `$(user-config)/<folder>/`, resolved through both links, decides it, and nothing denies it first
        let grant = version.join(folder).display().to_string();
        let at = rules.iter().position(|r| r.resolved.as_deref().map(|s| s.trim_end_matches('/')) == Some(grant.as_str()) && recipe::covers_read(r, &path));
        let near: Vec<_> = rules.iter().filter(|r| r.path.as_deref().is_some_and(|p| p.contains(folder))).map(|r| (&r.path, &r.resolved, &r.action)).collect();
        let at = at.unwrap_or_else(|| panic!("no rule resolved to {grant} covers {}: {near:?}", path.display()));
        assert_eq!(rules[at].action, "allow", "{:?}", rules[at]);
        assert!(!rules[..at].iter().any(|r| r.action == "deny" && recipe::covers_read(r, &path)), "{}", path.display());
    }
}

#[test]
fn plain_files_leave_the_start_up_quiet() {
    let m = micro();
    write_all_agents(&m);
    write(&m.dotdir().join("rules/r.md"), "a rule\n");
    assert!(link_findings().is_empty());
}
