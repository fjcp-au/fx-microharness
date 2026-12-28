//! `--add-claude-account` and `--remove-claude-account` through the real binary, so the shared sessions folder is
//! the real build's `projects` (unit tests use `projects-test`: the sandbox denies `.claude*/projects` under any
//! home). A fake `claude` on PATH signs in: never a real one. These run outside the sandbox (`docs/testing.md`).

use std::path::{Path, PathBuf};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// a folder holding a `claude` whose `auth login` writes `.credentials.json` into `$CLAUDE_CONFIG_DIR`, and whose
/// `auth status --json` names an email for that directory
fn fake_claude(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = r#"#!/bin/sh
case "$1 $2" in
  "auth login") echo '{}' > "$CLAUDE_CONFIG_DIR/.credentials.json" ;;
  "auth status")
    if [ -n "$CLAUDE_CONFIG_DIR" ]; then echo '{"email":"work@example.com"}'; else echo '{"email":"default@example.com"}'; fi ;;
  *) exit 2 ;;
esac
"#;
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn run(env: &microprotocol_testkit::Env, bin: &Path, args: &[&str]) -> (i32, String) {
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let out = env.command(BIN).args(args).env("PATH", path).env_remove("CLAUDE_CONFIG_DIR").output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

#[test]
fn outside_add_links_the_account_s_projects_to_the_shared_folder_and_remove_keeps_the_sessions() {
    let env = common::env();
    let bin = fake_claude(&env.home());
    let (code, text) = run(&env, &bin, &["--add-claude-account", "work"]);
    assert_eq!(code, 0, "{text}");
    let shared = env.home().join(".claude/projects");
    let link = env.home().join(".claude-work/projects");
    assert!(shared.is_dir(), "{text}");
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink(), "{text}");
    assert_eq!(std::fs::read_link(&link).unwrap(), shared);
    std::fs::write(link.join("session.jsonl"), "{}\n").unwrap(); // a session written through the link
    let (code, text) = run(&env, &bin, &["--remove-claude-account", "work"]);
    assert_eq!(code, 0, "{text}");
    assert!(!env.home().join(".claude-work").exists(), "{text}");
    assert!(shared.join("session.jsonl").is_file(), "the shared sessions stay: {text}");
}

#[test]
fn outside_remove_leaves_an_account_whose_projects_is_a_real_folder() {
    let env = common::env();
    let bin = fake_claude(&env.home());
    let (code, text) = run(&env, &bin, &["--add-claude-account", "work"]);
    assert_eq!(code, 0, "{text}");
    let projects = env.home().join(".claude-work/projects");
    std::fs::remove_file(&projects).unwrap();
    std::fs::create_dir(&projects).unwrap();
    std::fs::write(projects.join("own.jsonl"), "{}\n").unwrap();
    let (code, text) = run(&env, &bin, &["--remove-claude-account", "work"]);
    assert_eq!(code, 0, "{text}");
    assert!(projects.join("own.jsonl").is_file(), "its own sessions stay: {text}");
    assert!(text.contains("is left as it is"), "{text}");
}
