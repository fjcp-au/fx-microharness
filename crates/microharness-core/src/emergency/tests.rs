use std::process::Command;

use super::*;

const KEY: &str = "sk-test-not-a-real-key";

/// a live side in a temp dir: fake siblings (shell scripts that print their name and XDG bases), credentials with a key
fn live(root: &Path) -> Paths {
    let paths = Paths { bin_dir: root.join("live-bin"), config_dir: root.join("live-config"), state_dir: root.join("live-state"),
                        launcher_dir: root.join("home/.local/bin") };
    fs::create_dir_all(&paths.bin_dir).unwrap();
    for name in BINARIES {
        let script = format!("#!/bin/sh\necho \"{name} $* config=$XDG_CONFIG_HOME state=$XDG_STATE_HOME cache=$XDG_CACHE_HOME\"\n");
        fs::write(paths.bin_dir.join(name), script).unwrap();
        fs::set_permissions(paths.bin_dir.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::create_dir_all(paths.config_dir.join("secrets")).unwrap();
    fs::write(paths.config_dir.join("secrets/credentials.toml"), format!(
        "[inference.providers.fireworks-glm]\napi-key = \"other\"\n\n[inference.providers.{PROVIDER}]\napi-key = \"{KEY}\"\n")).unwrap();
    paths
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_save_makes_the_binaries_a_config_of_its_own_and_the_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    let lines = save(&paths, "# defaults\n", "# prompt\n").unwrap();
    let copy = paths.current();
    for name in BINARIES {
        assert!(copy.join("bin").join(name).is_file(), "{name}");
        assert_eq!(mode(&copy.join("bin").join(name)) & 0o111, 0o111, "{name} runs");
    }
    let config = copy.join("config/fx-agents");
    assert_eq!(fs::read_to_string(config.join("microspace.toml")).unwrap(), "# defaults\n");
    assert_eq!(fs::read_to_string(config.join("SYSTEM-PROMPT.md")).unwrap(), "# prompt\n");
    let local: toml::Table = fs::read_to_string(config.join("microspace.local.toml")).unwrap().parse().unwrap();
    assert_eq!(local["inference"]["provider"].as_str(), Some(PROVIDER));
    assert_eq!(local["version"].as_integer(), Some(2));
    assert!(copy.join("state").is_dir() && copy.join("cache").is_dir());
    assert!(!paths.building().exists(), "the build folder is gone");
    // the key, and only that provider's, in a file only its owner reads
    let creds = config.join("secrets/credentials.toml");
    assert_eq!(mode(&creds), 0o600);
    assert_eq!(mode(&config.join("secrets")), 0o700);
    let saved: toml::Table = fs::read_to_string(&creds).unwrap().parse().unwrap();
    assert_eq!(saved["inference"]["providers"][PROVIDER]["api-key"].as_str(), Some(KEY));
    assert!(saved["inference"]["providers"].as_table().unwrap().len() == 1, "no other provider's key is copied");
    assert!(!lines.iter().any(|l| l.contains(KEY)), "the key is never printed");
    assert!(lines.last().unwrap().contains(LAUNCHER));
    assert_eq!(mode(&paths.launcher_dir.join(LAUNCHER)), 0o755);
}

#[test]
fn a_second_save_keeps_the_first_as_prev_and_a_third_replaces_prev() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    save(&paths, "# one\n", "p").unwrap();
    assert!(!paths.previous().exists());
    save(&paths, "# two\n", "p").unwrap();
    let defaults = |root: PathBuf| fs::read_to_string(root.join("config/fx-agents/microspace.toml")).unwrap();
    assert_eq!(defaults(paths.current()), "# two\n");
    assert_eq!(defaults(paths.previous()), "# one\n");
    save(&paths, "# three\n", "p").unwrap();
    assert_eq!(defaults(paths.previous()), "# two\n");
    assert_eq!(defaults(paths.current()), "# three\n");
}

#[test]
fn a_save_that_cannot_finish_leaves_the_last_copy_alone() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    save(&paths, "# good\n", "p").unwrap();
    // no key now: refused before anything is touched
    fs::write(paths.config_dir.join("secrets/credentials.toml"), "[inference.providers.other]\napi-key = \"k\"\n").unwrap();
    let Err(Fatal::Message(m)) = save(&paths, "# bad\n", "p") else { panic!("expected a refusal") };
    assert!(m.contains(PROVIDER) && !m.contains(KEY), "{m}");
    assert_eq!(fs::read_to_string(paths.current().join("config/fx-agents/microspace.toml")).unwrap(), "# good\n");
    assert!(!paths.previous().exists() && !paths.building().exists());
    // unparsable and missing credentials, and a missing sibling, are refused too
    fs::write(paths.config_dir.join("secrets/credentials.toml"), "not toml [[[").unwrap();
    assert!(matches!(save(&paths, "x", "p"), Err(Fatal::Message(m)) if m.contains("not valid TOML")));
    fs::remove_file(paths.config_dir.join("secrets/credentials.toml")).unwrap();
    assert!(matches!(save(&paths, "x", "p"), Err(Fatal::Message(m)) if m.contains("cannot read")));
    fs::remove_file(paths.bin_dir.join("fx-microscope")).unwrap();
    assert!(matches!(save(&paths, "x", "p"), Err(Fatal::Message(m)) if m.contains("fx-microscope")));
}

#[test]
fn an_empty_key_counts_as_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    fs::write(paths.config_dir.join("secrets/credentials.toml"), format!("[inference.providers.{PROVIDER}]\napi-key = \"\"\n")).unwrap();
    assert!(matches!(save(&paths, "x", "p"), Err(Fatal::Message(m)) if m.contains("no API key")));
}

/// run the saved launcher with the given arguments, with the live XDG bases set to something else
fn run_launcher(paths: &Paths, args: &[&str]) -> (i32, String, String) {
    let cwd = paths.launcher_dir.parent().unwrap();
    let out = Command::new(paths.launcher_dir.join(LAUNCHER)).args(args).current_dir(cwd)
        .env("XDG_CONFIG_HOME", "/live/config").env("XDG_STATE_HOME", "/live/state").env("XDG_CACHE_HOME", "/live/cache")
        .output().unwrap();
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn the_launcher_runs_the_ui_anonymous_with_the_copys_own_xdg_bases() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    save(&paths, "d", "p").unwrap();
    let root = paths.current();
    let (code, out, _) = run_launcher(&paths, &[]);
    assert_eq!(code, 0);
    let expected = format!("fx-microscope --anonymous config={0}/config state={0}/state cache={0}/cache\n", root.display());
    assert_eq!(out, expected);
    // the rest of the arguments reach the UI
    let (_, out, _) = run_launcher(&paths, &["some-convo"]);
    assert!(out.starts_with("fx-microscope --anonymous some-convo "), "{out}");
    // --prev runs the copy before; with none, it says so
    let (code, _, err) = run_launcher(&paths, &["--prev"]);
    assert_eq!(code, 1);
    assert!(err.contains("no saved copy") && err.contains("emergency.prev"), "{err}");
    save(&paths, "d2", "p").unwrap();
    let (_, out, _) = run_launcher(&paths, &["--prev"]);
    assert!(out.contains(&format!("config={}/config ", paths.previous().display())), "{out}");
}

#[test]
fn the_launchers_check_asks_every_program_for_its_version_and_loads_the_config_anonymously() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    save(&paths, "d", "p").unwrap();
    let (code, out, _) = run_launcher(&paths, &["--check"]);
    assert_eq!(code, 0, "{out}");
    for name in BINARIES {
        assert!(out.contains(&format!("{name}: {name} --version ")), "{name}: {out}");
    }
    assert!(out.contains("fx-microharness --anonymous --check "), "{out}");
    assert!(out.trim_end().ends_with("is fine"), "{out}");
}

#[test]
fn the_launcher_without_a_copy_says_how_to_make_one() {
    let dir = tempfile::tempdir().unwrap();
    let paths = live(dir.path());
    save(&paths, "d", "p").unwrap();
    fs::remove_dir_all(paths.current()).unwrap();
    let (code, _, err) = run_launcher(&paths, &[]);
    assert_eq!(code, 1);
    assert!(err.contains("--save-emergency"), "{err}");
}

#[test]
fn the_live_paths_come_from_the_running_program_and_the_xdg_folders() {
    let paths = Paths::live().unwrap();
    assert!(paths.bin_dir.is_dir());
    assert_eq!(paths.config_dir, microprotocol_util::config_dir());
    assert_eq!(paths.state_dir, microprotocol_util::state_dir());
    assert!(paths.launcher_dir.ends_with(".local/bin"));
    assert_eq!(paths.current(), paths.state_dir.join("emergency"));
}

#[test]
fn a_save_that_meets_a_blocked_place_says_what_it_was_doing() {
    // a file where the state folder, the launcher folder or a sibling should be
    let dir = tempfile::tempdir().unwrap();
    let mut paths = live(dir.path());
    fs::write(&paths.state_dir, "in the way").unwrap();
    let e = save(&paths, "d", "p").unwrap_err().to_string();
    assert!(e.contains("cannot make"), "{e}");

    let paths2 = live(&dir.path().join("two"));
    fs::create_dir_all(paths2.launcher_dir.parent().unwrap()).unwrap();
    fs::write(&paths2.launcher_dir, "in the way").unwrap();
    let e = save(&paths2, "d", "p").unwrap_err().to_string();
    assert!(e.contains("cannot make"), "{e}");

    // a sibling that is a folder is not a file to copy
    paths.state_dir = dir.path().join("fine-state");
    let sibling = paths.bin_dir.join("fx-microproxy");
    fs::remove_file(&sibling).unwrap();
    fs::create_dir(&sibling).unwrap();
    let e = save(&paths, "d", "p").unwrap_err().to_string();
    assert!(e.contains("nothing saved"), "{e}");

    // an unreadable program fails the copy
    let mut paths3 = live(&dir.path().join("three"));
    fs::set_permissions(paths3.bin_dir.join("fx-microproxy"), fs::Permissions::from_mode(0o000)).unwrap();
    paths3.state_dir = dir.path().join("three-state");
    if fs::read(paths3.bin_dir.join("fx-microproxy")).is_err() {
        let e = save(&paths3, "d", "p").unwrap_err().to_string();
        assert!(e.contains("cannot copy fx-microproxy"), "{e}");
    }
}

/// the save's three folders hold the API key, so the shipped sandbox rules must deny each one (051143): a renamed folder fails here
#[test]
fn the_shipped_sandbox_rules_deny_each_folder_the_save_writes() {
    let paths = Paths { bin_dir: "b".into(), config_dir: "c".into(), state_dir: "/s".into(), launcher_dir: "l".into() };
    let shipped = microharness_config::config::tiers::shipped_defaults();
    for dir in [paths.current(), paths.previous(), paths.building()] {
        let name = dir.file_name().unwrap().to_str().unwrap();
        let rule = shipped.lines().find(|l| l.contains(&format!("path = \"$(user-state)/{name}/\"")));
        let rule = rule.unwrap_or_else(|| panic!("no shipped rule names $(user-state)/{name}/"));
        assert!(rule.contains("action = \"deny\"") && rule.contains("op = \"files-*\""), "{rule}");
    }
}
