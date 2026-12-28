use super::*;
use serde_json::json;

fn tool(name: &str) -> Value {
    json!({"type": "function", "function": {"name": name, "description": "d"}})
}

#[test]
fn the_hashes_follow_the_system_body_and_the_tools_and_round_trip_through_their_file() {
    let a = hashes("body", &[tool("a")]);
    assert_eq!(a, hashes("body", &[tool("a")]));
    assert_ne!(a.system, hashes("body 2", &[tool("a")]).system);
    assert_eq!(a.tools, hashes("body 2", &[tool("a")]).tools);
    assert_ne!(a.tools, hashes("body", &[tool("a"), tool("b")]).tools);
    assert_eq!(parse(&render(&a)), Some(a));
    assert_eq!(parse("system: x\n"), None);
}

#[test]
fn a_changed_hash_says_so_with_the_cold_cost_and_an_unchanged_one_says_the_cache_is_kept() {
    let old = hashes("body", &[tool("a")]);
    let same = report(&old, &old, (3, 300));
    assert!(same.contains("system prompt: same") && same.contains("core tools: same") && same.contains("keeps every agent's prompt cache"), "{same}");
    assert!(!same.contains("cold"), "{same}");
    let changed = report(&old, &hashes("body 2", &[tool("a")]), (3, 300));
    assert!(changed.contains("system prompt: CHANGED") && changed.contains("core tools: same"), "{changed}");
    assert!(changed.contains("3 agents, about 300 tokens"), "{changed}");
}

#[test]
fn only_agents_with_a_warm_cache_count_toward_the_cold_cost() {
    let root = tempfile::tempdir().unwrap();
    let suffix = microprotocol_util::locations::package_suffix(); // `.agent-test` in a debug build
    let now = 10_000_000;
    for (name, at, input) in [("warm", now - 1000, 100), ("also-warm", now - 2000, 50), ("cold", now - 5_000_000, 999)] {
        let dir = root.path().join("space").join(format!("{name}{suffix}")).join("conversation");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(cold::FILE), json!({"at_ms": at, "provider": "p", "model": "m", "input": input}).to_string()).unwrap();
    }
    std::fs::create_dir_all(root.path().join("space/not-a-package/conversation")).unwrap();
    assert_eq!(cold_cost(root.path(), now, 3_600_000), (2, 150));
    assert_eq!(cold_cost(&root.path().join("nowhere"), now, 3_600_000), (0, 0));
}

#[test]
fn this_builds_system_hash_is_the_frozen_prompts() {
    let own = running_with(&[]);
    assert_eq!(own.system, cold::hash_preamble(crate::conversation::rules::recipe::FROZEN, &[]));
}

/// 113149: the prefix is byte-identical for every agent and release, so the frozen text holds nothing that varies:
/// no version, date, path, name or directive line (those are pieces)
#[test]
fn the_frozen_text_holds_nothing_that_varies_between_agents_or_releases() {
    let frozen = crate::conversation::rules::recipe::FROZEN;
    assert!(!frozen.contains(env!("CARGO_PKG_VERSION")), "the build's version is in the frozen text");
    assert!(!frozen.lines().any(|l| l.starts_with('@')), "a recipe directive is in the frozen text");
    for varying in ["$(user-config)", "$(macrospace", "$(microspace", "/Users/", "MICA_AGENT", "sha256", "20260", "20261", "2027"] {
        assert!(!frozen.contains(varying), "{varying:?} is in the frozen text");
    }
    let rebuilt = hashes(frozen, &[]);
    assert_eq!(rebuilt.system, hashes(frozen, &[tool("any")]).system, "the tools stay out of the system hash");
}

#[test]
fn a_flag_with_too_few_arguments_is_the_usage() {
    for args in [&[][..], &["--prompt-change"], &["--prompt-hashes", "a", "b"], &["--prompt-hashes", "-x"]] {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        assert!(main(&args).is_err(), "{args:?}");
    }
}
