use std::time::Duration;

use super::*;

fn assessment(why: Why, large: bool) -> Assessment {
    Assessment { why, tokens: if large { 90_000 } else { 1_000 }, large, ttl: Duration::from_secs(300), age: Some(Duration::from_secs(10)) }
}

fn map(system: &str, tools: &str) -> PrefixHashes {
    [("system".to_string(), system.to_string()), ("tools".to_string(), tools.to_string())].into()
}

#[test]
fn a_warm_large_context_with_a_new_prefix_compacts() {
    assert_eq!(decide(false, &assessment(Why::Warm, true), false), None);
}

#[test]
fn the_same_prefix_never_compacts() {
    assert_eq!(decide(true, &assessment(Why::Warm, true), false), Some("same-prefix"));
}

#[test]
fn a_cache_that_is_not_warm_is_cold_whatever_made_it_so() {
    for why in [Why::Expired, Why::NoRecord, Why::Changed, Why::Account, Why::Preamble] {
        assert_eq!(decide(false, &assessment(why, true), false), Some("cold"), "{why:?}");
    }
}

#[test]
fn a_small_context_or_a_limited_account_does_not_compact() {
    assert_eq!(decide(false, &assessment(Why::Warm, false), false), Some("small"));
    assert_eq!(decide(false, &assessment(Why::Warm, true), true), Some("limited"));
}

#[test]
fn the_first_reason_that_holds_is_the_one_given() {
    assert_eq!(decide(false, &assessment(Why::Expired, false), true), Some("cold"));
    assert_eq!(decide(false, &assessment(Why::Warm, false), true), Some("small"));
    assert_eq!(decide(true, &assessment(Why::Expired, false), true), Some("same-prefix"));
}

#[test]
fn hashes_are_the_same_only_when_every_name_matches() {
    assert!(same_prefix(&map("a", "b"), &map("a", "b")));
    assert!(!same_prefix(&map("a", "b"), &map("a", "c")));
    assert!(!same_prefix(&map("a", "b"), &map("x", "b")));
    // a name only one side has is a difference, and an ask with none says nothing
    let mut more = map("a", "b");
    more.insert("extra".into(), "z".into());
    assert!(!same_prefix(&more, &map("a", "b")));
    assert!(!same_prefix(&map("a", "b"), &more));
    assert!(!same_prefix(&PrefixHashes::new(), &PrefixHashes::new()));
}
