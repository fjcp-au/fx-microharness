//! /provider and /clear-provider, the conversation pin, the precedence (flag
//! over pin over chain), and the system prompt's re-stamp after a rebind.

use microharness_config::config::tests::TierWrite;
use serde_json::json;

use super::*;
use crate::ui::slash_commands::tests::{run, session, Fx, STAMP_A};
use microharness_config::config;
use crate::conversation::{self, system_prompt};
/// capture through the event layer (the module-under-test's output path)
pub(crate) fn ecap<T>(f: impl FnOnce() -> T) -> (T, String) {
    microharness_events::events::intercept(f)
}

/// the default world plus extra provider tables (appended to the global config)
/// and an optional microspace allowed-providers value
fn world(extra_tables: &str, global_provider: Option<&str>, allowed: Option<&str>) -> Fx {
    let extra = extra_tables.to_string();
    let global_provider = global_provider.map(String::from);
    let allowed = allowed.map(String::from);
    Fx::with(move |env| {
        let mut config = env.default_global_config().replacen("[toolbox]", &format!("{extra}[toolbox]"), 1);
        if let Some(p) = global_provider {
            config = config.replacen("provider = \"fake\"", &format!("provider = \"{p}\""), 1);
        }
        env.write_global_config(&config);
        if let Some(a) = allowed {
            env.write_tier("ms/.microspace/config.toml", &format!("[inference]\nallowed-providers = {a}\n"));
        }
    })
}

fn openai_table(name: &str, url: &str) -> String {
    format!("[inference.providers.{name}]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\nmodel = \"{name}-model\"\n")
}

/// what meta.json pins
fn pinned() -> Option<String> {
    conversation::meta::Meta::read(&conversation::current_path()).provider
}

fn in_a_conversation(fx: &Fx) {
    conversation::set_current_path(fx.sys_only(STAMP_A));
}

#[test]
fn test_slash_provider_bare_lists_with_marks() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("fake-anthropic"));
    let (_, out) = run("/provider", &mut session());
    assert!(out.contains("  fake  <- active\n"), "{out}");
    assert!(out.contains("  fake-anthropic  <- pinned to this agent\n"), "{out}");
    // one provider both active and pinned shows both marks
    write_pin(Some("fake"));
    let (_, out) = run("/provider", &mut session());
    assert!(out.contains("  fake  <- active, pinned to this agent\n") && out.contains("  fake-anthropic\n"), "{out}");
}

#[test]
fn test_slash_provider_switches_and_pins_to_the_conversation() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    let (_, out) = run("/provider fake-anthropic", &mut session());
    assert_eq!(pinned().as_deref(), Some("fake-anthropic")); // survives the session
    assert_eq!(config::inference::provider().name, "fake-anthropic"); // the very next request uses it
    assert!(out.contains("[provider: fake-anthropic (claude-fake)") && out.contains("pinned to this agent"), "{out}");
    assert!(crate::cores::link::session_line(crate::cores::Core::Micro).contains("provider fake-anthropic (claude-fake)"));
}

#[test]
fn test_slash_provider_unknown_name_switches_nothing() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    let (_, out) = run("/provider no-such-provider", &mut session());
    assert_eq!(config::inference::provider().name, "fake");
    assert!(out.contains("no-such-provider") && out.contains("ERROR"), "{out}");
    assert!(pinned().is_none());
}

#[test]
fn test_slash_provider_substring_switches() {
    let fx = Fx::with(|env| {
        let url = env.model.url("openai");
        let tables: String = ["px-pk-sonnet", "px-pk-opus", "px-pk-luna"].iter().map(|n| openai_table(n, &url)).collect();
        env.write_global_config(&env.default_global_config().replacen("[toolbox]", &format!("{tables}[toolbox]"), 1)
            .replacen("provider = \"fake\"", "provider = \"px-pk-opus\"", 1));
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  "[inference.providers.px-pk-sonnet]\napi-key = \"k\"\n[inference.providers.px-pk-opus]\napi-key = \"k\"\n");
    });
    in_a_conversation(&fx);
    let (_, out) = run("/provider px-pk", &mut session()); // ambiguous: switch nothing
    assert_eq!(config::inference::provider().name, "px-pk-opus");
    assert!(pinned().is_none());
    assert!(out.contains("px-pk") && out.contains("ERROR"), "{out}");

    let (_, out) = run("/provider SON", &mut session()); // case-insensitive, mid-name: unique
    assert_eq!(config::inference::provider().name, "px-pk-sonnet");
    assert_eq!(pinned().as_deref(), Some("px-pk-sonnet")); // the full name
    assert!(out.contains("[provider: px-pk-sonnet") && out.contains("pinned to this agent"), "{out}");
}

#[test]
fn test_slash_clear_provider_unpins_and_falls_back_to_the_chain() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    run("/provider fake-anthropic", &mut session());
    assert!(pinned().is_some());
    let (_, out) = run("/clear-provider", &mut session());
    assert!(pinned().is_none()); // the pin is gone
    assert_eq!(config::inference::provider().name, "fake"); // the chain applies again
    assert!(out.contains("[provider pin removed: fake (the config default)"), "{out}");
}

#[test]
fn test_slash_provider_without_a_key_stays_put() {
    let fx = world(&openai_table("keyless", "http://127.0.0.1:9/openai"), None, None);
    in_a_conversation(&fx);
    let (_, out) = run("/provider keyless", &mut session());
    assert_eq!(config::inference::provider().name, "fake");
    assert!(pinned().is_none());
    assert!(out.contains("cannot switch to provider 'keyless', staying on 'fake'") && out.contains("no API key"), "{out}");
}

#[test]
fn a_missing_key_is_a_notice_naming_the_provider_and_the_way_out() {
    let _fx = world(&(openai_table("keyless", "http://127.0.0.1:9/openai") + &claude_tables()), Some("keyless"), None);
    let text = config::inference::missing_key_notice().expect("no key: a notice");
    assert!(text.contains("no API key for provider 'keyless'") && text.contains("[inference.providers.keyless] api-key")
            && text.contains("credentials.toml"), "{text}");
    assert!(text.contains("/provider (bare, it lists them; /provider claude-code-opus runs on the Claude subscription)"), "{text}");
}

#[test]
fn a_missing_key_notice_names_claude_code_only_when_allowed() {
    let _fx = world(&(openai_table("keyless", "http://127.0.0.1:9/openai") + &claude_tables()), Some("keyless"), Some("[\"keyless\"]"));
    let text = config::inference::missing_key_notice().expect("no key: a notice");
    assert!(text.contains("/provider (bare, it lists them)") && !text.contains("claude-code"), "{text}");
}

#[test]
fn a_provider_with_its_key_has_no_notice() {
    let _fx = world("", None, None);
    assert_eq!(config::inference::missing_key_notice(), None);
}

#[test]
fn a_turn_without_a_key_fails_with_the_notice_and_files_nothing() {
    let fx = world(&openai_table("keyless", "http://127.0.0.1:9/openai"), Some("keyless"), None);
    let dir = fx.sys_only(STAMP_A);
    conversation::set_current_path(dir.clone());
    record::open(&dir).unwrap();
    let before = record::entries().len();
    let mut s = session();
    let (end, out) = ecap(|| crate::cores::link::submit("hello", &mut s));
    assert_eq!(end, crate::cores::TurnEnd::Failed);
    assert!(out.contains("no API key for provider 'keyless'"), "{out}");
    let (end, _) = ecap(|| crate::cores::link::resend(&mut s));
    assert_eq!(end, crate::cores::TurnEnd::Failed);
    assert_eq!(record::entries().len(), before, "nothing filed, nothing sent");
}

#[test]
fn test_slash_provider_malformed_table_stays_put() {
    let fx = world("[inference.providers.broken]\nprotocol = \"carrier-pigeon\"\n", None, None);
    in_a_conversation(&fx);
    let (_, out) = run("/provider broken", &mut session());
    assert_eq!(config::inference::provider().name, "fake");
    assert!(out.contains("protocol must be"), "{out}");
    assert!(!out.contains("error: [inference"), "the 'error: ' prefix is dropped mid-session: {out}");
}

#[test]
fn test_slash_clear_provider_without_a_key_keeps_the_pin() {
    let fx = world(&openai_table("keyless", "http://127.0.0.1:9/openai"), Some("keyless"), None);
    in_a_conversation(&fx);
    config::inference::override_provider("fake").unwrap();
    write_pin(Some("fake"));
    let (_, out) = run("/clear-provider", &mut session());
    assert_eq!(config::inference::provider().name, "fake");
    assert!(pinned().is_some());
    assert!(out.contains("cannot switch"), "{out}");
}

#[test]
fn test_conversation_provider_file_round_trip() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("fake-anthropic"));
    assert_eq!(conversation_pin().as_deref(), Some("fake-anthropic"));
    write_pin(None);
    assert_eq!(conversation_pin(), None);
    write_pin(None); // clearing twice is harmless
}

#[test]
fn test_conversation_provider_of_a_deleted_table_falls_back() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("no-such-provider")); // the table was renamed away
    assert_eq!(conversation_pin(), None); // the config chain applies
    assert_eq!(resolved().provider, "fake");
}

#[test]
fn test_write_pin_writes_into_the_conversation_dir_and_never_makes_it() {
    let fx = Fx::new();
    let path = fx.convos().join("2026-01-05-000000+0000");
    conversation::set_current_path(path.clone());
    write_pin(Some("fake"));
    assert!(!path.exists(), "the agent's folder is not made by a pin");
    std::fs::create_dir_all(&path).unwrap();
    write_pin(Some("fake"));
    assert_eq!(conversation_pin().as_deref(), Some("fake"));
}

#[test]
fn test_apply_provider_flag_wins() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("fake"));
    config::inference::set_flag_provider(Some("fake-anthropic".into()));
    let applied = apply();
    config::inference::set_flag_provider(None);
    applied.unwrap();
    assert_eq!(config::inference::provider().name, "fake-anthropic");
}

#[test]
fn test_startup_applies_the_conversation_pin() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("fake-anthropic"));
    apply().unwrap();
    assert_eq!(config::inference::provider().name, "fake-anthropic");
    write_pin(None);
    apply().unwrap(); // nothing pinned: the chain
    assert_eq!(config::inference::provider().name, "fake");
}

#[test]
fn test_apply_refused_at_startup_is_fatal() {
    let fx = world(&openai_table("other", "http://127.0.0.1:9/openai"), None, Some("[\"fake\"]"));
    in_a_conversation(&fx);
    config::inference::set_flag_provider(Some("other".into()));
    let applied = apply();
    config::inference::set_flag_provider(None);
    assert!(applied.unwrap_err().to_string().contains("not in [inference] allowed-providers"));
}

#[test]
fn test_handle_provider_marks_disallowed_names() {
    let fx = world("", None, Some("[\"fake\"]"));
    in_a_conversation(&fx);
    let out = ecap(|| handle("")).1;
    assert!(out.contains("(not in [inference] allowed-providers)"), "{out}");
    let blocked_row = out.lines().find(|l| l.contains("(not in [inference]")).unwrap();
    assert!(blocked_row.contains("fake-anthropic"), "{out}"); // the mark sits on the blocked row
    // and a switch to it is refused, staying put
    let out = ecap(|| handle("fake-anthropic")).1;
    assert!(out.contains("cannot switch to provider 'fake-anthropic', staying on 'fake'"), "{out}");
}

#[test]
fn test_reapply_names_the_source_of_the_rebind() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    // the flag
    config::inference::set_flag_provider(Some("fake-anthropic".into()));
    let out = ecap(reapply).1;
    config::inference::set_flag_provider(None);
    assert!(out.contains("[provider: fake-anthropic (claude-fake) --- the --provider flag]"), "{out}");
    // the config default
    let out = ecap(reapply).1;
    assert!(out.contains("[provider: fake (fake-model) --- the config default]"), "{out}");
    // the pin
    write_pin(Some("fake-anthropic"));
    let out = ecap(reapply).1;
    assert!(out.contains("--- this agent's pin]"), "{out}");
    // already there: silent
    assert_eq!(ecap(reapply).1, "");
}

// --- the system prompt ----------------------------------------------------------------------

#[test]
fn test_restamp_system_leaves_a_foreign_first_message_alone() {
    let _fx = Fx::new();
    let mut messages = vec![json!({"role": "user", "content": "not a system block"})];
    let before = messages.clone();
    system_prompt::restamp(&mut messages);
    assert_eq!(messages, before);
    system_prompt::restamp(&mut []); // an empty conversation is left alone too
}

#[test]
fn test_restamp_replaces_a_stale_system_message() {
    let _fx = Fx::new();
    let mut messages = vec![json!({"role": "system", "content": "STALE"}), json!({"role": "user", "content": "x"})];
    system_prompt::restamp(&mut messages);
    assert_eq!(messages[0], json!({"role": "system", "content": system_prompt::system()}));
    assert!(!messages[0]["content"].as_str().unwrap().contains("fake-model")); // the session line names the provider
}

#[test]
fn test_system_prompt_is_built_on_first_use_and_reset() {
    let _fx = Fx::new();
    system_prompt::reset();
    let built = system_prompt::system();
    assert!(!built.contains("fx-microharness v") && !built.contains("fake-model"), "{built}"); // nothing per release or session
    assert_eq!(system_prompt::system(), built); // cached
    config::inference::override_provider("fake-anthropic").unwrap();
    system_prompt::rebuild();
    assert_eq!(system_prompt::system(), built); // a provider switch leaves the cached prompt alone
    assert!(crate::cores::link::session_line(crate::cores::Core::Micro).contains("provider fake-anthropic (claude-fake)"));
}

// --- claude-code providers: a table with protocol "claude-code" runs the claude core --------

use crate::cores::{self, Core};
use microharness_events::record;
use crate::ui::slash_commands::tests::start_at;
use microprotocol::entry::{Body, Entry};

/// the claude core counts as installed (or not) for one test
struct Claude;

impl Claude {
    fn installed(yes: bool) -> Claude {
        cores::set_installed(Some(yes));
        Claude
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        cores::set_installed(None);
    }
}

/// a claude-code provider table
/// (it gets `effort = "medium"` unless `extra` sets one: a Claude model with no effort is a config error)
fn claude_table(name: &str, model: &str, extra: &str) -> String {
    let own = extra.starts_with("effort") || extra.contains("\neffort");
    let effort = if own { "" } else { "effort = \"medium\"\n" };
    format!("[inference.providers.{name}]\nprotocol = \"claude-code\"\nmodel = \"{model}\"\n{effort}{extra}")
}

/// the two the shipped template carries
fn claude_tables() -> String {
    claude_table("claude-code-opus", "claude-opus-5-5", "") + &claude_table("claude-code-sonnet", "claude-sonnet-5-5", "effort = \"high\"\n")
}

/// a conversation with something said in it, its record open
fn talking(fx: &Fx) -> std::path::PathBuf {
    let dir = fx.convos().join(STAMP_A);
    start_at(&dir);
    record::record(&Body::User { text: "hello".into() });
    dir
}

/// the record's `session` entries, as (core, provider)
fn sessions() -> Vec<(String, String)> {
    record::entries().iter().filter(|e| e.kind() == "session")
        .map(|e| (e.get("core").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                  e.get("provider").and_then(|v| v.as_str()).unwrap_or("").to_string()))
        .collect()
}

#[test]
fn a_claude_code_provider_moves_the_conversation_to_the_claude_core_and_back() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    talking(&fx);
    let (_, out) = run("/provider claude-code-opus", &mut session());
    assert!(out.contains("[provider: claude-code-opus (claude-opus-5-5)") && out.contains("the claude core takes over from the next message"),
            "{out}");
    assert_eq!(cores::current(), Core::Claude);
    assert_eq!(pinned().as_deref(), Some("claude-code-opus"));
    assert!(cores::link::session_line(cores::current()).contains("provider claude-code-opus (claude-opus-5-5)"));
    assert_eq!(config::inference::provider().name, "claude-code-opus", "the prompt shows the table's name");
    // another claude-code table: the same core, the model of the new one
    let (_, out) = run("/provider claude-code-sonnet", &mut session());
    assert!(out.contains("[provider: claude-code-sonnet (claude-sonnet-5-5)") && !out.contains("takes over"), "{out}");
    assert_eq!((cores::current(), config::inference::provider().anthropic_effort.as_deref()), (Core::Claude, Some("high")));
    assert_eq!(cores::link::claude_model(), "claude-sonnet-5-5");
    // and back: an API provider moves it onto the micro core, bound to that provider
    let (_, out) = run("/provider fake-anthropic", &mut session());
    assert!(out.contains("[provider: fake-anthropic (claude-fake) --- the micro core takes over from the next message"), "{out}");
    assert_eq!((cores::current(), config::inference::provider().name.as_str()), (Core::Micro, "fake-anthropic"));
    assert_eq!(pinned().as_deref(), Some("fake-anthropic"));
    // each move across cores names the core taking over, ahead of its first turn
    assert_eq!(sessions(), [("claude".to_string(), "claude-code-opus".to_string()), ("micro".into(), "fake-anthropic".into())]);
    // a switch between API providers stays on the micro core: no move, no entry
    let (_, out) = run("/provider fake", &mut session());
    assert!(!out.contains("takes over"), "{out}");
    assert_eq!(sessions().len(), 2);
}

/// on the claude core, `/attachments` lists as on the micro core, and drop, shrink and restore say plainly that they do
/// nothing there
#[test]
fn on_the_claude_core_attachments_are_listed_and_drop_shrink_and_restore_say_they_do_nothing() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    let dir = talking(&fx);
    run("/provider claude-code-opus", &mut session());
    assert_eq!(cores::current(), Core::Claude);
    record::record(&Body::ToolResult { call_id: "c1".into(), tool: "read-binary".into(), ok: true, content: "x".into(),
                                       attachments: vec!["a.pdf".into()], show: None, direct: false });
    std::fs::create_dir_all(dir.join("attachments")).unwrap();
    std::fs::write(dir.join("attachments/a.pdf"), b"%PDF-1.7\n").unwrap();
    assert!(run("/attachments", &mut session()).1.contains("1. a.pdf  (read-binary at entry"));
    for verb in ["drop", "shrink", "restore"] {
        let out = run(&format!("/attachments {verb} 1"), &mut session()).1;
        assert!(out.contains(&format!("[ERROR: {verb} has no effect on the claude core: Claude Code keeps every image it was sent")), "{out}");
    }
    assert!(dir.join("attachments/a.pdf").is_file(), "nothing moved");
}

#[test]
fn the_session_line_goes_again_after_a_move() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    talking(&fx);
    cores::link::resend_session_line();
    assert!(cores::link::turn_context().contains("provider fake ("));
    assert!(!cores::link::turn_context().contains("[session:")); // no news
    run("/provider claude-code-sonnet", &mut session());
    assert!(cores::link::turn_context().contains("provider claude-code-sonnet (claude-sonnet-5-5)"));
    run("/provider fake", &mut session());
    assert!(cores::link::turn_context().contains("provider fake ("));
}

#[test]
fn a_resumed_conversation_comes_back_on_its_pin_and_so_its_core() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    let dir = talking(&fx);
    run("/provider claude-code-sonnet", &mut session());
    // a new session on it starts on the config's provider; the pin applies
    record::close();
    record::open(&dir).unwrap();
    config::inference::override_provider("fake").unwrap();
    apply().unwrap();
    assert_eq!((cores::current(), config::inference::provider().name.as_str()), (Core::Claude, "claude-code-sonnet"));
    run("/provider fake-anthropic", &mut session());
    record::close();
    record::open(&dir).unwrap();
    config::inference::override_provider("fake").unwrap();
    apply().unwrap();
    assert_eq!((cores::current(), config::inference::provider().name.as_str()), (Core::Micro, "fake-anthropic"));
}

#[test]
fn claude_code_not_installed_stays_put() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(false);
    talking(&fx);
    let (_, out) = run("/provider claude-code-opus", &mut session());
    assert!(out.contains("[ERROR: cannot switch to provider 'claude-code-opus', staying on 'fake': fx-microclaude is not installed"), "{out}");
    assert_eq!(cores::current(), Core::Micro);
    assert!(sessions().is_empty());
    let (_, out) = run("/provider", &mut session());
    assert!(out.contains("  claude-code-opus  (claude-code: not installed)\n"), "{out}");
}

#[test]
fn the_listing_marks_the_claude_code_providers() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    talking(&fx);
    run("/provider opus", &mut session()); // a fragment, as for any provider
    let (_, out) = run("/provider", &mut session());
    assert!(out.contains("  claude-code-opus  <- active, pinned to this agent  (claude-code)\n"), "{out}");
    assert!(out.contains("  claude-code-sonnet  (claude-code)\n") && out.contains("  fake\n"), "{out}");
}

#[test]
fn allowed_providers_governs_the_claude_code_ones_by_name() {
    let fx = world(&claude_tables(), None, Some("[\"fake\"]"));
    let _claude = Claude::installed(true);
    talking(&fx);
    let (_, out) = run("/provider claude-code-opus", &mut session());
    assert!(out.contains("not in [inference] allowed-providers (fake)"), "{out}");
    assert_eq!(cores::current(), Core::Micro);
    drop(fx);
    let fx = world(&claude_tables(), None, Some("[\"fake\", \"claude-code-sonnet\"]"));
    // dropping the first fixture let other tests in, and one of them put the
    // installed override back: set it again under the new fixture
    let _claude = Claude::installed(true);
    talking(&fx);
    run("/provider claude-code-sonnet", &mut session());
    assert_eq!(cores::current(), Core::Claude);
    drop(fx);
    // the old name is no table: allowed-providers naming it is an error
    let m = crate::test_config::micro_unloaded();
    m.env.write_global_config(&m.env.default_global_config());
    m.env.write_tier("ms/.microspace/config.toml", "[inference]\nallowed-providers = [\"fake\", \"claude-code\"]\n");
    let msg = microharness_config::config::tests::fatal(m.reload());
    assert!(msg.contains("names provider(s) no config file defines: claude-code"), "{msg}");
}

/// a claude-code provider with no effort anywhere is refused at load, naming the model and the file; an effort on the
/// model alone, or on the tier alone, loads
#[test]
fn a_claude_code_provider_with_no_effort_is_refused_at_load() {
    let load = |table: &str| {
        let m = crate::test_config::micro_unloaded();
        m.env.write_global_config(&m.env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1));
        m.reload().map(|_| ())
    };
    let head = "[inference.providers.cc2]\nprotocol = \"claude-code\"\ndefault-model = \"opus\"\n";
    let model = "[inference.providers.cc2.models.opus]\nid = \"claude-opus-5-5\"\n";
    let msg = microharness_config::config::tests::fatal(load(&format!("{head}{model}")));
    assert!(msg.contains("[inference.providers.cc2] model opus has no effort") && msg.contains(".toml"), "{msg}");
    load(&format!("{head}{model}effort = \"low\"\n")).unwrap();
    load(&format!("{head}{model}[inference.providers.cc2.tiers]\nlarge = {{ model = \"opus\", effort = \"low\" }}\n")).unwrap();
}

#[test]
fn a_claude_code_table_takes_a_model_an_effort_and_the_harness_side_settings_only() {
    let load = |table: &str| {
        let m = crate::test_config::micro_unloaded();
        m.env.write_global_config(&m.env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1));
        m.reload().map(|_| ())
    };
    let ok = claude_table("cc", "claude-opus-5-5", "effort = \"max\"\ncompact-at-tokens = 120000\nidle-compact = false\nidle-compact-min-tokens = 5000\n");
    load(&ok).unwrap();
    // the old reserved name is an ordinary table name now
    load(&claude_table("claude-code", "claude-opus-5-5", "")).unwrap();
    let bound = |table: String| {
        let m = crate::test_config::micro_unloaded();
        let text = m.env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1)
            .replacen("provider = \"fake\"", "provider = \"cc\"", 1);
        m.env.write_global_config(&text);
        microharness_config::config::tests::fatal(m.reload())
    };
    for key in ["api-url = \"http://x\"", "auth = \"bearer\"", "headers = { a = \"b\" }", "anthropic-max-tokens = 10",
                "anthropic-effort = \"high\"", "openai-reasoning-effort = \"high\"", "prompt-cache-ttl = \"1h\"",
                "fireworks-session-affinity = true"] {
        let m = bound(claude_table("cc", "claude-opus-5-5", &format!("{key}\n")));
        assert!(m.contains("[inference.providers.cc] sets") && m.contains("not for protocol \"claude-code\""), "{key}: {m}");
    }
    let m = bound("[inference.providers.cc]\nprotocol = \"claude-code\"\n".to_string());
    assert!(m.contains("[inference.providers.cc] requires model"), "{m}");
    let m = bound(claude_table("cc", "claude-opus-5-5", "effort = \"huge\"\n"));
    assert!(m.contains("invalid [inference.providers.cc] effort") && m.contains("low | medium | high | xhigh | max"), "{m}");
    let m = bound(claude_table("cc", "claude-opus-5-5", "compact-at-tokens = -1\n"));
    assert!(m.contains("compact-at-tokens"), "{m}");
}

#[test]
fn a_claude_code_provider_has_no_key_to_miss() {
    let _fx = world(&claude_tables(), Some("claude-code-opus"), None);
    assert_eq!(config::inference::missing_key_notice(), None);
    assert!(config::inference::api_key().is_ok());
}

#[test]
fn clear_provider_returns_to_the_configs_provider_and_so_its_core() {
    let fx = world(&claude_tables(), Some("claude-code-opus"), None);
    let _claude = Claude::installed(true);
    talking(&fx);
    assert_eq!(cores::current(), Core::Claude);
    let (_, out) = run("/provider fake", &mut session());
    assert!(out.contains("the micro core takes over"), "{out}");
    assert_eq!((cores::current(), pinned().as_deref()), (Core::Micro, Some("fake")));
    let (_, out) = run("/clear-provider", &mut session());
    assert!(out.contains("[provider pin removed: claude-code-opus (the config default) the claude core takes over from the next message]"),
            "{out}");
    assert_eq!((cores::current(), pinned()), (Core::Claude, None));
}

#[test]
fn a_conversation_pinned_to_a_removed_provider_falls_back_and_says_so() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    let _dir = talking(&fx);
    write_pin(Some("claude-code"));
    let (r, out) = ecap(apply);
    r.unwrap();
    assert!(out.contains("pinned to provider 'claude-code'") && out.contains("runs on the config's provider (fake)")
            && out.contains("/provider claude-code-opus puts it back on Claude Code"), "{out}");
    assert_eq!((cores::current(), config::inference::provider().name.as_str()), (Core::Micro, "fake"));
    // a pin that is fine says nothing
    write_pin(Some("fake-anthropic"));
    let (r, out) = ecap(apply);
    r.unwrap();
    assert!(!out.contains("pinned to"), "{out}");
}

#[test]
fn a_move_by_the_model_waits_for_its_turn_to_end() {
    let fx = world(&claude_tables(), None, None);
    let _claude = Claude::installed(true);
    talking(&fx);
    let mut s = session();
    let out = crate::ui::slash_commands::run_for_tool("/provider claude-code-opus", &mut s);
    assert!(out.starts_with("queued: /provider claude-code-opus"), "{out}");
    assert_eq!(cores::current(), Core::Micro); // not yet
    crate::ui::slash_commands::run_deferred(&mut s);
    assert_eq!(cores::current(), Core::Claude);
    // another claude-code provider restarts the core (its model is on its command line): it waits too
    assert!(crosses_cores("provider", "claude-code-sonnet"));
    assert!(!crosses_cores("provider", "claude-code-opus"), "the same provider: nothing changes");
    assert!(crosses_cores("provider", "fake"));
    assert!(crosses_cores("provider", "default"));
    assert!(!crosses_cores("provider", ""));
    // a switch between API providers runs at once
    run("/provider fake", &mut s);
    assert!(!crosses_cores("provider", "fake-anthropic"));
}

#[test]
fn a_compaction_under_either_core_leaves_a_record_the_micro_core_carries_on_from() {
    // the claude core's compaction keeps nothing: its summary leads, then what followed
    for (core, kept) in [("claude", 0), ("micro", 1)] {
        let entries: Vec<Entry> = [Body::Compaction { summary: "earlier".into(), core: core.into(), kept, pre_tokens: None,
                                                      post_tokens: None, usage: None },
                                   Body::User { text: "next".into() }]
            .iter().enumerate().map(|(i, b)| {
                let mut e = Entry::now(b);
                e.0.insert("seq".into(), json!(i + 1));
                e
            }).collect();
        let context = microprotocol::context::build(&entries);
        assert_eq!(context.messages.len(), 2, "{core}");
        assert!(context.messages[0]["content"].as_str().unwrap().starts_with(microprotocol::context::COMPACTION_PREFIX), "{core}");
        assert_eq!(context.messages[1]["content"], "next");
    }
}

#[test]
fn reapply_in_safe_mode_leaves_the_claude_fallback_alone() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    config::inference::set_provider(config::inference::claude_code_binding(
        config::inference::SAFE_MODE_CLAUDE_NAME, config::inference::SAFE_MODE_CLAUDE_MODEL, "medium".into()));
    reapply();
    assert_eq!(config::inference::provider().name, config::inference::SAFE_MODE_CLAUDE_NAME);
}

#[test]
fn reapply_says_so_when_the_pinned_table_is_gone() {
    let fx = Fx::new();
    in_a_conversation(&fx);
    write_pin(Some("deleted-table"));
    let (_, out) = ecap(reapply);
    assert!(out.contains("deleted-table"), "{out}");
}

// --- /model and /clear-model (docs/providers-and-models.md) --------------------------

/// two providers with models `a` and `b` (`multi`'s default is `b`), a shorthand of `multi`'s
/// `a`, and a one-model legacy table; every one with a key
fn multi_world() -> Fx {
    let url = "http://127.0.0.1:9/openai";
    let tables = format!(
        "[inference.providers.multi]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\ndefault-model = \"b\"\n\
         [inference.providers.multi.models.a]\nid = \"id-a\"\n[inference.providers.multi.models.b]\nid = \"id-b\"\n\
         [inference.providers.multi-a]\nprovider = \"multi\"\nmodel = \"a\"\n\
         [inference.providers.multi2]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\ndefault-model = \"c\"\n\
         [inference.providers.multi2.models.a]\nid = \"id-a2\"\n[inference.providers.multi2.models.c]\nid = \"id-c2\"\n{}",
        openai_table("solo", url));
    Fx::with(move |env| {
        env.write_global_config(&env.default_global_config().replacen("[toolbox]", &format!("{tables}[toolbox]"), 1));
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.fake-anthropic]\napi-key = \"k\"\n\
                   [inference.providers.multi]\napi-key = \"k\"\n[inference.providers.multi2]\napi-key = \"k\"\n\
                   [inference.providers.solo]\napi-key = \"k\"\n");
    })
}

fn pinned_model() -> Option<String> {
    conversation::meta::Meta::read(&conversation::current_path()).model
}

#[test]
fn test_slash_model_bare_lists_the_models_with_marks() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    let (_, out) = run("/model", &mut session());
    assert!(out.contains("models of multi:") && out.contains("  a (id-a)") && out.contains("  b (id-b)  <- active, default"), "{out}");
    run("/model a", &mut session());
    let (_, out) = run("/model", &mut session());
    assert!(out.contains("  a (id-a)  <- active, pinned to this agent") && out.contains("  b (id-b)  <- default"), "{out}");
}

#[test]
fn test_slash_model_switches_and_pins_both() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    let (_, out) = run("/model a", &mut session());
    assert_eq!(config::inference::provider().model, "id-a");
    assert_eq!((pinned().as_deref(), pinned_model().as_deref()), (Some("multi"), Some("a")));
    assert!(out.contains("[model: a (id-a) --- pinned to this agent; /model default returns to the provider's default]"), "{out}");
    // an id and a unique fragment find the same model; the label is the shorthand's
    run("/model id-b", &mut session());
    assert_eq!(config::inference::binding().model, "b");
    run("/model A", &mut session());
    assert_eq!((config::inference::binding().model, config::inference::provider().name), ("a".to_string(), "multi-a".to_string()));
}

#[test]
fn test_slash_model_takes_an_id_the_config_does_not_list() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    let (_, out) = run("/model brand-new-id", &mut session());
    assert_eq!(config::inference::provider().model, "brand-new-id");
    assert_eq!(pinned_model().as_deref(), Some("brand-new-id"));
    assert!(out.contains("not in the config for multi"), "{out}");
    let (_, out) = run("/model", &mut session());
    assert!(out.contains("  brand-new-id  <- active (not in the config"), "{out}");
    let (_, out) = run("/model two words", &mut session()); // not an id
    assert!(out.contains("ERROR") && config::inference::provider().model == "brand-new-id", "{out}");
}

#[test]
fn test_slash_clear_model_returns_to_the_providers_default() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    let (_, out) = run("/clear-model", &mut session());
    assert!(out.contains("[no model is pinned to this agent]"), "{out}");
    run("/model a", &mut session());
    let (_, out) = run("/clear-model", &mut session());
    assert_eq!((pinned_model(), pinned().as_deref()), (None, Some("multi"))); // the provider stays pinned
    assert_eq!(config::inference::binding().model, "b");
    assert!(out.contains("[model pin removed: b (id-b)"), "{out}");
}

#[test]
fn test_slash_provider_carries_the_model_across_when_the_provider_has_it() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    run("/model a", &mut session());
    let (_, out) = run("/provider multi2", &mut session());
    assert_eq!(config::inference::provider().model, "id-a2");
    assert_eq!((pinned().as_deref(), pinned_model().as_deref()), (Some("multi2"), Some("a")));
    assert!(out.contains("model 'a' carried over"), "{out}");
    // a provider without it runs its own default, and says so
    let (_, out) = run("/provider solo", &mut session());
    assert_eq!(config::inference::provider().model, "solo-model");
    assert_eq!((pinned().as_deref(), pinned_model()), (Some("solo"), None));
    assert!(out.contains("'a' is not a model of solo, so it runs solo-model"), "{out}");
}

#[test]
fn test_slash_provider_shorthand_names_its_own_model() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    run("/model b", &mut session());
    let (_, out) = run("/provider multi-a", &mut session());
    assert_eq!((pinned().as_deref(), pinned_model()), (Some("multi-a"), None));
    assert_eq!(config::inference::provider().model, "id-a");
    assert!(out.contains("[provider: multi-a (id-a)") && !out.contains("carried"), "{out}");
    let (_, out) = run("/provider", &mut session()); // the shorthand is the active one; its provider is too
    assert!(out.contains("  multi-a  <- active, pinned to this agent"), "{out}");
}

#[test]
fn test_slash_clear_provider_removes_both_pins() {
    let fx = multi_world();
    in_a_conversation(&fx);
    run("/provider multi", &mut session());
    run("/model a", &mut session());
    run("/clear-provider", &mut session());
    assert_eq!((pinned(), pinned_model()), (None, None));
    assert_eq!(config::inference::provider().name, "fake");
}

#[test]
fn test_a_resumed_conversation_comes_back_on_its_model() {
    let fx = multi_world();
    in_a_conversation(&fx);
    write_pins(Some("multi"), Some("a"));
    reapply();
    assert_eq!((config::inference::binding().provider, config::inference::binding().model), ("multi".into(), "a".into()));
    // the launch's flags outrank the pins: the model of the flag's provider
    config::inference::set_flag_provider(Some("multi".into()));
    config::inference::set_flag_model(Some("b".into()));
    let applied = apply();
    config::inference::set_flag_provider(None);
    config::inference::set_flag_model(None);
    applied.unwrap();
    assert_eq!(config::inference::binding().model, "b");
    // a model pin is the pin provider's: another provider's flag leaves it behind
    config::inference::set_flag_provider(Some("multi2".into()));
    let applied = apply();
    config::inference::set_flag_provider(None);
    applied.unwrap();
    assert_eq!((config::inference::binding().provider, config::inference::binding().model), ("multi2".into(), "c".into()));
}

#[test]
fn test_model_commands_cross_cores_only_on_the_claude_core() {
    let fx = multi_world();
    in_a_conversation(&fx);
    assert!(!crosses_cores("model", "a") && !crosses_cores("model", "default"));
}

/// the multi provider with tiers (small is a, large is b, its default model b) as the config's default, on the small tier
fn tier_tables() -> String {
    let url = "http://127.0.0.1:9/openai";
    format!(
        "[inference.providers.multi]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\ndefault-model = \"b\"\n\
         tiers = {{ small = \"a\", large = \"b\" }}\n\
         [inference.providers.multi.models.a]\nid = \"id-a\"\n[inference.providers.multi.models.b]\nid = \"id-b\"\n\
         [inference.providers.multi-a]\nprovider = \"multi\"\nmodel = \"a\"\n\
         [inference.providers.anthropic-opus]\nprovider = \"multi\"\nmodel = \"b\"\n\
         [inference.providers.multi2]\nprotocol = \"openai-chat-completions\"\napi-url = \"{url}\"\ndefault-model = \"c\"\n\
         [inference.providers.multi2.models.a]\nid = \"id-a2\"\n[inference.providers.multi2.models.c]\nid = \"id-c2\"\n")
}

/// the default config with the tiers' providers, the config's provider and its tier
fn tier_config(default: String, provider: &str, tier: &str) -> String {
    default.replacen("[toolbox]", &format!("{}[toolbox]", tier_tables()), 1)
        .replacen("provider = \"fake\"", &format!("provider = \"{provider}\"\ntier = \"{tier}\""), 1)
}

fn tier_world() -> Fx {
    Fx::with(move |env| {
        env.write_global_config(&tier_config(env.default_global_config(), "multi", "small"));
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.multi]\napi-key = \"k\"\n[inference.providers.multi2]\napi-key = \"k\"\n");
    })
}

fn pinned_tier() -> Option<String> {
    conversation::meta::Meta::read(&conversation::current_path()).tier
}

#[test]
fn the_configs_tier_picks_the_model_when_nothing_is_pinned() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    assert_eq!((config::inference::binding().model.as_str(), config::inference::active_tier().as_deref()), ("a", Some("small")));
}

#[test]
fn a_pick_by_name_beats_a_tier_and_a_tier_beats_the_providers_default() {
    let fx = tier_world();
    in_a_conversation(&fx);
    assert_eq!(pick_for("multi", None, None, None), Pick { model: Some("a".into()), tier: Some("small".into()) });
    assert_eq!(pick_for("multi", None, None, Some("large")), Pick { model: Some("b".into()), tier: Some("large".into()) });
    assert_eq!(pick_for("multi", None, Some("a".into()), Some("large")), Pick { model: Some("a".into()), tier: None });
    assert_eq!(pick_for("multi", Some("b".into()), Some("a".into()), None).model.as_deref(), Some("b"));
    // a tier the provider doesn't map: its default model, with no tier to report
    assert_eq!(pick_for("multi", None, None, Some("tiny")), Pick { model: None, tier: None });
    // a shorthand names its pair, whatever the tier
    assert_eq!(pick_for("multi-a", None, None, Some("large")).tier, None);
}

#[test]
fn slash_tier_pins_the_tier_and_clear_tier_returns_to_the_configs() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    let (_, out) = run("/tier large", &mut session());
    assert_eq!(config::inference::binding().model, "b");
    assert_eq!((pinned_tier().as_deref(), pinned().as_deref(), pinned_model()), (Some("large"), None, None));
    assert!(out.contains("[tier: large (") && out.contains("pinned to this agent; /tier default"), "{out}");
    assert_eq!(config::inference::active_tier().as_deref(), Some("large"));
    let (_, out) = run("/tier default", &mut session());
    assert_eq!((config::inference::binding().model.as_str(), pinned_tier()), ("a", None));
    assert!(out.contains("[tier pin removed:"), "{out}");
    let (_, out) = run("/clear-tier", &mut session()); // the old name, an alias for one release
    assert!(out.contains("[no tier is pinned to this agent]"), "{out}");
}

#[test]
fn slash_tier_takes_a_fragment_and_refuses_a_stranger() {
    let fx = tier_world();
    in_a_conversation(&fx);
    run("/tier lar", &mut session());
    assert_eq!(pinned_tier().as_deref(), Some("large"));
    let (_, out) = run("/tier zzz", &mut session());
    assert!(out.contains("no tier matches 'zzz'"), "{out}");
    assert_eq!(pinned_tier().as_deref(), Some("large"));
}

#[test]
fn slash_tier_bare_lists_the_tiers_with_this_providers_model() {
    let fx = tier_world();
    in_a_conversation(&fx);
    run("/tier large", &mut session());
    let (_, out) = run("/tier", &mut session());
    assert!(out.contains("large  b") && out.contains("small  a"), "{out}");
}

#[test]
fn a_model_pin_wins_over_a_tier_and_a_tier_removes_the_model_pin() {
    let fx = tier_world();
    in_a_conversation(&fx);
    run("/tier large", &mut session());
    run("/model a", &mut session());
    assert_eq!((config::inference::binding().model.as_str(), pinned_model().as_deref()), ("a", Some("a")));
    run("/tier large", &mut session());
    assert_eq!((config::inference::binding().model.as_str(), pinned_model()), ("b", None));
}

#[test]
fn a_provider_pin_keeps_the_tier_and_stays_where_it_is() {
    let fx = tier_world();
    in_a_conversation(&fx);
    run("/tier large", &mut session());
    run("/provider multi2", &mut session());
    assert_eq!((config::inference::provider().name.as_str(), pinned().as_deref(), pinned_tier().as_deref()), ("multi2/c", Some("multi2"), Some("large")));
    // multi2 maps no tier: its default model runs
    assert_eq!(config::inference::binding().model, "c");
    run("/clear-provider", &mut session());
    assert_eq!((config::inference::provider().name.as_str(), pinned_tier().as_deref()), ("anthropic-opus", Some("large")));
}

#[test]
fn a_shorthand_pin_clears_the_tier_pin() {
    let fx = tier_world();
    in_a_conversation(&fx);
    run("/tier large", &mut session());
    run("/provider multi-a", &mut session());
    assert_eq!((config::inference::binding().model.as_str(), pinned_tier()), ("a", None));
}

#[test]
fn a_launch_tier_is_resolved_by_name_or_fragment_and_written_as_a_migrated_pin() {
    let fx = tier_world();
    in_a_conversation(&fx);
    assert_eq!(resolve_launch_tier("lar"), Ok("large".to_string()));
    assert!(resolve_launch_tier("zzz").unwrap_err().contains("no tier matches"));
    write_launch_tier("large");
    let meta = conversation::meta::Meta::read(&conversation::current_path());
    assert_eq!((meta.tier.as_deref(), meta.pin_migrated()), (Some("large"), true));
}

/// a provider that maps the tiers as the shipped defaults do (large is Opus, medium Sonnet, small Haiku), as the config's
/// default, on the medium tier
fn renamed_tiers_world() -> Fx {
    Fx::with(|env| {
        let tables = "[inference.providers.shipped]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://127.0.0.1:9/openai\"\n\
                      default-model = \"sonnet\"\ntiers = { large = \"opus\", medium = \"sonnet\", small = \"haiku\" }\n\
                      [inference.providers.shipped.models.opus]\nid = \"id-opus\"\n[inference.providers.shipped.models.sonnet]\nid = \"id-sonnet\"\n\
                      [inference.providers.shipped.models.haiku]\nid = \"id-haiku\"\n";
        env.write_global_config(&env.default_global_config().replacen("[toolbox]", &format!("{tables}[toolbox]"), 1)
            .replacen("provider = \"fake\"", "provider = \"shipped\"\ntier = \"medium\"", 1));
        env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.shipped]\napi-key = \"k\"\n");
    })
}

/// an agent as the last release left it: a tier pin in the old names, and no mark that says it is in the new ones
fn pinned_before_the_rename(tier: &str) {
    conversation::meta::Meta::update(&conversation::current_path(), |m| m.tier = Some(tier.into())).unwrap();
}

fn tier_renamed() -> bool {
    conversation::meta::Meta::read(&conversation::current_path()).tier_renamed()
}

#[test]
fn an_agent_pinned_to_small_before_the_rename_runs_sonnet_after_it_and_one_pinned_to_tiny_runs_haiku() {
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    pinned_before_the_rename("small");
    let (_, out) = ecap(|| apply().unwrap());
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("medium"), "sonnet"));
    assert!(out.contains("this agent's tier small is now medium"), "{out}");
    drop(fx);

    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    pinned_before_the_rename("tiny");
    let (_, out) = ecap(|| apply().unwrap());
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("small"), "haiku"));
    assert!(out.contains("this agent's tier tiny is now small"), "{out}");

    // an agent on large, or one that pins nothing, keeps what it has
    drop(fx);
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    pinned_before_the_rename("large");
    let (_, out) = ecap(|| apply().unwrap());
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("large"), "opus"));
    assert!(!out.contains("is now"), "{out}");
}

#[test]
fn a_second_launch_does_not_rename_the_tier_again() {
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    pinned_before_the_rename("tiny");
    apply().unwrap();
    assert_eq!((pinned_tier().as_deref(), tier_renamed()), (Some("small"), true));
    // the next launch reads `small` as Haiku, and neither moves it to medium nor says anything
    let (_, out) = ecap(|| apply().unwrap());
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("small"), "haiku"));
    assert!(!out.contains("is now"), "{out}");
    apply().unwrap();
    assert_eq!(pinned_tier().as_deref(), Some("small"));
}

#[test]
fn a_tier_pinned_after_the_rename_is_never_renamed() {
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    apply().unwrap(); // an agent with no meta.json has no tier to rename, and none is made
    assert_eq!((pinned_tier(), tier_renamed()), (None, false));
    run("/tier small", &mut session());
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("small"), "haiku"));
    apply().unwrap();
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("small"), "haiku"));
}

#[test]
fn a_tier_pinned_before_any_launch_wrote_a_meta_is_marked_with_the_pin() {
    // /tier on an agent with no meta.json yet writes the mark with the pin, so its first launch after that doesn't rename it
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    assert_eq!(conversation::meta::Meta::load(&conversation::current_path()).unwrap().map(|m| m.tier_renamed()), None);
    model_tiers::migrate_tier_names();
    assert_eq!(conversation::meta::Meta::load(&conversation::current_path()).unwrap().map(|m| m.tier_renamed()), None, "no meta.json is made");
    run("/tier small", &mut session());
    assert!(tier_renamed());
    apply().unwrap();
    assert_eq!(pinned_tier().as_deref(), Some("small"));
}

#[test]
fn a_launch_tier_is_marked_so_small_means_haiku() {
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    write_launch_tier("small");
    assert!(tier_renamed());
    apply().unwrap();
    assert_eq!((pinned_tier().as_deref(), config::inference::binding().model.as_str()), (Some("small"), "haiku"));
}

#[test]
fn a_pin_migrated_from_a_shorthand_is_marked_in_the_new_names() {
    // a shorthand the config shipped before tiers: anthropic-sonnet is Sonnet, which is now the medium tier
    let fx = Fx::with(|env| {
        let tables = "[inference.providers.shipped]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://127.0.0.1:9/openai\"\n\
                      default-model = \"sonnet\"\ntiers = { large = \"opus\", medium = \"sonnet\", small = \"haiku\" }\n\
                      [inference.providers.shipped.models.opus]\nid = \"id-opus\"\n[inference.providers.shipped.models.sonnet]\nid = \"id-sonnet\"\n\
                      [inference.providers.shipped.models.haiku]\nid = \"id-haiku\"\n\
                      [inference.providers.anthropic-sonnet]\nprovider = \"shipped\"\nmodel = \"sonnet\"\n";
        env.write_global_config(&env.default_global_config().replacen("[toolbox]", &format!("{tables}[toolbox]"), 1)
            .replacen("provider = \"fake\"", "provider = \"shipped\"\ntier = \"medium\"", 1));
        env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.shipped]\napi-key = \"k\"\n");
    });
    in_a_conversation(&fx);
    write_pin(Some("anthropic-sonnet"));
    apply().unwrap();
    assert_eq!((pinned().as_deref(), pinned_tier().as_deref(), tier_renamed()), (None, Some("medium"), true));
}

#[test]
fn an_old_shorthand_pin_becomes_a_tier_pin_once() {
    let fx = tier_world();
    in_a_conversation(&fx);
    // multi-a is not a shipped shorthand: it stays a pin
    write_pin(Some("multi-a"));
    apply().unwrap();
    assert_eq!((pinned().as_deref(), pinned_tier()), (Some("multi-a"), None));
}

#[test]
fn a_moved_config_moves_the_agents_that_follow_it_at_the_next_turn_and_not_the_pinned() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    assert!(!refresh_at_turn_start(), "nothing moved");
    // the default provider and tier change on disk (a longer file, so the signature moves at once)
    fx.env.write_global_config(&tier_config(fx.env.default_global_config(), "multi2", "large"));
    let (moved, out) = ecap(refresh_at_turn_start);
    assert!(moved, "{out}");
    assert_eq!(config::inference::provider().name, "multi2/c");
    assert!(out.contains("[provider: multi2/c") && out.contains("the config default"), "{out}");
    assert!(!refresh_at_turn_start(), "the same files are not read again");
    // an agent that pins a provider stays where it is
    run("/provider multi", &mut session());
    fx.env.write_global_config(&format!("{}\n", tier_config(fx.env.default_global_config(), "multi2", "small")));
    refresh_at_turn_start();
    assert_eq!(config::inference::binding().provider, "multi");
}

#[test]
fn a_config_that_no_longer_loads_is_reported_once_and_the_session_keeps_what_it_had() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    fx.env.write_global_config("this is not = [toml");
    let (moved, out) = ecap(refresh_at_turn_start);
    assert!(!moved && out.contains("[config: ") && out.contains("keeping the settings this session has"), "{out}");
    assert_eq!(config::inference::binding().model, "a");
    let (_, out) = ecap(refresh_at_turn_start);
    assert!(out.is_empty(), "reported once: {out}");
}

#[test]
fn slash_default_provider_is_gone_and_names_the_flag() {
    let fx = tier_world();
    in_a_conversation(&fx);
    let before = config::inference::default_provider_name();
    let (_, out) = run("/default-provider multi2", &mut session());
    assert!(out.contains("/default-provider is gone") && out.contains("--set-default-provider NAME"), "{out}");
    assert_eq!(config::inference::default_provider_name(), before);
}

#[test]
fn a_shipped_shorthand_pin_becomes_a_tier_pin_when_the_chain_runs_the_same_model() {
    let fx = tier_world(); // the config's provider is multi, where anthropic-opus is (multi, b) and large is b
    in_a_conversation(&fx);
    write_pin(Some("anthropic-opus"));
    let (_, out) = ecap(|| apply().unwrap());
    let meta = conversation::meta::Meta::read(&conversation::current_path());
    assert_eq!((meta.provider.as_deref(), meta.tier.as_deref(), meta.pin_migrated()), (None, Some("large"), true));
    assert!(out.contains("[pin: anthropic-opus is now tier large on the default provider; /provider anthropic-opus pins it again]"), "{out}");
    assert_eq!(config::inference::binding().model, "b");
    // pinned again by hand, it is not moved a second time
    run("/provider anthropic-opus", &mut session());
    apply().unwrap();
    assert_eq!(pinned().as_deref(), Some("anthropic-opus"));
}

#[test]
fn a_shipped_shorthand_pin_stays_a_pin_when_the_chain_would_run_another_provider() {
    // the chain names multi2, which has no large tier: the tier pin would run c, not the pinned multi's b
    let fx = Fx::with(|env| {
        env.write_global_config(&tier_config(env.default_global_config(), "multi2", "small"));
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.multi]\napi-key = \"k\"\n[inference.providers.multi2]\napi-key = \"k\"\n");
    });
    in_a_conversation(&fx);
    write_pin(Some("anthropic-opus"));
    let (_, out) = ecap(|| apply().unwrap());
    let meta = conversation::meta::Meta::read(&conversation::current_path());
    assert_eq!((meta.provider.as_deref(), meta.tier.as_deref(), meta.pin_migrated()), (Some("anthropic-opus"), None, true));
    assert!(!out.contains("[pin:"), "{out}");
    assert_eq!(config::inference::binding().model, "b");
}

#[test]
fn a_shipped_shorthand_pin_stays_when_the_tier_was_remapped_to_another_model() {
    // the pin is (multi, b); the config now maps large to a, so the tier pin would run another model
    let fx = Fx::with(|env| {
        env.write_global_config(&tier_config(env.default_global_config(), "multi", "small").replace("large = \"b\"", "large = \"a\""));
        env.write("xdg/fx-agents/secrets/credentials.toml",
                  "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.multi]\napi-key = \"k\"\n[inference.providers.multi2]\napi-key = \"k\"\n");
    });
    in_a_conversation(&fx);
    write_pin(Some("anthropic-opus")); // (multi, b), but large is now a
    apply().unwrap();
    let meta = conversation::meta::Meta::read(&conversation::current_path());
    assert_eq!((meta.provider.as_deref(), meta.tier.as_deref(), meta.pin_migrated()), (Some("anthropic-opus"), None, true));
}

#[test]
fn a_shorthand_as_the_default_provider_says_tiers_do_not_apply() {
    let fx = Fx::with(|env| {
        env.write_global_config(&tier_config(env.default_global_config(), "multi-a", "small"));
        env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.multi]\napi-key = \"k\"\n");
    });
    in_a_conversation(&fx);
    let (_, out) = ecap(|| apply().unwrap());
    assert!(out.contains("the default provider 'multi-a' is a shorthand") && out.contains("`fx-microharness --set-default-provider multi` names the provider"), "{out}");
    drop(fx);
    let fx = tier_world();
    in_a_conversation(&fx);
    let (_, out) = ecap(|| apply().unwrap());
    assert!(!out.contains("is a shorthand"), "{out}");
}

#[test]
fn an_agent_on_a_tier_its_provider_does_not_map_is_told_what_it_runs() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    let mut meta = conversation::meta::Meta::read(&conversation::current_path());
    meta.tier = Some("small".into());
    meta.model = None;
    assert_eq!(model_tiers::unmapped_tier_notice("multi", &meta), None, "multi maps small");
    let said = model_tiers::unmapped_tier_notice("multi2", &meta).expect("multi2 maps no tier");
    assert!(said.contains("tier 'small'") && said.contains("multi2 maps no model for it") && said.contains("multi2's default model"), "{said}");
    meta.tier = Some("zzz".into());
    let said = model_tiers::unmapped_tier_notice("multi", &meta).expect("no provider maps zzz");
    assert!(said.contains("no provider maps it now"), "{said}");
    meta.model = Some("a".into());
    assert_eq!(model_tiers::unmapped_tier_notice("multi", &meta), None, "a model pin decides");
    meta.model = None;
    assert_eq!(model_tiers::unmapped_tier_notice("multi-a", &meta), None, "a shorthand names its pair");
    assert_eq!(model_tiers::tier_note("multi", None), "");
    assert_eq!(model_tiers::tier_note("multi", Some("large")), "; tier 'large' runs b here");
    assert_eq!(model_tiers::tier_note("multi2", Some("large")), "; multi2 maps no model for tier 'large', so it runs its default");
}

#[test]
fn a_launch_pins_its_provider_and_model_or_says_why_not() {
    let fx = tier_world();
    in_a_conversation(&fx);
    apply().unwrap();
    assert_eq!(resolve_launch_pins(None, None), Ok((None, None)));
    assert_eq!(resolve_launch_pins(Some("multi2"), None), Ok((Some("multi2".into()), None)));
    assert_eq!(resolve_launch_pins(Some("multi"), Some("b")), Ok((Some("multi".into()), Some("b".into()))));
    assert_eq!(resolve_launch_pins(None, Some("b")), Ok((None, Some("b".into()))), "on the config's provider");
    assert_eq!(resolve_launch_pins(None, Some("zzzzq")), Ok((None, Some("zzzzq".into()))), "a single word is taken as a model id");
    let (reason, no_provider) = resolve_launch_pins(Some("nope-nope"), None).unwrap_err();
    assert!(no_provider.contains("no provider matches 'nope-nope'"), "{no_provider}");
    assert_eq!(reason, microprotocol::agents::StartRefusal::BadProvider);
    let (reason, no_model) = resolve_launch_pins(None, Some("two words")).unwrap_err();
    assert!(no_model.contains("no model of 'multi' matches 'two words'"), "{no_model}");
    assert_eq!(reason, microprotocol::agents::StartRefusal::BadModel);

    let meta = || conversation::meta::Meta::read(&conversation::current_path());
    write_launch_pins(None, None);
    assert_eq!((meta().provider, meta().model), (None, None), "nothing given, nothing written");
    write_launch_pins(None, Some("b"));
    assert_eq!((meta().provider.as_deref(), meta().model.as_deref()), (Some("multi"), Some("b")), "a model alone is kept beside its provider");
    write_launch_pins(Some("multi2"), None);
    assert_eq!((meta().provider.as_deref(), meta().model.as_deref()), (Some("multi2"), Some("b")), "a provider alone leaves the model");
}

/// the tier world, its tiers naming an effort each: large runs b on high, small runs a on low; the provider sets `max`, and
/// model a sets its own `medium`
fn effort_world(small_effort: &str) -> Fx {
    let tiers = format!("tiers = {{ small = {{ model = \"a\", effort = \"{small_effort}\" }}, large = {{ model = \"b\", effort = \"high\" }} }}");
    Fx::with(move |env| {
        let config = tier_config(env.default_global_config(), "multi", "small")
            .replace("tiers = { small = \"a\", large = \"b\" }", &format!("openai-reasoning-effort = \"max\"\n{tiers}"))
            .replace("[inference.providers.multi.models.a]\nid = \"id-a\"", "[inference.providers.multi.models.a]\nid = \"id-a\"\nopenai-reasoning-effort = \"medium\"");
        env.write_global_config(&config);
        env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"k\"\n[inference.providers.multi]\napi-key = \"k\"\n");
    })
}

#[test]
fn a_tier_that_names_an_effort_gives_it_to_its_model_unless_the_model_sets_its_own() {
    let fx = effort_world("low");
    in_a_conversation(&fx);
    let effort = || config::inference::provider().openai_reasoning_effort;
    // small runs a, which sets medium itself: the model's setting wins
    apply().unwrap();
    assert_eq!((config::inference::binding().model.as_str(), effort().as_deref()), ("a", Some("medium")));
    // large runs b, which sets none: the tier's high beats the provider's max
    run("/tier large", &mut session());
    assert_eq!((config::inference::binding().model.as_str(), effort().as_deref()), ("b", Some("high")));
    // a model asked for by name is not the tier's pick: the provider's max stands
    run("/model a", &mut session());
    run("/clear-tier", &mut session());
    run("/model b", &mut session());
    assert_eq!((config::inference::active_tier(), effort().as_deref()), (None, Some("max")));
}

#[test]
fn a_tier_says_its_effort_in_the_listing_and_the_note() {
    let fx = effort_world("low");
    in_a_conversation(&fx);
    apply().unwrap();
    assert_eq!(config::inference::tier_model("multi", "large").as_deref(), Some("b"));
    assert_eq!(config::inference::tier_effort("multi", "large").as_deref(), Some("high"));
    assert_eq!(config::inference::tier_effort("multi", "small").as_deref(), Some("low"));
    assert_eq!(model_tiers::tier_note("multi", Some("large")), "; tier 'large' runs b, effort high here");
    let (_, out) = run("/tier", &mut session());
    assert!(out.contains("large  b, effort high") && out.contains("small  a, effort low"), "{out}");
}

/// 135630: an agent with no tier pin runs its role's tier, from the role's `[inference] tier`; its own pin still wins
#[test]
fn the_roles_tier_is_used_and_the_agents_pin_wins() {
    let fx = renamed_tiers_world();
    in_a_conversation(&fx);
    let file = config::cfg().microspace_dotdir.join("roles/gate/config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "[inference]\ntier = \"large\"\n").unwrap();
    let model = || config::inference::binding().model;
    apply().unwrap();
    assert_eq!(model(), "sonnet", "no role: the config's tier");
    crate::roles::set(Some("gate")).unwrap();
    reapply();
    assert_eq!(model(), "opus", "the role's tier");
    run("/tier small", &mut session());
    assert_eq!(model(), "haiku", "the agent's own pin wins");
    run("/tier default", &mut session());
    assert_eq!(model(), "opus", "the pin gone, the role's tier again");
    crate::roles::set(None).unwrap();
    reapply();
    assert_eq!(model(), "sonnet");
}
