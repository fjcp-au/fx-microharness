//! Deleting the microbox's recipient conversation drops the recipient.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use microharness_config::config;
use crate::ui::slash_commands::tests::Fx;

/// a stand-in fx-macromail that writes its arguments to `args.txt` beside
/// it and exits with `code`
fn stand_in(dir: &Path, code: i32) -> PathBuf {
    let program = dir.join("fx-macromail");
    std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" > \"{}\"\necho 'no can do' >&2\nexit {code}\n",
                                     dir.join("args.txt").display())).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    use_program(&program);
    program
}

fn microbox_recipient(recipient: &str) -> PathBuf {
    microbox_with(recipient, true)
}

pub(crate) fn microbox_with(recipient: &str, nominated: bool) -> PathBuf {
    let root = PathBuf::from(&config::cfg().microspace);
    std::fs::create_dir_all(root.join(".microbox")).unwrap();
    std::fs::write(root.join(".microbox/config.local.toml"), format!("recipient = \"{recipient}\"\nnominated = {nominated}\n")).unwrap();
    root
}

#[test]
fn deleting_the_recipient_clears_it() {
    let _fx = Fx::new();
    let bin = tempfile::tempdir().unwrap();
    stand_in(bin.path(), 0);
    let root = microbox_recipient("2026-11-11-101500+1100");
    let ((), out) = events::intercept(|| deleted("2026-11-11-101500+1100-scratch"));
    let args = std::fs::read_to_string(bin.path().join("args.txt")).unwrap();
    assert_eq!(args.trim(), format!("recipient --clear --microbox {}", root.display()));
    assert!(out.contains("mail follows as usual"), "{out}");
}

#[test]
fn a_recipient_stored_as_a_directory_name_is_not_matched() {
    let _fx = Fx::new();
    let bin = tempfile::tempdir().unwrap();
    stand_in(bin.path(), 0);
    microbox_recipient("2026-11-11-101500+1100-scratch");
    events::intercept(|| deleted("2026-11-11-101500+1100-scratch"));
    assert!(!bin.path().join("args.txt").exists());
}

#[test]
fn deleting_another_conversation_leaves_the_recipient_alone() {
    let _fx = Fx::new();
    let bin = tempfile::tempdir().unwrap();
    stand_in(bin.path(), 0);
    microbox_recipient("2026-11-11-101500+1100-scratch");
    let ((), out) = events::intercept(|| deleted("2026-11-10-090000+1100"));
    assert!(!bin.path().join("args.txt").exists() && out.is_empty(), "{out}");
}

#[test]
fn no_microbox_no_call() {
    let _fx = Fx::new();
    let bin = tempfile::tempdir().unwrap();
    stand_in(bin.path(), 0);
    let ((), out) = events::intercept(|| deleted("2026-11-11-101500+1100"));
    assert!(!bin.path().join("args.txt").exists() && out.is_empty(), "{out}");
}

#[test]
fn a_failed_clear_is_a_warning() {
    let _fx = Fx::new();
    let bin = tempfile::tempdir().unwrap();
    stand_in(bin.path(), 3);
    microbox_recipient("2026-11-11-101500+1100");
    let ((), out) = events::intercept(|| deleted("2026-11-11-101500+1100"));
    assert!(out.contains("--clear` failed: no can do") && out.contains("passes over a deleted agent"), "{out}");
    use_program(&bin.path().join("missing"));
    let ((), out) = events::intercept(|| deleted("2026-11-11-101500+1100"));
    assert!(out.contains("--clear` failed:"), "{out}");
}
