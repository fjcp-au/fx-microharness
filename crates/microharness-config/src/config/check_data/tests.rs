use super::*;

use crate::config::tests::{micro, write, write_tier};

#[test]
fn current_config_has_no_findings() {
    let m = micro();
    assert_eq!(check(Some(&m.dotdir())), vec![]);
}

#[test]
fn an_old_version_file_is_listed_under_its_own_path() {
    let m = micro();
    let old = m.dotdir().join("config.toml");
    write(&old, "format = \"fx-microspace-config\"\nversion = 1\n");
    let findings = check(Some(&m.dotdir()));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].path, old);
    assert!(findings[0].reason.contains("config version 1"), "{}", findings[0].reason);
}

#[test]
fn a_file_with_no_header_and_a_malformed_credentials_file_are_listed() {
    let m = micro();
    let headless = m.dotdir().join("config.local.toml");
    write(&headless, "[toolbox]\n");
    let credentials = config::credentials_file();
    write(&credentials, "this is = = not toml\n");
    let paths: Vec<PathBuf> = check(Some(&m.dotdir())).into_iter().map(|f| f.path).collect();
    assert!(paths.contains(&headless), "{paths:?}");
    assert!(paths.contains(&credentials), "{paths:?}");
}

#[test]
fn a_bad_merged_table_is_listed_and_nothing_is_written() {
    let m = micro();
    let file = m.dotdir().join("config.toml");
    write_tier(&file, "[inference]\nprovider = 3\nallowed-providers = \"x\"\n");
    let before = std::fs::read_to_string(&file).unwrap();
    let findings = check(Some(&m.dotdir()));
    assert!(!findings.is_empty());
    assert!(findings.iter().all(|f| !f.reason.is_empty()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn the_user_level_alone_is_checked_without_a_microspace() {
    let _m = micro();
    assert_eq!(check(None), vec![]);
    write(&config_tiers::global_local_config_file(), "format = \"fx-microspace-config\"\nversion = 1\n");
    let findings = check(None);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].path, config_tiers::global_local_config_file());
}

/// a macrospace `microspace.toml` that is a link into another folder, as item 121600 made it
fn macrospace_link(m: &crate::config::tests::Micro) -> (PathBuf, PathBuf) {
    let macrospace = m.root.parent().unwrap().canonicalize().unwrap().join(".macrospace");
    let target = macrospace.parent().unwrap().join("elsewhere/microspace.toml");
    write_tier(&target, "");
    let link = macrospace.join("microspace.toml");
    let _ = std::fs::remove_file(&link);
    crate::config::tests::symlink(&target, &link);
    (link, target)
}

#[test]
fn a_declared_link_for_a_tier_file_is_no_finding() {
    let m = micro();
    let (link, target) = macrospace_link(&m);
    let mut text = std::fs::read_to_string(config_tiers::global_local_config_file()).unwrap_or_default();
    text.push_str(&format!("\n[toolbox.links]\n\"{}\" = {{ target = \"{}\" }}\n", link.display(), target.display()));
    write(&config_tiers::global_local_config_file(), &text);
    assert_eq!(check(Some(&m.dotdir())), vec![]);
}

#[test]
fn an_undeclared_link_for_a_tier_file_names_the_line_to_add() {
    let m = micro();
    let (link, _) = macrospace_link(&m);
    let findings = check(Some(&m.dotdir()));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].reason.contains("which is not declared") && findings[0].reason.contains(&link.display().to_string()), "{}", findings[0].reason);
    assert!(findings[0].reason.contains("add \""), "{}", findings[0].reason);
}
