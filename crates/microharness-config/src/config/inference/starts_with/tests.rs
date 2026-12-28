use super::*;

use crate::config::tests::{micro, micro_unloaded, write, write_tier, Micro};

/// a provider with two models and tiers, a shorthand of one, and a claude-code provider with two models; the config's
/// own pick is the tier `large`, on `multi`
const CHAIN: &str = "[inference]\nprovider = \"multi\"\ntier = \"large\"\n\
    [inference.providers.multi]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://localhost:1/v1/chat/completions\"\n\
    default-model = \"a\"\n\
    [inference.providers.multi.models.a]\nid = \"id-a\"\n\
    [inference.providers.multi.models.b]\nid = \"id-b\"\n\
    [inference.providers.multi.tiers]\nlarge = \"b\"\nsmall = \"a\"\n\
    [inference.providers.multi-a]\nprovider = \"multi\"\nmodel = \"a\"\n\
    [inference.providers.cc]\nprotocol = \"claude-code\"\ndefault-model = \"opus\"\neffort = \"medium\"\n\
    [inference.providers.cc.models.opus]\nid = \"opus\"\n\
    [inference.providers.cc.models.sonnet]\nid = \"sonnet\"\n\
    [inference.providers.cc.tiers]\nlarge = \"opus\"\nsmall = \"sonnet\"\n";

/// a microspace root whose own tier-3 file is `text`, over the testkit's tiers 1 and 2
fn root_with(m: &Micro, text: &str) -> std::path::PathBuf {
    write_tier(&m.dotdir().join("config.toml"), text);
    m.root.clone()
}

fn meta(provider: Option<&str>, model: Option<&str>, tier: Option<&str>) -> Meta {
    Meta { provider: provider.map(Into::into), model: model.map(Into::into), tier: tier.map(Into::into), ..Meta::default() }
}

fn starts(provider: &str, model: &str, tier: Option<&str>, account: Option<&str>) -> StartsWith {
    StartsWith { provider: provider.into(), model: model.into(), tier: tier.map(Into::into), account: account.map(Into::into) }
}

/// the accounts record, in a file of its own
fn record(dir: &tempfile::TempDir, json: &str) -> std::path::PathBuf {
    let file = dir.path().join("claude-accounts.json");
    write(&file, json);
    file
}

#[test]
fn a_start_follows_the_pins_and_then_the_configs_tier() {
    let m = micro_unloaded();
    let root = root_with(&m, CHAIN);
    let none = tempfile::tempdir().unwrap();
    let nothing = none.path().join("none.json");
    let at = |meta: &Meta| starts_with_at(&root, meta, &nothing);
    // no pin: the config's own tier, mapped by its provider
    assert_eq!(at(&Meta::default()), Some(starts("multi", "b", Some("large"), None)));
    // a tier pin outranks the config's, a model pin names the model and no tier
    assert_eq!(at(&meta(None, None, Some("small"))), Some(starts("multi", "a", Some("small"), None)));
    assert_eq!(at(&meta(None, Some("a"), Some("small"))), Some(starts("multi", "a", None, None)));
    // a provider pin moves the start; the tier is mapped by that provider
    assert_eq!(at(&meta(Some("cc"), None, Some("small"))), Some(starts("cc", "sonnet", Some("small"), None)));
    // a shorthand names its pair, so no tier moves it
    assert_eq!(at(&meta(Some("multi-a"), None, Some("large"))), Some(starts("multi", "a", None, None)));
    // a pin naming no table is ignored, as at a start
    assert_eq!(at(&meta(Some("gone"), None, None)), Some(starts("multi", "b", Some("large"), None)));
    // a tier the provider does not map falls to its default model
    assert_eq!(at(&meta(None, None, Some("tiny"))), Some(starts("multi", "a", None, None)));
}

#[test]
fn the_roles_tier_is_used_below_the_agents_own_tier_pin() {
    let m = micro_unloaded();
    let root = root_with(&m, CHAIN);
    write(&m.dotdir().join("roles").join("s2-gate").join("config.toml"), "[inference]\ntier = \"small\"\n");
    let none = tempfile::tempdir().unwrap();
    let nothing = none.path().join("none.json");
    let at = |meta: &Meta, role: Option<&str>| starts_with_at(&root, &with_role_tier(&root, meta, role), &nothing);
    // the role's tier, read from this microspace's own roles/ folder, outranks the config's
    assert_eq!(at(&Meta::default(), Some("s2-gate")), Some(starts("multi", "a", Some("small"), None)));
    // the agent's own tier pin outranks the role's
    assert_eq!(at(&meta(None, None, Some("large")), Some("s2-gate")), Some(starts("multi", "b", Some("large"), None)));
    // no role, or one with no config, leaves the config's tier
    assert_eq!(at(&Meta::default(), None), Some(starts("multi", "b", Some("large"), None)));
    assert_eq!(at(&Meta::default(), Some("s2-none")), Some(starts("multi", "b", Some("large"), None)));
}

#[test]
fn the_account_is_the_active_one_on_the_claude_provider_only() {
    let m = micro_unloaded();
    let root = root_with(&m, CHAIN);
    let dir = tempfile::tempdir().unwrap();
    let two = record(&dir, r#"{"active":"work","accounts":{"default":{"dir":"/d"},"work":{"dir":"/w"}}}"#);
    let on_cc = meta(Some("cc"), None, None);
    assert_eq!(starts_with_at(&root, &on_cc, &two), Some(starts("cc", "opus", Some("large"), Some("work"))));
    // another provider has no Claude account
    assert_eq!(starts_with_at(&root, &Meta::default(), &two), Some(starts("multi", "b", Some("large"), None)));
    // a lone default names none, and neither does a missing or a broken record
    let lone = record(&dir, r#"{"active":"default","accounts":{"default":{"dir":"/d"}}}"#);
    assert_eq!(starts_with_at(&root, &on_cc, &lone), Some(starts("cc", "opus", Some("large"), None)));
    assert_eq!(starts_with_at(&root, &on_cc, &dir.path().join("absent.json")), Some(starts("cc", "opus", Some("large"), None)));
    let broken = record(&dir, "not json");
    assert_eq!(starts_with_at(&root, &on_cc, &broken), Some(starts("cc", "opus", Some("large"), None)));
}

#[test]
fn a_config_that_does_not_load_or_bind_gives_none_never_the_defaults() {
    let m = micro_unloaded();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("none.json");
    // a file that is not TOML
    let root = root_with(&m, "[inference\nprovider = ");
    assert_eq!(starts_with_at(&root, &Meta::default(), &file), None);
    // a provider no table defines
    let root = root_with(&m, "[inference]\nprovider = \"nowhere\"\n");
    assert_eq!(starts_with_at(&root, &Meta::default(), &file), None);
    // a provider the allowed-providers refuse
    let root = root_with(&m, CHAIN);
    write_tier(&m.dotdir().join("config.local.toml"), "[inference]\nallowed-providers = [\"cc\"]\n");
    assert_eq!(starts_with_at(&root, &Meta::default(), &file), None);
    assert_eq!(starts_with_at(&root, &meta(Some("cc"), None, None), &file), Some(starts("cc", "opus", Some("large"), None)));
}

#[test]
fn a_config_with_settings_the_bind_would_refuse_gives_none_for_every_provider() {
    let m = micro_unloaded();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("none.json");
    let root = root_with(&m, &CHAIN.replace("default-model = \"opus\"\n", "default-model = \"opus\"\ncompact-at-tokens = 0\n"));
    assert_eq!(starts_with_at(&root, &meta(Some("cc"), None, None), &file), None);
    // the config's parse checks every table, as a session's startup does, so the bad one spoils the whole config
    assert_eq!(starts_with_at(&root, &Meta::default(), &file), None);
}

#[test]
fn resolving_for_another_microspace_leaves_this_sessions_config_alone() {
    let _m = micro();
    let state = || (tiers::file_of(&["inference", "provider"]), tiers::legacy_table_notes(), super::super::default_provider_name());
    let before = state();
    let other = tempfile::tempdir().unwrap();
    write_tier(&other.path().join(DEFAULT_DOTDIR).join("config.toml"), &format!("{CHAIN}[conversation]\n"));
    let found = starts_with_at(other.path(), &Meta::default(), &other.path().join("none.json"));
    assert_eq!(found, Some(starts("multi", "b", Some("large"), None)));
    let after = state();
    assert_eq!(before, after);
    assert_ne!(after.2, "multi", "the other microspace's pick did not become this session's");
}

#[test]
fn the_resolution_is_the_one_a_session_makes_on_the_same_config() {
    let m = micro_unloaded();
    write_tier(&m.dotdir().join("config.toml"), CHAIN);
    m.reload().unwrap();
    let live = super::super::live_inference();
    let dir = tempfile::tempdir().unwrap();
    let nothing = dir.path().join("none.json");
    for pins in [meta(None, None, None), meta(None, None, Some("small")), meta(Some("cc"), None, Some("large")),
                 meta(Some("multi-a"), None, Some("small")), meta(None, Some("b"), None)] {
        let Resolved { provider, pick } = live.resolve(&pins, None, None);
        let bound = super::super::resolve_pair(&provider, pick.model.as_deref()).unwrap();
        let found = starts_with_at(&m.root, &pins, &nothing).unwrap();
        assert_eq!(found, starts(&bound.provider, &bound.model, pick.tier.as_deref(), None), "{pins:?}");
    }
}

fn on_emergency(mut meta: Meta) -> Meta {
    meta.set_emergency(Some(&microprotocol::emergency_provider::Override {
        provider: "multi".into(), since: "2026-12-11 00:00:00+08:00".into(), by: "alice".into(), limit: None }));
    meta
}

#[test]
fn the_emergency_tier_beats_the_agents_tier_pin_model_pin_and_role_tier_while_the_override_stands() {
    let m = micro_unloaded();
    let with_key = CHAIN.replacen("[inference]\n", "[inference]\nemergency-provider = \"multi\"\nemergency-tier = \"small\"\n", 1);
    let without = CHAIN.replacen("[inference]\n", "[inference]\nemergency-provider = \"multi\"\n", 1);
    let none = tempfile::tempdir().unwrap();
    let nothing = none.path().join("none.json");
    let big = on_emergency(meta(Some("cc"), None, Some("large")));
    let pinned = on_emergency(meta(Some("cc"), Some("b"), None));
    // the key unset: as before, the agent's own large tier, and its model pin the provider has
    let root_without = root_with(&m, &without);
    assert_eq!(starts_with_at(&root_without, &big, &nothing), Some(starts("multi", "b", Some("large"), None)));
    assert_eq!(starts_with_at(&root_without, &pinned, &nothing), Some(starts("multi", "b", None, None)));
    // the key set: the small model whatever the agent pinned or its role asked
    let root = root_with(&m, &with_key);
    assert_eq!(starts_with_at(&root, &big, &nothing), Some(starts("multi", "a", Some("small"), None)));
    assert_eq!(starts_with_at(&root, &pinned, &nothing), Some(starts("multi", "a", Some("small"), None)));
    write(&m.dotdir().join("roles").join("s2-big").join("config.toml"), "[inference]\ntier = \"large\"\n");
    let by_role = with_role_tier(&root, &on_emergency(meta(Some("cc"), None, None)), Some("s2-big"));
    assert_eq!(starts_with_at(&root, &by_role, &nothing), Some(starts("multi", "a", Some("small"), None)));
    // switched back: the agent's own pins, which the override never touched
    let mut off = big.clone();
    off.set_emergency(None);
    assert_eq!(starts_with_at(&root, &off, &nothing), Some(starts("cc", "opus", Some("large"), None)));
}
