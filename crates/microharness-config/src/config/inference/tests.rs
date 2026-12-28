//! The [inference] provider tables, the pick and the allowed-providers
//! restriction as the config's tiers merge them, and the provider rebinding.

use crate::config::tests::TierWrite;
use std::collections::BTreeSet;

use serde_json::{json, Value};

use super::*;
use crate::config::tests::{fatal, micro, micro_unloaded, obj};

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

/// tier 2's file, in the testkit's XDG config dir
const USER_LOCAL: &str = "xdg/fx-agents/microspace.local.toml";
const MICROSPACE: &str = "ms/.microspace/config.toml";
const LOCAL: &str = "ms/.microspace/config.local.toml";

// --- the tiers ---------------------------------------------------------------------

#[test]
fn the_most_specific_tier_picks_the_provider() {
    let m = micro_unloaded();
    m.env.write_tier(USER_LOCAL, &format!("[inference]\nprovider = \"fake-anthropic\"\n{}", crate::config::tests::python_tier(&m.env)));
    m.reload().unwrap();
    assert_eq!(default_provider_name(), "fake-anthropic"); // tier 2 over tier 1
    m.env.write_tier(MICROSPACE, "[inference]\nprovider = \"fake\"\n");
    m.reload().unwrap();
    assert_eq!(default_provider_name(), "fake"); // tier 3 over tier 2
    m.env.write_tier(LOCAL, "[inference]\nprovider = \"fake-anthropic\"\n");
    m.reload().unwrap();
    assert_eq!(default_provider_name(), "fake-anthropic"); // tier 4 over tier 3
}

#[test]
fn a_microspace_tier_may_tune_or_define_a_provider() {
    // no trust boundary, for now (docs/config-tiers-design.md)
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[inference]\nprovider = \"fake\"\n[inference.providers.fake]\nmodel = \"tuned-model\"\n");
    m.reload().unwrap();
    assert_eq!(provider().model, "tuned-model");
    assert_eq!(provider().protocol, "openai-chat-completions"); // the rest of the table is tier 1's
    m.env.write_tier(LOCAL, "[inference]\nprovider = \"mine\"\n[inference.providers.mine]\nprotocol = \"openai-chat-completions\"\n\
                        api-url = \"http://localhost:1/v1/chat/completions\"\nmodel = \"m\"\n");
    m.reload().unwrap();
    assert_eq!((provider().name, provider().api_key), ("mine".to_string(), None));
    assert!(provider_names().contains(&"mine".to_string()));
}

#[test]
fn a_missing_table_names_the_file_that_picked_it() {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[inference]\nprovider = \"ghost\"\n");
    let e = fatal(m.reload());
    assert!(e.contains("provider 'ghost' (named in ") && e.contains(".microspace/config.toml) has no \
                        [inference.providers.ghost] table in any config file"), "{e}");
}

// --- allowed-providers ---------------------------------------------------------------

#[test]
fn allowed_providers_is_optional() {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[toolbox]\nrules = []\n");
    m.reload().unwrap();
    assert_eq!(allowed_providers(), None);
}

#[test]
fn allowed_providers_parse_forms() {
    let m = micro_unloaded();
    for (text, expected) in [("[inference]\nallowed-providers = \"all\"\n", None),
                             ("[inference]\nallowed-providers = []\n", Some(set(&[]))),
                             ("[inference]\nallowed-providers = [\"fake\", \"fake-anthropic\"]\n", Some(set(&["fake", "fake-anthropic"])))] {
        // (tier 4: the testkit's microspace file, tier 3, allows all)
        m.env.write_tier(LOCAL, text);
        // (an empty list allows no provider, not even the pick: the refusal says so)
        match m.reload() {
            Ok(()) => assert_eq!(allowed_providers(), expected, "{text}"),
            Err(e) => assert!(expected == Some(set(&[])) && e.to_string().contains("none allowed"), "{text}: {e}"),
        }
    }
}

#[test]
fn allowed_providers_rejects_garbage_and_names_the_file() {
    let m = micro_unloaded();
    for (toml, shown) in [("[inference]\nallowed-providers = 5\n", "5"),
                          ("[inference]\nallowed-providers = \"sometimes\"\n", "'sometimes'"),
                          ("[inference]\nallowed-providers = [\"a\", 7]\n", "['a', 7]"),
                          ("[inference]\nallowed-providers = [\"\"]\n", "['']")] {
        m.env.write_tier(LOCAL, toml);
        let e = fatal(m.reload());
        assert!(e.starts_with(&format!("error: [inference] allowed-providers in {} must be \"all\" or a list of provider \
                                        names (got {shown})", m.dotdir().join("config.local.toml").display())), "{e}");
    }
}

#[test]
fn the_emergency_provider_key_names_a_defined_api_provider_and_is_off_until_set() {
    let m = micro_unloaded();
    m.reload().unwrap(); // off until set
    m.env.write_tier(LOCAL, "[inference]\nemergency-provider = \"ghost\"\n");
    let e = fatal(m.reload());
    assert!(e.contains("emergency-provider") && e.contains("'ghost'") && e.contains("no [inference.providers.<name>] table"), "{e}");
    m.env.write_tier(LOCAL, "[inference]\nemergency-provider = 5\n");
    assert!(fatal(m.reload()).contains("must be the name of a provider table (got 5)"));
    m.env.write_tier(LOCAL, "[inference.providers.cc]\nprotocol = \"claude-code\"\nmodel = \"opus\"\neffort = \"medium\"\n[inference]\nemergency-provider = \"cc\"\n");
    let e = fatal(m.reload());
    assert!(e.contains("'cc', a Claude Code provider"), "{e}");
    m.env.write_tier(LOCAL, "[inference.providers.em]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://x/\"\nmodel = \"e\"\n\
                             [inference]\nemergency-provider = \"em\"\n");
    m.reload().unwrap();
}

#[test]
fn the_emergency_tier_key_names_a_tier_some_provider_maps() {
    let m = micro_unloaded();
    m.env.write_tier(LOCAL, "[inference]\nemergency-tier = \"ghost\"\n");
    let e = fatal(m.reload());
    assert!(e.contains("[inference] emergency-tier in") && e.contains("'ghost'") && e.contains("no provider maps"), "{e}");
    m.env.write_tier(LOCAL, "[inference]\nemergency-tier = 5\n");
    let e = fatal(m.reload());
    assert!(e.contains("emergency-tier") && e.contains("must be a tier name"), "{e}");
}

#[test]
fn allowed_providers_names_must_be_defined_somewhere() {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[inference]\nallowed-providers = [\"fake\", \"ghost\"]\n");
    let e = fatal(m.reload());
    assert!(e.contains("names provider(s) no config file defines: ghost --- defined: fake, fake-anthropic"), "{e}");
    // a provider a tier defines counts
    m.env.write_tier(LOCAL, "[inference.providers.ghost]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://x/\"\nmodel = \"g\"\n");
    m.reload().unwrap();
    assert_eq!(allowed_providers(), Some(set(&["fake", "ghost"])));
}

#[test]
fn a_later_tier_s_allowed_providers_replaces_the_list_whole() {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[inference]\nallowed-providers = [\"fake\"]\n");
    m.env.write_tier(LOCAL, "[inference]\nallowed-providers = [\"fake\", \"fake-anthropic\"]\n");
    m.reload().unwrap();
    assert_eq!(allowed_providers(), Some(set(&["fake", "fake-anthropic"])));
    m.env.write_tier(LOCAL, "[inference]\nallowed-providers = \"all\"\n"); // lifts the microspace's restriction
    m.reload().unwrap();
    assert_eq!(allowed_providers(), None);
}

#[test]
fn ensure_provider_allowed_names_the_list_and_its_file() {
    let _m = micro();
    let allowed = Some(set(&["a"]));
    assert!(fatal(ensure_provider_allowed("b", &allowed)).starts_with("error: provider 'b' is not in [inference] allowed-providers (a), set in "));
    assert!(fatal(ensure_provider_allowed("b", &Some(set(&[])))).contains("(none allowed)"));
    assert!(ensure_provider_allowed("anything", &None).is_ok());
}

#[test]
fn allowed_providers_bind_the_chain_pick_at_startup() {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, "[inference]\nprovider = \"fake-anthropic\"\nallowed-providers = [\"fake\"]\n");
    assert!(fatal(m.reload()).contains("provider 'fake-anthropic' is not in [inference] allowed-providers (fake)"));
}

#[test]
fn the_settings_table_must_be_a_table() {
    let _m = micro();
    assert!(fatal(load(&obj(json!({"inference": "x"})), &json!({}))).contains("[inference] in "));
}

#[test]
fn test_override_provider_refuses_a_disallowed_name() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[inference]\nallowed-providers = [\"fake\"]\n");
    m.reload().unwrap();
    assert_eq!(allowed_providers(), Some(set(&["fake"])));
    assert!(fatal(override_provider("fake-anthropic")).contains("not in [inference] allowed-providers"));
    assert_eq!(provider().name, "fake"); // unchanged
}

#[test]
fn test_override_provider_allows_within_the_restriction() {
    let _m = micro();
    assert_eq!(allowed_providers(), None);
    override_provider(&provider_names()[0]).unwrap();
}

// --- resolve_provider_name ----------------------------------------------------------

fn names(n: &[&str]) -> Vec<String> {
    n.iter().map(|s| s.to_string()).collect()
}

#[test]
fn test_resolve_provider_name_substring_and_case() {
    let n = names(&["px-pk-sonnet", "px-pk-opus", "px-pk-luna"]);
    let r = |f: &str| resolve_provider_name_in(&n, f);
    assert_eq!(r("son").as_deref(), Some("px-pk-sonnet"));
    assert_eq!(r("SON").as_deref(), Some("px-pk-sonnet"));
    assert_eq!(r("pk-op").as_deref(), Some("px-pk-opus"));
    assert_eq!(r("px-pk-luna").as_deref(), Some("px-pk-luna"));
}

#[test]
fn test_resolve_provider_name_ambiguity_and_misses() {
    let n = names(&["px-pk-sonnet", "px-pk-opus", "px-pk-luna"]);
    assert_eq!(resolve_provider_name_in(&n, "px-pk"), None);
    assert_eq!(resolve_provider_name_in(&n, "zzz"), None);
    assert_eq!(resolve_provider_name_in(&n, ""), None);
}

#[test]
fn test_resolve_provider_name_exact_wins_over_substring_conflict() {
    let n = names(&["sonnet", "sonnet-jr"]);
    assert_eq!(resolve_provider_name_in(&n, "sonnet").as_deref(), Some("sonnet"));
    assert_eq!(resolve_provider_name_in(&n, "sonnet-j").as_deref(), Some("sonnet-jr"));
}

#[test]
fn test_resolve_provider_name_all_words_must_match() {
    let n = names(&["anthropic-opus", "portkey-opus", "anthropic-sonnet", "opus-sonnet"]);
    let r = |f: &str| resolve_provider_name_in(&n, f);
    assert_eq!(r("anth opus").as_deref(), Some("anthropic-opus"));
    assert_eq!(r("opus"), None);
    assert_eq!(r("anth sonnet").as_deref(), Some("anthropic-sonnet"));
    assert_eq!(r("anth zzz"), None);
    assert_eq!(r("OPUS PORTKEY").as_deref(), Some("portkey-opus"));
}

#[test]
fn resolve_provider_name_reads_the_configured_tables() {
    let _m = micro();
    assert_eq!(provider_names(), ["fake", "fake-anthropic"]);
    assert_eq!(resolve_provider_name("anthropic").as_deref(), Some("fake-anthropic"));
    assert_eq!(resolve_provider_name("FAKE").as_deref(), Some("fake")); // exact beats the substring pair
}

// --- _api_provider -------------------------------------------------------------------

/// a provider table under provider "x", with `extra` merged in
fn api(extra: Value) -> serde_json::Map<String, Value> {
    let mut table = obj(json!({"protocol": "openai-chat-completions", "api-url": "https://x.test/v1/chat/completions",
                               "model": "test-model"}));
    table.extend(obj(extra));
    obj(json!({"provider": "x", "providers": {"x": table}}))
}

/// a Claude (anthropic-messages) table needs an effort: `build` gives `medium` unless the test names one
fn build(extra: Value) -> Fallible<ApiProvider> {
    let mut extra = obj(extra);
    let claude = extra.get("protocol").and_then(Value::as_str) == Some("anthropic-messages");
    if claude && ["effort", "anthropic-effort"].iter().all(|k| !extra.contains_key(*k)) {
        extra.insert("effort".into(), json!("medium"));
    }
    api_provider(&api(Value::Object(extra)), &json!({}))
}

#[test]
fn a_claude_code_table_takes_effort_and_refuses_a_bad_level() {
    let cc = |table: Value| api_provider(&obj(json!({"provider": "x", "providers": {"x": table}})), &json!({}));
    let p = cc(json!({"protocol": "claude-code", "model": "claude-sonnet-5-5", "effort": "high"})).unwrap();
    assert_eq!(p.anthropic_effort.as_deref(), Some("high"));
    let none = fatal(cc(json!({"protocol": "claude-code", "model": "claude-sonnet-5-5"})));
    assert!(none.contains("[inference.providers.x] model") && none.contains("has no effort"), "{none}");
    let anthropic = |extra: Value| {
        let mut t = obj(json!({"protocol": "anthropic-messages", "api-url": "https://x.test/v1/messages", "model": "m"}));
        t.extend(obj(extra));
        api_provider(&obj(json!({"provider": "x", "providers": {"x": t}})), &json!({}))
    };
    assert!(fatal(anthropic(json!({}))).contains("has no effort"));
    assert!(anthropic(json!({"effort": "low"})).is_ok());
    assert!(build(json!({})).is_ok(), "an openai-chat-completions host may leave effort out");
    let bad = fatal(cc(json!({"protocol": "claude-code", "model": "m", "effort": "ultra"})));
    assert!(bad.contains("effort") && bad.contains("low | medium | high | xhigh | max"), "{bad}");
}

#[test]
fn test_api_provider_requires_name_and_table() {
    assert!(fatal(api_provider(&obj(json!({})), &json!({}))).contains("provider is required"));
    assert!(fatal(api_provider(&obj(json!({"provider": "nope"})), &json!({}))).contains("has no [inference.providers.nope] table"));
}

#[test]
fn test_api_provider_rejects_unknown_keys() {
    let m = fatal(api_provider(&obj(json!({"provider": "x", "providers": {"x": {"protocol": "openai-chat-completions",
                                                                                   "wibble": 1}}})), &json!({})));
    assert!(m.contains("unknown key(s)"), "{m}");
}

#[test]
fn test_api_provider_validates_table_values() {
    assert!(fatal(build(json!({"protocol": "gopher"}))).contains("protocol must be openai-chat-completions | anthropic-messages | claude-code (got 'gopher')"));
    for key in ["api-url", "model"] {
        let mut extra = serde_json::Map::new();
        extra.insert(key.to_string(), json!(""));
        assert!(fatal(build(Value::Object(extra))).contains(&format!("requires {key}")));
    }
    assert!(fatal(build(json!({"anthropic-max-tokens": 0}))).contains("anthropic-max-tokens"));
    assert!(fatal(build(json!({"openai-service-tier": 7}))).contains("openai-service-tier"));
}

#[test]
fn test_api_provider_anthropic_max_tokens_rejected_outside_messages_protocol() {
    assert!(fatal(build(json!({"anthropic-max-tokens": 16000}))).contains("anthropic-max-tokens only applies to"));
}

#[test]
fn test_api_provider_openai_service_tier_rejected_outside_chat_completions_protocol() {
    assert!(fatal(build(json!({"protocol": "anthropic-messages", "openai-service-tier": "priority"})))
        .contains("openai-service-tier only applies to"));
}

#[test]
fn test_api_provider_full_table_round_trip() {
    let table = json!({"protocol": "anthropic-messages", "api-url": "https://api.anthropic.com/v1/messages",
                       "model": "claude-opus-4-5", "anthropic-max-tokens": 32000, "effort": "medium"});
    let creds = json!({"inference": {"providers": {"anthropic": {"api-key": "sk-test"}}}});
    let p = api_provider(&obj(json!({"provider": "anthropic", "providers": {"anthropic": table}})), &creds).unwrap();
    assert_eq!(p, ApiProvider {
        name: "anthropic".into(), protocol: "anthropic-messages".into(), auth: "x-api-key".into(),
        api_url: "https://api.anthropic.com/v1/messages".into(), model: "claude-opus-4-5".into(),
        api_key: Some("sk-test".into()), anthropic_max_tokens: Some(32000), openai_service_tier: None, headers: vec![],
        fireworks_session_affinity: false, anthropic_effort: Some("medium".into()),
        anthropic_thinking: Some(json!({"type": "adaptive", "display": "summarized"})), openai_reasoning_effort: None,
        anthropic_cache_ttl: None,
    });
}

#[test]
fn test_api_provider_auth_defaults_by_protocol_and_validates() {
    assert_eq!(build(json!({})).unwrap().auth, "bearer");
    assert_eq!(build(json!({"protocol": "anthropic-messages"})).unwrap().auth, "x-api-key");
    assert_eq!(build(json!({"protocol": "anthropic-messages", "auth": "bearer"})).unwrap().auth, "bearer");
    assert!(fatal(build(json!({"auth": "hmac"}))).contains("auth must be bearer | x-api-key | api-key (got 'hmac')"));
}

#[test]
fn test_api_provider_fireworks_session_affinity_defaults_false_and_validates() {
    assert!(!build(json!({})).unwrap().fireworks_session_affinity);
    assert!(build(json!({"fireworks-session-affinity": true})).unwrap().fireworks_session_affinity);
    assert!(fatal(build(json!({"fireworks-session-affinity": "yes"}))).contains("fireworks-session-affinity"));
}

#[test]
fn test_api_provider_anthropic_effort_and_reasoning_effort_round_trip() {
    let p = build(json!({"openai-reasoning-effort": "high"})).unwrap();
    assert_eq!((p.openai_reasoning_effort.as_deref(), p.anthropic_effort), (Some("high"), None));
    let p = build(json!({"protocol": "anthropic-messages", "anthropic-effort": "xhigh"})).unwrap();
    assert_eq!((p.anthropic_effort.as_deref(), p.openai_reasoning_effort), (Some("xhigh"), None));
}

#[test]
fn test_api_provider_anthropic_effort_validates_value_and_protocol() {
    assert!(fatal(build(json!({"anthropic-effort": "ultra"}))).contains("anthropic-effort"));
    assert!(fatal(build(json!({"anthropic-effort": 8000}))).contains("anthropic-effort"));
    assert!(fatal(build(json!({"anthropic-effort": "high"}))).contains("anthropic-effort only applies"));
}

#[test]
fn test_api_provider_anthropic_thinking_is_carried_as_given() {
    let thinking = json!({"type": "adaptive", "display": "summarized"});
    let p = build(json!({"protocol": "anthropic-messages", "anthropic-thinking": thinking})).unwrap();
    assert_eq!(p.anthropic_thinking, Some(thinking));
    let p = build(json!({"protocol": "anthropic-messages", "anthropic-thinking": {"type": "enabled", "budget_tokens": 8000}})).unwrap();
    assert_eq!(p.anthropic_thinking, Some(json!({"type": "enabled", "budget_tokens": 8000})));
    let p = build(json!({"protocol": "anthropic-messages", "anthropic-thinking": {"type": "disabled"}})).unwrap();
    assert_eq!(p.anthropic_thinking, Some(json!({"type": "disabled"})));
}

#[test]
fn test_api_provider_anthropic_thinking_defaults_to_summarized_adaptive() {
    assert_eq!(build(json!({"protocol": "anthropic-messages"})).unwrap().anthropic_thinking,
               Some(json!({"type": "adaptive", "display": "summarized"})));
    assert_eq!(build(json!({})).unwrap().anthropic_thinking, None);
}

#[test]
fn test_api_provider_anthropic_thinking_false_sends_none() {
    let p = build(json!({"protocol": "anthropic-messages", "anthropic-thinking": false})).unwrap();
    assert_eq!(p.anthropic_thinking, None);
}

#[test]
fn test_api_provider_anthropic_thinking_validates_shape_and_protocol() {
    let anthropic = |thinking: Value| build(json!({"protocol": "anthropic-messages", "anthropic-thinking": thinking}));
    assert!(fatal(anthropic(json!("adaptive"))).contains("invalid [inference.providers.x] anthropic-thinking: 'adaptive'"));
    assert!(fatal(anthropic(json!({"display": "summarized"}))).contains("anthropic-thinking"));
    assert!(fatal(anthropic(json!({"type": ""}))).contains("anthropic-thinking"));
    assert!(fatal(anthropic(json!(true))).contains("or false to send none"));
    assert!(fatal(build(json!({"anthropic-thinking": false}))).contains("anthropic-thinking only applies"));
    assert!(fatal(build(json!({"anthropic-thinking": {"type": "adaptive"}}))).contains("anthropic-thinking only applies"));
}

#[test]
fn test_api_provider_without_anthropic_thinking_still_decodes() {
    let mut wire = serde_json::to_value(build(json!({})).unwrap()).unwrap();
    wire.as_object_mut().unwrap().remove("anthropic_thinking");
    let p: ApiProvider = serde_json::from_value(wire).unwrap();
    assert_eq!(p.anthropic_thinking, None);
}

#[test]
fn test_api_provider_reasoning_effort_validates_value_and_protocol() {
    assert!(fatal(build(json!({"openai-reasoning-effort": "maximum"}))).contains("openai-reasoning-effort"));
    assert!(fatal(build(json!({"openai-reasoning-effort": 7}))).contains("openai-reasoning-effort"));
    assert!(fatal(build(json!({"protocol": "anthropic-messages", "openai-reasoning-effort": "low"})))
        .contains("openai-reasoning-effort only applies"));
}

#[test]
fn test_api_provider_reasoning_effort_accepts_glm_levels() {
    for effort in ["xhigh", "max"] {
        assert_eq!(build(json!({"openai-reasoning-effort": effort})).unwrap().openai_reasoning_effort.as_deref(), Some(effort));
    }
}

#[test]
fn test_api_provider_headers_table() {
    let p = build(json!({"headers": {"HTTP-Referer": "https://mysite.dev", "X-Title": "fx"}})).unwrap();
    assert_eq!(p.headers, vec![("HTTP-Referer".to_string(), "https://mysite.dev".to_string()), ("X-Title".to_string(), "fx".to_string())]);
    assert!(build(json!({})).unwrap().headers.is_empty());
    assert!(fatal(build(json!({"headers": {"X": 7}}))).contains("headers must be"));
}

#[test]
fn api_provider_credentials_follow_python_truthiness() {
    let creds = |key: Value| json!({"inference": {"providers": {"x": {"api-key": key}}}});
    assert_eq!(api_provider(&api(json!({})), &creds(json!("k"))).unwrap().api_key.as_deref(), Some("k"));
    assert_eq!(api_provider(&api(json!({})), &creds(json!(""))).unwrap().api_key, None);
    assert_eq!(api_provider(&api(json!({})), &creds(json!(0))).unwrap().api_key, None);
    assert_eq!(api_provider(&api(json!({})), &creds(json!(12))).unwrap().api_key.as_deref(), Some("12"));
    assert_eq!(api_provider(&api(json!({})), &json!({"inference": 5})).unwrap().api_key, None);
}

#[test]
fn api_provider_other_value_checks() {
    assert!(fatal(build(json!({"anthropic-max-tokens": true}))).contains("expected a positive integer"));
    assert!(fatal(build(json!({"anthropic-max-tokens": 1.5}))).contains("anthropic-max-tokens: 1.5"));
    let p = build(json!({"openai-service-tier": "priority"})).unwrap();
    assert_eq!(p.openai_service_tier.as_deref(), Some("priority"));
    assert!(fatal(build(json!({"protocol": null}))).contains("(got None)"));
    let p = build(json!({"auth": ""})).unwrap(); // a falsy auth falls back to the protocol default
    assert_eq!(p.auth, "bearer");
}

// --- override_provider (--provider CLI flag) --------------------------------------

#[test]
fn test_override_provider_rebinds_config_module() {
    let _m = micro();
    assert_eq!(provider().name, "fake");
    override_provider("fake-anthropic").unwrap();
    assert_eq!(provider().name, "fake-anthropic");
    assert_eq!(provider().protocol, "anthropic-messages");
    assert_eq!(provider().api_key.as_deref(), Some("sk-ant-fake"));
}

#[test]
fn test_override_provider_unknown_name_exits_like_config() {
    let _m = micro();
    assert!(fatal(override_provider("nope")).contains("has no [inference.providers.nope] table"));
}

#[test]
fn test_default_provider_name_reads_the_chain() {
    let m = micro();
    assert_eq!(default_provider_name(), "fake");
    m.env.write_tier("ms/.microspace/config.local.toml", "[inference]\nprovider = \"fake-anthropic\"\n");
    m.reload().unwrap();
    assert_eq!(default_provider_name(), cfg_provider());
    assert_eq!(default_provider_name(), "fake-anthropic");
    assert_eq!(provider().name, "fake-anthropic");
}

fn cfg_provider() -> String {
    microprotocol_util::pyfmt::py_str(&config::cfg().inference.table["provider"])
}

#[test]
fn flag_provider_round_trips() {
    let _m = micro();
    assert_eq!(flag_provider(), None); // reload resets it
    set_flag_provider(Some("fake-anthropic".into()));
    assert_eq!(flag_provider().as_deref(), Some("fake-anthropic"));
    set_flag_provider(None);
}

#[test]
fn missing_global_provider_is_required() {
    let m = micro_unloaded();
    m.env.write_global_config(&m.env.default_global_config().replace("provider = \"fake\"\n", ""));
    let e = fatal(m.reload());
    assert!(e.contains("[inference] provider is required, as a provider's name") && e.contains("microspace.local.toml"), "{e}");
}

// --- the protocol-neutral `effort` key ---------------------------------------------------

#[test]
fn test_effort_folds_into_the_openai_reasoning_key() {
    let p = build(json!({"effort": "medium"})).unwrap();
    assert_eq!((p.openai_reasoning_effort.as_deref(), p.anthropic_effort), (Some("medium"), None));
}

#[test]
fn test_effort_folds_into_the_anthropic_key() {
    let p = build(json!({"protocol": "anthropic-messages", "effort": "high"})).unwrap();
    assert_eq!((p.anthropic_effort.as_deref(), p.openai_reasoning_effort), (Some("high"), None));
}

#[test]
fn test_effort_refuses_an_unknown_value() {
    assert!(fatal(build(json!({"effort": "ultra"}))).contains("invalid [inference.providers.x] effort"));
}

#[test]
fn test_effort_refuses_coexistence_with_its_protocol_specific_key() {
    assert!(fatal(build(json!({"effort": "low", "openai-reasoning-effort": "low"}))).contains("both effort and openai-reasoning-effort"));
    assert!(fatal(build(json!({"protocol": "anthropic-messages", "effort": "low", "anthropic-effort": "low"})))
        .contains("both effort and anthropic-effort"));
}

#[test]
fn test_effort_is_still_accepted_under_its_specific_names() {
    assert_eq!(build(json!({"openai-reasoning-effort": "max"})).unwrap().openai_reasoning_effort.as_deref(), Some("max"));
    assert_eq!(build(json!({"protocol": "anthropic-messages", "anthropic-effort": "low"})).unwrap().anthropic_effort.as_deref(),
               Some("low"));
}

// --- unit cases ------------------------------------------------------------

#[test]
fn fragments() {
    let names: Vec<String> = ["anthropic-opus", "portkey-opus", "fireworks-glm"].iter().map(|s| s.to_string()).collect();
    assert_eq!(resolve_provider_name_in(&names, "anth opus").as_deref(), Some("anthropic-opus"));
    assert_eq!(resolve_provider_name_in(&names, "opus"), None);
    assert_eq!(resolve_provider_name_in(&names, "GLM").as_deref(), Some("fireworks-glm"));
    assert_eq!(resolve_provider_name_in(&names, " "), None);
}

#[test]
fn provider_validation() {
    let creds = json!({"inference": {"providers": {"a": {"api-key": "k"}}}});
    let api = json!({"provider": "a", "providers": {"a": {"protocol": "anthropic-messages", "api-url": "u", "model": "m",
                                                           "effort": "high"}}});
    let p = api_provider(api.as_object().unwrap(), &creds).unwrap();
    assert_eq!((p.auth.as_str(), p.anthropic_effort.as_deref(), p.api_key.as_deref()), ("x-api-key", Some("high"), Some("k")));
    let bad = json!({"provider": "a", "providers": {"a": {"protocol": "openai-chat-completions", "api-url": "u",
                                                           "model": "m", "anthropic-max-tokens": 5}}});
    assert!(api_provider(bad.as_object().unwrap(), &creds).unwrap_err().to_string().contains("only applies to the anthropic-messages"));
    let both = json!({"provider": "a", "providers": {"a": {"protocol": "openai-chat-completions", "api-url": "u",
                                                            "model": "m", "effort": "low", "openai-reasoning-effort": "low"}}});
    assert!(api_provider(both.as_object().unwrap(), &creds).unwrap_err().to_string().contains("has both effort and openai-reasoning-effort"));
    let typo = json!({"provider": "a", "providers": {"a": {"protocl": 1}}});
    assert!(api_provider(typo.as_object().unwrap(), &creds).unwrap_err().to_string().starts_with("error: unknown key(s) in [inference.providers.a]: protocl"));
}

// --- compact-at-tokens per provider ----------------------------------------------------

/// the testkit's global config, fake-anthropic given a `compact-at-tokens` line
fn with_anthropic_compact_at(m: &crate::config::tests::Micro, line: &str) {
    let text = m.env.default_global_config().replace("effort   = \"high\"\n", &format!("effort   = \"high\"\n{line}\n"));
    m.env.write_global_config(&text);
}

#[test]
fn compact_at_tokens_parses_or_is_refused_with_file_and_key() {
    assert!(build(json!({"compact-at-tokens": 40000})).is_ok());
    for bad in [json!(0), json!(-5), json!(1.5), json!("40000"), json!(true)] {
        let m = fatal(build(json!({"compact-at-tokens": bad})));
        assert!(m.starts_with("error: invalid [inference.providers.x] compact-at-tokens in "), "{m}");
        assert!(m.contains(&crate::config::tiers::file_of(&["inference", "providers", "x", "compact-at-tokens"])), "{m}");
        assert!(m.ends_with("expected a positive integer"), "{m}");
    }
}

#[test]
fn compact_at_tokens_missing_leaves_the_global_value_to_apply() {
    let _m = micro();
    assert_eq!(provider_compact_at(), None);
}

#[test]
fn compact_at_tokens_of_any_defined_provider_is_checked_at_startup() {
    let m = micro_unloaded();
    with_anthropic_compact_at(&m, "compact-at-tokens = 0"); // not the active provider, refused all the same
    let message = fatal(m.reload());
    assert!(message.contains("[inference.providers.fake-anthropic] compact-at-tokens"), "{message}");
}

#[test]
fn compact_at_tokens_follows_the_provider_switch() {
    let m = micro_unloaded();
    with_anthropic_compact_at(&m, "compact-at-tokens = 40000");
    m.reload().unwrap();
    assert_eq!(provider_compact_at(), None);
    override_provider("fake-anthropic").unwrap();
    assert_eq!(provider_compact_at(), Some(40000));
    override_provider("fake").unwrap();
    assert_eq!(provider_compact_at(), None);
}

// --- providers and models (docs/providers-and-models.md) ------------------------------

/// a provider with two models and a shorthand of one, in the microspace tier
const MULTI: &str = "[inference.providers.multi]\nprotocol = \"openai-chat-completions\"\n\
    api-url = \"http://localhost:1/v1/chat/completions\"\nopenai-reasoning-effort = \"low\"\ndefault-model = \"b\"\n\
    [inference.providers.multi.models.a]\nid = \"id-a\"\n\
    [inference.providers.multi.models.b]\nid = \"id-b\"\nopenai-reasoning-effort = \"high\"\n\
    [inference.providers.multi-a]\nprovider = \"multi\"\nmodel = \"a\"\n";

fn with_multi(extra: &str) -> crate::config::tests::Micro {
    let m = micro_unloaded();
    m.env.write_tier(MICROSPACE, &format!("{extra}{MULTI}"));
    m
}

#[test]
fn a_provider_runs_its_default_model_with_its_own_settings() {
    let m = with_multi("[inference]\nprovider = \"multi\"\n");
    m.reload().unwrap();
    let b = binding();
    assert_eq!((b.provider.as_str(), b.model.as_str(), b.configured, b.label.as_str()), ("multi", "b", true, "multi/b"));
    assert_eq!(provider().model, "id-b");
    assert_eq!(provider().name, "multi/b");
    override_binding("multi", Some("a")).unwrap(); // a model's own setting beats the provider's
    assert_eq!(provider().model, "id-a");
    assert_eq!(models_of("multi").iter().map(|m| (m.name.as_str(), m.id.as_str())).collect::<Vec<_>>(),
               [("a", "id-a"), ("b", "id-b")]);
    assert_eq!(default_model_of("multi").as_deref(), Some("b"));
    assert!(has_model("multi", "a") && !has_model("multi", "zz"));
}

#[test]
fn a_shorthand_stands_for_its_provider_and_model() {
    let m = with_multi("[inference]\nprovider = \"multi-a\"\n");
    m.reload().unwrap();
    let b = binding();
    assert_eq!((b.provider.as_str(), b.model.as_str(), b.label.as_str()), ("multi", "a", "multi-a"));
    assert_eq!(provider().model, "id-a");
    assert_eq!(protocol_of("multi-a").as_deref(), Some("openai-chat-completions"));
    assert_eq!(shorthand_names(), ["multi-a"]);
    // the provider and model that a shorthand stands for are labelled by it
    override_binding("multi", Some("a")).unwrap();
    assert_eq!(binding().label, "multi-a");
    override_binding("multi", Some("b")).unwrap();
    assert_eq!(binding().label, "multi/b");
}

#[test]
fn a_model_the_config_does_not_list_goes_to_the_endpoint_as_given() {
    let m = with_multi("");
    m.reload().unwrap();
    override_binding("multi", Some("some/other-id")).unwrap();
    let b = binding();
    assert_eq!((b.configured, b.model.as_str(), b.label.as_str()), (false, "some/other-id", "multi/some/other-id"));
    assert_eq!(provider().model, "some/other-id");
    override_binding("multi", Some("id-a")).unwrap(); // a model's id is a model too
    assert_eq!((binding().configured, binding().model), (true, "a".to_string()));
}

#[test]
fn the_config_pick_of_a_model_applies_to_the_default_provider() {
    let m = with_multi("[inference]\nprovider = \"multi\"\nmodel = \"a\"\n");
    m.reload().unwrap();
    assert_eq!(binding().model, "a");
    assert_eq!(default_model().as_deref(), Some("a"));
}

#[test]
fn allowed_providers_judge_a_pair_by_what_names_it() {
    let m = with_multi("[inference]\nprovider = \"multi-a\"\nallowed-providers = [\"multi-a\"]\n");
    m.reload().unwrap();
    assert!(override_binding("multi", Some("b")).unwrap_err().to_string().contains("not in [inference] allowed-providers"));
    override_binding("multi", Some("a")).unwrap(); // the pair the shorthand names
    drop(m); // one config world at a time
    let m = with_multi("[inference]\nprovider = \"multi-a\"\nallowed-providers = [\"multi\"]\n");
    m.reload().unwrap();
    override_binding("multi", Some("anything")).unwrap(); // a provider's name allows every model
}

#[test]
fn the_tables_are_checked_at_startup() {
    for (text, want) in [
        ("[inference.providers.multi.models.c]\nid = \"x\"\nbogus = 1\n", "bogus"),
        ("[inference.providers.multi-a]\napi-url = \"http://x/\"\n", "api-url"),
        ("[inference.providers.multi-a]\nprovider = \"nope\"\n", "nope"),
    ] {
        let m = with_multi("");
        m.env.write_tier(LOCAL, text); // a later tier's keys merge into the tables
        let e = m.reload().expect_err(want).to_string();
        assert!(e.contains(want), "{want}: {e}");
    }
}

#[test]
fn a_providers_tiers_must_each_name_one_of_its_models() {
    for (text, want) in [
        ("[inference.providers.multi]\ntiers = 5\n", "must be a table of tier = \"model\""),
        ("[inference.providers.multi.tiers]\n\"two words\" = \"a\"\n", "a tier is a word"),
        ("[inference.providers.multi.tiers]\nlarge = 5\n", "must be the name of one of its models (got 5)"),
        ("[inference.providers.multi.tiers]\nlarge = \"zz\"\n", "names 'zz', which is not a model of multi"),
        ("[inference.providers.multi.tiers]\nlarge = { model = \"zz\", effort = \"high\" }\n", "names 'zz', which is not a model of multi"),
        ("[inference.providers.multi.tiers]\nlarge = { model = \"b\", effort = \"huge\" }\n", "tiers.large effort"),
        ("[inference.providers.multi.tiers]\nlarge = { model = \"b\", speed = \"fast\" }\n", "has the key 'speed'"),
        ("[inference.providers.multi.tiers]\nlarge = { effort = \"low\" }\n", "a tier's table needs its `model`"),
    ] {
        let m = with_multi("");
        m.env.write_tier(LOCAL, text);
        let e = m.reload().expect_err(want).to_string();
        assert!(e.contains(want), "{want}: {e}");
    }
    let m = with_multi("");
    m.env.write_tier(LOCAL, "[inference.providers.multi.tiers]\nlarge = \"b\"\n");
    m.reload().unwrap();
    m.env.write_tier(LOCAL, "[inference.providers.multi.tiers]\nlarge = { model = \"b\", effort = \"high\" }\n");
    m.reload().unwrap();
    assert_eq!((tier_model("multi", "large").as_deref(), tier_effort("multi", "large").as_deref()), (Some("b"), Some("high")));
}

// --- the hosts the cores' proxy listener must reach

#[test]
fn provider_api_urls_are_the_allowed_real_providers_urls_sorted_by_name() {
    let m = with_multi("");
    m.reload().unwrap();
    let urls = provider_api_urls();
    assert!(urls.contains(&"http://localhost:1/v1/chat/completions".to_string()), "{urls:?}");
    assert_eq!(urls.iter().filter(|u| u.starts_with("http://localhost:1/")).count(), 1, "a shorthand adds none: {urls:?}");
    // an allowed-providers list leaves out the rest
    m.env.write_tier(LOCAL, "[inference]\nallowed-providers = [\"fake\"]\n");
    m.reload().unwrap();
    assert!(!provider_api_urls().iter().any(|u| u.starts_with("http://localhost:1/")), "{:?}", provider_api_urls());
}

/// a record with the named accounts, `active` one of them
fn record(active: &str, names: &[&str]) -> microprotocol_util::claude_accounts::Accounts {
    let accounts: serde_json::Map<String, Value> = names.iter().map(|n| (n.to_string(), json!({"dir": format!("/h/{n}")}))).collect();
    serde_json::from_value(json!({"active": active, "accounts": accounts})).unwrap()
}

#[test]
fn provider_changed_names_the_claude_account_only_when_it_is_worth_showing() {
    let claude = |protocol: &str| {
        // Claude Code brings its own endpoint, so its table names none
        let table = if protocol == "claude-code" { json!({"protocol": protocol, "model": "m", "effort": "medium"}) } else { json!({"protocol": protocol, "api-url": "https://api.anthropic.com/v1/messages", "model": "m", "effort": "medium"}) };
        api_provider(&obj(json!({"provider": "x", "providers": {"x": table}})), &json!({})).unwrap()
    };
    let cc = claude("claude-code");
    // a named account on the Claude subscription, shown
    assert_eq!(account_name(&cc, &record("work", &["default", "work"])).as_deref(), Some("work"));
    // another provider: left out, whatever the record says
    assert_eq!(account_name(&claude("anthropic-messages"), &record("work", &["default", "work"])), None);
    // no account set (the record's only account is the lone default): left out
    assert_eq!(account_name(&cc, &record("default", &["default"])), None);
    // several accounts recorded and `default` active: sent as "default"
    assert_eq!(account_name(&cc, &record("default", &["default", "work"])).as_deref(), Some("default"));
    // a name the record holds that fails `is_valid_name`: left out
    assert_eq!(account_name(&cc, &record("Work Two", &["default", "Work Two"])), None);
    // an active name with no account behind it (a hand-edited record): left out
    assert_eq!(account_name(&cc, &record("ghost", &["default", "work"])), None);
}

#[test]
fn a_switch_of_account_is_seen_as_a_change_of_the_name_to_send() {
    let cc = api_provider(&obj(json!({"provider": "x", "providers": {"x": {"protocol": "claude-code", "model": "m", "effort": "medium"}}})), &json!({}))
        .unwrap();
    let before = account_name(&cc, &record("default", &["default", "work"]));
    let after = account_name(&cc, &record("work", &["default", "work"]));
    assert_ne!(before, after);
    assert_eq!(after.as_deref(), Some("work"));
}

#[test]
fn refresh_account_sends_a_switch_once_and_nothing_while_it_holds() {
    use microharness_events::events::{test_record_on, test_recorded};
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("claude-accounts.json");
    let write = |active: &str| {
        std::fs::write(&file, json!({"active": active, "accounts": {"default": {"dir": "/h/d"}, "work": {"dir": "/h/w"}}}).to_string()).unwrap()
    };
    let cc = api_provider(&obj(json!({"provider": "x", "providers": {"x": {"protocol": "claude-code", "model": "m", "effort": "medium"}}})), &json!({}))
        .unwrap();
    // the turn before: the provider is live, with no account named
    emit_provider(cc, None);
    test_record_on();
    let sent = || test_recorded().into_iter().filter(|line| line.contains("provider-changed")).collect::<Vec<_>>();
    // a switch to `work` since: one provider-changed, with the new name
    write("work");
    refresh_account_from(&file);
    assert_eq!(sent().len(), 1);
    assert!(sent()[0].contains("\"account\":\"work\""));
    // the record unchanged: nothing more is sent
    refresh_account_from(&file);
    assert_eq!(sent().len(), 1);
    // a switch back to `default` (two accounts recorded): sent as "default"
    write("default");
    refresh_account_from(&file);
    assert_eq!(sent().len(), 2);
    assert!(sent()[1].contains("\"account\":\"default\""));
}

// --- the display name and the model on provider-changed -----------------------------

fn display_api() -> Map<String, Value> {
    obj(json!({"provider": "fw", "providers": {
        "fw": {"protocol": "openai-chat-completions", "display-name": "Fireworks", "api-url": "https://api.fireworks.ai/v1/chat",
               "default-model": "glm", "models": {"glm": {"id": "accounts/fireworks/models/glm-5p3"}}},
        "fw-glm": {"provider": "fw", "model": "glm"},
        "fw-own": {"provider": "fw", "model": "glm", "display-name": "Fireworks (mine)"},
        "oa": {"protocol": "openai-chat-completions", "api-url": "https://API.openai.com:443/v1/chat/completions", "model": "gpt"},
        "other": {"protocol": "openai-chat-completions", "api-url": "https://api.example.com/v1/chat", "model": "m"},
        "an": {"protocol": "anthropic-messages", "api-url": "https://api.anthropic.com/v1/messages", "model": "claude-opus-5-5", "effort": "medium"},
        "cc": {"protocol": "claude-code", "default-model": "opus", "effort": "medium", "models": {"opus": {"id": "claude-opus-5-5"}}},
        "cc-named": {"protocol": "claude-code", "display-name": "Claude (work)", "model": "claude-opus-5-5", "effort": "medium"},
    }}))
}

/// the display name a binding of `name` sends, and the model
fn shown(api: &Map<String, Value>, name: &str) -> (Option<String>, String) {
    let (binding, flat) = resolve_binding(api, name, None).unwrap();
    let p = build_provider(&json!({}), name, &binding, &flat).unwrap();
    (provider_display_name(&binding, &p), p.model)
}

#[test]
fn the_display_name_is_the_configs_else_the_protocols_else_none() {
    let api = display_api();
    // the key on the provider, and a shorthand of it that has none of its own
    assert_eq!(shown(&api, "fw").0.as_deref(), Some("Fireworks"));
    assert_eq!(shown(&api, "fw-glm").0.as_deref(), Some("Fireworks"));
    // a shorthand's own key wins over its provider's
    assert_eq!(shown(&api, "fw-own").0.as_deref(), Some("Fireworks (mine)"));
    // from the protocol: OpenAI's own host only (any case, any port)
    assert_eq!(shown(&api, "oa").0.as_deref(), Some("OpenAI API"));
    assert_eq!(shown(&api, "other").0, None);
    assert_eq!(shown(&api, "an").0.as_deref(), Some("Anthropic API"));
    assert_eq!(shown(&api, "cc").0.as_deref(), Some("Claude Code"));
    // a claude-code table may name itself
    assert_eq!(shown(&api, "cc-named").0.as_deref(), Some("Claude (work)"));
}

#[test]
fn the_model_sent_is_the_models_tables_id_else_the_name_as_given() {
    let api = display_api();
    assert_eq!(shown(&api, "fw").1, "accounts/fireworks/models/glm-5p3");
    assert_eq!(shown(&api, "cc").1, "claude-opus-5-5");
    // a model the table doesn't list goes as given
    let (binding, flat) = resolve_binding(&api, "cc", Some("fable")).unwrap();
    assert_eq!(build_provider(&json!({}), "cc", &binding, &flat).unwrap().model, "fable");
}

#[test]
fn a_display_name_that_is_not_a_non_empty_string_is_refused() {
    for bad in [json!(""), json!(3), json!(["x"])] {
        let api = obj(json!({"provider": "x", "providers": {"x": {"protocol": "claude-code", "model": "m", "effort": "medium", "display-name": bad}}}));
        let msg = resolve_binding(&api, "x", None).unwrap_err().to_string();
        assert!(msg.contains("display-name must be a non-empty string"), "{msg}");
    }
}

#[test]
fn a_stale_bindings_display_name_is_not_sent_for_another_provider() {
    let binding = Binding { label: "fw".into(), display_name: Some("Fireworks".into()), ..Binding::default() };
    let other = claude_code_binding("cc", "claude-opus-5-5", "medium".into());
    assert_eq!(provider_display_name(&binding, &other).as_deref(), Some("Claude Code"));
}

#[test]
fn the_shipped_fireworks_and_z_ai_have_their_names() {
    let shipped: Value = toml::from_str(crate::config::tiers::DEFAULTS).unwrap();
    let api = shipped["inference"].as_object().cloned().unwrap();
    assert_eq!(shown(&api, "fireworks").0.as_deref(), Some("Fireworks"));
    assert_eq!(shown(&api, "z-ai-glm-flashx").0.as_deref(), Some("Z.ai"));
    assert_eq!(shown(&api, "claude-code-opus").0.as_deref(), Some("Claude Code"));
    assert_eq!(shown(&api, "anthropic-opus"), (Some("Anthropic API".into()), "claude-opus-5-5".into()));
}

#[test]
fn provider_changed_sends_the_display_name_and_the_model() {
    use microharness_events::events::{test_record_on, test_recorded};
    let api = display_api();
    test_record_on();
    bind(&api, &json!({}), &None, None).unwrap();
    let sent: Vec<String> = test_recorded().into_iter().filter(|line| line.contains("provider-changed")).collect();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].contains("\"display_name\":\"Fireworks\""), "{}", sent[0]);
    assert!(sent[0].contains("\"model\":\"accounts/fireworks/models/glm-5p3\""), "{}", sent[0]);
}
