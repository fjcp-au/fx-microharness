//! Idle compaction's policy (the lifetime, the switches, the minimum), the
//! overage check, and when it is due. The prompt's deadline is the gate's
//! (ui/gates/tests.rs); compacting takes /compact-convo's path.

use microprotocol::ui_events::UsageOverage;

use super::*;
use microharness_config::config::tests::Micro;
use crate::test_config::micro_unloaded;

const HOUR: Duration = Duration::from_secs(60 * 60);
const FIVE_MINUTES: Duration = Duration::from_secs(5 * 60);

/// the testkit's config with `fake` (openai-chat-completions) and
/// `fake-anthropic` given the lines `fake` and `anthropic`, and
/// [agent.context] the lines `context`; loaded
fn configured(fake: &str, anthropic: &str, context: &str) -> Micro {
    let m = micro_unloaded();
    let text = m.env.default_global_config()
        .replace("model    = \"fake-model\"\n", &format!("model    = \"fake-model\"\n{fake}\n"))
        .replace("effort   = \"high\"\n", &format!("effort   = \"high\"\n{anthropic}\n"))
        .replace("[agent.tab-title]\n",
                 &format!("[agent.context]\ncompact-at-tokens = 200000\n{context}\n[agent.tab-title]\n"));
    m.env.write_global_config(&text);
    m.reload().unwrap();
    reset();
    m
}

/// the current conversation, on `core`
fn on(core: Core) -> PathBuf {
    let path = conversation::current_path();
    std::fs::create_dir_all(&path).unwrap();
    if core == Core::Claude {
        config::inference::restore_provider(config::inference::claude_code_binding("claude-code-opus", "claude-opus-5-5", "medium".into()),
                                            Default::default());
    }
    path
}

fn limits(source: &str, in_use: Option<bool>) -> UsageLimits {
    UsageLimits { source: source.into(), observed_at: 0, status: None, resets_at: None, limiting_window: None, windows: Vec::new(),
                  overage: in_use.map(|in_use| UsageOverage { in_use: Some(in_use), ..UsageOverage::default() }), account: None }
}

fn status(percent: i64) -> Status {
    Status { percent, resendable: false, compacts_at: None, overhead_tokens: None }
}

#[test]
fn it_fires_a_sixth_of_the_lifetime_early_and_at_least_30_seconds() {
    assert_eq!(lead(FIVE_MINUTES), Duration::from_secs(50));
    assert_eq!(lead(HOUR), Duration::from_secs(10 * 60)); // at 50 minutes, while the cache is warm
    assert_eq!(lead(Duration::from_secs(60)), Duration::from_secs(30));
    assert_eq!(lead(Duration::from_secs(2)), Duration::from_secs(1)); // a test's lifetime: at most half of it
}

#[test]
fn a_debug_build_takes_the_test_lifetime() {
    let _m = configured("", "", "");
    std::env::set_var(TTL_FOR_TESTS, "2000");
    let ttl = policy(Core::Claude).map(|p| p.ttl);
    let micro = policy(Core::Micro);
    std::env::remove_var(TTL_FOR_TESTS);
    assert_eq!(ttl, Some(Duration::from_secs(2)));
    assert_eq!(micro, None); // it shortens a lifetime, never switches idle compaction on
}

#[test]
fn the_claude_core_s_cache_lives_an_hour_and_five_minutes_on_overage() {
    let _m = configured("", "", "");
    let ttl = || policy(Core::Claude).unwrap().ttl;
    assert_eq!(policy(Core::Claude), Some(Policy { ttl: HOUR, min_tokens: 100_000, compact_at: 200_000 }));
    usage_limits(&limits(USAGE_SOURCE_CLAUDE_SUBSCRIPTION, Some(true)));
    assert_eq!(ttl(), FIVE_MINUTES);
    usage_limits(&limits(USAGE_SOURCE_CLAUDE_SUBSCRIPTION, None)); // not reported: the last state stands
    assert_eq!(ttl(), FIVE_MINUTES);
    usage_limits(&limits("some-api-provider", Some(false))); // another account's figures
    assert_eq!(ttl(), FIVE_MINUTES);
    usage_limits(&limits(USAGE_SOURCE_CLAUDE_SUBSCRIPTION, Some(false)));
    assert_eq!(ttl(), HOUR);
    usage_limits(&limits(USAGE_SOURCE_CLAUDE_SUBSCRIPTION, Some(true)));
    reset(); // a fresh session starts off overage
    assert_eq!(ttl(), HOUR);
}

#[test]
fn a_micro_provider_needs_a_known_cache_lifetime() {
    let _m = configured("", "", "");
    assert_eq!(policy(Core::Micro), None); // openai-chat-completions with no prompt-cache-ttl
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(policy(Core::Micro).unwrap().ttl, FIVE_MINUTES); // the anthropic default
}

#[test]
fn prompt_cache_ttl_states_the_lifetime_and_the_anthropic_core_asks_for_it() {
    let _m = configured("prompt-cache-ttl = \"5m\"", "prompt-cache-ttl = \"1h\"", "");
    assert_eq!(policy(Core::Micro).unwrap().ttl, FIVE_MINUTES);
    assert_eq!(config::inference::provider().anthropic_cache_ttl, None); // the openai wire has no such field
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(policy(Core::Micro).unwrap().ttl, HOUR);
    assert_eq!(config::inference::provider().anthropic_cache_ttl.as_deref(), Some("1h"));
    assert_eq!(policy(Core::Claude).unwrap().ttl, HOUR); // the claude core's is its own
}

#[test]
fn the_global_switch_and_minimum_apply_unless_the_provider_sets_its_own() {
    let _m = configured("prompt-cache-ttl = \"1h\"\nidle-compact = true\nidle-compact-min-tokens = 50000",
                        "idle-compact = false", "idle-compact = false\nidle-compact-min-tokens = 150000");
    assert_eq!(policy(Core::Claude), Some(Policy { ttl: HOUR, min_tokens: 50_000, compact_at: 200_000 })); // a claude provider without tuning: the global ones
    assert_eq!(policy(Core::Micro), Some(Policy { ttl: HOUR, min_tokens: 50_000, compact_at: 200_000 })); // fake's own
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(policy(Core::Micro), None);
}

#[test]
fn the_global_minimum_is_the_default_for_a_provider_without_one() {
    let _m = configured("prompt-cache-ttl = \"5m\"\ncompact-at-tokens = 400000", "", "idle-compact-min-tokens = 150000");
    assert_eq!(policy(Core::Micro), Some(Policy { ttl: FIVE_MINUTES, min_tokens: 150_000, compact_at: 400_000 }));
    assert_eq!(policy(Core::Claude), Some(Policy { ttl: HOUR, min_tokens: 150_000, compact_at: 400_000 }));
}

#[test]
fn bad_settings_are_refused_with_the_key() {
    for (fake, key) in [("prompt-cache-ttl = \"10m\"", "prompt-cache-ttl"), ("prompt-cache-ttl = 300", "prompt-cache-ttl"),
                        ("prompt-cache-points = 3", "prompt-cache-points"), ("prompt-cache-points = \"1\"", "prompt-cache-points"),
                        ("prompt-cache-points = -1", "prompt-cache-points"), ("idle-compact = \"yes\"", "idle-compact"), ("idle-compact-min-tokens = 0", "idle-compact-min-tokens")] {
        let m = micro_unloaded();
        let text = m.env.default_global_config().replace("model    = \"fake-model\"\n", &format!("model    = \"fake-model\"\n{fake}\n"));
        m.env.write_global_config(&text);
        let message = microharness_config::config::tests::fatal(m.reload());
        assert!(message.starts_with(&format!("error: invalid [inference.providers.fake] {key} in ")), "{message}");
    }
    // a claude-code table takes 0 or 1 cache point, never 2 (Claude Code refuses it)
    {
    let m = micro_unloaded();
    let text = format!("{}\n[inference.providers.cc-test]\nprotocol = \"claude-code\"\nmodel = \"claude-opus-5-5\"\neffort = \"medium\"\nprompt-cache-points = 2\n",
                       m.env.default_global_config());
    m.env.write_global_config(&text);
    let message = microharness_config::config::tests::fatal(m.reload());
    assert!(message.starts_with("error: invalid [inference.providers.cc-test] prompt-cache-points in "), "{message}");
    assert!(message.contains("an integer from 0 to 1"), "{message}");
    }
    let m = micro_unloaded();
    let text = m.env.default_global_config()
        .replace("[agent.tab-title]\n", "[agent.context]\nidle-compact = 1\n[agent.tab-title]\n");
    m.env.write_global_config(&text);
    let message = microharness_config::config::tests::fatal(m.reload());
    assert!(message.starts_with("error: invalid [agent.context] idle-compact in "), "{message}");
    assert!(message.contains("--- expected true or false"), "{message}");
}

#[test]
fn it_is_due_a_lead_before_expiry_once_a_request_warmed_the_cache() {
    let _m = configured("", "", "");
    let path = on(Core::Claude);
    assert_eq!(due(&status(60)), None); // no request yet: nothing is cached
    let at = Instant::now() - Duration::from_secs(10 * 60);
    seen_at(&path, at);
    assert_eq!(due(&status(60)), Some(at + HOUR - lead(HOUR)));
    request_seen(&path); // a later request restarts the timer
    assert!(due(&status(60)).unwrap() > at + HOUR - lead(HOUR));
    forget(&path); // compacted: the new context is not cached yet
    assert_eq!(due(&status(60)), None);
}

#[test]
fn it_is_not_due_once_the_cache_has_expired() {
    let _m = configured("", "", "");
    let path = on(Core::Claude);
    seen_at(&path, Instant::now() - HOUR - Duration::from_secs(1));
    assert_eq!(due(&status(60)), None);
    // inside the lead it is due at once (a deadline already past)
    seen_at(&path, Instant::now() - HOUR + Duration::from_secs(60));
    assert!(due(&status(60)).unwrap() <= Instant::now());
}

#[test]
fn it_is_not_due_for_a_small_context_or_a_turn_left_to_resend() {
    let _m = configured("", "", "");
    let path = on(Core::Claude);
    request_seen(&path);
    // 49% of 200,000 is under the 100,000 minimum; 50% reaches it
    assert_eq!(due(&status(49)), None);
    assert!(due(&status(50)).is_some());
    assert_eq!(due(&Status { percent: 90, resendable: true, compacts_at: None, overhead_tokens: None }), None);
}

#[test]
fn it_is_due_only_for_the_current_conversation() {
    let _m = configured("", "", "");
    on(Core::Claude);
    seen_at(Path::new("/elsewhere/another-conversation"), Instant::now());
    assert_eq!(due(&status(90)), None);
}

#[test]
fn it_is_never_due_while_switched_off() {
    let _m = configured("", "", "idle-compact = false");
    let path = on(Core::Claude);
    request_seen(&path);
    assert_eq!(due(&status(90)), None);
}

/// seconds from now until an RFC 3339 UTC time `cache_expires_at` gave
fn secs_until(at: &str) -> i64 {
    let (date, time) = at.strip_suffix('Z').unwrap().split_once('T').unwrap();
    let d: Vec<i64> = date.split('-').map(|n| n.parse().unwrap()).collect();
    let t: Vec<i64> = time.split(':').map(|n| n.parse().unwrap()).collect();
    let epoch = microprotocol_util::clock::days_from_civil(d[0], d[1] as u32, d[2] as u32) * 86_400 + t[0] * 3600 + t[1] * 60 + t[2];
    epoch - SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

#[test]
fn a_compaction_or_a_clear_resets_the_context_size_of_the_current_conversation_only() {
    let _m = configured("", "", "idle-compact = false");
    let path = on(Core::Claude);
    super::super::context_size::record(134_000);
    forget(&path.with_extension("other")); // another conversation's compaction leaves it
    assert_eq!(super::super::context_size::tokens(), Some(134_000));
    forget(&path); // the current one: the next prompt carries 0
    assert_eq!(super::super::context_size::tokens(), Some(0));
    reset(); // a fresh session has no figure until its first usage
    assert_eq!(super::super::context_size::tokens(), None);
}

#[test]
fn the_cache_expiry_is_the_last_request_plus_the_lifetime_idle_compaction_on_or_off() {
    let _m = configured("", "", "idle-compact = false");
    let path = on(Core::Claude);
    assert_eq!(cache_expires_at(), None); // no request yet
    seen_at(&path, Instant::now() - Duration::from_secs(10 * 60));
    let at = cache_expires_at().unwrap();
    assert!(at.ends_with('Z') && at.len() == "2026-11-13T13:20:00Z".len(), "{at}");
    assert!((secs_until(&at) - 50 * 60).abs() <= 2, "{at}");
    // a time past is sent as it is: the front end shows the cache cold
    seen_at(&path, Instant::now() - HOUR - Duration::from_secs(60));
    assert!((secs_until(&cache_expires_at().unwrap()) + 60).abs() <= 2);
    forget(&path); // compacted: nothing cached yet
    assert_eq!(cache_expires_at(), None);
}

#[test]
fn a_micro_provider_with_no_known_lifetime_has_no_expiry() {
    let _m = configured("", "", "");
    let path = on(Core::Micro);
    request_seen(&path);
    assert_eq!(cache_expires_at(), None); // openai-chat-completions with no prompt-cache-ttl
    config::inference::override_provider("fake-anthropic").unwrap();
    assert!((secs_until(&cache_expires_at().unwrap()) - 5 * 60).abs() <= 2);
}

#[test]
fn a_time_is_written_in_utc_to_the_second() {
    assert_eq!(rfc3339_utc(UNIX_EPOCH + Duration::from_secs(1_794_576_000)), "2026-11-13T13:20:00Z");
    assert_eq!(rfc3339_utc(UNIX_EPOCH + Duration::from_millis(1_794_576_000_600)), "2026-11-13T13:20:01Z");
}
