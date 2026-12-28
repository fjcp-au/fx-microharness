//! The agent store, through the real binary: new agents live under `agents/` and `convos/` is never
//! made; the old `convos/` store is refused at startup, naming the upgrade script and moving nothing; the
//! old flag names stay as aliases of the new ones.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use microprotocol_testkit::Env;
use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100-quick-fox";

fn dotdir(env: &Env) -> PathBuf {
    env.ms().join(".microspace")
}

/// an agent under `store`, as the testkit writes one
fn agent(store: &Path, name: &str) -> PathBuf {
    let dir = store.join(name);
    microprotocol_testkit::write_conversation(&dir, &[json!({"kind": "user", "text": "hello"})]);
    dir
}

/// every path under `dir` with its bytes
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.push((path.clone(), Vec::new()));
            out.extend(snapshot(&path));
        } else {
            out.push((path.clone(), std::fs::read(&path).unwrap()));
        }
    }
    out.sort();
    out
}

#[test]
fn a_new_agent_lives_under_agents_and_convos_is_never_made() {
    let env = common::env();
    let run = microprotocol_testkit::run_one_shot(&env, &[], "/quit\n");
    assert_eq!(run.code, 0, "{run:?}");
    // a new agent is a package in the microspace's folder: agent.json beside its conversation
    let packages = env.packages();
    assert_eq!(packages.len(), 1, "{packages:?}");
    assert!(packages[0].parent().unwrap().join("agent.json").is_file(), "{packages:?}");
    assert!(packages[0].parent().unwrap().to_string_lossy().ends_with(&microprotocol_util::locations::package_suffix()), "{packages:?}");
    assert!(!dotdir(&env).join("convos").exists());
}

#[test]
fn a_convos_folder_without_agents_is_refused_naming_the_script_and_moving_nothing() {
    let env = common::env();
    let old = dotdir(&env).join("convos");
    agent(&old, STAMP_A);
    let before = snapshot(&dotdir(&env));

    let run = microprotocol_testkit::run_one_shot(&env, &[], "/quit\n");
    assert_ne!(run.code, 0, "{run:?}");
    for text in ["agents-dir.py --root ~/Development/fx-agents --all-quiet", "agents-dir.py --microspace "] {
        assert!(run.stderr.contains(text), "{}", run.stderr);
    }
    // the one-shot flags refuse the same way
    for args in [&["--list-agents"][..], &["--delete-agent", STAMP_A], &["--list-convos"], &["--delete-convo", STAMP_A]] {
        let r = env.run(BIN, args);
        assert_ne!(r.code, 0, "{args:?}: {r:?}");
        assert!(r.stderr.contains("agents-dir.py --root ~/Development/fx-agents --all-quiet"), "{args:?}: {}", r.stderr);
    }
    assert_eq!(snapshot(&dotdir(&env)), before, "the tree is byte-identical afterwards");
    assert!(!dotdir(&env).join("agents").exists());

    // once the store is upgraded (agents/ is there) it starts
    std::fs::create_dir(dotdir(&env).join("agents")).unwrap();
    let run = microprotocol_testkit::run_one_shot(&env, &[], "/quit\n");
    assert_eq!(run.code, 0, "{run:?}");
}

#[test]
fn check_data_lists_nothing_for_an_un_upgraded_convos_folder() {
    let env = common::env();
    std::fs::create_dir_all(dotdir(&env).join("convos/2026-10-31-093512+1100-tabs")).unwrap();
    let out = env.command(BIN).args(["--check-data"]).stdin(Stdio::null()).output().expect("run the core");
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn both_list_flags_print_the_same_json_and_the_old_one_says_so() {
    let env = common::env();
    let agents = dotdir(&env).join("agents");
    agent(&agents, STAMP_A);
    agent(&agents, STAMP_B);
    let new = env.run(BIN, &["--list-agents", "--json"]);
    let old = env.run(BIN, &["--list-convos", "--json"]);
    assert_eq!((new.code, old.code), (0, 0));
    assert_eq!(new.stdout, old.stdout);
    assert_eq!(new.stderr, "");
    assert_eq!(old.stderr, "", "--json output is for a program: no note");
    let listed: Value = serde_json::from_str(new.stdout.trim()).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    // the text form of the old name notes the new one
    let old_text = env.run(BIN, &["--list-convos"]);
    let new_text = env.run(BIN, &["--list-agents"]);
    assert_eq!(old_text.stdout, new_text.stdout);
    assert!(old_text.stderr.contains("--list-convos is now --list-agents"), "{}", old_text.stderr);
    assert_eq!(new_text.stderr, "");
}

#[test]
fn both_delete_flags_work() {
    let env = common::env();
    let agents = dotdir(&env).join("agents");
    agent(&agents, STAMP_A);
    agent(&agents, STAMP_B);
    let r = env.run(BIN, &["--delete-agent", STAMP_A]);
    assert_eq!(r.code, 0, "{r:?}");
    let r = env.run(BIN, &["--delete-convo", "quick-fox"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stderr.contains("--delete-convo is now --delete-agent"), "{}", r.stderr);
    assert!(std::fs::read_dir(&agents).unwrap().flatten().filter(|e| e.file_name() != "z_archive" && e.path().is_dir()).count() == 0
            || std::fs::read_dir(&agents).unwrap().flatten().all(|e| e.file_name() == "z_archive" || e.file_name() == ".gitignore"));
}

#[test]
fn a_start_moves_the_old_stores_agents_into_packages_once_no_session_holds_one() {
    let env = common::env();
    let agents = dotdir(&env).join("agents");
    agent(&agents, STAMP_B);
    agent(&agents.join("z_archive"), STAMP_A);

    let run = microprotocol_testkit::run_one_shot(&env, &[], "/quit\n");
    assert_eq!(run.code, 0, "{run:?}");
    let ms = env.ms();
    // the named agent is a package at the root, its record split; the archived one is in the root's z_archive/
    let fox = ms.join(common::t("quick-fox.agent"));
    assert!(fox.join("agent.json").is_file() && fox.join("conversation/meta.json").is_file(), "{:?}", std::fs::read_dir(&ms).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>());
    assert!(std::fs::read_dir(ms.join("z_archive")).unwrap().flatten().any(|e| e.path().join("agent.json").is_file()));
    // the old folders are gone, with a note left, and the conversations are git-ignored
    assert!(!agents.join(STAMP_B).exists() && !agents.join("z_archive").exists());
    assert!(agents.join("MOVED").is_file());
    assert!(std::fs::read_to_string(ms.join(".gitignore")).unwrap().lines().any(|l| l == "**/*.agent/conversation/"));
}

#[test]
fn a_convo_flag_naming_an_old_agent_still_resolves_after_the_move() {
    let env = common::env();
    agent(&dotdir(&env).join("agents"), STAMP_B);

    let run = microprotocol_testkit::run_one_shot(&env, &["2026-01-04-090000+0100"], "/quit\n");
    assert_eq!(run.code, 0, "{run:?}");
    // the migration ran first, so the flag found the package and resumed it: no second agent was made
    let packages = env.packages();
    assert_eq!(packages.len(), 1, "{packages:?}");
    assert!(packages[0].ends_with(common::t("quick-fox.agent/conversation")), "{packages:?}");
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(packages[0].join("meta.json")).unwrap()).unwrap();
    assert!(meta["last-active"].is_string(), "{meta}");
    assert!(run.stdout.contains("Resumed"), "{}", run.stdout);
}
