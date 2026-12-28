//! `--start-window`, through the binary, with a fake `claude` on PATH:
//! never a real request.

use std::path::{Path, PathBuf};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// a folder holding a `claude` that sends back one rate-limit event
fn fake_claude(dir: &Path, resets_at: i64) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\necho '{{\"type\":\"rate_limit_event\",\"rate_limit_info\":{{\"status\":\"allowed\",\"resetsAt\":{resets_at},\"rateLimitType\":\"five_hour\"}}}}'\necho '{{\"type\":\"result\",\"is_error\":false,\"result\":\"ok\"}}'\n"
    );
    std::fs::write(bin.join("claude"), script).unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// the Env's tier 2 with a `[usage]` table added
fn set_usage(env: &microprotocol_testkit::Env, body: &str) {
    let local = env.xdg_config().join("fx-agents/microspace.local.toml");
    let base = std::fs::read_to_string(&local).unwrap_or_default();
    std::fs::write(&local, format!("{base}\n[usage]\n{body}\n")).unwrap();
}

fn run(env: &microprotocol_testkit::Env, path: &str, args: &[&str]) -> (i32, String, String) {
    let out = env.command(BIN).args(args).env("PATH", path).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn test_start_window_is_off_by_default_and_takes_no_arguments() {
    let env = common::env();
    let (code, out, _) = run(&env, "/usr/bin:/bin", &["--start-window"]);
    assert_eq!((code, out.as_str()), (0, "start-window: turned off ([usage] start-window)\n"));
    let (code, _, err) = run(&env, "/usr/bin:/bin", &["--start-window", "now"]);
    assert_eq!(code, 1);
    assert!(err.contains("usage: fx-microharness --start-window"), "{err}");
}

#[test]
fn test_start_window_refuses_bad_hours() {
    let env = common::env();
    set_usage(&env, "start-window = true\nstart-window-hours = \"later\"");
    let (code, _, err) = run(&env, "/usr/bin:/bin", &["--start-window"]);
    assert_eq!(code, 1);
    assert!(err.contains("invalid [usage] start-window-hours"), "{err}");
}

#[test]
fn test_start_window_opens_a_window_once_then_finds_it_open() {
    let env = common::env();
    set_usage(&env, "start-window = true\nstart-window-hours = \"00:00-23:59\"");
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(dir.path(), 4_102_444_800);
    let path = format!("{}:/usr/bin:/bin", claude.display());
    let (code, out, err) = run(&env, &path, &["--start-window"]);
    if out.contains("outside the hours") {
        return; // the one minute the hours leave out
    }
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("start-window: opened a window: it resets "), "{out}");
    assert!(env.xdg_state().join("fx-agents/usage-limits.json").is_file());
    // the second run finds it open, and sends nothing (no claude on its PATH)
    let (code, out, _) = run(&env, "/usr/bin:/bin", &["--start-window"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("start-window: a window is open until "), "{out}");
}

#[test]
fn test_start_window_fails_when_claude_is_missing() {
    let env = common::env();
    set_usage(&env, "start-window = true\nstart-window-hours = \"00:00-23:59\"");
    let (code, out, err) = run(&env, "/usr/bin:/bin", &["--start-window"]);
    if out.contains("outside the hours") {
        return;
    }
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("start-window: failed:"), "{out}");
}
