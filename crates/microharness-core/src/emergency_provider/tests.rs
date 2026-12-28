//! `/emergency-on` and `/emergency-off` for this agent: the switch, its record, and what it says.

use microharness_config::config::tests::TierWrite;
use microharness_events::record;

use super::*;
use crate::ui::slash_commands::tests::{run, session, Fx, STAMP_A};

/// the default world, an emergency provider table and the key naming it (when `key` is set)
fn world(key: Option<&str>) -> Fx {
    let key = key.map(String::from);
    Fx::with(move |env| {
        let table = "[inference.providers.em]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://localhost:1/v1/chat/completions\"\nmodel = \"em-model\"\n\
                     [inference.providers.keyless]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://localhost:1/v1/chat/completions\"\nmodel = \"k-model\"\n";
        let config = env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1);
        env.write_global_config(&config);
        env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.em]\napi-key = \"k\"\n[inference.providers.fake]\napi-key = \"k\"\n");
        if let Some(key) = key {
            env.write_tier("ms/.microspace/config.toml", &format!("[inference]\nemergency-provider = \"{key}\"\n"));
        }
    })
}

fn in_a_conversation(fx: &Fx) -> std::path::PathBuf {
    let dir = fx.sys_only(STAMP_A);
    conversation::set_current_path(dir.clone());
    record::open(&dir).expect("the record opens");
    dir
}

fn emergency_of(dir: &std::path::Path) -> Option<Override> {
    Meta::read(dir).emergency()
}

#[test]
fn the_override_names_who_and_what() {
    let over = override_of("em", "alice", None);
    assert_eq!((over.provider.as_str(), over.by.as_str()), ("em", "alice"));
    assert!(over.limit.is_none() && !over.since.is_empty());
}

#[test]
fn the_guard_says_an_agent_asked_until_it_drops() {
    assert_eq!(by_now(), HUMAN);
    {
        let _asked = AskedByAgent::begin();
        assert!(ASKED_BY_AGENT.load(Ordering::SeqCst));
    }
    assert!(!ASKED_BY_AGENT.load(Ordering::SeqCst));
    assert_eq!(by_now(), HUMAN);
}

#[test]
fn without_the_key_nothing_switches() {
    let fx = world(None);
    let dir = in_a_conversation(&fx);
    let result = change(true, HUMAN);
    assert_eq!(result.outcome, Outcome::NotSwitched, "{result:?}");
    assert!(result.detail.contains("emergency-provider"), "{result:?}");
    assert!(emergency_of(&dir).is_none());
    record::close();
}

#[test]
fn off_while_not_switched_is_already() {
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    assert_eq!(change(false, HUMAN).outcome, Outcome::Already);
    record::close();
}

#[test]
fn on_switches_the_binding_the_record_and_the_override_and_off_returns() {
    let fx = world(Some("em"));
    let dir = in_a_conversation(&fx);
    let before = providers::label();
    let on = change(true, "alice");
    assert_eq!(on.outcome, Outcome::Switched, "{on:?}");
    assert_eq!(providers::label(), "em");
    assert_eq!(inference::emergency_active().as_deref(), Some("em"));
    let over = emergency_of(&dir).expect("the override is written");
    assert_eq!((over.provider.as_str(), over.by.as_str()), ("em", "alice"));
    assert_eq!(record::latest_emergency_mark(), Some((true, "em".to_string(), "alice".to_string())));
    let change_of = on.model.expect("the change of model is told");
    assert!(change_of.to.starts_with("em"), "{change_of:?}");
    // again: nothing to do
    assert_eq!(change(true, "alice").outcome, Outcome::Already);
    let off = change(false, "alice");
    assert_eq!(off.outcome, Outcome::Switched, "{off:?}");
    assert_eq!(providers::label(), before);
    assert!(inference::emergency_active().is_none() && emergency_of(&dir).is_none());
    assert_eq!(record::latest_emergency_mark(), Some((false, "em".to_string(), "alice".to_string())));
    record::close();
}

#[test]
fn a_provider_that_cannot_be_bound_is_refused_and_leaves_the_agent_alone() {
    let fx = world(Some("keyless"));
    let dir = in_a_conversation(&fx);
    let before = providers::label();
    let result = change(true, HUMAN);
    assert_eq!(result.outcome, Outcome::Refused, "{result:?}");
    assert_eq!(providers::label(), before);
    assert!(inference::emergency_active().is_none() && emergency_of(&dir).is_none());
    assert!(record::latest_emergency_mark().is_none());
    record::close();
}

#[test]
fn the_commands_say_what_they_did() {
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    let (_, out) = run("/emergency-on", &mut session());
    assert!(out.contains("[emergency provider:") && out.contains("/emergency-off"), "{out}");
    let (_, out) = run("/emergency-on", &mut session());
    assert!(out.contains("already switched"), "{out}");
    let (_, out) = run("/emergency-off", &mut session());
    assert!(out.contains("[emergency provider off:"), "{out}");
    let (_, out) = run("/emergency-off", &mut session());
    assert!(out.contains("nothing to switch back"), "{out}");
    record::close();
}

#[test]
fn names_or_all_need_the_macro_harness() {
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    for line in ["/emergency-on all", "/emergency-off some-agent"] {
        let (_, out) = run(line, &mut session());
        assert!(out.contains("needs FXMacroscope"), "{out}");
    }
    assert!(Meta::read(&conversation::current_path()).emergency().is_none());
    record::close();
}

#[test]
fn the_prompt_note_exists_only_while_switched_and_says_who_and_what() {
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    assert!(prompt_note().is_none());
    change(true, "alice");
    let note = prompt_note().expect("a note while switched");
    assert!(note.contains("emergency provider 'em'") && note.contains("by alice") && note.contains("/emergency-off"), "{note}");
    change(false, "alice");
    assert!(prompt_note().is_none());
    record::close();
}

#[test]
fn reconcile_makes_the_override_agree_with_the_records_marks() {
    let fx = world(Some("em"));
    let dir = in_a_conversation(&fx);
    assert!(!reconcile(), "nothing marked, nothing held");
    change(true, "alice");
    assert!(!reconcile(), "they agree");
    // a crash after the mark and before the override
    Meta::update(&dir, |m| m.set_emergency(None)).unwrap();
    assert!(reconcile());
    assert_eq!(emergency_of(&dir).map(|o| (o.provider, o.by)), Some(("em".to_string(), "alice".to_string())));
    // a crash after the off mark and before the override's removal
    change(false, "alice");
    let stale = override_of("em", "alice", None);
    Meta::update(&dir, |m| m.set_emergency(Some(&stale))).unwrap();
    assert!(reconcile());
    assert!(emergency_of(&dir).is_none());
    record::close();
}

#[test]
fn a_model_pin_is_refused_while_switched_and_a_provider_command_ends_the_override() {
    let fx = world(Some("em"));
    let dir = in_a_conversation(&fx);
    assert!(!refuses_model_pin());
    assert!(end_for_pin(), "nothing to end");
    change(true, "alice");
    let (refused, printed) = microharness_events::events::intercept(refuses_model_pin);
    assert!(refused && printed.contains("[ERROR: this agent is on the emergency provider 'em'"), "{printed}");
    let (_, out) = run("/model some-model", &mut session());
    assert!(out.contains("emergency provider 'em'"), "{out}");
    assert!(emergency_of(&dir).is_some(), "a refused pin leaves the override");
    assert!(end_for_pin());
    assert!(emergency_of(&dir).is_none() && inference::emergency_active().is_none());
    record::close();
}

#[test]
fn the_cold_gate_knows_the_first_turn_on_the_emergency_provider_and_the_first_turn_back() {
    use crate::cores::cold::{first_emergency_turn, first_turn_back, Last};
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    let own = inference::provider().name;
    let last = |provider: &str| Last { at_ms: 1, provider: provider.into(), model: "m".into(), input: 200_000, ..Default::default() };
    assert!(!first_emergency_turn(Some(&last(&own))) && !first_turn_back(Some(&last("em"))), "nothing switched yet");
    change(true, "alice");
    assert!(first_emergency_turn(None) && first_emergency_turn(Some(&last(&own))), "the context starts at the switch: no gate");
    assert!(!first_emergency_turn(Some(&last("em"))), "later turns on it use the usual test");
    assert!(!first_turn_back(Some(&last("em"))), "not back yet");
    change(false, "alice");
    assert!(first_turn_back(Some(&last("em"))), "the last request kept is the emergency provider's");
    assert!(!first_turn_back(Some(&last(&own))), "a request on its own provider has its own cache");
    assert!(first_turn_back(None), "no request kept (an emergency clear drops cache.json) is the first turn back too");
    assert!(!first_emergency_turn(Some(&last("em"))));
    record::close();
}

#[test]
fn the_first_turn_back_is_sized_by_the_whole_resend_without_the_marks() {
    use crate::cores::cold::resend_tokens;
    use microprotocol::entry::Body;
    let fx = world(Some("em"));
    in_a_conversation(&fx);
    let text = |c: char| Body::User { text: c.to_string().repeat(4_000) };
    record::record(&text('a'));
    let first = resend_tokens();
    assert!((1_000..1_100).contains(&first), "a token to four bytes: {first}");
    change(true, "alice");
    record::record(&text('b'));
    let on = resend_tokens();
    assert!((2_000..2_200).contains(&on), "the whole segment, the entries on the emergency provider too: {on}");
    change(false, "alice");
    assert_eq!(resend_tokens(), on, "the marks are not sent, so switching back adds nothing");
    record::close();
}

#[test]
fn the_arguments_split_into_this_agent_and_the_others() {
    let mine = Some("arch/miha");
    assert_eq!(split_self(&[], mine), (false, vec![]));
    assert_eq!(split_self(&["miha"], mine), (true, vec![]));
    assert_eq!(split_self(&["ARCH/Miha", "other"], mine), (true, vec!["other"]));
    assert_eq!(split_self(&["x", "y"], mine), (false, vec!["x", "y"]));
    assert_eq!(split_self(&["x"], None), (false, vec!["x"]));
    assert_eq!(split_self(&["all"], mine), (true, vec!["all"]), "all is this agent first, then the harness");
    assert_eq!(split_self(&["ALL", "x"], mine), (false, vec!["ALL", "x"]), "all stands alone: the harness refuses the rest");
}
