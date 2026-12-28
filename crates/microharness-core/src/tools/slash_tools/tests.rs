use super::*;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// with no [tools] lists, each command meets its gate in code: `model`, `tier`, `context-clear` and `context-compact` run at
/// once, `emergency-on` asks
#[test]
fn the_gates_in_code_stand_with_no_list() {
    for name in ["file-view", "file-edit", "agent-restart", "star-on", "star-off", "stay-awake-on", "stay-awake-off", "emergency-off",
                 "model", "tier", "context-clear", "context-compact"] {
        assert_eq!(gate_in_force(name), Some((Gate::None, DEFAULT_SOURCE.to_string())), "{name}");
    }
    for name in ["agent", "agent-rename", "agent-delete", "remember", "attachments", "version", "provider", "claude-account",
                 "emergency-on"] {
        assert_eq!(gate_in_force(name), Some((Gate::Approve, DEFAULT_SOURCE.to_string())), "{name}");
    }
    assert_eq!(gate_of("quit"), None);
}

/// a send asks as the command it sends: `provider` asks, `tier` and `model` don't, by default
#[test]
fn a_send_meets_the_sent_commands_gate() {
    assert_eq!(sent_gate("/send-command a b provider glm").map(|g| g.0), Some(Gate::Approve));
    assert_eq!(sent_gate("/send-command a tier large").map(|g| g.0), Some(Gate::None));
    assert_eq!(sent_gate("/send-command a /Model opus").map(|g| g.0), Some(Gate::None));
    assert_eq!(sent_gate("/send-command a help x"), None);
    // the tool as a whole asks, since one command it sends does
    assert_eq!(gate_of(crate::agent_command::COMMAND), Some(Gate::Approve));
    let description = definition(tool(crate::agent_command::COMMAND).unwrap())["function"]["description"].as_str().unwrap().to_string();
    assert!(description.contains(" asks the human's y/N when it sends provider."), "{description}");
}

/// clearing and compacting say in their description that they ask nothing and run when the turn ends (135631)
#[test]
fn clear_and_compact_say_they_run_at_the_turn_s_end() {
    for name in ["context-clear", "context-compact"] {
        let description = definition(tool(name).unwrap())["function"]["description"].as_str().unwrap().to_string();
        assert!(!description.contains("asks the human's y/N"), "{name}: {description}");
        assert!(description.contains("asks no y/N, and it runs once this turn's tool results are saved, ending the turn there"),
                "{name}: {description}");
    }
}

#[test]
fn every_tool_is_a_command_and_no_human_only_one_is_a_tool() {
    for t in TOOLS {
        assert!(slash_commands::COMMANDS.contains(&t.name), "{}", t.name);
    }
    for name in HUMAN_ONLY {
        assert!(!is_slash_tool(name), "{name}");
        assert!(human_only(name).is_some_and(|e| e.starts_with("error: nothing ran") && e.contains("the human's own command")), "{name}");
    }
    for t in TOOLS {
        assert_eq!(human_only(t.name), None, "{}", t.name);
    }
}

#[test]
fn a_human_only_command_is_refused_by_its_alias_too() {
    for alias in ["new", "new-agent", "new-convo", "n", "e"] {
        assert!(human_only(alias).is_some_and(|e| e.contains(&format!("/{alias} is the human's own command"))), "{alias}");
    }
    assert!(human_only("new").is_some_and(|e| e.contains("start-agent starts an agent")));
    assert_eq!(human_only("rename"), None); // an alias of a command open to agents
}

/// each tool's description carries its command's own usage paragraph (the old bare run-slash-command call's)
#[test]
fn each_description_carries_its_command_s_usage() {
    for t in TOOLS {
        let usage = slash_commands::usage_of(t.name).unwrap_or_else(|| panic!("/{} has no usage paragraph", t.name));
        let d = definition(t);
        let description = d["function"]["description"].as_str().unwrap();
        assert!(description.contains(usage) && !description.contains("run-slash-command"), "{description}");
    }
    assert!(slash_commands::usage_of("agent-sleep").is_some_and(|u| u.starts_with("/agent-sleep [AGENT] and")));
    assert!(slash_commands::usage_of("emergency-off").is_some_and(|u| u.starts_with("/emergency-on and /emergency-off")));
    assert_eq!(slash_commands::usage_of("quit"), None);
}

#[test]
fn each_definition_is_deferred_with_a_when_line() {
    for d in tools(Vec::new()) {
        assert!(d["when"].as_str().is_some_and(|w| !w.is_empty()), "{d}");
        assert!(d["function"]["parameters"]["properties"].get("unsandboxed").is_none(), "{d}");
    }
}

#[test]
fn the_fields_become_the_typed_line() {
    let rename = tool("agent-rename").unwrap();
    assert_eq!(line_of(rename, &args(json!({"target": "current", "name": "reviewer"}))).unwrap(), "/agent-rename current reviewer");
    assert!(line_of(rename, &args(json!({"target": "current"}))).unwrap_err().contains("needs `name`"));
    let remember = tool("remember").unwrap();
    assert_eq!(line_of(remember, &args(json!({"level": "user", "text": "a note"}))).unwrap(), "/remember --user a note");
    assert_eq!(line_of(remember, &args(json!({"level": "microspace", "text": "a note"}))).unwrap(), "/remember a note");
    assert!(line_of(remember, &args(json!({"level": "global", "text": "x"}))).is_err());
    let attachments = tool("attachments").unwrap();
    assert_eq!(line_of(attachments, &args(json!({"action": "drop", "n": 2}))).unwrap(), "/attachments drop 2");
    assert!(line_of(attachments, &args(json!({"n": "two"}))).is_err());
    let emergency = tool("emergency-on").unwrap();
    assert_eq!(line_of(emergency, &args(json!({"agents": ["arch/comms", "all"]}))).unwrap(), "/emergency-on arch/comms all");
    assert!(line_of(emergency, &args(json!({"agents": ["two words"]}))).is_err());
    assert_eq!(line_of(tool("provider").unwrap(), &args(json!({}))).unwrap(), "/provider");
    let view = tool("file-view").unwrap();
    assert_eq!(line_of(view, &args(json!({"window": true, "path": "docs/a.svg"}))).unwrap(), "/file-view --window docs/a.svg");
    assert_eq!(line_of(view, &args(json!({"window": false, "path": "docs/a.svg"}))).unwrap(), "/file-view docs/a.svg");
    assert_eq!(line_of(view, &args(json!({"path": "docs/a.svg"}))).unwrap(), "/file-view docs/a.svg");
    assert!(line_of(view, &args(json!({"window": "yes", "path": "docs/a.svg"}))).is_err());
    // 113638: `role` with the key `role` took no role and said nothing; it is an error now
    let role = tool("role").unwrap();
    assert_eq!(line_of(role, &args(json!({"name": "designer"}))).unwrap(), "/role designer");
    assert_eq!(line_of(role, &args(json!({}))).unwrap(), "/role");
    assert!(line_of(role, &args(json!({"role": "designer"}))).unwrap_err().contains("no `role`"));
}

#[test]
fn file_view_s_window_is_a_boolean_in_its_schema() {
    let schema = definition(tool("file-view").unwrap());
    let window = &schema["function"]["parameters"]["properties"]["window"];
    assert_eq!(window["type"], "boolean");
    assert!(window["description"].as_str().unwrap().contains("phone"), "{window}");
    assert_eq!(schema["function"]["parameters"]["required"], json!(["path"]));
}

#[test]
fn file_view_answers_that_fxmacroscope_was_asked() {
    let opened = format!("{}docs/a.svg\n", crate::ui::viewer::OPENED);
    assert_eq!(asked_answer("/file-view docs/a.svg", &opened),
               "Asked FXMacroscope to show docs/a.svg beside your transcript, in each window where you are selected\n");
    assert_eq!(asked_answer("/file-view --window docs/a.svg", &opened),
               "Asked FXMacroscope to show docs/a.svg in a new window (not on the phone); it opens behind any other app the user is using\n");
    // a refusal is passed on as it is
    let refused = format!("[ERROR: /file-view: {}]", crate::ui::viewer::NO_WINDOW);
    assert_eq!(asked_answer("/file-view --window docs/a.svg", &refused), refused);
}

#[test]
fn agent_takes_no_verb() {
    for line in ["/agent new", "/agent delete other", "/agent switch x", "/agent Rename a b", "/agent two words"] {
        assert!(checked("agent", line).unwrap_err().contains("is not an agent"), "{line}");
    }
    assert_eq!(checked("agent", "/agent 1234").unwrap(), "/agent 1234");
    assert_eq!(checked("agent", "/agent").unwrap(), "/agent");
}

#[test]
fn a_bare_agent_delete_line_still_lists() {
    assert_eq!(checked("agent-delete", "/agent-delete").unwrap(), "/agent-delete");
}

#[test]
fn agent_delete_names_only_this_agent() {
    let _c = crate::tools::tests::ctx();
    let refused = checked("agent-delete", "/agent-delete some-other-agent").unwrap_err();
    assert!(refused.contains("deletes only this agent") || refused.contains("may delete only itself"), "{refused}");
}

#[test]
fn agent_restart_goes_ahead_when_no_toolbox_holds_the_shells() {
    // the refusal itself is `held::refusal`'s test: it needs a toolbox's `busy_shells` answer
    assert_eq!(checked("agent-restart", "/agent-restart new release").unwrap(), "/agent-restart new release");
}

#[test]
fn the_old_clear_commands_become_their_setting_s_default() {
    use microharness_events::expand_defaulting;
    assert_eq!(expand_defaulting("/clear-tier"), "/tier default");
    assert_eq!(expand_defaulting("/Clear-Model x"), "/model default");
    assert_eq!(expand_defaulting("/clear-provider"), "/provider default");
    assert_eq!(expand_defaulting("/tier fast"), "/tier fast");
    assert_eq!(expand_defaulting("clear-tier"), "clear-tier");
}

/// the commands table for the toolbox: every command but the macro harness's, each with its tool's description,
/// schema and `when` line, and its gate's class
#[test]
fn the_commands_table_is_the_tools_less_the_macro_commands() {
    let table = commands();
    let names: Vec<&str> = table.iter().map(|c| c.name.as_str()).collect();
    // send-command only under a harness that takes it, and no test harness does
    for left_out in ["agent-sleep", "mail-recipient", crate::agent_command::COMMAND] {
        assert!(!names.contains(&left_out), "{left_out}");
    }
    assert_eq!(names.len(), TOOLS.iter().filter(|t| !macro_lines::is_macro_command(t.name) && sendable(t)).count());
    let entry = |name: &str| table.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("{name}"));
    assert_eq!(entry("agent-restart").gate, GateClass::None);
    assert_eq!(entry("agent-rename").gate, GateClass::Approve);
    let rename = entry("agent-rename");
    let t = tool("agent-rename").unwrap();
    assert_eq!(rename.when, t.when);
    assert_eq!(rename.schema, definition(t)["function"]["parameters"]);
    assert_eq!(rename.description, definition(t)["function"]["description"].as_str().unwrap());
}
