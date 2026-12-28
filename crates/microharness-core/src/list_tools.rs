//! `fx-microharness --list-tools [--json]`: list the tools this build ships, with
//! where each runs and what its call meets, with no session, no config, no
//! provider and no network. The shipped set only: the builtins, the toolbox's
//! shipped tier, the harness's own tools and the slash commands' tools, each
//! whether or not a session would offer it; never a tier's curated scripts or
//! an MCP server's tools, which vary by machine and microspace. fx-microskills'
//! release-gate hint reads it.
//!
//! Output, sorted by name: one line per tool, or with `--json` one JSON array
//! of `{name, runs, gate}` (the words are `dispatch::runs_and_gate`'s). Exit
//! codes: 0 listed; 2 a usage error.

use serde_json::{json, Value};

use microharness_config::config::Fallible;
use crate::tools::dispatch;

pub const USAGE: &str = "usage: fx-microharness --list-tools [--json]";

/// the shipped tools, each with its `runs` and `gate`, sorted by name
pub fn to_json() -> Value {
    Value::Array(dispatch::shipped_tool_names().iter().map(|name| {
        let (runs, gate) = dispatch::runs_and_gate(name);
        json!({"name": name, "runs": runs, "gate": gate})
    }).collect())
}

/// the command: `args` follow `--list-tools`
pub fn main(args: &[String]) -> Fallible<i32> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => {
            eprintln!("{USAGE}");
            return Ok(2);
        }
    };
    if json {
        println!("{}", microprotocol_util::pyfmt::dumps(&to_json()));
    } else {
        for name in dispatch::shipped_tool_names() {
            let (runs, gate) = dispatch::runs_and_gate(&name);
            println!("{name:<24} {runs:<8} {gate}");
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> Value {
        to_json().as_array().unwrap().iter().find(|t| t["name"] == name).cloned()
            .unwrap_or_else(|| panic!("{name} is not listed"))
    }

    #[test]
    fn every_kind_of_shipped_tool_is_listed_once_and_sorted() {
        let names = dispatch::shipped_tool_names();
        assert!(!names.iter().any(|n| n == "output-show"), "output-show is gone: {names:?}");
        for name in ["run-shell", "ask-human", "read-file", "file-list", "chrome-act", "render-web-page", "shell-wait",
                     "start-agent", "carry-on-agent", "reminder-set", "reminder-cancel", "set-pacing", "end-agent", "set-progress",
                     "editor-read", "agent-rename", "mail-deliver"] {
            assert!(names.iter().any(|n| n == name), "{name} missing from {names:?}");
        }
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(names, sorted);
    }

    #[test]
    fn each_tool_says_where_it_runs_and_what_it_asks() {
        let expect = [
            ("read-file", "either", "approve-unsandboxed"), ("run-shell", "either", "approve-unsandboxed"),
            ("run-unsafe-script", "either", "approve-unsandboxed"), ("run-safe-script", "host", "none"),
            ("run-reported-script", "host", "reported"), ("chrome-act", "host", "approve"),
            ("chrome-read", "host", "approve-or-read-pass"), ("chrome-screenshot", "host", "approve-or-read-pass"),
            ("chrome-tabs", "host", "approve-or-read-pass"), ("chrome-open", "host", "approve"),
            ("render-web-page", "host", "approve-or-pass"), ("ask-human", "harness", "none"),
            ("file-list", "harness", "none"), ("reminder-set", "harness", "none"), ("reminder-cancel", "harness", "none"), ("set-pacing", "harness", "approve"),
            ("agent-rename", "harness", "approve"), ("agent-restart", "harness", "none"),
        ];
        for (name, runs, gate) in expect {
            assert_eq!(row(name), json!({"name": name, "runs": runs, "gate": gate}));
        }
        assert!(to_json().as_array().unwrap().iter().all(|t| t["runs"] != "unknown"));
    }

    #[test]
    fn a_stray_argument_is_a_usage_error() {
        assert_eq!(main(&["--text".to_string()]).unwrap(), 2);
    }
}
