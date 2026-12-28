use super::*;

use crate::config::tests::{fatal, micro, write, write_tier};

#[test]
fn a_json_value_becomes_toml_of_the_same_kind_and_a_null_becomes_an_empty_string() {
    let json = serde_json::json!({"n": null, "b": true, "i": 7, "f": 1.5, "s": "x", "l": [1, "a"], "t": {"k": false}});
    let toml = json_to_toml(&json);
    let table = toml.as_table().expect("a table");
    assert_eq!(table["n"].as_str(), Some(""));
    assert_eq!((table["b"].as_bool(), table["i"].as_integer(), table["f"].as_float(), table["s"].as_str()), (Some(true), Some(7), Some(1.5), Some("x")));
    assert_eq!(table["l"].as_array().map(Vec::len), Some(2));
    assert_eq!(table["t"]["k"].as_bool(), Some(false));
    assert_eq!(parse_shipped("[a]\nk = 1\n")["a"]["k"], 1);
}

#[test]
fn a_defaults_file_is_checked_through_the_loader() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("microspace.toml");
    std::fs::write(&file, config_tiers::with_defaults_header("9.9.9", DEFAULTS)).unwrap();
    assert_eq!(check_defaults_file(&file), Ok("9.9.9".to_string()));
    // a body that no longer matches its header, a file with no header, and one that is not there
    std::fs::write(&file, format!("{}# my change\n", shipped_defaults())).unwrap();
    assert!(check_defaults_file(&file).unwrap_err().contains("differs from the hash"));
    std::fs::write(&file, DEFAULTS).unwrap();
    assert!(check_defaults_file(&file).unwrap_err().contains("no shipped-defaults header"));
    assert!(check_defaults_file(&dir.path().join("none.toml")).is_err());
}

#[test]
#[should_panic(expected = "a shipped config file is not valid TOML")]
fn a_shipped_file_that_does_not_parse_is_a_build_defect() {
    parse_shipped("not = [toml");
}

#[test]
fn the_shipped_defaults_parse_and_pass_the_tier_checks() {
    let table = defaults_table();
    // ([mail] is fx-macromail's and [microscope] fx-microscope's: the shipped defaults leave them out; so they do
    // [mcp], which names the user's servers)
    let theirs = [config_tiers::MAIL_TABLE, MICROSCOPE_TABLE, config_tiers::LEVEL_TABLE, microprotocol_sandbox::mcp_config::MCP_TABLE];
    for name in TABLES.iter().filter(|t| !theirs.contains(t)) {
        assert!(table.get(*name).is_some_and(Value::is_object), "[{name}]");
    }
    assert!(Tier::new(config_tiers::TIER_GLOBAL, "/x", table).is_ok());
    // the header is this release's, over the embedded body
    let shipped = shipped_defaults();
    assert!(shipped.starts_with(&format!("# fx-microharness {} shipped defaults, sha256 ", crate::VERSION)), "{shipped}");
    assert_eq!(config_tiers::defaults_body(&shipped), DEFAULTS);
}

/// no effort is built into code: every shipped Claude provider states one (on the provider, or on each model), and safe
/// mode's Claude stand-in finds the claude-code provider's
#[test]
fn every_shipped_claude_provider_states_an_effort() {
    let table = defaults_table();
    let providers = table["inference"]["providers"].as_object().unwrap();
    let mut claude = 0;
    for (name, p) in providers {
        let protocol = p.get("protocol").and_then(Value::as_str).unwrap_or_default();
        if protocol != "claude-code" && protocol != "anthropic-messages" {
            continue;
        }
        claude += 1;
        let own = |t: &Value| ["effort", "anthropic-effort"].iter().any(|k| t.get(*k).is_some());
        let models = p.get("models").and_then(Value::as_object);
        assert!(own(p) || models.is_some_and(|m| !m.is_empty() && m.values().all(own)), "{name} states no effort");
    }
    assert!(claude > 0);
    assert!(providers["claude-code"].get("effort").and_then(Value::as_str).is_some(), "safe mode's stand-in finds no effort");
}

/// The shipped `[toolbox]` rules as (action, op, path) triples, in chain order (no path as "").
fn shipped_rules() -> Vec<(String, String, String)> {
    let table = defaults_table();
    let field = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    table["toolbox"]["rules"].as_array().expect("rules").iter().map(|r| (field(r, "action"), field(r, "op"), field(r, "path"))).collect()
}

#[test]
fn the_shipped_defaults_grant_no_wildcard_read_of_the_machine() {
    for (action, op, path) in shipped_rules() {
        assert!(!(action == "allow" && (op == "files-read" || op == "files-*" || op == "*") && path == "*"), "an allow of every file: {op} {path}");
    }
}

#[test]
fn the_shipped_defaults_allow_each_read_the_tools_need_after_the_denies_of_the_user_s_files() {
    let rules = shipped_rules();
    let at = |action: &str, path: &str| rules.iter().position(|(a, op, p)| a == action && p == path && (op == "files-read" || op == "files-*"));
    let last_deny = ["/Users/", "/Volumes/", "/private/var/folders/", "/private/tmp/", "/System/Volumes/Data/"].iter().map(|p| at("deny", p).unwrap_or_else(|| panic!("no deny of {p}"))).max().unwrap();
    for path in ["/usr/", "/bin/", "/sbin/", "/System/", "/Library/", "/opt/homebrew/", "/Applications/Xcode.app/", "/private/etc/ssl/",
                 "/private/etc/hosts", "/private/var/run/resolv.conf", "/private/etc/shells", "/private/var/db/timezone/", "/dev/",
                 "/private/etc/gitconfig", "/private/etc/paths", "/private/etc/paths.d/", "/private/etc/profile", "/private/etc/zshenv",
                 "/private/etc/zprofile", "/private/etc/zshrc", "/private/etc/zlogin", "/private/var/select/", "/private/etc/services",
                 "/private/etc/protocols", "/private/etc/ssh/ssh_config", "/private/etc/ssh/ssh_config.d/", "/private/etc/bashrc",
                 "/private/etc/manpaths", "/private/etc/manpaths.d/"] {
        let allow = at("allow", path).unwrap_or_else(|| panic!("no read allow of {path}"));
        assert!(allow > last_deny, "{path} is allowed ahead of the denies of the user's files");
    }
    // the host keys are never granted, nor the data volume, whatever sits above them
    assert!(rules.iter().all(|(a, _, p)| a != "allow" || (p != "/private/etc/ssh/" && p != "/private/etc/" && !p.starts_with("/System/Volumes/Data"))));
    // a grant of the user's own files stays specific: nothing under /Users/ is allowed after its deny
    assert!(rules[last_deny..].iter().all(|(a, _, p)| a != "allow" || !p.starts_with("/Users/") && !p.starts_with("/Volumes/") && !p.starts_with("/private/tmp/")));
}

#[test]
fn the_shipped_defaults_allow_reading_the_whole_skills_share_folder_and_never_writing_it() {
    // 113721: an install moves `current`, so a running agent must read every version folder
    let rules = shipped_rules();
    let share = "~/.local/share/fx-microskills/";
    let allow = rules.iter().position(|(a, op, p)| a == "allow" && op == "files-read" && p == share).expect("no read allow of the skills share folder");
    let users_deny = rules.iter().position(|(a, op, p)| a == "deny" && (op == "files-*" || op == "files-read") && p == "/Users/").expect("no deny of /Users/");
    assert!(allow < users_deny, "the allow comes ahead of the /Users/ deny");
    assert!(rules.iter().all(|(a, op, p)| !(a == "allow" && p.starts_with(share) && op != "files-read")), "only a read is allowed there");
}

#[test]
fn the_shipped_defaults_allow_reading_wow_s_release_folder_and_never_writing_it() {
    // 014538: wow's `current` leads into this folder, so a running agent must read every release folder
    let rules = shipped_rules();
    let share = "~/.local/share/fx-agents/wow/";
    let allow = rules.iter().position(|(a, op, p)| a == "allow" && op == "files-read" && p == share).expect("no read allow of wow's release folder");
    let users_deny = rules.iter().position(|(a, op, p)| a == "deny" && (op == "files-*" || op == "files-read") && p == "/Users/").expect("no deny of /Users/");
    assert!(allow < users_deny, "the allow comes ahead of the /Users/ deny");
    assert!(rules.iter().all(|(a, op, p)| !(a == "allow" && p.starts_with(share) && op != "files-read")), "only a read is allowed there");
}

#[test]
fn the_startup_check_tells_each_state_apart() {
    assert_eq!(check_defaults(Some(&shipped_defaults())), Defaults::Current);
    // any unedited shipped file is current: microskills ships tier 1, so the binary's copy is not the reference
    assert_eq!(check_defaults(Some(&config_tiers::with_defaults_header("0.0.1", DEFAULTS))), Defaults::Current);
    assert_eq!(check_defaults(Some(&config_tiers::with_defaults_header("0.0.1", "[toolbox]\n"))), Defaults::Current);
    assert_eq!(check_defaults(Some(&format!("{}# my change\n", shipped_defaults()))), Defaults::Edited);
    assert_eq!(check_defaults(Some(DEFAULTS)), Defaults::NoHeader);
    assert_eq!(check_defaults(None), Defaults::Missing);
}

#[test]
fn each_state_s_warning_says_what_to_do() {
    assert_eq!(defaults_warning(&Defaults::Current), None);
    assert_eq!(defaults_warning(&Defaults::Replaced), None);
    let edited = defaults_warning(&Defaults::Edited).unwrap();
    assert!(edited.contains("differs from the shipped defaults: move your changes into") && edited.contains("microspace.local.toml")
            && !edited.contains("--config-split") && edited.contains("microskills install"), "{edited}");
    assert_eq!(defaults_warning(&Defaults::NoHeader), Some(edited));
    assert!(defaults_warning(&Defaults::Missing).unwrap().contains("is missing: this agent runs on the defaults built into"));
}

#[test]
fn tier_labels_name_every_tier_but_the_first() {
    assert_eq!(tier_label("global"), None);
    assert_eq!(tier_label("global-local"), Some("user local"));
    assert_eq!(tier_label("microspace"), Some("microspace"));
    assert_eq!(tier_label("local"), Some("microspace local"));
    assert_eq!(tier_label("anonymous"), Some("anonymous"));
}

#[test]
fn every_tier_loads_and_the_most_specific_wins() {
    let m = micro();
    let global = config::global_config_file();
    let user_local = config_tiers::global_local_config_file();
    write_tier(&user_local, &format!("[agent.context]\ncompact-at-tokens = 222\nkeep-recent-messages = 7\n{}", crate::config::tests::python_tier(&m.env)));
    write_tier(&m.dotdir().join("config.local.toml"), "[agent.context]\ncompact-at-tokens = 444\n");
    m.reload().unwrap();
    let c = config::cfg();
    assert_eq!(c.conversation.compact_at, 444); // tier 4 over tier 2
    assert_eq!(c.conversation.keep_recent, 7); // tier 2 over tier 1
    assert_eq!(file_of(&["agent", "context", "compact-at-tokens"]), m.dotdir().join("config.local.toml").display().to_string());
    assert_eq!(file_of(&["agent", "context", "keep-recent-messages"]), user_local.display().to_string());
    // a key no tier sets falls back to its nearest table, then to tier 1
    assert_eq!(file_of(&["agent", "context", "nothing-sets-this"]), m.dotdir().join("config.local.toml").display().to_string());
    assert_eq!(file_of(&["nowhere"]), global.display().to_string());
    // the testkit's tier 1 has no header: the check says so
    assert_eq!(c.defaults, Defaults::NoHeader);
}

#[test]
fn a_missing_tier_1_runs_on_the_binary_s_copy() {
    let m = micro();
    std::fs::remove_file(config::global_config_file()).unwrap();
    // the shipped defaults name a provider; this test's credentials have its key
    write(&config::credentials_file(), "[inference.providers.fireworks-glm-flash]\napi-key = \"k\"\n");
    // the shipped defaults set TMPDIR, so no microspace file need
    m.reload().unwrap();
    let c = config::cfg();
    assert_eq!(c.defaults, Defaults::Missing);
    assert_eq!(c.inference.default_provider, "claude-code");
    assert!(!c.toolbox.rules.is_empty());
}

#[test]
fn the_shipped_defaults_name_the_tiers_after_the_models_and_claude_code_maps_all_three() {
    let m = micro();
    std::fs::remove_file(config::global_config_file()).unwrap();
    write(&config::credentials_file(), "[inference.providers.fireworks-glm-flash]\napi-key = \"k\"\n");
    m.reload().unwrap();
    assert_eq!(config::inference::tier_model("claude-code", "large").as_deref(), Some("opus"));
    assert_eq!(config::inference::tier_model("claude-code", "medium").as_deref(), Some("sonnet"));
    assert_eq!(config::inference::tier_model("claude-code", "small").as_deref(), Some("haiku"));
    for provider in ["claude-code", "anthropic"] {
        assert_eq!(config::inference::tier_effort(provider, "large").as_deref(), Some("medium"), "{provider}: large runs on medium");
    }
    assert_eq!(config::inference::tier_model("claude-code", "tiny"), None, "the old name maps nothing");
    assert_eq!(config::inference::tier_model("anthropic", "medium").as_deref(), Some("sonnet"));
    assert_eq!(config::inference::tier_model("anthropic", "small").as_deref(), Some("haiku"));
    let mut names = config::inference::tier_names();
    names.sort();
    assert_eq!(names, ["large", "medium", "small"]);
    // the config's own tier is Sonnet, as the shipped default provider ran before the rename
    assert_eq!(config::inference::chain_tier_model("claude-code"), Some(("sonnet".to_string(), "medium".to_string())));
}

#[test]
fn a_tier_with_an_unknown_table_names_its_file() {
    let m = micro();
    write_tier(&config_tiers::global_local_config_file(), "[toolbowx]\n");
    let e = fatal(m.reload());
    assert!(e.contains("microspace.local.toml may contain only format, version and the [toolbox], [inference], [agent], [usage], [tools], [harness], [mail], [microscope], [level] and [mcp] tables (found: toolbowx"), "{e}");
}

#[test]
fn a_level_table_is_accepted_in_a_microspace_file() {
    let m = micro();
    let pkg = m.dotdir().join("pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    write_tier(&m.dotdir().join("config.toml"), &format!("[level]\npackages = [\"{}\"]\n", pkg.display()));
    m.reload().unwrap();
    // and the harness reads the list: the whole path the refusal blocked
    let packages = config::packages::load(&m.dotdir(), None).unwrap();
    assert_eq!(packages.microspace.len(), 1, "{packages:?}");
    assert_eq!(packages.microspace[0].file_name(), pkg.file_name());
}

#[test]
fn a_microscope_table_is_accepted_and_left_alone() {
    let m = micro();
    // fx-microscope's level, in a microspace's file and the user's: no refusal, and no unknown-key warning
    write_tier(&m.dotdir().join("config.toml"), "[microscope]\nlog-level = \"debug\"\n");
    write_tier(&config_tiers::global_local_config_file(), "[microscope]\nlog-level = \"trace\"\n");
    m.reload().unwrap();
    let warnings = &config::cfg().warnings.unknown_keys;
    assert!(!warnings.iter().any(|w| w.contains("microscope")), "{warnings:?}");
}

#[test]
fn an_api_key_in_any_tier_is_refused() {
    let m = micro();
    write_tier(&m.dotdir().join("config.toml"), "[inference.providers.fake]\napi-key = \"leak\"\n");
    let e = fatal(m.reload());
    assert!(e.contains("sets inference.providers.fake.api-key: API keys live in"), "{e}");
}

#[test]
fn an_api_key_header_name_in_headers_from_loads() {
    // microprotocol 8.5.0 (item 092536): a headers-from value names a credentials table, not a secret
    let m = micro();
    write_tier(&config_tiers::global_local_config_file(),
               "[mcp.servers.newrelic]\nurl = \"https://mcp.example.com/mcp\"\nheaders-from = { \"api-key\" = \"credentials/newrelic\" }\n");
    m.reload().unwrap();
}

#[test]
fn an_anonymous_session_reads_tiers_1_and_2_alone() {
    let files = config_tiers::tier_files(None);
    assert_eq!(files.iter().map(|f| f.source.as_str()).collect::<Vec<_>>(), ["global", "global-local"]);
}

#[test]
fn files_come_most_specific_first() {
    let tiers = vec![Tier::new("global", "/a", Map::new()).unwrap(), Tier::new("local", "/b", Map::new()).unwrap()];
    assert_eq!(files_most_specific_first(&tiers), [PathBuf::from("/b"), PathBuf::from("/a")]);
}

#[test]
fn the_shipped_env_default_passes_path_and_home_and_no_secret() {
    use microprotocol_sandbox::env_lists::{filter_env, read_env_lists};
    // a toolbox that filters its children reads this list: without it, a sandboxed child has no PATH
    let tier = Tier::new("global", "/shipped/microspace.toml", parse_shipped(&shipped_defaults())).unwrap();
    let (lists, warnings) = read_env_lists(&[tier]);
    assert!(warnings.is_empty(), "{warnings:?}");
    let mut parent: std::collections::BTreeMap<String, String> = [
        "PATH", "HOME", "LANG", "LC_ALL", "XDG_CONFIG_HOME", "CARGO_HOME", "RUST_BACKTRACE", "RUST_LOG",
        // secrets, though a pattern above names them: dropped by their names
        "FX_TEST_TOKEN", "CARGO_REGISTRY_TOKEN", "UV_PUBLISH_PASSWORD", "MICA_X_KEY",
        // left out of the list on purpose
        "SSH_AUTH_SOCK", "EDITOR",
    ].iter().map(|n| (n.to_string(), "x".to_string())).collect();
    // a value that carries credentials is dropped, whatever its name
    parent.insert("UV_INDEX_URL".into(), "https://u:p@host".into());
    let (kept, _) = filter_env(&parent, &lists);
    assert_eq!(kept.keys().map(String::as_str).collect::<Vec<_>>(),
               ["CARGO_HOME", "HOME", "LANG", "LC_ALL", "PATH", "RUST_BACKTRACE", "RUST_LOG", "XDG_CONFIG_HOME"]);
}

// 041502: no golden pins the config reference: microskills' gate generates it with `--reference --defaults microspace.toml`
#[test]
fn the_config_reference_names_every_default_key() {
    let text = reference();
    assert!(text.starts_with("# Config reference") && text.contains("## The keys") && text.contains("`toolbox.rules`"), "{text}");
    // 161401: the bare header says it is the built-in copy; no markdown link points at a relative file
    assert!(text.contains("built-in copy") && text.contains("$(macrospace)/fx-microharness/docs/config-tiers-design.md"), "{text}");
    assert!(!text.contains("assets/defaults"), "{text}");
    for target in text.split("](").skip(1).map(|rest| rest.split(')').next().unwrap_or("")) {
        assert!(target.starts_with('#') || target.starts_with("https:"), "link target {target:?} in {text}");
    }
}

#[test]
fn the_config_reference_from_a_file_names_that_file_and_shows_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("microspace.toml");
    std::fs::write(&path, shipped_defaults()).unwrap();
    let text = reference_from_file(&path).unwrap();
    assert!(text.contains("fx-microskills' `microspace.toml`") && !text.contains("built-in copy") && !text.contains("assets/defaults"), "{text}");
    assert!(text.contains("`toolbox.rules`"), "{text}");
    // an invalid FILE is an error, not a panic or a fallback
    std::fs::write(&path, "not = a shipped file\n").unwrap();
    assert!(reference_from_file(&path).is_err());
    assert!(reference_from_file(&dir.path().join("missing.toml")).is_err());
}

#[test]
fn the_agent_table_is_read_and_wins_over_the_old_conversation_table() {
    let m = micro();
    let local = m.dotdir().join("config.local.toml");
    // [agent] alone: read, and no note names the file
    write_tier(&local, "[agent.context]\ncompact-at-tokens = 111\n");
    m.reload().unwrap();
    assert_eq!(config::cfg().conversation.compact_at, 111);
    assert!(!legacy_table_notes().iter().any(|n| n.contains(&local.display().to_string())), "{:?}", legacy_table_notes());
    // [conversation] alone: still read, with one note naming the file
    write_tier(&local, "[conversation.context]\ncompact-at-tokens = 222\n");
    m.reload().unwrap();
    assert_eq!(config::cfg().conversation.compact_at, 222);
    let notes: Vec<String> = legacy_table_notes().into_iter().filter(|n| n.contains(&local.display().to_string())).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("[conversation]") && notes[0].contains("[agent]"), "{notes:?}");
    // both in one file: [agent] wins, key by key
    write_tier(&local, "[conversation.context]\ncompact-at-tokens = 333\nkeep-recent-messages = 9\n[agent.context]\ncompact-at-tokens = 444\n");
    m.reload().unwrap();
    assert_eq!((config::cfg().conversation.compact_at, config::cfg().conversation.keep_recent), (444, 9));
}

// 041502: microskills ships tier 1, so no warning sends anyone to `--init user` (which skips a link)
#[test]
fn the_warnings_say_to_run_a_microskills_install_and_never_init_user() {
    let lkg = std::path::Path::new("/home/x/.local/share/fx-agents/last-known-good");
    for state in [Defaults::Missing, Defaults::Edited] {
        for root in [Some(lkg), None] {
            let w = defaults_warning_in(&state, root).unwrap();
            assert!(w.contains("run a microskills install") && !w.contains("--init"), "{w}");
        }
        assert!(defaults_warning_in(&state, Some(lkg)).unwrap().contains("last known good"));
    }
}

// 161025: a misk install links tier 1 into the skills share; the suite's own links are declared before tier 1 is read
fn link_tier1_as_the_installer_does(m: &crate::config::tests::Micro) -> std::path::PathBuf {
    let share = m.env.home().join(microprotocol_sandbox::links::SKILLS_SHARE);
    let version = share.join("1.0.0");
    let text = std::fs::read_to_string(config::global_config_file()).unwrap();
    // a key only the linked file has, so a test can tell it from the binary's copy
    write(&version.join("microspace.toml"), &format!("{text}\n[microscope]\nlog-level = \"linked-file\"\n"));
    crate::config::tests::symlink(&version, &share.join("current"));
    std::fs::remove_file(config::global_config_file()).unwrap();
    crate::config::tests::symlink(&share.join("current").join("microspace.toml"), &config::global_config_file());
    version.join("microspace.toml")
}

#[test]
fn a_tier_1_the_installer_links_loads_and_passes_the_data_check() {
    let m = micro();
    let target = link_tier1_as_the_installer_does(&m);
    assert!(config::global_config_file().symlink_metadata().unwrap().file_type().is_symlink());
    m.reload().unwrap();
    // the testkit's tier 1 has no shipped header, so it reads as `NoHeader`; the point is that the file was read (not `Missing`)
    assert_eq!(config::cfg().defaults, Defaults::NoHeader);
    let chain = read_chain(&m.dotdir()).unwrap();
    assert_eq!(chain[0].path, config::global_config_file());
    assert_eq!(chain[0].table["microscope"]["log-level"], "linked-file");
    assert!(target.exists());
    let findings = crate::config::check_data::check(Some(&m.dotdir()));
    assert!(findings.is_empty(), "{:?}", findings.iter().map(|f| &f.reason).collect::<Vec<_>>());
}

#[test]
fn a_tier_1_linked_by_hand_is_still_refused_and_the_hint_names_the_fixes_that_work() {
    let m = micro();
    let elsewhere = m.env.home().join("elsewhere.toml");
    write(&elsewhere, &std::fs::read_to_string(config::global_config_file()).unwrap());
    std::fs::remove_file(config::global_config_file()).unwrap();
    crate::config::tests::symlink(&elsewhere, &config::global_config_file());
    let findings = crate::config::check_data::check(Some(&m.dotdir()));
    let reason = findings.iter().map(|f| f.reason.clone()).collect::<Vec<_>>().join("\n");
    assert!(reason.contains("not declared"), "{reason}");
    assert!(reason.contains("plain copy") && reason.contains("fx-microskills/current"), "{reason}");
    assert!(!reason.contains("add \""), "{reason}");
}

#[test]
fn a_tier_2_link_is_refused_with_a_hint_that_names_only_the_plain_copy() {
    let m = micro();
    let local = config_tiers::global_local_config_file();
    let elsewhere = m.env.home().join("elsewhere-local.toml");
    write(&elsewhere, &std::fs::read_to_string(&local).unwrap());
    std::fs::remove_file(&local).unwrap();
    crate::config::tests::symlink(&elsewhere, &local);
    let findings = crate::config::check_data::check(Some(&m.dotdir()));
    let reason = findings.iter().map(|f| f.reason.clone()).collect::<Vec<_>>().join("\n");
    assert!(reason.contains("not declared") && reason.contains("plain copy"), "{reason}");
    assert!(!reason.contains("current"), "{reason}");
}
