//! A role's name, its config read from the levels, and where the agent keeps it (135630).

use super::*;

fn write(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// the current conversation, an old agent's folder in `tmp` (its role goes in its meta.json)
fn in_a_conversation(tmp: &tempfile::TempDir) {
    let convo = tmp.path().join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
}

#[test]
fn a_roles_name_is_one_folder_name() {
    for good in ["designer", "design-reviewer", "lead_arch", "r2"] {
        assert!(valid(good), "{good}");
    }
    for bad in ["", ".", "..", "a/b", "-x", "a b", "é", "default", "Default"] {
        assert!(!valid(bad), "{bad:?}");
    }
    // kept in lower case, so a role is one folder on every file system
    assert_eq!(name_of(" Design-Reviewer ").as_deref(), Some("design-reviewer"));
    assert_eq!(name_of("DEFAULT"), None);
}

#[test]
fn the_narrower_tier_wins_and_the_always_lists_add_up() {
    let tmp = tempfile::tempdir().unwrap();
    let (user, micro) = (tmp.path().join("user"), tmp.path().join("micro"));
    write(&user.join("roles/designer/config.toml"), "[inference]\ntier = \"large\"\n[tools]\nalways = [\"mail-read\", \"mail-*\"]\n");
    write(&user.join("roles.local/designer/config.toml"), "[tools]\nalways = [\"web-search\", \"mail-read\"]\n");
    write(&micro.join("roles/designer/config.toml"), "[inference]\ntier = \"medium\"\n");
    write(&micro.join("roles/engineer/config.toml"), "[inference]\ntier = \"small\"\n[tools]\nalways = [\"release-gate\"]\n");
    let levels = [user.clone(), micro.clone()];
    let designer = config_in(&levels, "designer");
    assert_eq!(designer, RoleConfig { tier: Some("medium".into()), always: vec!["mail-read".into(), "mail-*".into(), "web-search".into()],
                                      warnings: Vec::new() });
    // a role with no folder has no config
    assert_eq!(config_in(&levels, "janitor"), RoleConfig::default());
    // the folders, broadest first, each level's shared one before its own
    assert_eq!(folders_in(&levels, "designer"), [user.join("roles/designer"), user.join("roles.local/designer"),
                                                micro.join("roles/designer"), micro.join("roles.local/designer")]);
}

#[test]
fn a_bad_file_or_key_is_left_out_with_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, c) = (tmp.path().join("a"), tmp.path().join("b"), tmp.path().join("c"));
    write(&a.join("roles/r/config.toml"), "[inference]\ntier = \"large\"\n[tools]\nalways = [\"x\", 3]\n");
    write(&b.join("roles/r/config.toml"), "tier = [\n");
    // a bare `tier` (the config's grammar has it under [inference]), a tier that isn't a name, an `always` that isn't a list
    write(&c.join("roles/r/config.toml"), "tier = \"small\"\n[inference]\ntier = 4\n[tools]\nalways = \"y\"\n");
    let config = config_in(&[a, b, c], "r");
    assert_eq!((config.tier.as_deref(), config.always.as_slice()), (Some("large"), &["x".to_string()][..]));
    assert_eq!(config.warnings.len(), 5, "{:?}", config.warnings);
    assert!(config.warnings.iter().any(|w| w.contains("not TOML")), "{:?}", config.warnings);
    assert!(config.warnings.iter().any(|w| w.contains("write it as `[inference] tier`")), "{:?}", config.warnings);
}

#[test]
fn the_role_is_kept_with_the_agent_and_taken_away_by_default() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    in_a_conversation(&tmp);
    assert_eq!(current(), None);
    set(Some("designer")).unwrap();
    assert_eq!(current().as_deref(), Some("designer"));
    set(None).unwrap();
    assert_eq!(current(), None);
}

/// a role whose rule is defined twice is refused, as a start would be; another role is taken as usual (the review's S1)
#[test]
fn a_role_whose_names_clash_is_not_taken() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    in_a_conversation(&tmp);
    let dotdir = config::cfg().microspace_dotdir.clone();
    write(&dotdir.join("rules/shared.md"), "common\n");
    write(&dotdir.join("roles/gate/rules/shared.md"), "gate's own\n");
    write(&dotdir.join("roles/engineer/AGENTS.md"), "engineer\n");
    assert_eq!(clashes("gate").len(), 1);
    assert!(clashes("engineer").is_empty());
    let (_, out) = microharness_events::events::intercept(|| slash("gate", &mut Session::default()));
    assert!(out.contains("role gate not taken") && out.contains("rule shared.md"), "{out}");
    assert_eq!(current(), None);
    microharness_events::events::intercept(|| slash("Engineer", &mut Session::default()));
    assert_eq!(current().as_deref(), Some("engineer"));
}

/// 001219: a role no level has a folder for is refused, naming the roles there are; the role stays as it was
#[test]
fn a_role_with_no_folder_is_refused() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    in_a_conversation(&tmp);
    let dotdir = config::cfg().microspace_dotdir.clone();
    write(&dotdir.join("roles/designer/AGENTS.md"), "designer\n");
    let (_, out) = microharness_events::events::intercept(|| slash("design", &mut Session::default()));
    assert!(out.contains("role design not taken") && out.contains("designer"), "{out}");
    assert_eq!(current(), None);
    microharness_events::events::intercept(|| slash("designer", &mut Session::default()));
    assert_eq!(current().as_deref(), Some("designer"));
    // `other` names no folder and stays allowed
    microharness_events::events::intercept(|| slash("other", &mut Session::default()));
    assert_eq!(current().as_deref(), Some("other"));
}

#[test]
fn the_config_is_read_once_per_role() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    in_a_conversation(&tmp);
    let file = config::cfg().microspace_dotdir.join("roles/designer/config.toml");
    write(&file, "[inference]\ntier = \"large\"\n");
    assert_eq!(config(), RoleConfig::default(), "no role, no config");
    set(Some("designer")).unwrap();
    assert_eq!(config().tier.as_deref(), Some("large"));
    // an edit mid-run waits for the role to be set again, so a live agent's tool list never moves under it
    write(&file, "[inference]\ntier = \"small\"\n");
    assert_eq!(config().tier.as_deref(), Some("large"));
    set(Some("designer")).unwrap();
    assert_eq!(config().tier.as_deref(), Some("small"));
    assert_eq!(known(), ["designer"]);
}
