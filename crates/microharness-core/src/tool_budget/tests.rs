use super::*;
use serde_json::json;

#[test]
fn a_token_is_four_characters_rounded_up() {
    assert_eq!((tokens(0), tokens(1), tokens(4), tokens(5)), (0, 1, 1, 2));
}

#[test]
fn a_core_tool_counts_its_definition_and_a_deferred_one_its_catalogue_line() {
    let core = json!({"type": "function", "function": {"name": "read-file", "description": "read"}});
    let deferred = json!({"type": "function", "function": {"name": "git-tag", "description": "tag"}, "defer": true, "when": "you tag"});
    let (n_core, core_chars, n_deferred, catalogue_chars) = measure(&[core.clone(), deferred]);
    assert_eq!((n_core, n_deferred), (1, 1));
    assert_eq!(core_chars, serde_json::to_string(&core["function"]).unwrap().chars().count());
    assert_eq!(catalogue_chars, "git-tag: you tag\n".chars().count());
    assert_eq!(measure(&[]), (0, 0, 0, 0));
}

#[test]
fn the_core_tools_are_listed_largest_first_and_the_deferred_left_out() {
    let tool = |name: &str, description: &str| json!({"type": "function", "function": {"name": name, "description": description}});
    let deferred = json!({"type": "function", "function": {"name": "git-tag", "description": "tag"}, "defer": true, "when": "you tag"});
    let sizes = core_sizes(&[tool("a", "x"), deferred, tool("b", "a longer description"), tool("c", "x")]);
    assert_eq!(sizes.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), vec!["b", "a", "c"]);
}

#[test]
fn a_flag_or_a_second_path_is_the_usage_and_a_missing_folder_is_named() {
    for args in [&["-x"][..], &["a", "b"]] {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        assert!(matches!(main(&args), Err(Fatal::Message(m)) if m == USAGE), "{args:?}");
    }
    let missing = tempfile::tempdir().unwrap().path().join("gone").display().to_string();
    let Err(Fatal::Message(m)) = main(std::slice::from_ref(&missing)) else { panic!("a missing folder is an error") };
    assert!(m.starts_with(&format!("error: --tool-budget {missing}: ")), "{m}");
}
