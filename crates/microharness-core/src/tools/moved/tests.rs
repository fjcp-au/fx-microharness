//! The moved tools go to a toolbox at protocol 12 as one exec each, only when the harness offers them; otherwise the old
//! path runs (the ask an exec makes, and the line it relays, are `cores::toolhost`'s and `tool_asks`' tests)

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use microharness_events::events;
use microprotocol::tool_ask::{AskKind, TOOL_ASKS};
use microprotocol::ui_events::{Request, HARNESS_FEATURE_AGENT_STOP, HARNESS_FEATURE_PACING, HARNESS_FEATURE_START_AGENT};
use serde_json::json;

use super::*;
use crate::cores::toolhost;
use crate::cores::toolhost::tests::{control, stub};

const TOOLS_PROTOCOL: u64 = microprotocol::tool_ask::TOOLBOX_TOOLS_PROTOCOL as u64;

/// the harness offers these features, as FXMacroscope's does
fn offer(features: &[&str]) {
    crate::ui::viewer::heard(Request::Harness { features: features.iter().map(|f| f.to_string()).collect(),
                                                version: "6.16.0".into(), fenced_links: vec![] });
}

/// counts the lines the old path sends, agents' and the macro lines' (their stand-in harnesses answer none)
fn count_old_lines() -> Arc<AtomicUsize> {
    let sent = Arc::new(AtomicUsize::new(0));
    let (agents, lines) = (Arc::clone(&sent), Arc::clone(&sent));
    crate::tools::shells::test_harness::set(move |_| {
        agents.fetch_add(1, Ordering::SeqCst);
        vec![]
    });
    macro_lines::test_harness::set(move |_| {
        lines.fetch_add(1, Ordering::SeqCst);
        vec![]
    });
    sent
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// everything back to rest
fn rest() {
    toolhost::stop();
    crate::tools::shells::test_harness::clear();
    macro_lines::test_harness::clear();
    crate::ui::viewer::reset();
}

fn said(result: Option<ToolResult>) -> Option<Option<String>> {
    result.map(|r| r.ok().map(|o| o.text()))
}

#[test]
fn an_offered_moved_tool_goes_to_a_toolbox_at_level_12_as_one_exec_and_no_old_line() {
    let c = crate::tools::tests::ctx();
    let old = count_old_lines();
    offer(&[HARNESS_FEATURE_START_AGENT, "line-pause"]);
    let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, "");
    let given = args(json!({"name": "helper", "tier": "small", "role": "coding", "task": "t"}));
    let started = said(run_tool("start-agent", &given, None));
    let slept = said(run_tool("agent-sleep", &args(json!({"agent": "notes"})), None));
    rest();
    assert_eq!(started, Some(Some("ran".to_string())));
    assert_eq!(slept, Some(Some("ran".to_string())));
    let execs: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").collect();
    assert_eq!(execs.len(), 2, "{execs:?}");
    let request = &execs[0]["request"];
    assert_eq!((request["tool"].as_str(), request["sandboxed"].as_bool()), (Some("start-agent"), Some(false)), "never in a sandbox");
    assert_eq!(request["args"], Value::Object(given), "the args go as given");
    assert_eq!(execs[1]["request"]["tool"], "agent-sleep");
    assert_eq!(old.load(Ordering::SeqCst), 0, "the old path sent nothing");
}

#[test]
fn an_older_toolbox_or_a_tool_not_offered_takes_the_old_path() {
    let c = crate::tools::tests::ctx();
    offer(&[HARNESS_FEATURE_START_AGENT]);
    let (_dir, _rx) = stub(&c, TOOLS_PROTOCOL - 1, "");
    let at_11 = ["list-agents", "ask-human", "version"].map(|t| run_tool(t, &Map::new(), None).is_none());
    toolhost::stop();
    let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, "");
    // start-agent is offered (and the stop tools beside it); set-pacing (pacing) and a macro line are not
    let not_offered = ["set-pacing", "mail-deliver"].map(|t| run_tool(t, &Map::new(), None).is_none());
    // a command runs on the session: a call that doesn't hold it gets the old path's refusal
    let no_session = run_tool("version", &Map::new(), None).is_none();
    let not_moved = ["read-file", "write-file"].map(|t| run_tool(t, &Map::new(), None).is_none());
    rest();
    assert_eq!(at_11, [true; 3], "a toolbox at 11 has no such built-ins");
    assert_eq!(not_offered, [true; 2]);
    assert!(no_session);
    assert_eq!(not_moved, [true; 2]);
    assert!(control(&dir).iter().all(|l| l["type"] != "exec"), "nothing went to the toolbox");
}

/// the moved tools that ask by mitp's table: every one `is_moved` takes but the commands (theirs is the commands table)
fn asking_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = agents::TOOLS.iter().chain(agents::STOP_TOOLS.iter()).copied().collect();
    names.push(pacing::TOOL);
    names.extend(macro_lines::COMMANDS.iter().map(|(name, _, _)| *name));
    names.extend(HUMAN_TOOLS);
    names
}

/// the line tools of mitp's ask table, each with the first line type it may ask
fn line_tools() -> Vec<(&'static str, &'static str)> {
    TOOL_ASKS.iter().filter(|(_, kind, _)| matches!(kind, AskKind::Line)).map(|(tool, _, types)| (*tool, types[0])).collect()
}

/// a stub arm: the exec of control call 80 asks for its tool's line, reads the answer and ends with `asked`
fn line_arm() -> String {
    // a pacing line must be a known change, or it is refused before it is relayed (`pacing::known_change`)
    let extra = |tool: &str| if tool == pacing::TOOL { r#", "policy": "finish""# } else { "" };
    let kinds: String = line_tools().iter().map(|(tool, line)| format!("        {tool}) kind={line}; extra='{}';;\n", extra(tool))).collect();
    format!(r#"    *'"call": 80'*)
      tool=$(grep -o '"tool": *"[^"]*"' <<<"$line" | head -1 | sed 's/.*"\([^"]*\)"$/\1/')
      case "$tool" in
{kinds}      esac
      echo "{{\"type\": \"ask\", \"call_id\": 80, \"kind\": \"line\", \"body\": {{\"type\": \"$kind\"$extra}}}}"
      read -r a; printf '%s\n' "$a" >> 'DIR/control'
      id=$(grep -o '"id": *[0-9]*' <<<"$line" | head -1 | grep -o '[0-9]*$')
      echo "{{\"type\": \"exec_result\", \"id\": $id, \"response\": {{\"ok\": true, \"result\": \"asked\"}}}}";;"#)
}

#[test]
fn every_moved_tool_s_routed_call_asks_its_own_line_and_gets_the_harness_s_answer() {
    let c = crate::tools::tests::ctx();
    let mut features = vec![HARNESS_FEATURE_START_AGENT, HARNESS_FEATURE_AGENT_STOP, HARNESS_FEATURE_PACING];
    features.extend(macro_lines::COMMANDS.iter().flat_map(|(_, f, _)| f.iter().copied()));
    offer(&features);
    crate::tools::pacing::set_away(false);
    *crate::tools::hooks::GATE.lock().unwrap() = Some(Box::new(|_: &str, _: &str| Ok((true, String::new()))));
    let old_agents = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&old_agents);
    crate::tools::shells::test_harness::set(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        vec![]
    });
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&relayed);
    macro_lines::test_harness::set(move |line| {
        recorded.lock().unwrap().push(line["type"].as_str().unwrap_or_default().to_string());
        vec![json!({"type": "tool-answer", "req": line["req"], "line": line["type"], "ok": true})]
    });
    let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, &line_arm());
    let tools = line_tools();
    toolhost::set_current_call(80);
    let results: Vec<_> = tools.iter()
        .map(|(tool, _)| events::with_call("toolu_moved", tool, &Map::new(), true, || said(run_tool(tool, &Map::new(), None))))
        .collect();
    toolhost::set_current_call(0);
    rest();
    crate::tools::hooks::clear();
    let relayed = relayed.lock().unwrap().clone();
    for ((tool, _), result) in tools.iter().zip(&results) {
        assert_eq!(result, &Some(Some("asked".to_string())), "{tool} was routed and asked");
    }
    // each call's line reached the harness once, and the old path sent nothing
    assert_eq!(relayed, tools.iter().map(|(_, line)| line.to_string()).collect::<Vec<_>>());
    assert_eq!(old_agents.load(Ordering::SeqCst), 0);
    let execs: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").collect();
    assert_eq!(execs.iter().map(|e| e["request"]["tool"].as_str().unwrap_or_default()).collect::<Vec<_>>(),
               tools.iter().map(|(tool, _)| *tool).collect::<Vec<_>>(), "one exec per tool");
    let answers: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "answer").collect();
    assert_eq!(answers.len(), tools.len(), "{answers:?}");
    assert!(answers.iter().all(|a| a["call_id"] == 80 && a["ok"] == true), "{answers:?}");
}

#[test]
fn the_moved_tools_that_ask_by_the_table_are_the_ask_table_s_tools() {
    let mut moved = asking_names();
    let mut table: Vec<&str> = TOOL_ASKS.iter().map(|(tool, _, _)| *tool).collect();
    moved.sort_unstable();
    table.sort_unstable();
    assert_eq!(moved, table, "the toolbox offers what mitp's table lets ask, no more and no less");
    assert!(moved.iter().all(|name| is_moved(name) && !is_command_tool(name)));
}

#[test]
fn the_human_tools_go_to_a_toolbox_at_level_12_with_no_session_and_no_feature() {
    let c = crate::tools::tests::ctx();
    let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, "");
    let ran = ["ask-human", "ask-yes-no", "set-progress", "end-agent"].map(|t| said(run_tool(t, &Map::new(), None)));
    rest();
    assert_eq!(ran, [Some(Some("ran".to_string())), Some(Some("ran".to_string())), Some(Some("ran".to_string())), Some(Some("ran".to_string()))]);
    let tools: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").map(|l| l["request"]["tool"].clone()).collect();
    assert_eq!(tools, [json!("ask-human"), json!("ask-yes-no"), json!("set-progress"), json!("end-agent")]);
}

#[test]
fn a_command_whose_call_holds_the_session_goes_to_a_toolbox_at_level_12_as_one_exec() {
    let c = crate::tools::tests::ctx();
    let (dir, _rx) = stub(&c, TOOLS_PROTOCOL, "");
    let mut session = crate::cores::Session::default();
    let ran = said(run_tool("version", &Map::new(), Some(&mut session)));
    rest();
    assert_eq!(ran, Some(Some("ran".to_string())));
    let tools: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").map(|l| l["request"]["tool"].clone()).collect();
    assert_eq!(tools, [json!("version")], "the command's own tool, run by the toolbox's harness-command");
    let sandboxed: Vec<Value> = control(&dir).into_iter().filter(|l| l["type"] == "exec").map(|l| l["request"]["sandboxed"].clone()).collect();
    assert_eq!(sandboxed, [json!(false)], "never in a sandbox");
}

/// the fixed list of tools that run outside the sandbox, name by name: a tool joins it only by changing this test.
/// Each must be a toolbox built-in that only asks the harness over fd 3
#[test]
fn the_tools_that_run_unsandboxed_are_these_and_no_more() {
    let mut every: Vec<&str> = asking_names();
    every.extend(slash_tools::names());
    every.extend(["read-file", "write-file", "run-shell", "run-unsafe-script", "run-safe-script", "render-web-page", "reminder-set",
                  "reminder-cancel", "shell-wait", "shell-interrupt"]);
    let mut unsandboxed: Vec<&str> = every.into_iter().filter(|name| runs_unsandboxed(name)).collect();
    unsandboxed.sort_unstable();
    unsandboxed.dedup();
    let mut fixed = vec![
        // the agents' tools and set-pacing
        "start-agent", "list-agents", "stop-agent-after-turn", "carry-on-agent", "set-pacing",
        // the human tools
        "ask-human", "ask-yes-no", "set-progress", "end-agent",
        // the macro harness's lines
        "microspace-list", "microspace-new", "agent-sleep", "agent-sleep-idle", "agent-wake", "agent-archive", "mail-recipient", "agent-relink",
        "mail-deliver", "mail-mover-restart", "resume-start",
        // the commands, each run by the toolbox's harness-command
        "agent", "agent-rename", "agent-delete", "agent-restart", "context-compact", "context-clear", "remember", "role", "attachments",
        "version", "provider", "model", "tier", "claude-account", "file-view", "file-edit", "star-on", "star-off", "stay-awake-on",
        "stay-awake-off", "emergency-on", "emergency-off", "send-command",
    ];
    fixed.sort_unstable();
    assert_eq!(unsandboxed, fixed);
}

#[test]
fn the_moved_tools_are_agents_pacing_the_macro_lines_the_human_tools_and_the_commands() {
    let moved = ["start-agent", "list-agents", "stop-agent-after-turn", "carry-on-agent", "set-pacing", "agent-relink",
                 "ask-human", "set-progress", "end-agent", "agent-rename", "model"];
    for name in moved {
        assert!(is_moved(name), "{name}");
    }
    assert!(is_command_tool("agent-rename") && !is_command_tool("agent-sleep"), "a macro line is no command");
    for name in ["read-file", "run-shell", "reminder-set"] {
        assert!(!is_moved(name), "{name}");
    }
}
