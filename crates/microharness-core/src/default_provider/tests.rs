use super::*;
use crate::ui::slash_commands::tests::Fx;

fn provider_of(text: &str) -> Option<String> {
    let t: toml::Table = text.parse().expect("the edit parses");
    t.get("inference")?.get("provider")?.as_str().map(String::from)
}

#[test]
fn a_new_file_gets_the_header_and_the_key() {
    let text = with_provider("", "claude-code");
    assert!(text.starts_with("format"), "{text}");
    assert_eq!(provider_of(&text).as_deref(), Some("claude-code"));
}

#[test]
fn the_key_is_replaced_where_it_is_and_its_comment_kept() {
    let old = "format = \"x\"\n\n[inference]\nmodel = \"m\"\nprovider = \"glm\"  # mine\n\n[toolbox]\nrules = []\n";
    let text = with_provider(old, "anth");
    assert_eq!(text, "format = \"x\"\n\n[inference]\nmodel = \"m\"\nprovider = \"anth\"  # mine\n\n[toolbox]\nrules = []\n");
}

#[test]
fn another_tables_provider_key_is_left_alone() {
    let old = "[inference]\nmodel = \"m\"\n\n[inference.providers.x]\nprovider = \"y\"\n";
    let text = with_provider(old, "anth");
    assert_eq!(provider_of(&text).as_deref(), Some("anth"));
    assert!(text.contains("[inference.providers.x]\nprovider = \"y\""), "{text}");
}

#[test]
fn the_key_is_added_under_an_existing_inference_table() {
    let old = "[color]\nx = 1\n\n[inference]\nmodel = \"m\"\n";
    let text = with_provider(old, "anth");
    assert_eq!(provider_of(&text).as_deref(), Some("anth"));
    assert!(text.contains("[color]\nx = 1"), "{text}");
}

#[test]
fn a_file_without_the_table_gets_one() {
    let text = with_provider("[color]\nx = 1", "anth");
    assert_eq!(provider_of(&text).as_deref(), Some("anth"));
}

#[test]
fn setting_the_same_value_changes_nothing() {
    let text = with_provider("", "anth");
    assert_eq!(with_provider(&text, "anth"), text);
}

#[test]
fn a_shorthand_and_a_stranger_are_refused() {
    let table: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "providers": {"anth": {"protocol": "anthropic"}, "fast": {"provider": "anth", "model": "m"}},
    })).unwrap();
    let err = set(&table, "fast", Path::new("/nonexistent"), &Level::User).unwrap_err();
    assert!(err.contains("shorthand"), "{err}");
    let err = set(&table, "zzz", Path::new("/nonexistent"), &Level::User).unwrap_err();
    assert!(err.contains("no provider matches"), "{err}");
}

#[test]
fn a_provider_the_list_leaves_out_is_refused() {
    let table: Map<String, Value> = serde_json::from_value(serde_json::json!({
        "allowed-providers": ["glm"],
        "providers": {"anth": {"protocol": "anthropic"}, "glm": {"protocol": "openai"}},
    })).unwrap();
    assert!(set(&table, "anth", Path::new("/nonexistent"), &Level::User).unwrap_err().contains("allowed-providers"));
}

#[test]
fn the_report_names_what_will_not_follow() {
    let _fx = Fx::new(); // the report reads the loaded config's tiers
    let dir = std::env::temp_dir().join(format!("dp-{}", std::process::id()));
    let ms = dir.join("proj");
    std::fs::create_dir_all(dir.join(".macrospace")).unwrap(); // a macrospace of its own, so a real one above the temporary folder is not scanned
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    std::fs::write(ms.join(".microspace/config.toml"), "[inference]\nprovider = \"glm\"\n").unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(lines.iter().any(|l| l.contains("proj (glm)")), "{lines:?}");
    assert!(!wont_follow(&ms, "glm", &[], &Level::User).iter().any(|l| l.contains("proj")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_names_the_agents_the_emergency_provider_has_switched() {
    let _fx = Fx::new();
    let dir = std::env::temp_dir().join(format!("dp-emergency-{}", std::process::id()));
    let ms = dir.join("proj");
    std::fs::create_dir_all(dir.join(".macrospace")).unwrap();
    let agents = ms.join(".microspace").join(microprotocol_util::locations::AGENTS_DIR);
    let (on, off) = (agents.join("2026-01-01-000000+0000-on"), agents.join("2026-01-01-000001+0000-off"));
    std::fs::create_dir_all(&on).unwrap();
    std::fs::create_dir_all(&off).unwrap();
    let over = microprotocol::emergency_provider::Override { provider: "fireworks".into(), since: "2026-11-28 20:55:27+08:00".into(), by: "alice".into(), limit: None };
    microharness_convos::meta::Meta::update(&on, |m| m.set_emergency(Some(&over))).unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(lines.iter().any(|l| l.contains("agents switched to the emergency provider")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("proj: 2026-01-01-000000+0000-on (fireworks)")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("0001+0000-off")), "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_names_the_agents_of_a_package_too() {
    let _fx = Fx::new();
    let dir = std::env::temp_dir().join(format!("dp-package-{}", std::process::id()));
    let ms = dir.join("proj");
    std::fs::create_dir_all(dir.join(".macrospace")).unwrap();
    std::fs::create_dir_all(ms.join(".microspace")).unwrap();
    let conversation = microharness_convos::store::Store::for_microspace(&ms).new_agent(&ms, None, |_| false).unwrap();
    let package = conversation.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    let over = microprotocol::emergency_provider::Override { provider: "fireworks".into(), since: "2026-11-28 20:55:27+08:00".into(), by: "alice".into(), limit: None };
    microharness_convos::meta::Meta::update(&conversation, |m| m.set_emergency(Some(&over))).unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(lines.iter().any(|l| l.contains(&format!("proj: {package} (fireworks)"))), "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_names_the_agents_whose_tier_the_provider_maps_no_model_for() {
    let _fx = Fx::new();
    let dir = std::env::temp_dir().join(format!("dp-tier-{}", std::process::id()));
    let ms = dir.join("proj");
    std::fs::create_dir_all(dir.join(".macrospace")).unwrap(); // a macrospace of its own: a real one above the temporary folder would fill the capped lists
    let agent = ms.join(".microspace").join(microprotocol_util::locations::AGENTS_DIR).join("2026-01-01-000000+0000-large-one");
    std::fs::create_dir_all(&agent).unwrap();
    microharness_convos::meta::Meta::update(&agent, |m| m.tier = Some("zz-no-such-tier".into())).unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(lines.iter().any(|l| l.contains("proj: 2026-01-01-000000+0000-large-one (tier zz-no-such-tier)")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("these will follow, on a tier the provider maps no model for")), "{lines:?}");
    // a microspace whose own config names another provider doesn't follow: its agents' tiers are not told of
    std::fs::write(ms.join(".microspace/config.toml"), "[inference]\nprovider = \"glm\"\n").unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(!lines.iter().any(|l| l.contains("zz-no-such-tier")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("proj (glm)")), "{lines:?}");
    // nor one whose allowed-providers leaves the provider out
    std::fs::write(ms.join(".microspace/config.toml"), "[inference]\nallowed-providers = [\"glm\"]\n").unwrap();
    let lines = wont_follow(&ms, "anth", &[], &Level::User);
    assert!(!lines.iter().any(|l| l.contains("zz-no-such-tier")), "{lines:?}");
    std::fs::remove_file(ms.join(".microspace/config.toml")).unwrap();
    // an agent that pins a provider is not on the config's tier
    microharness_convos::meta::Meta::update(&agent, |m| m.provider = Some("glm".into())).unwrap();
    assert!(!wont_follow(&ms, "glm", &[], &Level::User).iter().any(|l| l.contains("zz-no-such-tier")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_symlinked_file_is_written_through() {
    let dir = std::env::temp_dir().join(format!("dp-link-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let real = dir.join("real.toml");
    let link = dir.join("microspace.local.toml");
    std::fs::write(&real, "[inference]\nprovider = \"glm\"\n").unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    write_atomically(&link, "[inference]\nprovider = \"anth\"\n").unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "[inference]\nprovider = \"anth\"\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_edit_that_does_not_say_what_was_asked_is_refused() {
    let file = Path::new("/u/microspace.local.toml");
    assert!(check_text("[inference]\nprovider = \"anth\"\n", "anth", file).is_ok());
    for text in ["[inference]\nprovider = \"glm\"\n", "not = = toml", ""] {
        let err = check_text(text, "anth", file).unwrap_err();
        assert!(err.contains("/u/microspace.local.toml is laid out") && err.contains("provider = \"anth\""), "{err}");
    }
}

#[test]
fn an_unset_removes_only_the_inference_providers_line() {
    let old = "format = \"x\"\n\n[inference]\nmodel = \"m\"\nprovider = \"glm\"  # mine\n\n[inference.providers.x]\nprovider = \"y\"\n";
    let text = without_provider(old).unwrap();
    assert_eq!(text, "format = \"x\"\n\n[inference]\nmodel = \"m\"\n\n[inference.providers.x]\nprovider = \"y\"\n");
    assert_eq!(without_provider(&text), None, "nothing left to remove: the other table's key is not the default");
    assert_eq!(without_provider(""), None);
}

#[test]
fn a_macrospace_level_names_its_own_file_and_report_words() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(Level::macrospace(&tmp.path().display().to_string()).unwrap_err().contains("holds no .macrospace/ folder"));
    std::fs::create_dir_all(tmp.path().join(".macrospace")).unwrap();
    let level = Level::macrospace(&tmp.path().display().to_string()).unwrap();
    let Level::Macrospace { root, name } = &level else { panic!("{level:?}") };
    assert_eq!(level.file(), root.join(".macrospace/microspace.local.toml"));
    assert_eq!(level.label(), format!("default provider of macrospace {name}"));
    assert_eq!(level.follows(), format!("macrospace {name}'s default"));
    assert_eq!(Level::User.label(), "global default provider");
}

#[test]
fn the_arguments_take_a_name_and_a_level_in_either_order() {
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join(".macrospace")).unwrap();
    let dir = tmp.path().display().to_string();
    let (name, level) = parse(&words(&["anth", "--macrospace", &dir]), true).unwrap();
    assert_eq!(name.as_deref(), Some("anth"));
    assert!(matches!(level, Level::Macrospace { .. }));
    assert_eq!(parse(&words(&["--macrospace", &dir, "anth"]), true).unwrap().0.as_deref(), Some("anth"));
    assert_eq!(parse(&words(&[]), false).unwrap(), (None, Level::User));
    for bad in [words(&[]), words(&["a", "b"]), words(&["--macrospace"]), words(&["--bogus"])] {
        assert!(parse(&bad, true).is_err(), "{bad:?}");
    }
    assert!(parse(&words(&["a"]), false).is_err(), "unset takes no name");
}

#[test]
fn a_comment_follows_only_a_quoted_value() {
    assert_eq!(comment_of("provider = \"a\"  # why\n"), "  # why");
    assert_eq!(comment_of("provider = \"a\"\n"), "");
    assert_eq!(comment_of("provider = 3 # n\n"), "");
    assert_eq!(comment_of("no equals here\n"), "");
}

#[test]
fn the_microspaces_are_found_below_the_macrospace_but_not_in_build_folders_inside_one_or_too_deep() {
    let tmp = tempfile::tempdir().unwrap();
    let top = tmp.path();
    // skipped: a build folder, a microspace inside another (a/b), and one deeper than DEPTH below the root
    for dir in [".macrospace", "a/b/.microspace", "c/.microspace", "target/x/.microspace", "a/b/inner/.microspace", "f/g/h/i/j/.microspace"] {
        std::fs::create_dir_all(top.join(dir)).unwrap();
    }
    let found = microspaces(top);
    assert_eq!(found, vec![top.join("a/b"), top.join("c")], "{found:?}");
}
