//! `fx-microharness --new-agent-from-copy PATH` through the real binary: a copied package made an agent of its own,
//! for a program (the macro harness) to call.

use serde_json::{json, Value};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";

fn agent_json(package: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(package.join("agent.json")).unwrap()).unwrap()
}

#[test]
fn a_copy_gets_a_new_stamp_and_loses_its_core_session_and_lock_record() {
    let env = common::env();
    let conversation = common::seed_package(&env, STAMP_A, &[json!({"kind": "user", "text": "hello"})]);
    std::fs::write(conversation.join("claude-session"), "abc").unwrap();
    std::fs::write(conversation.join("mica.lock"), r#"{"format":"mica-conversation-lock","version":1,"pid":1,"started":"x"}"#).unwrap();
    let copy = env.ms().join(common::t("copy.agent"));
    let cp = std::process::Command::new("cp").arg("-R").arg(conversation.parent().unwrap()).arg(&copy).status().unwrap();
    assert!(cp.success());
    let rel = common::t("copy.agent");
    let r = env.run(BIN, &["--new-agent-from-copy", &rel]);
    assert_eq!((r.code, r.stdout.as_str(), r.stderr.as_str()), (0, "<STAMP>\n", ""));
    let stamp = agent_json(&copy)["stamp"].as_str().unwrap().to_string();
    assert_ne!(stamp, STAMP_A);
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(copy.join("conversation/meta.json")).unwrap()).unwrap();
    assert_eq!(meta["stamp"], json!(stamp));
    assert!(!copy.join("conversation/claude-session").exists() && !copy.join("conversation/mica.lock").exists());
    // the original is left as it was
    assert_eq!(agent_json(conversation.parent().unwrap())["stamp"], json!(STAMP_A));
    assert!(conversation.join("claude-session").exists());
}

#[test]
fn no_package_there_is_a_refusal_exit_1_and_bad_arguments_exit_2() {
    let env = common::env();
    let r = env.run(BIN, &["--new-agent-from-copy", "nowhere.agent"]);
    assert_eq!((r.code, r.stdout.as_str()), (1, ""));
    assert!(r.stderr.starts_with("fx-microharness: error: nowhere.agent is no agent package of this microspace"), "{}", r.stderr);
    for args in [&["--new-agent-from-copy"][..], &["--new-agent-from-copy", "a", "b"], &["--new-agent-from-copy", ""], &["--new-agent-from-copy", "--bogus"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness --new-agent-from-copy PATH"), "{args:?}: {}", r.stderr);
    }
}
