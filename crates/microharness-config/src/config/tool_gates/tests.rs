//! The [tools] ask and allow lists: `load` over crafted tiers, the guarded files given.

use serde_json::{json, Value};

use super::*;
use crate::config::tests::obj;

const USER: &str = "/u/.config/fx-agents/microspace.local.toml";
const MACRO: &str = "/m/.macrospace/microspace.local.toml";

fn tier(path: &str, table: Value) -> Tier {
    Tier { source: "test".into(), path: PathBuf::from(path), table: obj(table) }
}

fn counted() -> Vec<PathBuf> {
    vec![PathBuf::from(USER), PathBuf::from(MACRO)]
}

fn gates(tiers: &[Tier]) -> ToolGates {
    load(tiers, &counted())
}

#[test]
fn test_no_lists_leave_every_gate_in_code() {
    let g = gates(&[tier(USER, json!({"tools": {"defer": ["x"]}})), tier(MACRO, json!({}))]);
    assert_eq!(g, ToolGates::default());
    assert_eq!(g.get("tier"), None);
}

#[test]
fn test_each_guarded_file_counts_and_the_two_merge() {
    let g = gates(&[tier(USER, json!({"tools": {"allow": ["provider"]}})),
                    tier(MACRO, json!({"tools": {"ask": ["tier"], "allow": ["context-clear"]}}))]);
    assert_eq!(g.get("provider"), Some((Listed::Allow, Path::new(USER))));
    assert_eq!(g.get("tier"), Some((Listed::Ask, Path::new(MACRO))));
    assert_eq!(g.get("context-clear"), Some((Listed::Allow, Path::new(MACRO))));
    assert!(g.warnings.is_empty(), "{:?}", g.warnings);
}

#[test]
fn test_ask_in_one_file_and_allow_in_the_other_asks_with_a_warning() {
    let g = gates(&[tier(USER, json!({"tools": {"allow": ["provider"]}})), tier(MACRO, json!({"tools": {"ask": ["provider"]}}))]);
    assert_eq!(g.get("provider"), Some((Listed::Ask, Path::new(MACRO))));
    assert_eq!(g.warnings.len(), 1);
    assert!(g.warnings[0].contains("provider is in both ask and allow") && g.warnings[0].ends_with("it asks"), "{}", g.warnings[0]);
}

#[test]
fn test_a_name_in_both_lists_of_one_file_asks_with_a_warning() {
    let g = gates(&[tier(USER, json!({"tools": {"ask": ["model"], "allow": ["model"]}}))]);
    assert_eq!(g.get("model"), Some((Listed::Ask, Path::new(USER))));
    assert_eq!(g.warnings.len(), 1);
}

#[test]
fn test_a_bad_value_ignores_that_files_lists_with_a_warning() {
    for bad in [json!("tier"), json!(["tier", 3]), json!([""])] {
        let g = gates(&[tier(USER, json!({"tools": {"allow": ["provider"], "ask": bad}})),
                        tier(MACRO, json!({"tools": {"allow": ["model"]}}))]);
        assert_eq!(g.get("provider"), None, "{bad}");
        assert_eq!(g.get("tier"), None, "{bad}");
        assert_eq!(g.get("model"), Some((Listed::Allow, Path::new(MACRO))), "the other file still counts");
        assert_eq!(g.warnings.len(), 1);
        assert!(g.warnings[0].contains("[tools] ask in") && g.warnings[0].contains("gates in code stand"), "{}", g.warnings[0]);
    }
}

#[test]
fn test_a_list_in_any_other_file_is_ignored_with_a_warning() {
    for other in ["/u/.config/fx-agents/microspace.toml", "/ms/.microspace/config.toml", "/ms/.microspace/config.local.toml"] {
        let g = gates(&[tier(other, json!({"tools": {"allow": ["provider"], "ask": ["tier"]}}))]);
        assert_eq!(g.get("provider"), None);
        assert_eq!(g.warnings.len(), 1);
        assert!(g.warnings[0].starts_with(&format!("[tools] ask and [tools] allow in {other} is ignored")), "{}", g.warnings[0]);
    }
}

#[test]
fn test_a_guarded_file_that_is_a_link_is_ignored_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real.toml");
    std::fs::write(&real, "").unwrap();
    let link = dir.path().join("microspace.local.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let t = Tier { source: "test".into(), path: link.clone(), table: obj(json!({"tools": {"allow": ["provider"]}})) };
    let g = load(&[t], &[link]);
    assert_eq!(g.get("provider"), None);
    assert_eq!(g.warnings.len(), 1);
    assert!(g.warnings[0].contains("the file is a link"), "{}", g.warnings[0]);
}

#[test]
fn test_the_counted_files_are_the_guarded_local_settings() {
    let _m = crate::config::tests::micro();
    let files = counted_files();
    assert!(!files.is_empty());
    assert!(files.iter().all(|f| f.ends_with("microspace.local.toml")));
    assert!(files.contains(&crate::config::config_dir().join("microspace.local.toml")));
}
