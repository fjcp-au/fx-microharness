use super::*;
use std::os::unix::fs::symlink;

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn an_executable_in_the_last_known_good_bin_runs_from_it() {
    let h = home();
    let real = std::fs::canonicalize(h.path()).unwrap();
    let root = real.join(LAST_KNOWN_GOOD);
    assert_eq!(root_of(&root.join("bin").join("fx-microharness"), h.path()), Some(root));
}

#[test]
fn any_other_place_is_production() {
    let h = home();
    let real = std::fs::canonicalize(h.path()).unwrap();
    let root = real.join(LAST_KNOWN_GOOD);
    // production, a development build, a scratch candidate, a nested folder, a copy under another home
    for exe in [
        real.join(".cargo/bin/fx-microharness"),
        real.join("repo/target/debug/fx-microharness"),
        real.join("scratch/last-known-good/bin/fx-microharness"),
        root.join("uv/bin/fx-microharness"),
        root.join("bin/sub/fx-microharness"),
        root.join("fx-microharness"),
    ] {
        assert_eq!(root_of(&exe, h.path()), None, "{}", exe.display());
    }
    let other = home();
    assert_eq!(root_of(&root.join("bin").join("x"), other.path()), None);
}

#[test]
fn production_has_no_reroutes() {
    let h = home();
    assert!(reroutes(None, h.path(), &h.path().join("cfg"), Some(&h.path().join("ms"))).is_empty());
}

#[test]
fn a_config_link_into_current_is_read_through_last_known_good() {
    let h = home();
    let share = h.path().join(SKILLS_SHARE);
    std::fs::create_dir_all(share.join("current")).unwrap();
    let cfg = h.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    symlink(share.join("current/rules"), cfg.join("rules")).unwrap();
    // AGENTS.md is a real file here: never re-routed
    std::fs::write(cfg.join("AGENTS.md"), "mine").unwrap();
    let root = h.path().join(LAST_KNOWN_GOOD);
    let routes = reroutes(Some(&root), h.path(), &cfg, None);
    assert_eq!(apply(&routes, &cfg.join("rules/a.md")), share.join("last-known-good/rules/a.md"));
    assert_eq!(apply(&routes, &cfg.join("rules")), share.join("last-known-good/rules"));
    assert_eq!(apply(&routes, &cfg.join("AGENTS.md")), cfg.join("AGENTS.md"));
    assert_eq!(apply(&routes, &cfg.join("rules.local/a.md")), cfg.join("rules.local/a.md"));
    assert_eq!(apply(&routes, &cfg.join("microspace.toml")), cfg.join("microspace.toml"));
}

#[test]
fn a_link_that_leads_elsewhere_is_left_alone() {
    let h = home();
    let cfg = h.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    symlink(h.path().join("checkout/rules"), cfg.join("rules")).unwrap();
    let routes = reroutes(Some(&h.path().join(LAST_KNOWN_GOOD)), h.path(), &cfg, None);
    assert_eq!(apply(&routes, &cfg.join("rules/a.md")), cfg.join("rules/a.md"));
}

#[test]
fn the_macrospace_entries_linked_into_wow_are_read_from_its_own_copy() {
    let h = home();
    let ms = h.path().join("space/.macrospace");
    std::fs::create_dir_all(&ms).unwrap();
    let wow = h.path().join(WOW_SHARE).join("1.0.0");
    symlink(wow.join("AGENTS.md"), ms.join("AGENTS.md")).unwrap();
    symlink(h.path().join("arch/roles"), ms.join("roles")).unwrap();
    let root = h.path().join(LAST_KNOWN_GOOD);
    let routes = reroutes(Some(&root), h.path(), &h.path().join("cfg"), Some(&ms));
    assert_eq!(apply(&routes, &ms.join("AGENTS.md")), root.join("wow/AGENTS.md"));
    // a link into a checkout is a development setup: unchanged
    assert_eq!(apply(&routes, &ms.join("roles/x.md")), ms.join("roles/x.md"));
}

#[test]
fn a_dotdot_path_is_judged_by_where_it_leads() {
    let h = home();
    let share = h.path().join(SKILLS_SHARE);
    std::fs::create_dir_all(share.join("current")).unwrap();
    let cfg = h.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    symlink(share.join("current/rules"), cfg.join("rules")).unwrap();
    let routes = reroutes(Some(&h.path().join(LAST_KNOWN_GOOD)), h.path(), &cfg, None);
    // `rules/../../x` is not a file below `rules`: it is left as it was given
    assert_eq!(apply(&routes, &cfg.join("rules/../../x")), cfg.join("rules/../../x"));
    // `rules/b/../a.md` is
    assert_eq!(apply(&routes, &cfg.join("rules/b/../a.md")), share.join("last-known-good/rules/a.md"));
}

#[test]
fn a_relative_link_target_is_taken_from_the_links_folder() {
    let h = home();
    let share = h.path().join(SKILLS_SHARE);
    std::fs::create_dir_all(share.join("current")).unwrap();
    let cfg = h.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    // cfg/rules -> ../.local/share/fx-microskills/current/rules, relative
    symlink(format!("../{SKILLS_SHARE}/current/rules"), cfg.join("rules")).unwrap();
    let routes = reroutes(Some(&h.path().join(LAST_KNOWN_GOOD)), h.path(), &cfg, None);
    assert_eq!(apply(&routes, &cfg.join("rules/a.md")), share.join("last-known-good/rules/a.md"));
}

#[test]
fn the_shipped_files_are_read_through_the_reroute_and_production_keeps_its_own() {
    let h = tempfile::tempdir().unwrap();
    let share = h.path().join(SKILLS_SHARE);
    std::fs::create_dir_all(share.join("current")).unwrap();
    let cfg = h.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    let root = h.path().join(LAST_KNOWN_GOOD);
    // the link leads to `current/NAME`, as the other installer links do; the same place below last-known-good is read
    // (the last case shows the rule holds for any folder of microskills)
    for (name, below) in [("microspace.toml", "microspace.toml"), ("SYSTEM-PROMPT.md", "SYSTEM-PROMPT.md"), ("other.md", "config/other.md")] {
        let file = cfg.join(name);
        symlink(format!("../{SKILLS_SHARE}/current/{below}"), &file).unwrap();
        // last known good reads its own microskills; production reads the file where it is
        assert_eq!(defaults_file(Some(&root), h.path(), || file.clone()), share.join("last-known-good").join(below));
        assert_eq!(defaults_file(None, h.path(), || file.clone()), file);
    }
    // a real file (not a link into microskills) is read as it is, in last known good too
    let real = cfg.join("real.toml");
    std::fs::write(&real, "x").unwrap();
    assert_eq!(defaults_file(Some(&root), h.path(), || real.clone()), real);
}
