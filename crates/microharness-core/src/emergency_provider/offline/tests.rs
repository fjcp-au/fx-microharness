//! `--emergency-on|--emergency-off --agent`: the flags, the words, and a switch of an agent no session runs.

use microharness_config::config::tests::TierWrite;
use microprotocol::limits::{Limit, LimitKind};

use super::*;
use crate::ui::slash_commands::tests::{Fx, STAMP_A};

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

/// a microspace with an emergency provider table and the key naming it (when `key` is set), and one agent in it
fn world(key: Option<&str>) -> (Fx, PathBuf, PathBuf) {
    let key = key.map(String::from);
    let fx = Fx::with(move |env| {
        let table = "[inference.providers.em]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://localhost:1/v1/chat/completions\"\nmodel = \"em-model\"\n";
        let config = env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1);
        env.write_global_config(&config);
        if let Some(key) = key {
            env.write_tier("ms/.microspace/config.toml", &format!("[inference]\nemergency-provider = \"{key}\"\n"));
        }
    });
    let dir = fx.sys_only(STAMP_A);
    let root = fx.env.ms();
    (fx, root, dir)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn limit(resets_at: Option<i64>) -> Limit {
    Limit { kind: LimitKind::Window, window: Some("five_hour".into()), resets_at, ..Default::default() }
}

#[test]
fn the_flags_are_the_target_who_and_json() {
    assert_eq!(parse(&strings(&["--agent", "x"])), Some(("x".into(), HUMAN.into(), false)));
    assert_eq!(parse(&strings(&["--json", "--by", "arch/comms", "--agent", "x"])), Some(("x".into(), "arch/comms".into(), true)));
}

#[test]
fn a_missing_or_stray_flag_is_a_usage_error() {
    for args in [&[][..], &["--agent"], &["--agent", ""], &["--agent", "--json"], &["x"], &["--agent", "x", "--by"], &["--agent", "x", "--nope"]] {
        assert_eq!(parse(&strings(args)), None, "{args:?}");
    }
}

#[test]
fn the_words_tell_each_outcome() {
    let run = |outcome, detail: &str| Run { code: 0, result: AgentResult { agent: "arch/x".into(), outcome, detail: detail.into(), ..Default::default() } };
    assert_eq!(words(true, &run(Outcome::Switched, "")), "arch/x: switched to the emergency provider");
    assert_eq!(words(false, &run(Outcome::Switched, "")), "arch/x: switched back");
    assert_eq!(words(true, &run(Outcome::Already, "")), "arch/x: already on the emergency provider");
    assert_eq!(words(false, &run(Outcome::Already, "")), "arch/x: was not switched");
    assert_eq!(words(true, &run(Outcome::Refused, "why")), "arch/x: left as it was: why");
}

#[test]
fn an_agent_is_switched_on_and_back_in_its_files() {
    let (_fx, root, dir) = world(Some("em"));
    let on = switch(true, &root, &dir, "arch/comms");
    assert_eq!((on.code, on.result.outcome), (0, Outcome::Switched), "{on:?}");
    assert!(on.result.model.as_ref().is_some_and(|m| m.to.starts_with("em")), "{on:?}");
    let over = Meta::read(&dir).emergency().expect("the override is written");
    assert_eq!((over.provider.as_str(), over.by.as_str()), ("em", "arch/comms"));
    record::open(&dir).unwrap();
    assert_eq!(record::latest_emergency_mark(), Some((true, "em".to_string(), "arch/comms".to_string())));
    record::close();
    // again: nothing to do, and no second mark
    let again = switch(true, &root, &dir, "arch/comms");
    assert_eq!((again.code, again.result.outcome), (0, Outcome::Already));
    let off = switch(false, &root, &dir, "arch/comms");
    assert_eq!((off.code, off.result.outcome), (0, Outcome::Switched), "{off:?}");
    assert!(Meta::read(&dir).emergency().is_none());
    record::open(&dir).unwrap();
    assert_eq!(record::latest_emergency_mark(), Some((false, "em".to_string(), "arch/comms".to_string())));
    record::close();
    assert_eq!(switch(false, &root, &dir, "x").result.outcome, Outcome::Already);
}

#[test]
fn the_model_it_ran_on_follows_its_roles_tier() {
    // an emergency provider that maps the config's tier, medium, and small to different models
    let fx = Fx::with(|env| {
        let table = "[inference.providers.em]\nprotocol = \"openai-chat-completions\"\napi-url = \"http://localhost:1/v1/chat/completions\"\n\
                     default-model = \"em-mid\"\n[inference.providers.em.models.em-mid]\nid = \"id-mid\"\n\
                     [inference.providers.em.models.em-low]\nid = \"id-low\"\n[inference.providers.em.tiers]\nmedium = \"em-mid\"\nsmall = \"em-low\"\n";
        let config = env.default_global_config().replacen("[toolbox]", &format!("{table}[toolbox]"), 1);
        env.write_global_config(&config);
        env.write_tier("ms/.microspace/config.toml", "[inference]\nemergency-provider = \"em\"\ntier = \"medium\"\n");
    });
    let (root, dir) = (fx.env.ms(), fx.sys_only(STAMP_A));
    let to = |dir: &Path| switch(true, &root, dir, "arch/comms").result.model.map(|m| m.to).unwrap_or_default();
    // no role: the config's tier
    assert_eq!(to(&dir), "em (em-mid)");
    let _ = switch(false, &root, &dir, "arch/comms");
    // a role whose tier is small: its model, read from the microspace's roles/ folder
    let config = root.join(".microspace").join("roles").join("s2-gate").join("config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[inference]\ntier = \"small\"\n").unwrap();
    microharness_convos::store::set_agent_field(&dir, microharness_convos::meta::ROLE_KEY, "s2-gate").unwrap();
    assert_eq!(to(&dir), "em (em-low)");
}

#[test]
fn the_record_decides_whether_it_is_on_and_a_stale_override_is_mended() {
    let (_fx, root, dir) = world(Some("em"));
    assert_eq!(switch(true, &root, &dir, HUMAN).result.outcome, Outcome::Switched);
    // a crash after the mark and before the override: the record says on, meta.json says off
    Meta::update(&dir, |m| m.set_emergency(None)).unwrap();
    let again = switch(true, &root, &dir, HUMAN);
    assert_eq!(again.result.outcome, Outcome::Already, "{again:?}");
    assert!(Meta::read(&dir).emergency().is_some(), "the override is written back");
    // and the other way: off in the record, a stale override left in meta.json
    assert_eq!(switch(false, &root, &dir, HUMAN).result.outcome, Outcome::Switched);
    Meta::update(&dir, |m| m.set_emergency(Some(&override_of("em", HUMAN, None)))).unwrap();
    let again = switch(false, &root, &dir, HUMAN);
    assert_eq!(again.result.outcome, Outcome::Already, "{again:?}");
    assert!(Meta::read(&dir).emergency().is_none(), "the stale override is cleared");
    // a record that says on, and no override, is switched back like any other
    assert_eq!(switch(true, &root, &dir, HUMAN).result.outcome, Outcome::Switched);
    Meta::update(&dir, |m| m.set_emergency(None)).unwrap();
    let off = switch(false, &root, &dir, HUMAN);
    assert_eq!(off.result.outcome, Outcome::Switched, "{off:?}");
}

#[test]
fn without_the_key_the_agent_is_left_as_it_was() {
    let (_fx, root, dir) = world(None);
    let run = switch(true, &root, &dir, HUMAN);
    assert_eq!((run.code, run.result.outcome), (EXIT_LEFT, Outcome::NotSwitched), "{run:?}");
    assert!(run.result.detail.contains("emergency-provider"));
    assert!(Meta::read(&dir).emergency().is_none());
}

#[test]
fn an_agent_a_session_holds_is_refused_with_the_locked_code() {
    let (_fx, root, dir) = world(Some("em"));
    let Ok(Acquired::Held(held)) = Lock::acquire(&dir) else { panic!("the test holds the agent") };
    let run = switch(true, &root, &dir, HUMAN);
    assert_eq!((run.code, run.result.outcome), (EXIT_LOCKED, Outcome::Refused), "{run:?}");
    assert!(Meta::read(&dir).emergency().is_none());
    held.release();
}

#[test]
fn a_limit_is_lifted_on_and_held_again_off_while_it_lasts() {
    let (_fx, root, dir) = world(Some("em"));
    let later = now() + 3600;
    assert!(limited::hold_again_in(&dir, &limit(Some(later))));
    assert!(limited::read(&dir).is_some());
    let on = switch(true, &root, &dir, HUMAN);
    assert_eq!(on.result.outcome, Outcome::Switched, "{on:?}");
    assert_eq!(on.result.resets_at, Some(later));
    assert!(limited::read(&dir).is_none(), "the limit file goes");
    assert_eq!(Meta::read(&dir).emergency().and_then(|o| o.limit), Some(limit(Some(later))));
    let off = switch(false, &root, &dir, HUMAN);
    assert_eq!(off.result.outcome, Outcome::Switched, "{off:?}");
    assert!(off.result.detail.contains("held again"), "{off:?}");
    assert_eq!(limited::read(&dir).map(|s| s.limit), Some(limit(Some(later))));
}

#[test]
fn a_limit_that_has_lifted_is_not_held_again() {
    let (_fx, root, dir) = world(Some("em"));
    let past = now() - 60;
    // the file is written as a session would have: the limit held when it was switched
    Meta::update(&dir, |m| m.set_emergency(Some(&super::super::override_of("em", HUMAN, Some(limit(Some(past))))))).unwrap();
    record::open(&dir).unwrap();
    record::emergency_mark(Mark::On, "em", HUMAN).unwrap();
    record::close();
    let off = switch(false, &root, &dir, HUMAN);
    assert_eq!(off.result.outcome, Outcome::Switched, "{off:?}");
    assert!(off.result.detail.is_empty() && limited::read(&dir).is_none(), "{off:?}");
}
