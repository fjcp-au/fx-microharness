//! `fx-microharness --list-tools [--json]` through the real binary: the shipped
//! tools, for fx-microskills' release-gate hint, and never a microspace's own.

use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

#[test]
fn the_json_lists_the_shipped_tools_and_no_microspace_script() {
    let env = common::env();
    env.write("ms/.microspace/safe-scripts/only-here.py", "# ---\n# description: a microspace's own\n# args: []\n# timeout: 60\n# ---\nprint('hi')\n");
    let r = env.run(BIN, &["--list-tools", "--json"]);
    assert_eq!((r.code, r.stderr.as_str()), (0, ""));
    let tools: Value = serde_json::from_str(r.stdout.trim()).unwrap();
    let tools = tools.as_array().unwrap();
    let row = |name: &str| tools.iter().find(|t| t["name"] == name).cloned();
    assert_eq!(row("run-shell"), Some(json!({"name": "run-shell", "runs": "either", "gate": "approve-unsandboxed"})));
    assert_eq!(row("reminder-set"), Some(json!({"name": "reminder-set", "runs": "harness", "gate": "none"})));
    assert_eq!(row("schedule-prompt"), None, "the reminders replaced it");
    assert_eq!(row("chrome-open"), Some(json!({"name": "chrome-open", "runs": "host", "gate": "approve"})));
    assert_eq!(row("only-here"), None);
}

#[test]
fn the_text_has_a_line_per_tool_and_a_stray_argument_is_a_usage_error() {
    let env = common::env();
    let r = env.run(BIN, &["--list-tools"]);
    assert_eq!(r.code, 0);
    assert!(r.stdout.lines().any(|l| l.split_whitespace().collect::<Vec<_>>() == ["start-agent", "harness", "none"]), "{}", r.stdout);
    let r = env.run(BIN, &["--list-tools", "--yaml"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("usage: fx-microharness --list-tools [--json]"), "{}", r.stderr);
}
