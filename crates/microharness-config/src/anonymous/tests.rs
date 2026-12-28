#![cfg_attr(not(test), allow(unused_imports, dead_code))]

use std::path::PathBuf;

use super::*;
use crate::config::{self, tests::{micro_unloaded, Micro}};

/// a plain folder (no .microspace/) beside the test microspace, entered, with
/// the flag given; the flag is cleared again when it drops (and the Micro's
/// guard puts the cwd back). A fresh folder, not the microspace with its
/// dotdir removed: microprotocol resolves a root's dotdir once
pub struct Anonymous {
    pub folder: PathBuf,
    pub m: Micro,
}

impl Drop for Anonymous {
    fn drop(&mut self) {
        allow(false);
    }
}

/// the plain folder, entered and frozen, the config not loaded
pub fn plain_folder_unloaded(global: Option<String>) -> Anonymous {
    let m = micro_unloaded();
    let folder = m.env.root.join("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("notes.txt"), "x").unwrap();
    if let Some(text) = global {
        m.env.write_global_config(&text);
    }
    std::env::set_current_dir(&folder).unwrap();
    microprotocol_util::freeze_microspace(None);
    allow(true);
    Anonymous { folder, m }
}

pub fn plain_folder(global: Option<String>) -> Anonymous {
    let a = plain_folder_unloaded(global);
    a.m.reload().expect("an anonymous session's config loads");
    a
}

fn rule(action: &str, op: &str, path: Option<&str>) -> SandboxRule {
    let rule = SandboxRule::new(action, op);
    match path {
        Some(p) => rule.with_path(p).with_resolved(p),
        None => rule,
    }
}

#[test]
fn the_read_rule_is_the_first_that_covers_the_folder() {
    let root = "/Users/alice/notes";
    let deny_users = rule("deny", "files-*", Some("/Users/"));
    let allow_all = rule("allow", "files-read", Some("*"));
    let allow_root = rule("allow", "files-read", Some("/Users/alice/notes/"));
    let file_only = rule("allow", "files-read", Some("/Users/alice/notes"));
    let network = SandboxRule::new("allow", "network");
    let write = rule("allow", "files-write", Some("/Users/alice/notes/"));
    let rules = [network.clone(), write.clone(), file_only.clone(), deny_users.clone(), allow_all.clone()];
    assert_eq!(read_rule(&rules, root).map(|r| r.action.as_str()), Some("deny"), "a /Users/ deny first");
    let rules = [allow_root, deny_users, allow_all];
    assert_eq!(read_rule(&rules, root).map(|r| r.action.as_str()), Some("allow"), "a $/ rule ahead of it");
    assert!(read_rule(&[network, write, file_only], root).is_none(), "nothing covers the folder's contents");
    assert!(read_rule(&[rule("allow", "files-read", Some("/Users/ali/"))], root).is_none(), "no prefix bleed");
    assert!(read_rule(&[rule("allow", "*", None)], root).is_some());
    assert!(read_rule(&[rule("allow", "files-read", Some("/"))], root).is_some(), "the root dir holds everything");
}

#[test]
fn a_microspace_opened_with_the_flag_is_still_a_microspace() {
    let m = micro_unloaded();
    allow(true);
    let a = Anonymous { folder: m.root.clone(), m };
    a.m.reload().unwrap();
    assert!(has_microspace() && !active());
    assert_eq!(config::cfg().microspace_dotdir, a.m.dotdir());
}

#[test]
fn an_unreadable_folder_is_a_finding_naming_the_rule() {
    let a = plain_folder(None);
    assert_eq!(unreadable_finding(&config::cfg().toolbox.rules), None, "the testkit's chain reads everything");
    let root = a.folder.display().to_string();
    let denied = [rule("deny", "files-*", Some(&format!("{root}/"))), rule("allow", "files-read", Some("*"))];
    let finding = unreadable_finding(&denied).expect("a finding");
    assert!(finding.contains(&format!("cannot read its folder {root} (the first rule to match is deny files-* ")), "{finding}");
    assert!(finding.contains("path = \"$/\""), "{finding}");
    assert!(unreadable_finding(&[]).unwrap().contains("(no rule matches it)"));
    allow(false);
    assert_eq!(unreadable_finding(&denied), None, "only an anonymous session has the finding");
}

