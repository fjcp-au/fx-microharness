//! unknown keys: what the walk reports, and what it leaves to the loaders

use crate::config::tests::TierWrite;
use std::path::Path;

use microprotocol_sandbox::config_tiers::{self, Tier};
use serde_json::{json, Map, Value};

use super::find;
use crate::config::tests::{micro_unloaded, python_tier};
use crate::config::tiers;

fn tier(table: Value) -> Tier {
    let table: Map<String, Value> = table.as_object().cloned().unwrap();
    Tier { source: config_tiers::TIER_GLOBAL_LOCAL.into(), path: Path::new("/cfg/config.local.toml").into(), table }
}

#[test]
fn the_shipped_files_have_no_unknown_keys() {
    for (name, text) in [("defaults", tiers::shipped_defaults()),
                         ("microspace template", include_str!("../../../assets/init/microspace/config.toml").to_string()),
                         ("user template", include_str!("../../../assets/init/user/microspace.local.toml").to_string())] {
        let found = find(&[tier(Value::Object(tiers::parse_shipped(&text)))]);
        assert!(found.is_empty(), "{name}: {found:?}");
    }
}

#[test]
fn a_typo_in_any_known_table_is_named_with_its_file_table_and_nearest_key() {
    let found = find(&[tier(json!({
        "inference": {"provder": "x", "providers": {"glm": {"modle": "m", "headers": {"X-Anything": "1"},
                                                           "anthropic-thinking": {"type": "adaptive", "whatever": 1}}}},
        "agent": {"remote-control": {"local-port": 26443}, "context": {"compact-at-token": 1}, "tab-title": {"templat": "t"}},
        "toolbox": {"shel-path": "/bin/sh", "rules": [], "env": {}},
    }))]);
    let expect = [
        "[inference] provder (did you mean `provider`?)",
        "[inference.providers.glm] modle (did you mean `model`?)",
        "[agent.context] compact-at-token (did you mean `compact-at-tokens`?)",
        "[agent] remote-control ---",
        "[agent.tab-title] templat (did you mean `template`?)",
        "[toolbox] shel-path (did you mean `shell-path`?)",
    ];
    assert_eq!(found.len(), expect.len(), "{found:?}");
    for e in expect {
        assert!(found.iter().any(|f| f.starts_with("unknown key in /cfg/config.local.toml: ") && f.contains(e)
                                      && f.ends_with("nothing reads it, so it has no effect")), "{e}: {found:?}");
    }
}

#[test]
fn what_the_loaders_check_themselves_is_left_to_them() {
    // an unknown top-level table (check_tables refuses), a value of the wrong
    // shape (the loader refuses), rows under rules and env (microprotocol's)
    let found = find(&[tier(json!({
        "toolbx": {"x": 1},
        "agent": {"context": 7, "prompt": {"odd": 1}},
        "inference": {"providers": {"bad": 3}},
        "toolbox": {"rules": [{"bogus": 1}], "env": {"X": {"bogus": 1}}},
    }))]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn every_tier_is_walked_and_the_session_warns_without_refusing() {
    let m = micro_unloaded();
    m.env.write_tier("xdg/fx-agents/microspace.local.toml",
                &format!("{}[agent.context]\nkeep-recent-messagez = 3\n", python_tier(&m.env)));
    m.env.write_tier("ms/.microspace/config.local.toml", "[agent]\nremote-control = { local-port = 1 }\n");
    m.reload().unwrap();
    let found = &crate::config::cfg().warnings.unknown_keys;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains(&format!("{}: [agent.context] keep-recent-messagez (did you mean `keep-recent-messages`?)",
                                       config_tiers::global_local_config_file().display())), "{found:?}");
    assert!(found[1].contains(&format!("{}: [agent] remote-control", m.dotdir().join("config.local.toml").display())),
            "{found:?}");
}
