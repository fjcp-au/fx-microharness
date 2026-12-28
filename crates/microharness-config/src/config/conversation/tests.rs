//! The [agent] settings: `load` over a crafted global table drives each
//! key's checks.

use serde_json::{json, Value};

use super::*;
use crate::config::tests::{fatal, micro, micro_unloaded, obj, write_tier};

/// load the [agent] table `conversation` (a whole global config)
fn conv(conversation: Value) -> Fallible<Conversation> {
    load(&obj(json!({"agent": conversation})))
}

// --- alert-sound-path ----------------------------------------------------------------

#[test]
fn test_alert_sound_unset_or_empty_is_silent() {
    assert_eq!(conv(json!({})).ok().unwrap().alert_sound, "");
    assert_eq!(conv(json!({"alert-sound-path": ""})).ok().unwrap().alert_sound, "");
}

#[test]
fn test_alert_sound_configured_path_round_trips() {
    let _m = micro();
    assert_eq!(conv(json!({"alert-sound-path": "/Sounds/Funk.aiff"})).ok().unwrap().alert_sound, "/Sounds/Funk.aiff");
}

#[test]
fn test_alert_sound_rejects_non_string() {
    assert!(fatal(conv(json!({"alert-sound-path": 42}))).contains("alert-sound"));
}

#[test]
fn test_alert_sound_path_expands_refs() {
    let m = micro();
    assert_eq!(conv(json!({"alert-sound-path": "~/snd.aiff"})).ok().unwrap().alert_sound,
               m.env.home().join("snd.aiff").display().to_string());
    assert_eq!(conv(json!({"alert-sound-path": ""})).ok().unwrap().alert_sound, "");
}

#[test]
fn test_parse_alert_sound_and_tab_title_reject_garbage() {
    let m = fatal(conv(json!({"alert-sound-path": 42})));
    assert!(m.contains("alert-sound-path") && m.contains("42 --- expected a file path"), "{m}");
    let m = fatal(conv(json!({"tab-title": {"template": 3.5}})));
    assert!(m.contains("tab-title") && m.contains("3.5 --- expected a string"), "{m}");
}

#[test]
fn test_parse_alert_sound_reports_placeholder_errors() {
    let _m = micro();
    let m = fatal(conv(json!({"alert-sound-path": "${NO_SUCH_NAME_HERE}"})));
    assert!(m.starts_with("error: invalid [agent] alert-sound-path in ") && m.contains("NO_SUCH_NAME_HERE"), "{m}");
}

// --- prompt / tab title ------------------------------------------------------------------

#[test]
fn test_parse_prompt_template_accepts_a_string() {
    assert_eq!(conv(json!({"prompt": "{CWD-NAME} {CONTEXT-USED}> "})).ok().unwrap().prompt_template, "{CWD-NAME} {CONTEXT-USED}> ");
}

#[test]
fn test_parse_prompt_template_missing_is_empty() {
    let c = conv(json!({})).ok().unwrap();
    assert_eq!((c.prompt_template.as_str(), c.tab_title_template.as_str()), ("", ""));
}

#[test]
fn test_parse_prompt_template_rejects_non_strings() {
    for bad in [json!(42), json!(["{CWD-NAME}"]), json!(true), json!(1.5)] {
        assert!(fatal(conv(json!({"prompt": bad}))).contains("invalid [agent] prompt"));
    }
}

#[test]
fn test_unknown_prompt_tokens_named_and_sorted() {
    let c = conv(json!({"prompt": "{CWD-NAME} {TYPO} {CONTEXT-USED} {ALSO-BAD} {not-a-token} {lower} {}}"})).ok().unwrap();
    assert_eq!(c.unknown_prompt_tokens, ["ALSO-BAD", "TYPO"]);
}

#[test]
fn test_unknown_prompt_tokens_empty_for_known_only() {
    let c = conv(json!({"prompt": "{APP} {VERSION} {PROVIDER} {CONVO-TIME} {CONTEXT-USED} {HOSTNAME} \
                                   {CWD-NAME} {CONVO-CWD} {NEWLINE} {BEGIN-UNDERLINE} {END-UNDERLINE} {BEGIN-GREEN} {END-GREEN}"}))
        .ok().unwrap();
    assert!(c.unknown_prompt_tokens.is_empty());
}

#[test]
fn test_unknown_tab_title_tokens_ignore_known_ones() {
    let template = "{ACTIVITY} {APP} {VERSION} {PROVIDER} {CONVO-ID} {CONVO-TIME} {HOSTNAME} {CWD-NAME} {TYPO}";
    let c = conv(json!({"tab-title": {"template": template}})).ok().unwrap();
    assert_eq!(c.tab_title_template, template);
    assert_eq!(c.unknown_tab_title_tokens, ["TYPO"]);
    // the prompt-only tokens are unknown in a title
    let c = conv(json!({"tab-title": {"template": "{NEWLINE}{CONTEXT-USED}{CONVO-CWD}{APP-ABBR}"}})).ok().unwrap();
    assert_eq!(c.unknown_tab_title_tokens, ["CONTEXT-USED", "CONVO-CWD", "NEWLINE"]);
}

// --- [agent.context] -----------------------------------------------------------------

#[test]
fn test_context_int_rejects_a_non_integer() {
    let m = fatal(conv(json!({"context": {"compact-at-tokens": "soon"}})));
    assert!(m.contains("invalid [agent.context] compact-at-tokens") && m.contains("'soon' --- expected a positive integer"), "{m}");
    let c = conv(json!({"context": {"compact-at-tokens": 5000}})).ok().unwrap();
    assert_eq!((c.compact_at, c.keep_recent), (5000, 10)); // absent -> default
    let c = conv(json!({})).ok().unwrap();
    assert_eq!((c.compact_at, c.keep_recent), (80_000, 10));
    assert!(fatal(conv(json!({"context": {"keep-recent-messages": 0}}))).contains("keep-recent-messages"));
}

#[test]
fn test_context_max_tokens_defaults_to_100000_and_accepts_zero() {
    assert_eq!(conv(json!({})).ok().unwrap().context_max_tokens, 100_000);
    assert_eq!(conv(json!({"context": {"context-max-tokens": 50_000}})).ok().unwrap().context_max_tokens, 50_000);
    assert_eq!(conv(json!({"context": {"context-max-tokens": 0}})).ok().unwrap().context_max_tokens, 0);
    assert!(fatal(conv(json!({"context": {"context-max-tokens": -1}}))).contains("context-max-tokens"));
    assert!(fatal(conv(json!({"context": {"context-max-tokens": "big"}}))).contains("context-max-tokens"));
}

#[test]
fn test_instructions_diff_keys_default_to_5_and_a_half_and_reject_nonsense() {
    let c = conv(json!({})).ok().unwrap();
    assert_eq!((c.instructions_diff_cap, c.instructions_diff_max_ratio), (5, 0.5));
    let c = conv(json!({"context": {"instructions-diff-cap": 0, "instructions-diff-max-ratio": 1}})).ok().unwrap();
    assert_eq!((c.instructions_diff_cap, c.instructions_diff_max_ratio), (0, 1.0));
    assert!(fatal(conv(json!({"context": {"instructions-diff-cap": -1}}))).contains("instructions-diff-cap"));
    assert!(fatal(conv(json!({"context": {"instructions-diff-cap": "many"}}))).contains("instructions-diff-cap"));
    assert!(fatal(conv(json!({"context": {"instructions-diff-max-ratio": 1.5}}))).contains("instructions-diff-max-ratio"));
    assert!(fatal(conv(json!({"context": {"instructions-diff-max-ratio": -0.1}}))).contains("instructions-diff-max-ratio"));
}

#[test]
fn test_conversation_table_type_checks_are_module_level() {
    // through the real load path: each non-table names its (sub)table
    let m = micro_unloaded();
    for (toml, table) in [("agent = 5\n", "[agent]"),
                          ("[agent]\ntab-title = 5\n", "[agent.tab-title]"),
                          ("[agent]\ncontext = 5\n", "[agent.context]")] {
        // a top-level key must precede every table header; a table may follow anything
        let base = m.env.default_global_config();
        let base = &base[..base.find("[agent]").or_else(|| base.find("[conversation]")).unwrap()];
        let text = if toml.starts_with('[') { format!("{base}{toml}") } else { format!("{toml}{base}") };
        m.env.write_global_config(&text);
        let msg = fatal(m.reload());
        assert!(msg.starts_with(&format!("error: {table} in ")) && msg.contains("must be a table"), "{msg}");
    }
}

#[test]
fn conversation_settings_reach_the_frozen_config() {
    let m = micro();
    let c = &crate::config::cfg().conversation;
    assert_eq!(c.prompt_template, "{CWD-NAME} [{PROVIDER} {CONVO-TIME} @ {CONTEXT-USED}] > ");
    assert_eq!(c.tab_title_template, "{ACTIVITY} {PROVIDER} -> {CONVO-ID}");
    drop(m);
}

// --- unit cases ------------------------------------------------------------

#[test]
fn token_checks() {
    let known: BTreeSet<&str> = PROMPT_TOKENS.iter().copied().collect();
    assert_eq!(unknown_tokens("{APP} {NOPE} {lower} {CWD-NAME} {X1}", &known), ["NOPE", "X1"]);
    assert!(tab_title_tokens().contains("ACTIVITY") && !tab_title_tokens().contains("NEWLINE"));
}

// --- [harness] return-home ------------------------------------------------------------

#[test]
fn the_return_home_is_on_unless_switched_off_and_a_non_boolean_is_refused() {
    let harness = |table: Value| load(&obj(json!({"harness": table}))).ok().unwrap().return_home;
    assert!(load(&obj(json!({}))).ok().unwrap().return_home);
    assert!(harness(json!({"rules": []})));
    assert!(harness(json!({"return-home": true})));
    assert!(!harness(json!({"return-home": false})));
    let message = fatal(load(&obj(json!({"harness": {"return-home": "no"}}))));
    assert!(message.contains("invalid [harness] return-home") && message.contains("expected true or false"), "{message}");
}

// --- [harness] log-level --------------------------------------------------------------

#[test]
fn the_log_level_is_info_unless_set_and_an_unknown_level_is_refused() {
    use microprotocol_log::Level;
    let level = |table: Value| load(&obj(json!({"harness": table}))).ok().unwrap().log_level;
    assert_eq!(load(&obj(json!({}))).ok().unwrap().log_level, Level::Info);
    assert_eq!(level(json!({"rules": []})), Level::Info);
    assert_eq!(level(json!({"log-level": "debug"})), Level::Debug);
    assert_eq!(level(json!({"log-level": "critical"})), Level::Critical);
    for bad in [json!("loud"), json!(3), json!(true)] {
        let message = fatal(load(&obj(json!({"harness": {"log-level": bad}}))));
        assert!(message.contains("invalid [harness] log-level") && message.contains("expected trace, debug"), "{message}");
    }
}

// --- the replay caps ------------------------------------------------------------------

#[test]
fn the_end_of_turn_mail_check_is_on_unless_switched_off() {
    assert!(conv(json!({})).ok().unwrap().end_of_turn_mail_check);
    assert!(conv(json!({"end-of-turn-mail-check": true})).ok().unwrap().end_of_turn_mail_check);
    assert!(!conv(json!({"end-of-turn-mail-check": false})).ok().unwrap().end_of_turn_mail_check);
    let message = fatal(conv(json!({"end-of-turn-mail-check": "no"})));
    assert!(message.contains("invalid [agent] end-of-turn-mail-check") && message.contains("expected true or false"), "{message}");
}

#[test]
fn replay_caps_default_and_accept_zero() {
    let defaults = conv(json!({})).ok().unwrap();
    assert_eq!((defaults.replay_entries, defaults.replay_field_bytes),
               (microprotocol::replay::DEFAULT_ENTRIES, microprotocol::replay::DEFAULT_FIELD_BYTES));
    let set = conv(json!({"replay-entries": 5, "replay-field-bytes": 0})).ok().unwrap();
    assert_eq!((set.replay_entries, set.replay_field_bytes), (5, 0));
    for (key, zero) in [("replay-entries", "0 for none"), ("replay-field-bytes", "0 for no cut")] {
        for bad in [json!(-1), json!("5"), json!(2.5)] {
            let message = fatal(conv(json!({key: bad})));
            assert!(message.contains(&format!("invalid [agent] {key}")) && message.contains(zero), "{message}");
        }
    }
}

#[test]
fn a_retired_key_still_starts() {
    // `history-messages` (replaced by replay-entries) is ignored, never refused
    assert!(conv(json!({"history-messages": 20})).ok().is_some());
}

// --- place ---------------------------------------------------------------------------

#[test]
fn place_is_precise_unless_a_tier_narrows_it() {
    use tp::place::PlaceLevel;
    let _m = micro();
    assert_eq!(config::cfg().conversation.place, PlaceLevel::Precise);
    assert_eq!(conv(json!({})).ok().unwrap().place, PlaceLevel::Precise);
    assert_eq!(conv(json!({"place": "time-zone"})).ok().unwrap().place, PlaceLevel::TimeZone);
    assert_eq!(conv(json!({"place": "off"})).ok().unwrap().place, PlaceLevel::Off);
}

#[test]
fn place_refuses_what_is_not_a_level() {
    let _m = micro();
    for bad in [json!("exact"), json!(1), json!(true)] {
        let message = fatal(conv(json!({"place": bad})));
        assert!(message.contains("invalid [agent] place") && message.contains("\"time-zone\""), "{message}");
    }
}

#[test]
fn the_narrowest_place_of_all_the_tiers_wins() {
    use tp::place::PlaceLevel;
    let m = micro();
    let user_local = microprotocol_sandbox::config_tiers::global_local_config_file();
    write_tier(&user_local, &format!("[agent]\nplace = \"off\"\n{}", crate::config::tests::python_tier(&m.env)));
    write_tier(&m.dotdir().join("config.local.toml"), "[agent]\nplace = \"time-zone\"\n");
    write_tier(&m.dotdir().join("config.toml"), "[agent]\nplace = \"precise\"\n");
    m.reload().unwrap();
    assert_eq!(config::cfg().conversation.place, PlaceLevel::Off, "the most specific tier does not widen it");

    write_tier(&user_local, &crate::config::tests::python_tier(&m.env));
    m.reload().unwrap();
    assert_eq!(config::cfg().conversation.place, PlaceLevel::TimeZone);

    write_tier(&m.dotdir().join("config.local.toml"), "[agent]\nplace = \"nonsense\"\n");
    let message = fatal(m.reload());
    assert!(message.contains("invalid [agent] place") && message.contains("config.local.toml"), "{message}");
}

#[test]
fn compact_instructions_is_a_string_of_at_most_the_cap_and_empty_by_default() {
    assert_eq!(conv(json!({})).ok().unwrap().compact_instructions, "");
    let c = conv(json!({"context": {"compact-instructions": ""}})).ok().unwrap();
    assert_eq!(c.compact_instructions, "");
    let c = conv(json!({"context": {"compact-instructions": "Keep the file names."}})).ok().unwrap();
    assert_eq!(c.compact_instructions, "Keep the file names.");
    let at_cap = "x".repeat(super::COMPACT_INSTRUCTIONS_MAX);
    assert_eq!(conv(json!({"context": {"compact-instructions": at_cap}})).ok().unwrap().compact_instructions.len(), 10_000);
    let too_long = "x".repeat(super::COMPACT_INSTRUCTIONS_MAX + 1);
    let m = fatal(conv(json!({"context": {"compact-instructions": too_long}})));
    assert!(m.contains("invalid [agent.context] compact-instructions") && m.contains("a string of 10001 characters --- expected a string of at most 10000 characters"), "{m}");
    assert!(m.len() < 500, "the error never carries the text: {m}");
    let m = fatal(conv(json!({"context": {"compact-instructions": 5}})));
    assert!(m.contains("invalid [agent.context] compact-instructions") && m.contains("5 --- expected a string"), "{m}");
}
