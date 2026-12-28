//! The [tools] settings: `load` over a crafted global table drives each key's checks.

use serde_json::{json, Value};

use super::*;
use crate::config::tests::{fatal, obj};

fn tools(table: Value) -> Fallible<Tools> {
    load(&obj(json!({"tools": table})))
}

#[test]
fn test_unset_is_auto_with_the_default_threshold() {
    assert_eq!(load(&Map::new()).ok().unwrap(), Tools::default());
    let t = tools(json!({})).ok().unwrap();
    assert_eq!((t.mode, t.min_chars), (DeferMode::Auto, DEFAULT_MIN_CHARS));
    assert!(t.defer.is_empty() && t.always.is_empty());
}

#[test]
fn test_keys_round_trip() {
    let t = tools(json!({"defer": ["a", "b-*"], "always": ["c"], "defer-mode": "never", "defer-min-chars": 123})).ok().unwrap();
    assert_eq!(t.defer, ["a", "b-*"]);
    assert_eq!(t.always, ["c"]);
    assert_eq!((t.mode, t.min_chars), (DeferMode::Never, 123));
    assert_eq!(tools(json!({"defer-mode": "always"})).ok().unwrap().mode, DeferMode::Always);
}

#[test]
fn test_bad_values_are_refused() {
    assert!(fatal(tools(json!({"defer-mode": "sometimes"}))).contains("defer-mode"));
    assert!(fatal(tools(json!({"defer-mode": 1}))).contains("defer-mode"));
    assert!(fatal(tools(json!({"defer-min-chars": -1}))).contains("defer-min-chars"));
    assert!(fatal(tools(json!({"defer-min-chars": "8"}))).contains("defer-min-chars"));
    assert!(fatal(tools(json!({"defer": "read-file"}))).contains("[tools] defer"));
    assert!(fatal(tools(json!({"always": [1]}))).contains("[tools] always"));
    assert!(fatal(tools(json!({"always": [""]}))).contains("[tools] always"));
    assert!(fatal(load(&obj(json!({"tools": 3})))).contains("[tools]"));
}

#[test]
fn test_globs_match_names() {
    let t = Tools { defer: vec!["git-*".into()], always: vec!["agent-rename".into()], ..Tools::default() };
    assert!(t.forced_deferred("git-push") && !t.forced_deferred("read-file"));
    assert!(t.forced_loaded("agent-rename") && !t.forced_loaded("agent-rename-x"));
}

#[test]
fn test_the_shipped_core() {
    let t = Tools::default();
    for name in ["read-file", "run-shell", "shell-wait", "ask-human", "git-commit", "git-switch", "git-push", "fetch-url", "file-list",
                 "mail-check", "mail-read", "mail-send", "mail-reply", "mail-archive", "mail-keep", "mail-recipient"] {
        assert!(t.in_core(name), "{name} is core");
    }
    for name in ["web-search", "mail-deliver", "mail-mover-restart", "git-status", "git-fetch", "git-merge-ff", "git-branch-delete", "git-update-branch", "agent-rename", "run-safe-script", "render-web-page", "mcp__time__now"] {
        assert!(!t.in_core(name), "{name} is deferred");
    }
}
