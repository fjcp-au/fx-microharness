//! Attachments end to end through the real binary: the tool's transfer copy
//! is promoted into the conversation, the stored tool message carries its
//! name, the next request its bytes; and start-up makes the transfer dir.

use std::path::{Path, PathBuf};

use base64::Engine;
mod common;

use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// a 1x1 red PNG (70 bytes)
const PNG: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\
    \x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0d\x49\x44\x41\x54\x78\xda\x63\xfc\xcf\xc0\x50\x0f\x00\x04\x85\x01\x80\x84\xa9\x8c\x21\x00\
    \x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";

fn b64decode(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

fn b64encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn find_named(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
        if path.is_dir() && !path.is_symlink() {
            if let Some(found) = find_named(&path, name) {
                return Some(found);
            }
        }
    }
    None
}

/// the tool's transfer copy moves (not copies) into the conversation's attachments dir,
/// the recorded tool_result entry carries the name, the next request carries the
/// bytes, and the session log only the name
#[test]
fn promotion_moves_the_copy_out_of_transfer() {
    let toolbox = PathBuf::from(BIN).with_file_name("fx-microtoolbox");
    assert!(toolbox.exists(), "{} missing: build ../fx-microtoolbox into tmp/target (release-gate and regen-goldens do)", toolbox.display());
    let env = common::env();
    std::fs::write(env.ms().join("red.png"), PNG).unwrap();
    env.model.script(json!([
        {"tools": [{"id": "r1", "name": "read-binary", "args": {"path": "red.png", "unsandboxed": true}},
                   {"id": "r2", "name": "read-file", "args": {"path": "red.png"}}]},
        {"text": "seen it"},
    ]));
    let mut robot = microprotocol_testkit::Robot::spawn(&env, &[]);
    robot.send("look at it\ny\n");
    let (code, _drawn, err) = robot.finish();
    assert_eq!(code, 0, "{err}");

    let convo = env.conversations().pop().unwrap();
    let tools: Vec<Value> = convo.as_array().unwrap().iter().filter(|e| e["kind"] == "tool_result").cloned().collect();
    // the second call's plain result is stored without an attachments key
    assert_eq!(tools.len(), 2);
    assert!(tools[1].get("attachments").is_none(), "{}", tools[1]);
    let tool = tools[0].clone();
    let name = tool["attachments"][0].as_str().unwrap().to_string();
    assert!(name.ends_with(".png") && tool["content"].as_str().unwrap().ends_with(&format!("attached as {name} (the bytes as copied, at every request)")),
            "{tool}");
    let stored = find_named(&env.ms(), &name).expect("promoted into the conversation");
    assert_eq!(stored.parent().unwrap().file_name().unwrap(), "attachments");
    assert_eq!(std::fs::read(&stored).unwrap(), PNG);
    assert!(!env.ms().join(".microspace/transfer").join(&name).exists()); // moved, not copied

    // the follow-up request carries the image (openai: a user message after BOTH results)
    let requests = env.model.requests();
    let sent = requests.last().unwrap()["body"]["messages"].as_array().unwrap().clone();
    let roles: Vec<&str> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles[roles.len() - 3..], ["tool", "tool", "user"]);
    let last = sent.last().unwrap().clone();
    let url = last["content"][1]["image_url"]["url"].as_str().unwrap();
    assert_eq!(b64decode(url.split_once(',').unwrap().1), PNG);

    // the session log (lines of the harness's log) holds the name, never the bytes
    let results: Vec<Value> = common::harness_events(&env).into_iter().filter(|(kind, _)| kind == "tool-result")
        .map(|(_, fields)| fields).collect();
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["attachments"], json!([name]), "{results:?}");
    assert!(results[1].get("attachments").is_none(), "{results:?}");
    let logs = common::log_lines(&env, "fx-microharness").join("\n");
    assert!(!logs.contains(&b64encode(PNG)), "the bytes never reach the log");
}

/// `/attachments drop` frees a conversation: the running core finds the file
/// gone and the next request carries the result without the image
#[test]
fn a_dropped_attachment_leaves_the_next_request() {
    let env = common::env();
    std::fs::write(env.ms().join("red.png"), PNG).unwrap();
    env.model.script(json!([
        {"tools": [{"id": "r1", "name": "read-binary", "args": {"path": "red.png", "unsandboxed": true}}]},
        {"text": "seen it"},
        {"text": "carrying on"},
    ]));
    let mut robot = microprotocol_testkit::Robot::spawn(&env, &[]);
    robot.send("look at it\ny\n/attachments drop 1\n/attachments\nand now\n");
    let (code, drawn, err) = robot.finish();
    assert_eq!(code, 0, "{err}");
    assert!(drawn.contains("no longer sent to the model"), "{drawn}");
    assert!(drawn.contains("--- dropped: not sent"), "{drawn}");

    let requests = env.model.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[1]["body"].to_string().contains("image_url"));
    assert!(!requests[2]["body"].to_string().contains("image_url"), "{}", requests[2]["body"]);
    let dropped = find_named(&env.ms(), "dropped").expect("the dropped dir");
    assert_eq!(std::fs::read_dir(dropped).unwrap().count(), 1); // kept, not deleted
}

/// the real sips fits an image to 2000 px on its long side (on the host: sips
/// writes its scratch files to the per-user temp dir, outside the sandbox)
#[test]
fn resize_fits_the_long_side_with_the_real_sips() {
    use microharness_core::conversation::attachments::{image_size, resize, SIPS};
    let dir = tempfile::tempdir().unwrap();
    let (small, big) = (dir.path().join("small.png"), dir.path().join("big.png"));
    let icon = "/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources/GenericDocumentIcon.icns";
    let sips = |args: &[&str]| assert!(std::process::Command::new(SIPS).args(args).output().unwrap().status.success(), "{args:?}");
    sips(&["-s", "format", "png", icon, "--out", small.to_str().unwrap()]);
    sips(&["-z", "3000", "4000", small.to_str().unwrap(), "--out", big.to_str().unwrap()]);
    assert_eq!(image_size(&std::fs::read(&big).unwrap()), Some(("PNG", 4000, 3000)));
    resize(&big).unwrap();
    assert_eq!(image_size(&std::fs::read(&big).unwrap()), Some(("PNG", 2000, 1500)));
}

/// start-up makes the transfer dir, even on a path that returns before the REPL
#[test]
fn startup_makes_the_transfer_dir() {
    let env = common::env();
    let transfer = env.ms().join(".microspace/transfer");
    assert!(!transfer.exists());
    let run = env.run(BIN, &["--export-env"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(transfer.is_dir());
}
