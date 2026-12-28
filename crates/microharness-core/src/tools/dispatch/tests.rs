//! dispatch: the model's tool list and the routing of one tool call, in-process
//! (the scenarios drive the common routes through the binary).

use serde_json::{json, Map, Value};

use super::*;
use crate::tools::tests::{ctx, run_banner};
use crate::tools::{hooks, Interrupted, ToolOutput};
use crate::cores::Session;

fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn call(name: &str, a: Value) -> Result<ToolOutput, Fail> {
    run_tool(&mut Session::default(), name, &args(a))
}

fn text(name: &str, a: Value) -> String {
    match call(name, a) {
        Ok(out) => out.text(),
        Err(Fail::Interrupted) => "<interrupted>".into(),
        Err(Fail::BadArgument(e)) => format!("<bad argument: {e}>"),
    }
}

#[test]
fn every_builtin_routes_with_its_defaults() {
    let page = tp::READ_FILE_PAGE;
    let cases = [
        ("read-file", json!({"path": "a"}), json!({"path": "a", "offset": 1, "limit": page})),
        ("write-file", json!({"path": "a"}), json!({"path": "a", "content": "", "expected_sha": "", "append": false})),
        ("edit-file", json!({"path": "a", "old_string": "x", "new_string": "y"}),
         json!({"path": "a", "old_string": "x", "new_string": "y", "expected_sha": "", "edits": null})),
        ("fetch-url", json!({"url": "https://x.test/", "format": ""}), json!({"url": "https://x.test/", "format": "markdown", "offset": 1, "limit": page})),
        ("web-search", json!({"query": "q"}), json!({"query": "q", "num": 5, "api_key": ""})),
        ("read-binary", json!({"path": "p.png", "meta_only": true}), json!({"path": "p.png", "meta_only": true})),
        ("run-shell", json!({"command": "ls"}), json!({"command": "ls", "timeout": 60})),
    ];
    for (name, given, wire) in cases {
        let c = ctx();
        c.no_gate();
        c.toolbox_ok("R");
        assert_eq!(text(name, given), "R", "{name}");
        assert_eq!(c.request()["tool"], name);
        assert_eq!(c.request()["args"], wire, "{name}");
        assert_eq!(c.request()["sandboxed"], json!(true));
    }
}

#[test]
fn an_edit_files_anchor_reaches_the_toolbox_when_the_model_gave_one_and_is_left_out_when_not() {
    for (given, anchor) in [(json!({"anchor": "whole_line"}), Some("whole_line")), (json!({"anchor": ""}), None),
                            (json!({"anchor": null}), None), (json!({}), None)] {
        let c = ctx();
        c.no_gate();
        c.toolbox_ok("R");
        let mut args = json!({"path": "a", "old_string": "x", "new_string": "y"});
        args.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
        assert_eq!(text("edit-file", args), "R");
        assert_eq!(c.request()["args"].get("anchor").and_then(Value::as_str), anchor, "{given}");
    }
}

#[test]
fn a_read_files_ranges_reach_the_toolbox_only_when_the_model_gave_them() {
    let page = tp::READ_FILE_PAGE;
    let plain = json!({"path": "a", "offset": 1, "limit": page});
    for (name, given, wire) in [
        ("read-file", json!({}), plain.clone()),
        ("read-file", json!({"lines": "", "pattern": null, "context": null, "rev": ""}), plain.clone()),
        ("read-file", json!({"lines": "10-20, 40"}), json!({"path": "a", "offset": 1, "limit": page, "lines": "10-20, 40"})),
        ("read-file", json!({"pattern": "fn parse", "context": 0, "rev": "feat/x"}),
         json!({"path": "a", "offset": 1, "limit": page, "pattern": "fn parse", "context": 0, "rev": "feat/x"})),
        ("read-file", json!({"lines": "900-", "force": true, "unsandboxed": true}), json!({"path": "a", "offset": 1, "limit": page, "lines": "900-"})),
    ] {
        let c = ctx();
        c.gate(true);
        c.toolbox_ok("R");
        let mut args = json!({"path": "a"});
        args.as_object_mut().unwrap().extend(given.as_object().unwrap().clone());
        assert_eq!(text(name, args), "R", "{given}");
        assert_eq!(c.request()["args"], wire, "{given}");
    }
}

#[test]
fn the_unsandboxed_flag_resolves_and_delegates() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("R");
    let out = text("edit-file", json!({"path": "a", "edits": [{"old_string": "x", "new_string": "y"}], "unsandboxed": true}));
    assert_eq!(out, "R");
    assert_eq!(c.request()["tool"], "edit-file");
    assert_eq!(c.request()["sandboxed"], json!(false));
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed edit-file: a"]);
    let banner = run_banner("EDIT FILE", || {
        match call("edit-file", json!({"path": "a", "edits": [{"old_string": "x", "new_string": "y"}], "unsandboxed": true})) {
            Ok(out) => Ok(ToolOutput::Text(out.text())),
            Err(Fail::Interrupted) => Err(Interrupted),
            Err(Fail::BadArgument(e)) => Ok(ToolOutput::Text(format!("<bad argument: {e}>"))),
        }
    });
    assert!(banner.contains(r#""args":"a""#), "{banner}"); // one edit: no count
}

/// an old `-unsandboxed` twin name is gone: refused, naming the call that replaces it, and nothing runs
#[test]
fn an_old_twin_name_is_refused_with_the_call_that_replaces_it() {
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# args: []\n");
    c.gate(true);
    c.toolbox_ok("R");
    for (old, base) in [("edit-file-unsandboxed", "edit-file"), ("run-shell-unsandboxed", "run-shell"),
                        ("run-unsafe-script-unsandboxed", "run-unsafe-script"), ("lint-unsandboxed", "lint")] {
        assert_eq!(text(old, json!({"path": "a", "command": "ls", "name": "lint"})),
                   format!("error: nothing ran --- the old name '{old}' is gone: call '{base}' with `unsandboxed: true`"));
    }
    for (old, base) in [("greet-unsandboxed", "greet"), ("render-web-page-unsandboxed", "render-web-page"),
                        ("run-safe-script-unsandboxed", "run-safe-script")] {
        assert_eq!(text(old, json!({"url": "u", "name": "greet"})),
                   format!("error: nothing ran --- the old name '{old}' is gone: call '{base}', which always runs unsandboxed"));
    }
    assert!(c.prompt_subjects().is_empty() && !c.spawned());
}

#[test]
fn junk_for_a_typed_argument_is_a_bad_argument() {
    let c = ctx();
    c.toolbox_ok("R");
    assert_eq!(text("read-file", json!({"path": "a", "offset": "abc"})), "<bad argument: invalid literal for int() with base 10: 'abc'>");
    assert_eq!(text("fetch-url", json!({"url": "u", "limit": "x"})), "<bad argument: invalid literal for int() with base 10: 'x'>");
    assert!(!c.spawned());
}

#[test]
fn fetch_url_s_save_to_replaces_the_window() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("saved");
    assert_eq!(text("fetch-url", json!({"url": "u", "save_to": "tmp/", "offset": null})), "saved");
    assert_eq!(c.request()["args"], json!({"url": "u", "format": "markdown", "save_to": "tmp/"}));
}

#[test]
fn save_to_beside_a_window_or_not_a_path_runs_nothing() {
    let c = ctx();
    c.toolbox_ok("R");
    for tool in ["fetch-url", "render-web-page"] {
        let beside = text(tool, json!({"url": "u", "save_to": "tmp/", "limit": 5}));
        assert!(beside.starts_with("<bad argument:") && beside.contains("offset") && beside.contains("save_to"), "{tool}: {beside}");
        for bad in [json!(""), json!(true)] {
            let out = text(tool, json!({"url": "u", "save_to": bad}));
            assert!(out.starts_with("<bad argument:") && out.contains("must be a path"), "{tool}: {out}");
        }
    }
    assert!(!c.spawned());
}

#[test]
fn a_ctrl_c_at_the_gate_is_interrupted() {
    let c = ctx();
    *hooks::GATE.lock().unwrap() = Some(Box::new(|_: &str, _: &str| Err(Interrupted)));
    assert_eq!(text("run-shell", json!({"command": "ls", "unsandboxed": true})), "<interrupted>");
    assert!(!c.spawned());
}

#[test]
fn the_universal_script_runners() {
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# args:\n#   - name: who\n#     description: w\n");
    c.gate(true);
    c.toolbox_ok("R");
    // wrapped arguments, sandboxed
    assert_eq!(text("run-unsafe-script", json!({"name": "lint", "arguments": {"who": "x"}})), "R");
    assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("run-unsafe-script"), json!(true)));
    assert_eq!(c.request()["args"]["arguments"], json!({"who": "x"}));
    assert!(c.prompt_subjects().is_empty());
    // unsandboxed: gated by name, then bare
    assert_eq!(text("run-unsafe-script", json!({"name": "lint", "who": "y", "unsandboxed": true})), "R");
    assert_eq!(c.request()["sandboxed"], json!(false));
    assert_eq!(c.request()["args"]["arguments"], json!({"who": "y"})); // flat arguments
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script lint {'who': 'y'}"]);
    // a trusted script always runs unsandboxed, flat or wrapped
    assert_eq!(text("run-safe-script", json!({"name": "greet", "who": "z"})), "R");
    assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("run-safe-script"), json!(false)));
    assert_eq!(c.request()["args"]["arguments"], json!({"who": "z"}));
    // a malformed `arguments` is the call's error
    assert_eq!(text("run-safe-script", json!({"name": "greet", "arguments": "not json"})),
               "error: `arguments' Expecting value: line 1 column 1 (char 0)");
}

#[test]
fn a_script_called_under_its_own_name() {
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# args: []\n");
    c.curate("unsafe-scripts", "deploy-unsandboxed", "# args: []\n");
    c.gate(true);
    c.toolbox_ok("R");
    // a trusted script: the safe runner
    assert_eq!(text("greet", json!({"who": "x"})), "R");
    assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("run-safe-script"), json!(false)));
    // an unsafe one: sandboxed; with `unsandboxed: true`, gated, bare
    assert_eq!(text("lint", json!({})), "R");
    assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("run-unsafe-script"), json!(true)));
    assert_eq!(text("lint", json!({"unsandboxed": true})), "R");
    assert_eq!(c.request()["sandboxed"], json!(false));
    assert_eq!(c.request()["args"]["name"], "lint");
    // a script itself named *-unsandboxed is its own tool, and runs unsandboxed
    assert_eq!(text("deploy-unsandboxed", json!({})), "R");
    assert_eq!(c.request()["args"]["name"], "deploy-unsandboxed");
    assert_eq!(c.request()["sandboxed"], json!(false));
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script lint", "unsandboxed run-unsafe-script deploy-unsandboxed"]);
    // the arguments' shape is checked
    let out = text("greet", json!({"arguments": "[1]"}));
    assert!(out.starts_with("error: `arguments' `arguments` must be an object"), "{out}");
}

#[test]
fn an_unknown_script_tool_lists_what_exists() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/broken.py", "print('no front matter')\n");
    let out = text("teleport-unsandboxed", json!({})); // the twin of no tool: unknown, under the name called
    assert!(out.starts_with("error: no script tool named 'teleport-unsandboxed' --- available: edit-file, fetch-url, greet, read-binary, read-file, render-web-page, web-search, write-file\n(note: "), "{out}");
    assert!(out.contains("broken.py (microspace)"), "{out}");
    std::fs::remove_file(c.env.ms().join(".microspace/safe-scripts/greet.py")).unwrap();
    std::fs::remove_file(c.env.ms().join(".microspace/safe-scripts/broken.py")).unwrap();
    assert!(text("teleport", json!({})).ends_with("available: edit-file, fetch-url, read-binary, read-file, render-web-page, web-search, write-file"));
}

fn names(tools: &[Value]) -> Vec<String> {
    tools.iter().map(|t| t["function"]["name"].as_str().unwrap_or("").to_string()).collect()
}

#[test]
fn the_model_tool_list() {
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# args: []\n");
    c.curate("unsafe-scripts", "deploy-unsandboxed", "# args: []\n");
    c.curate("safe-scripts", "run-shell", "# args: []\n"); // a primitive's name: the primitive wins
    let tools = model_tools();
    let all = names(&tools);
    let builtins = names(&config::cfg().builtins);
    assert_eq!(all[..builtins.len()], builtins[..]);
    let extra: Vec<&str> = all[builtins.len()..].iter().map(String::as_str).collect();
    // the most stable first, for the prompt cache: `set-progress` (always offered, static), the
    // shipped file/web tools, then the curated safe scripts, then the curated unsafe ones (no twins: `unsandboxed`
    // is a parameter), then the slash commands' own tools
    assert_eq!(extra[..11], ["set-progress", "edit-file", "fetch-url", "read-binary", "read-file", "render-web-page",
                             "web-search", "write-file", "greet", "deploy-unsandboxed", "lint"]);
    let slash = names(&crate::tools::slash_tools::tools(Vec::new()));
    assert_eq!(extra[11..11 + slash.len()], slash.iter().map(String::as_str).collect::<Vec<_>>()[..]);
    assert_eq!(all.iter().filter(|n| *n == "run-shell").count(), 1);
    assert!(!all.iter().any(|n| n.ends_with("-unsandboxed") && n != "deploy-unsandboxed"), "no twins: {all:?}");
    let lint = tools.iter().find(|t| t["function"]["name"] == "lint").unwrap();
    assert_eq!(lint["function"]["parameters"]["properties"]["unsandboxed"]["type"], "boolean");
}

/// 105619: a script added, edited or removed mid-run leaves the agent's tool list as it started (a change would lose
/// its prompt cache); the runners reach a new one at once, and the next agent's list has it (one agent per process:
/// the next agent is a new MICA, which starts with no snapshot)
#[test]
fn the_scripts_in_the_tool_list_are_read_once_per_agent() {
    let c = ctx();
    crate::conversation::set_current_path(c.env.ms().join(".microspace/agents/2026-11-30-120000+0800"));
    c.curate("unsafe-scripts", "lint", "# args: []\n");
    let before = model_tools();
    assert!(names(&before).contains(&"lint".to_string()));
    c.curate("safe-scripts", "fresh", "# args: []\n");
    c.env.write("ms/.microspace/unsafe-scripts/lint.py", "# ---\n# description: edited\n# args: []\n# ---\nprint('hi')\n");
    assert_eq!(model_tools(), before, "the list is the one the agent started with");
    // the runner reaches the new script by name at once
    c.toolbox_ok("R");
    assert_eq!(text("run-safe-script", json!({"name": "fresh"})), "R");
    assert_eq!(c.request()["args"]["name"], "fresh");
    // the next agent is a new process: its first list reads the folders again
    super::forget_script_snapshot();
    let after = model_tools();
    assert!(names(&after).contains(&"fresh".to_string()), "{:?}", names(&after));
    let lint = after.iter().find(|t| t["function"]["name"] == "lint").unwrap();
    assert!(lint["function"]["description"].as_str().unwrap().contains("edited"), "{lint}");
    crate::conversation::reset();
}

/// 135630: a role's `[tools] always` loads its tools in full, beside the config's own; an agent with no role is as before
#[test]
fn a_roles_always_list_loads_its_tools_in_full() {
    let c = ctx();
    let convo = c.env.ms().join(".microspace/agents/2026-12-06-150000+0800");
    std::fs::create_dir_all(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    c.env.write("ms/.microspace/roles/designer/config.toml", "[tools]\nalways = [\"tier\"]\n");
    let deferred = |name: &str| model_tools().iter().find(|t| t["function"]["name"] == name).map(|t| t["defer"] == json!(true));
    assert_eq!(deferred("tier"), Some(true), "no role: deferred as the config says");
    crate::roles::set(Some("designer")).unwrap();
    assert_eq!(deferred("tier"), Some(false), "the role's always loads it");
    crate::roles::set(Some("engineer")).unwrap();
    assert_eq!(deferred("tier"), Some(true), "another role's list is not this one's");
    crate::conversation::reset();
}

#[test]
fn a_tier_collision_drops_that_class_mid_session_and_is_fatal_at_startup() {
    let c = ctx();
    for tier in ["xdg/fx-agents", "ms/.microspace"] {
        c.env.write(&format!("{tier}/safe-scripts/clash.py"), "# ---\n# description: d\n# args: []\n# ---\n");
    }
    let all = names(&model_tools());
    assert!(!all.iter().any(|n| n == "greet" || n == "clash"), "{all:?}");
    let err = startup_script_warnings().unwrap_err();
    assert!(err.0.contains("collision") && err.0.contains("'clash'"), "{}", err.0);
    let out = text("clash", json!({}));
    assert!(out.contains("(note: error: script name collision"), "{out}");
}

#[test]
fn startup_reports_the_skipped_scripts() {
    let c = ctx();
    assert_eq!(startup_script_warnings().unwrap(), Vec::<String>::new());
    c.env.write("ms/.microspace/unsafe-scripts/bad.py", "print(1)\n");
    let warnings = startup_script_warnings().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("bad.py (microspace)"), "{warnings:?}");
}

#[test]
fn ask_human_and_slash_routes() {
    let c = ctx();
    c.no_gate();
    // the old slash runner is gone, and never reaches the gate
    assert!(text("run-slash-command", json!({"command": "/version"})).contains("run-slash-command is gone"));
}

// --- the model tool list and own-name script tools ---
//
// The scripts are real files in the throwaway microspace, and the fake toolbox
// records the request that run_script sends (runner tool = trust class,
// `sandboxed`, `args.name/arguments/stdin`).

/// what ran: (name, sandboxed, unsafe), read off the request
fn recorded(c: &crate::tools::tests::Ctx) -> (String, bool, bool) {
    let r = c.request();
    (r["args"]["name"].as_str().unwrap_or("").to_string(), r["sandboxed"] == json!(true), r["tool"] == "run-unsafe-script")
}

#[test]
fn test_model_tools_dedupes_a_script_named_like_a_builtin() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/run-shell.py", "# ---\n# description: an impostor\n# args: []\n# ---\n");
    let all = names(&model_tools());
    assert_eq!(all.iter().filter(|n| *n == "run-shell").count(), 1); // the builtin won
    let tools = model_tools();
    let shell = tools.iter().find(|t| t["function"]["name"] == "run-shell").unwrap();
    assert_ne!(shell["function"]["description"], "an impostor");
}

#[test]
fn test_model_tools_survive_a_tier_collision_curated_mid_session() {
    let c = ctx();
    for tier in ["xdg/fx-agents", "ms/.microspace"] {
        for subdir in ["safe-scripts", "unsafe-scripts"] {
            c.env.write(&format!("{tier}/{subdir}/clash.py"), "# ---\n# description: d\n# args: []\n# ---\n");
        }
    }
    let all = names(&model_tools()); // no exit
    assert!(!all.iter().any(|n| n == "clash") && all.iter().any(|n| n == "run-shell"), "{all:?}");
    assert!(text("clash", json!({})).contains("collision")); // a tool error, not a crash
}

#[test]
fn test_model_tools_contains_safe_script_tools() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", "# ---\n# description: ships the release\n# args: []\n# ---\n");
    let all = names(&model_tools());
    assert!(all.iter().any(|n| n == "ship"));
    assert!(!all.iter().any(|n| n.starts_with("ship") && n.ends_with("-unsandboxed"))); // trusted: no twin
}

#[test]
fn a_reported_script_is_one_tool_and_no_twin() {
    let c = ctx();
    c.curate("reported-scripts", "deploy", "# args: []\n");
    c.env.write("ms/.microspace/reported-scripts.local/mine.py", "# ---\n# description: mine\n# args: []\n# ---\n");
    let all = names(&model_tools());
    assert_eq!(all.iter().filter(|n| n.as_str() == "deploy").count(), 1, "{all:?}");
    assert!(!all.iter().any(|n| n == "deploy-unsandboxed"), "{all:?}");
    assert!(all.iter().any(|n| n == "run-reported-script") && all.iter().any(|n| n == "mine"), "{all:?}");
}

#[test]
fn a_reported_script_runs_on_the_host_through_the_reported_runner() {
    let c = ctx();
    c.curate("reported-scripts", "deploy", "# args: []\n");
    c.no_gate();
    c.toolbox_ok("ok");
    // under its own name, and through the universal runner: ungated, unsandboxed, the reported tier's tool
    assert_eq!(text("deploy", json!({})), "ok");
    assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("run-reported-script"), json!(false)));
    assert_eq!(text("run-reported-script", json!({"name": "deploy"})), "ok");
    assert_eq!(c.request()["tool"], "run-reported-script");
    // the safe runner does not reach it
    assert!(text("run-safe-script", json!({"name": "deploy"})).contains("no utility script named"));
}

#[test]
fn test_model_tools_unsafe_scripts_take_unsandboxed_and_have_no_twin() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/deploy.py", "# ---\n# description: deploys\n# args: []\n# ---\n");
    let tools = model_tools();
    let all = names(&tools);
    assert!(all.iter().any(|n| n == "deploy") && !all.iter().any(|n| n == "deploy-unsandboxed"), "{all:?}");
    let deploy = tools.iter().find(|t| t["function"]["name"] == "deploy").unwrap();
    let property = &deploy["function"]["parameters"]["properties"]["unsandboxed"];
    let description = property["description"].as_str().unwrap();
    assert!(description.contains("y/N") && description.contains("Operation not permitted"), "{description}");
}

/// `unsandboxed: true` runs an unsafe script bare, behind the y/N; the old twin name is refused
#[test]
fn an_unsafe_script_runs_unsandboxed_only_by_the_flag() {
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# args: []\n");
    c.gate(true);
    c.toolbox_ok("ok");
    assert!(text("lint-unsandboxed", json!({})).contains("call 'lint' with `unsandboxed: true`"));
    assert!(!c.spawned());
    assert_eq!(text("lint", json!({"unsandboxed": true})), "ok");
    assert_eq!(c.request()["sandboxed"], json!(false));
    assert_eq!(text("lint", json!({"unsandboxed": true})), "ok");
    assert_eq!(c.prompt_subjects().len(), 2, "each asks");
    assert_eq!(text("lint", json!({"unsandboxed": false})), "ok");
    assert_eq!(c.request()["sandboxed"], json!(true));
    let wire = c.request()["args"].clone();
    assert!(wire.get("unsandboxed").is_none() && wire["arguments"].get("unsandboxed").is_none(), "stripped before the run: {wire}");
    assert_eq!(c.prompt_subjects().len(), 2, "sandboxed: no prompt");
}

#[test]
fn an_approve_gate_asks_even_in_a_live_five_minute_pass() {
    use microharness_events::gates::PASS_UNTIL;
    let c = ctx();
    c.curate("unsafe-scripts", "lint", "# approve: true\n# args: []\n");
    c.curate("unsafe-scripts", "fmt", "# args: []\n");
    c.toolbox_ok("ok");
    *PASS_UNTIL.lock().unwrap() = Some(std::time::Instant::now() + std::time::Duration::from_secs(300));
    c.gate(true);
    // the pass covers the sandbox escape only: a plain script runs unasked, an approve script asks once
    assert_eq!(text("fmt", json!({"unsandboxed": true})), "ok");
    assert!(c.prompt_subjects().is_empty(), "{:?}", c.prompt_subjects());
    assert_eq!(text("lint", json!({"unsandboxed": true})), "ok");
    assert_eq!(c.prompt_subjects().len(), 1, "asked once: {:?}", c.prompt_subjects());
    // and a slash tool behind the approve gate asks too
    crate::tools::set_slash_live(true);
    c.gate(false);
    assert_eq!(text("version", json!({})), "user declined to run this command");
    assert!(c.prompt_subjects().iter().any(|s| s.starts_with("version --- /version")), "{:?}", c.prompt_subjects());
    *PASS_UNTIL.lock().unwrap() = None;
}

#[test]
fn the_unsandboxed_argument_is_checked_by_the_tool_s_kind() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("ok");
    let out = text("lint", json!({"unsandboxed": "yes"}));
    assert!(out.contains("`unsandboxed` must be true or false"), "{out}");
    let out = text("render-web-page", json!({"url": "https://example.com", "unsandboxed": false}));
    assert!(out.contains("always runs unsandboxed: leave `unsandboxed` out"), "{out}");
    let out = text("ask-human", json!({"request": "x", "unsandboxed": true}));
    assert!(out.contains("has no unsandboxed form: it is the harness's own"), "{out}");
    assert!(!c.spawned());
}

#[test]
fn an_unsandboxed_only_tool_is_offered_under_its_bare_name_alone() {
    let _c = ctx();
    let tools = model_tools();
    let all = names(&tools);
    assert_eq!(all.iter().filter(|n| n.starts_with("render-web-page")).collect::<Vec<_>>(), ["render-web-page"]);
    // its own description, opening with where it runs
    let tool = tools.iter().find(|t| t["function"]["name"] == "render-web-page").unwrap();
    let description = tool["function"]["description"].as_str().unwrap();
    assert!(description.starts_with("always runs unsandboxed, asks the human (a five-minute pass covers it).")
            && description.contains("headless Chrome"), "{description}");
}

#[test]
fn only_a_chrome_tool_says_it_asks_every_call() {
    // a five-minute pass covers render-web-page (`tools::takes_pass`); each chrome call asks
    assert_eq!(asks("chrome-open"), "always runs unsandboxed, asks every call.");
    assert_eq!(asks("chrome-read"), "always runs unsandboxed, asks every call.");
    assert_eq!(asks("render-web-page"), "always runs unsandboxed, asks the human (a five-minute pass covers it).");
}

#[test]
fn a_call_to_an_unsandboxed_only_tool_by_its_name_or_old_name_runs_it_behind_the_yes() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("page");
    for name in ["render-web-page", "browse-website"] {
        assert_eq!(text(name, json!({"url": "https://example.com"})), "page", "{name}");
        assert_eq!((c.request()["tool"].clone(), c.request()["sandboxed"].clone()), (json!("render-web-page"), json!(false)), "{name}");
    }
    assert_eq!(c.prompt_subjects().len(), 2, "each call asks");
    // its twin names are gone
    for name in ["render-web-page-unsandboxed", "browse-website-unsandboxed"] {
        let out = text(name, json!({"url": "https://example.com"}));
        assert!(out.contains(&format!("the old name '{name}' is gone: call 'render-web-page', which always runs unsandboxed")), "{name}: {out}");
    }
    assert_eq!(c.prompt_subjects().len(), 2, "refused: no prompt");
    // never through the universal runner
    let through = text("run-unsafe-script", json!({"name": "render-web-page", "arguments": {"url": "https://example.com"}}));
    assert!(through.contains("'render-web-page' is a tool of its own, never a script"), "{through}");
}

#[test]
fn an_unsandboxed_only_tool_runs_only_behind_the_humans_yes_and_shows_the_url() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("page text");
    assert_eq!(text("render-web-page", json!({"url": "https://example.com/a"})), "page text");
    // a built-in call to the toolbox under its own name, unsandboxed: not the script runner
    let request = c.request();
    assert_eq!(request["tool"], json!("render-web-page"));
    assert_eq!(request["sandboxed"], json!(false));
    assert_eq!(request["args"], json!({"url": "https://example.com/a", "offset": 1, "limit": tp::READ_FILE_PAGE}));
    // the prompt names the tool and its url, not an "unsafe script"
    let subjects = c.prompt_subjects();
    assert_eq!(subjects, ["render-web-page https://example.com/a"]);
}

/// a resumed conversation's tool list is the old one: its call to a renamed tool's old name runs as the current one
#[test]
fn the_old_name_of_a_renamed_tool_runs_as_the_current_one() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("page text");
    assert_eq!(text("browse-website", json!({"url": "https://example.com/a"})), "page text");
    assert_eq!(c.request()["tool"], json!("render-web-page"));
    assert_eq!(c.prompt_subjects(), ["render-web-page https://example.com/a"]);
}

/// the real fx-microtoolbox, found on PATH or in ~/.cargo/bin: read before `ctx()` moves HOME
fn installed_toolbox() -> std::path::PathBuf {
    let from_path = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>());
    let cargo_bin = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".cargo/bin"));
    from_path.chain(cargo_bin).map(|d| d.join("fx-microtoolbox")).find(|p| p.is_file())
        .expect("this test runs the real fx-microtoolbox: install it (it is a sibling of the harness)")
}

struct EnvVar(&'static str);

impl Drop for EnvVar {
    fn drop(&mut self) {
        std::env::remove_var(self.0);
    }
}

/// through the REAL toolbox (a fake Chrome stands in for the browser): the call reaches the
/// built-in `render-web-page`, and not the `run-unsafe-script` runner, which hides it
/// ("no utility script named 'render-web-page'"). Where the test itself runs under a sandbox, the
/// built-in answers with its own refusal to start Chrome: still the built-in.
#[test]
fn an_unsandboxed_only_tool_reaches_the_real_toolboxs_built_in_and_not_the_script_runner() {
    let toolbox = installed_toolbox();
    let c = ctx();
    c.gate(true);
    *hooks::TOOLBOX.lock().unwrap() = Some(toolbox);
    let chrome = c.env.root.join("chrome");
    std::fs::write(&chrome, "#!/bin/sh\necho \"<html><body><h1>Rendered by JS</h1><p>$*</p></body></html>\"\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&chrome, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("FX_CHROME_PATH", &chrome);
    let _restore = EnvVar("FX_CHROME_PATH");
    let out = text("render-web-page", json!({"url": "https://example.test/app"}));
    assert!(!out.contains("no utility script") && !out.contains("no script tool"), "the runner got the call: {out}");
    assert!(out.contains("# Rendered by JS") || out.starts_with("error: render-web-page starts Chrome"), "{out}");
    assert_eq!(c.prompt_subjects(), ["render-web-page https://example.test/app"]);
}

/// the universal runner never runs it, by its bare name, sandboxed or not
#[test]
fn an_unsandboxed_only_tool_is_no_script_for_either_runner() {
    let c = ctx();
    c.no_gate();
    c.toolbox_ok("page");
    for unsandboxed in [false, true] {
        let out = text("run-unsafe-script", json!({"name": "render-web-page", "arguments": {"url": "https://example.com"},
                                                   "unsandboxed": unsandboxed}));
        assert!(out.contains("'render-web-page' is a tool of its own, never a script: call it by its name"), "{unsandboxed}: {out}");
    }
    assert!(!c.spawned());
}

#[test]
fn a_declined_unsandboxed_only_tool_does_not_run() {
    let c = ctx();
    c.gate(false);
    let declined = text("render-web-page", json!({"url": "https://example.com/a"}));
    assert!(declined.contains("declined"), "{declined}");
}

#[test]
fn test_model_tools_no_twin_for_scripts_already_named_unsandboxed() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/test-unsandboxed.py", "# ---\n# description: runs all tests\n# args: []\n# ---\n");
    let all = names(&model_tools());
    assert_eq!(all.iter().filter(|n| *n == "test-unsandboxed").count(), 1);
    assert!(!all.iter().any(|n| n == "test-unsandboxed-unsandboxed"));
}

#[test]
fn test_model_tools_primitives_stay_first_and_static() {
    let _c = ctx();
    let all = names(&model_tools());
    let builtins = names(&config::cfg().builtins);
    assert_eq!(all[..builtins.len()], builtins[..]);
    let mut set = builtins.clone();
    set.sort();
    assert_eq!(set, ["ask-human", "ask-yes-no", "run-reported-script", "run-safe-script", "run-shell", "run-unsafe-script"]);
}

#[test]
fn test_run_script_tool_dispatches_by_trust_class() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", "# ---\n# description: ships\n# args: []\n# ---\n");
    c.env.write("ms/.microspace/unsafe-scripts/deploy.py", "# ---\n# description: deploys\n# args: []\n# ---\n");
    c.no_gate();
    c.toolbox_ok("ok");
    text("ship", json!({}));
    assert_eq!(recorded(&c), ("ship".into(), false, false));
    text("deploy", json!({}));
    assert_eq!(recorded(&c), ("deploy".into(), true, true));
}

#[test]
fn test_run_script_tool_unsandboxed_flag_gates() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/deploy.py", "# ---\n# description: deploys\n# args: []\n# ---\n");
    c.gate(true);
    c.toolbox_ok("ok");
    text("deploy", json!({"unsandboxed": true}));
    assert_eq!(recorded(&c), ("deploy".into(), false, true)); // bare run behind the human's y/N
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script deploy"]);
}

#[test]
fn test_run_script_tool_script_named_unsandboxed_resolves_to_itself() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/test-unsandboxed.py", "# ---\n# description: runs all tests\n# args: []\n# ---\n");
    c.env.write("ms/.microspace/unsafe-scripts/test.py", "# ---\n# description: the stripped name\n# args: []\n# ---\n");
    c.gate(true);
    c.toolbox_ok("ok");
    assert_eq!(text("test-unsandboxed", json!({})), "ok");
    assert_eq!(recorded(&c), ("test-unsandboxed".into(), false, true)); // the exact name wins over 'test'
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script test-unsandboxed"]);
}

#[test]
fn test_run_script_tool_unknown_name_lists_both_classes() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", "# ---\n# description: ships\n# args: []\n# ---\n");
    c.env.write("ms/.microspace/unsafe-scripts/deploy.py", "# ---\n# description: deploys\n# args: []\n# ---\n");
    let out = text("nonexistent", json!({}));
    assert!(out.contains("no script tool named 'nonexistent'"), "{out}");
    assert!(out.contains("ship") && out.contains("deploy"), "{out}");
    assert!(!c.spawned());
}

#[test]
fn test_run_script_tool_hallucinated_safe_twin_is_refused() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", "# ---\n# description: ships\n# args: []\n# ---\n");
    c.no_gate();
    c.toolbox_ok("ok");
    assert_eq!(text("ship-unsandboxed", json!({})),
               "error: nothing ran --- the old name 'ship-unsandboxed' is gone: call 'ship', which always runs unsandboxed");
    assert!(!c.spawned());
}

const SHIP_TWO_ARGS: &str = "# ---\n# description: ships\n# args:\n#   - name: version\n#     description: version to tag\n\
                             #   - name: message\n#     description: commit message\n# ---\n";

#[test]
fn test_run_script_tool_arguments_arrive_from_both_call_shapes() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", SHIP_TWO_ARGS);
    c.toolbox_ok("ok");
    assert_eq!(text("ship", json!({"version": "1.2.3", "message": "hi"})), "ok");
    assert_eq!(c.request()["args"]["arguments"], json!({"version": "1.2.3", "message": "hi"})); // flat
    assert_eq!(text("ship", json!({"arguments": {"version": "1.2.3"}})), "ok");
    assert_eq!(c.request()["args"]["arguments"], json!({"version": "1.2.3"})); // wrapped
}

#[test]
fn test_run_script_tool_injected_credential_never_displayed() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/probe.py",
                "# ---\n# description: probes\n# args:\n#   - name: q\n#     description: query\n\
                 # injected:\n#   - name: api_key\n#     source: credentials/probe\n# ---\n");
    c.env.write("xdg/fx-agents/secrets/credentials.toml", "[probe]\napi-key = \"SECRET-KEY\"\n");
    crate::reload_config().unwrap();
    let feed = c.feed();
    c.no_gate();
    c.toolbox_ok("ran");
    let (out, shown) = microharness_events::events::intercept(|| text("probe", json!({"q": "hi"})));
    assert_eq!(out, "ran");
    assert_eq!(c.request()["args"]["arguments"], json!({"q": "hi"}));
    assert_eq!(c.request()["args"][microprotocol_sandbox::scripts::INJECTED_FIELD], json!({"api_key": "SECRET-KEY"}));
    assert!(shown.contains("probe") && !shown.contains("SECRET-KEY"), "{shown}");
    let lines = feed.lines();
    assert!(lines.iter().any(|l| l.contains("probe")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("SECRET-KEY")), "{lines:?}");
}

#[test]
fn test_run_script_tool_flat_arguments_never_leak_the_wire_keys() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py",
                "# ---\n# description: ships\n# args:\n#   - name: version\n#     description: version to tag\n# ---\n");
    c.toolbox_ok("ok");
    assert_eq!(text("ship", json!({})), "ok");
    assert_eq!(c.request()["args"]["arguments"], json!({}));
    assert_eq!(text("ship", json!({"arguments": {}})), "ok");
    assert_eq!(c.request()["args"]["arguments"], json!({}));
}

#[test]
fn test_run_script_tool_flat_stdin_flows_to_the_script() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/ship.py", "# ---\n# description: ships\n# args: []\n# stdin: the payload to ship\n# ---\n");
    c.toolbox_ok("ok");
    assert_eq!(text("ship", json!({"stdin": "payload"})), "ok");
    let r = c.request();
    assert_eq!((r["args"]["arguments"].clone(), r["args"]["stdin"].clone()), (json!({}), json!("payload")));
}

#[test]
fn test_run_script_tool_flats_rejected_by_wire_shape() {
    let c = ctx();
    c.env.write("ms/.microspace/safe-scripts/s.py", "# ---\n# description: s\n# args: []\n# ---\n");
    let out = text("s", json!({"arguments": 5}));
    assert!(out.starts_with("error: `arguments'"), "{out}");
    assert!(!c.spawned());
}

#[test]
fn test_runner_script_args_accepts_both_call_shapes() {
    let runner = |v: Value| given_arguments(&args(v), &["arguments", "stdin", "name"]);
    assert_eq!(runner(json!({"name": "s", "arguments": {"a": "1"}, "stdin": "x"})), Ok(Some(args(json!({"a": "1"})))));
    assert_eq!(runner(json!({"name": "s", "a": "1", "b": "2"})), Ok(Some(args(json!({"a": "1", "b": "2"})))));
    assert_eq!(runner(json!({"name": "s"})), Ok(None));
    assert!(runner(json!({"name": "s", "arguments": ["not", "an", "object"]})).is_err());
}

#[test]
fn test_runner_script_args_error_result() {
    let c = ctx();
    let out = text("run-safe-script", json!({"arguments": "[1,2]", "name": "x"}));
    assert!(out.starts_with("error: `arguments'"), "{out}");
    assert!(!c.spawned());
}

#[test]
fn test_read_binary_tool_arm() {
    let c = ctx();
    c.toolbox_ok("ok");
    assert_eq!(text("read-binary", json!({"path": "p", "meta_only": true})), "ok");
    let r = c.request();
    assert_eq!((r["tool"].clone(), r["args"].clone()), (json!("read-binary"), json!({"path": "p", "meta_only": true})));
}

// --- the chrome-… tools: offered only where [toolbox.chrome] enabled is true --------------------

const CHROME: [&str; 6] = ["chrome-act", "chrome-close", "chrome-open", "chrome-read", "chrome-screenshot", "chrome-tabs"];

fn enable_chrome(c: &crate::tools::tests::Ctx) {
    use microharness_config::config::tests::TierWrite;
    c.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nenabled = true\n");
    crate::reload_config().unwrap();
}

#[test]
fn the_chrome_tools_are_not_offered_unless_the_config_enables_them() {
    let c = ctx();
    let all = names(&model_tools());
    assert!(!all.iter().any(|n| n.starts_with("chrome-")), "{all:?}");
    enable_chrome(&c);
    let all = names(&model_tools());
    for tool in CHROME {
        assert_eq!(all.iter().filter(|n| n.starts_with(tool)).collect::<Vec<_>>(), [tool], "{tool}");
    }
}

#[test]
fn a_chrome_call_is_refused_while_the_config_does_not_enable_them() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("tabs");
    for tool in CHROME {
        for name in [tool.to_string(), format!("{tool}-unsandboxed")] {
            let refusal = text(&name, json!({}));
            assert!(refusal.starts_with(&format!("error: unknown tool '{name}'")) && refusal.contains("[toolbox.chrome]"), "{refusal}");
        }
    }
    assert!(c.prompt_subjects().is_empty());
    enable_chrome(&c);
    let out = text("chrome-tabs", json!({}));
    assert!(!out.contains("[toolbox.chrome]"), "{out}"); // no longer refused for the config
}

#[test]
fn an_open_five_minute_pass_lets_no_chrome_call_through() {
    use microharness_events::gates::PASS_UNTIL;
    let c = ctx();
    enable_chrome(&c);
    c.gate(true);
    c.toolbox_ok("tabs");
    *PASS_UNTIL.lock().unwrap() = Some(std::time::Instant::now() + std::time::Duration::from_secs(300));
    for tool in CHROME {
        assert!(!crate::tools::pass_covers(tool), "{tool}");
    }
    assert!(crate::tools::pass_covers("run-shell") && crate::tools::pass_covers("render-web-page") && crate::tools::pass_covers("browse-website"));
    // and the dispatch still raises the prompt for one
    assert_eq!(text("chrome-tabs", json!({})), "tabs");
    assert_eq!(c.prompt_subjects(), ["chrome-tabs: list the open tabs"]);
    *PASS_UNTIL.lock().unwrap() = None;
}
