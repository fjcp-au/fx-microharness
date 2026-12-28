//! Tool search marking: the precedence of the rules, `auto` either side of its threshold, and a list with nothing
//! deferred left byte-identical.

use serde_json::json;

use super::*;

fn tool(name: &str, description: &str) -> Value {
    json!({"type": "function", "function": {"name": name, "description": description, "parameters": {"type": "object"}}})
}

fn mcp_tool(server: &str, name: &str) -> Value {
    let mut t = tool(name, "an MCP tool");
    ToolSource::Mcp { server: server.into() }.put_on(&mut t);
    t
}

fn tools(mode: DeferMode) -> Tools {
    Tools { mode, ..Tools::default() }
}

fn none(_: &str) -> bool {
    false
}

/// the names of the marked tools
fn deferred(list: &[Value]) -> Vec<&str> {
    list.iter().filter(|t| t["defer"] == json!(true)).filter_map(|t| t["function"]["name"].as_str()).collect()
}

fn sample() -> Vec<Value> {
    vec![tool("read-file", "Read a file."), tool("provider", "Switch the provider. It has more words."),
         tool("git-commit", "Commit."), tool("curated", "A curated script."), mcp_tool("time", "time__now")]
}

#[test]
fn test_always_defers_everything_outside_the_core() {
    let list = mark(sample(), &tools(DeferMode::Always), &none);
    assert_eq!(deferred(&list), ["provider", "curated", "time__now"]);
    assert_eq!(list[1]["when"], "Switch the provider");
}

#[test]
fn test_never_changes_nothing_and_strips_the_script_flags() {
    let mut with_flags = sample();
    with_flags[3]["always"] = json!(true);
    with_flags[3]["when"] = json!("to curate");
    assert_eq!(mark(with_flags, &tools(DeferMode::Never), &none), sample());
}

#[test]
fn test_auto_below_the_threshold_defers_nothing() {
    let list = mark(sample(), &tools(DeferMode::Auto), &none);
    assert_eq!(list, sample(), "a short list is sent as it always was");
}

#[test]
fn test_auto_above_the_threshold_defers_the_candidates() {
    let small = Tools { min_chars: 10, ..Tools::default() };
    let list = mark(sample(), &small, &none);
    assert_eq!(deferred(&list), ["provider", "curated", "time__now"]);
    // the line is the deferred tools' total: exactly at it, nothing is deferred
    let candidates: usize = [tool("provider", "Switch the provider. It has more words."), tool("curated", "A curated script."), mcp_tool("time", "time__now")]
        .iter().map(size).sum();
    let at = Tools { min_chars: candidates, ..Tools::default() };
    assert!(deferred(&mark(sample(), &at, &none)).is_empty());
    let under = Tools { min_chars: candidates - 1, ..Tools::default() };
    assert_eq!(deferred(&mark(sample(), &under, &none)).len(), 3);
}

#[test]
fn test_the_precedence_of_the_rules() {
    let t = Tools {
        defer: vec!["git-commit".into(), "both".into()],
        always: vec!["provider".into(), "both".into()],
        mode: DeferMode::Always,
        ..Tools::default()
    };
    let mut script = tool("scripted", "A script.");
    script["always"] = json!(true);
    let mut forced = tool("curated", "Another.");
    forced["always"] = json!(true);
    let list = vec![tool("git-commit", "Commit."), tool("provider", "Switch."), tool("both", "Both."), script, forced.clone(),
                    mcp_tool("kept", "kept__a"), mcp_tool("other", "other__b"), tool("read-file", "Read.")];
    let list = mark(list, &t, &|server| server == "kept");
    // `defer` beats the core and `always`; `always` beats the core's absence; a script's or a server's `always` loads;
    // otherwise the core decides
    assert_eq!(deferred(&list), ["git-commit", "both", "other__b"]);
    let defer_curated = Tools { defer: vec!["curated".into()], ..t.clone() };
    assert_eq!(deferred(&mark(vec![forced], &defer_curated, &none)), ["curated"], "`defer` beats a script's `always`");
}

#[test]
fn test_the_when_is_the_front_matter_text_else_the_first_sentence_clipped() {
    let mut scripted = tool("curated", "Does a thing. And more.");
    scripted["when"] = json!("to do the thing");
    let long = tool("long", &format!("{} end.", "word ".repeat(60)));
    let list = mark(vec![scripted, long, tool("two-lines", "First line\nsecond line")], &tools(DeferMode::Always), &none);
    assert_eq!(list[0]["when"], "to do the thing");
    assert!(list[0].get("always").is_none());
    let clipped = list[1]["when"].as_str().unwrap();
    assert_eq!(clipped.chars().count(), WHEN_MAX_CHARS);
    assert!(clipped.ends_with('…'));
    assert_eq!(list[2]["when"], "First line");
}

#[test]
fn test_a_loaded_tool_carries_neither_field() {
    let mut script = tool("scripted", "A script.");
    script["when"] = json!("to script");
    script["always"] = json!(true);
    let list = mark(vec![script, tool("read-file", "Read.")], &tools(DeferMode::Always), &none);
    for t in &list {
        assert!(t.get("defer").is_none() && t.get("when").is_none() && t.get("always").is_none(), "{t}");
    }
}

#[test]
fn test_the_shipped_tool_list_defers_the_big_rarely_used_tools_under_auto() {
    let _c = crate::tools::tests::ctx();
    let list = crate::tools::dispatch::model_tools();
    let marked = deferred(&list);
    // mail-deliver and mail-mover-restart are macro-line tools, offered only when a harness is set; the shipped core
    // test in microharness-config checks they are not in the core
    for name in ["run-safe-script", "render-web-page", "provider", "agent-delete", "web-search"] {
        assert!(marked.contains(&name), "{name} is deferred: {marked:?}");
    }
    for name in ["read-file", "edit-file", "run-shell", "ask-human", "fetch-url"] {
        assert!(!marked.contains(&name), "{name} stays loaded: {marked:?}");
    }
}

/// the catalogue's `when` lines are what tool search matches on, so no two deferred built-in tools may share one. The
/// list is miha's own: the scripts' lines come from toolbox and mics, and are not reachable from here
#[test]
fn test_every_deferred_builtin_tool_has_its_own_when_line() {
    let _c = crate::tools::tests::ctx();
    let list = crate::tools::dispatch::model_tools();
    let piece = crate::cores::instructions::deferred_tools_piece(&list).expect("the shipped list defers tools");
    let mut seen = std::collections::HashMap::new();
    for line in piece.text.lines().filter(|l| !l.is_empty() && !l.starts_with('[')) {
        let (name, when) = line.split_once(": ").expect("a `name: when` line");
        if let Some(other) = seen.insert(when.to_string(), name.to_string()) {
            panic!("{other} and {name} share the when line {when:?}");
        }
    }
    assert!(seen.len() > 5, "{seen:?}");
}
