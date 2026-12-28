//! `[toolbox.links]`: the entries, where they count, and how a link on disk is matched with one.
//!
//! The fenced sets (`FENCED`, `SELF_FENCED`) are process-wide statics, which several tests set: they are safe under
//! nextest, which runs each test in a process of its own, and not under a plain `cargo test`.

use std::os::unix::fs::symlink;

use serde_json::{json, Value};

use super::*;

/// a tier holding `links`; the microspace is frozen first, as `load` expands paths with its variables
fn tier(source: &str, links: Value) -> Tier {
    microprotocol_util::freeze_microspace(None);
    let table = json!({ "toolbox": { "links": links } });
    Tier { source: source.into(), path: PathBuf::from(format!("/cfg/{source}.toml")), table: table.as_object().unwrap().clone() }
}

/// the user's entries alone (the suite's own links depend on the home folder)
fn users(links: &Links) -> Vec<&Link> {
    links.entries.iter().filter(|l| !l.own).collect()
}

#[test]
fn the_users_own_entries_are_the_declared_links() {
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        "/a/rules": { "target": "/b/rules/" },
        "/a/x/../AGENTS.md": { "target": "/b/AGENTS.md", "secret": "ok" },
    }))]);
    assert!(said.is_empty(), "{said:?}");
    let users = users(&links);
    assert_eq!(users.len(), 2);
    let rules = users.iter().find(|l| l.path == Path::new("/a/rules")).unwrap();
    assert_eq!((rules.target.as_deref(), rules.folder, rules.secret), (Some(Path::new("/b/rules")), true, false));
    let agents = users.iter().find(|l| l.path == Path::new("/a/AGENTS.md")).expect("normalised");
    assert_eq!((agents.folder, agents.secret), (false, true));
    let wire = links.to_wire(false, false);
    assert!(wire.iter().any(|w| w.path == "/a/AGENTS.md" && w.secret.as_deref() == Some("ok")), "{wire:?}");
    assert!(wire.iter().any(|w| w.path == "/a/rules" && w.target.as_deref() == Some("/b/rules") && w.secret.is_none()), "{wire:?}");
}

#[test]
fn an_entry_whose_target_is_the_other_kind_is_said_and_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let (folder, file) = (dir.path().join("folder"), dir.path().join("file"));
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(&file, "x").unwrap();
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        "/a/folder-ok": { "target": format!("{}/", folder.display()) },
        "/a/file-ok": { "target": file.display().to_string() },
        "/a/folder-as-file": { "target": folder.display().to_string() },
        "/a/file-as-folder": { "target": format!("{}/", file.display()) },
    }))]);
    let mut kept: Vec<&str> = users(&links).iter().map(|l| l.path.to_str().unwrap()).collect();
    kept.sort();
    assert_eq!(kept, ["/a/file-ok", "/a/folder-ok"]);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|s| s.contains("folder-as-file") && s.contains("is a folder")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("file-as-folder") && s.contains("is no folder")), "{said:?}");
}

/// fx-agents-arch 083017 miha-1: once the installer relinks the user config off a checkout, the checkout's lines declare
/// nothing, and `--check` names them; an entry whose link still leads to its target is not named, nor is a path-only one
#[test]
fn the_entries_whose_link_no_longer_leads_to_their_target_are_unused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (checkout, release) = (root.join("checkout/rules"), root.join("release/rules"));
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&release).unwrap();
    let (relinked, kept, plain) = (root.join("relinked"), root.join("kept"), root.join("plain"));
    symlink(&release, &relinked).unwrap();
    symlink(&checkout, &kept).unwrap();
    std::fs::create_dir(&plain).unwrap();
    let anywhere = root.join("anywhere");
    symlink(&release, &anywhere).unwrap();
    let target = format!("{}/", checkout.display());
    let path_only = format!("{}/", anywhere.display());
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        relinked.to_str().unwrap(): { "target": target },
        kept.to_str().unwrap(): { "target": target },
        plain.to_str().unwrap(): { "target": target },
        path_only: {},
    }))]);
    assert!(said.is_empty(), "{said:?}");
    assert!(links.path_only().any(|l| l.path == anywhere), "{links:?}");
    let mut unused = unused(&links);
    unused.sort();
    let mut expected = vec![entry_line(&plain, &checkout, true), entry_line(&relinked, &checkout, true)];
    expected.sort();
    assert_eq!(unused, expected);
}

#[test]
fn a_table_in_any_other_file_is_said_and_ignored() {
    for source in [config_tiers::TIER_GLOBAL, config_tiers::TIER_MICROSPACE, config_tiers::TIER_LOCAL] {
        let (links, said) = load(&[tier(source, json!({ "/a/rules": { "target": "/b/" } }))]);
        assert!(users(&links).is_empty(), "{source}");
        assert_eq!(said.len(), 1, "{source}: {said:?}");
        assert!(said[0].contains("is ignored") && said[0].contains("only your own"), "{}", said[0]);
    }
}

#[test]
fn a_bad_entry_is_said_and_ignored_and_the_rest_stand() {
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        "/ok": { "target": "/there/" },
        "/no-target": [],
        "/unknown": { "target": "/t", "follow": true },
        "relative": { "target": "/t" },
        "/relative-target": { "target": "t" },
        "/bad-secret": { "target": "/t", "secret": "yes" },
        "/not-a-table": "/t",
        "/": { "target": "/t" },
    }))]);
    assert_eq!(users(&links).iter().map(|l| l.path.as_path()).collect::<Vec<_>>(), [Path::new("/ok")]);
    assert_eq!(said.len(), 7, "{said:?}");
    for (key, why) in [("/no-target", "is a table"), ("/unknown", "unknown key follow"), ("relative", "not an absolute path"),
                       ("/relative-target", "not an absolute path"), ("/bad-secret", "only \"ok\""), ("/not-a-table", "is a table"),
                       ("\"/\"", "not a link")] {
        assert!(said.iter().any(|s| s.contains(key) && s.contains(why)), "{key}: {said:?}");
    }
}

#[test]
fn a_link_on_disk_is_declared_only_by_its_own_entry_and_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("shared/rules")).unwrap();
    std::fs::create_dir_all(root.join("cfg")).unwrap();
    symlink(root.join("shared/rules"), root.join("cfg/rules")).unwrap();
    symlink("../shared/rules", root.join("cfg/relative")).unwrap();
    let link = |path: PathBuf, target: PathBuf| Link { path, target: Some(target), within: false, folder: true, secret: false, own: false };
    let links = Links { entries: vec![link(root.join("cfg/rules"), root.join("shared/rules")),
                                      link(root.join("cfg/relative"), root.join("shared/rules"))] };
    assert!(links.declares(&root.join("cfg/rules")));
    // a relative target is taken from the link's folder
    assert!(links.declares(&root.join("cfg/relative")));
    // the same place written through a link above it (a temp dir's own `/var` -> `/private/var`) is the same link
    assert!(links.declares(&dir.path().join("cfg/rules")));
    // another target, another link, or no link at all: not declared
    let other = Links { entries: vec![link(root.join("cfg/rules"), root.join("shared"))] };
    assert!(!other.declares(&root.join("cfg/rules")));
    assert!(!links.declares(&root.join("cfg/other")) && !links.declares(&root.join("shared/rules")));
    // the walk takes the same pairs
    assert!(!links.declared().is_empty());
}

#[test]
fn the_line_to_add_names_the_link_and_its_target_as_found() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("shared")).unwrap();
    std::fs::write(root.join("file.md"), "x").unwrap();
    symlink(root.join("shared"), root.join("folder-link")).unwrap();
    symlink(root.join("file.md"), root.join("file-link")).unwrap();
    let folder = entry_for(&root.join("folder-link")).unwrap();
    // (the home folder written as `~`)
    assert!(folder.contains("folder-link\" = { target = \"") && folder.ends_with("/shared/\" }"), "{folder}");
    let file = entry_for(&root.join("file-link")).unwrap();
    assert!(file.ends_with("/file.md\" }"), "{file}");
    assert_eq!(entry_for(&root.join("file.md")), None);
    assert!(declare_hint(&file).contains("under [toolbox.links] in"), "{}", declare_hint(&file));
    assert_eq!(entry_line(Path::new("/x/a"), Path::new("/y/b"), true), "\"/x/a\" = { target = \"/y/b/\" }");
}

#[test]
fn the_suite_s_own_links_use_claude_code_s_real_sessions_folder() {
    // the real name, which `--add-claude-account` links too (claude_account::SESSIONS outside a unit test)
    assert_eq!(CLAUDE_SESSIONS, "projects");
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_path_buf();
    std::fs::create_dir_all(home.join(".claude-work")).unwrap(); // no `projects` in it: the sandbox denies that name
    std::fs::create_dir_all(home.join(".config")).unwrap();
    let env = std::collections::BTreeMap::from([("HOME".to_string(), home.to_string_lossy().into_owned())]);
    let links = own_links(&env);
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].path, home.join(".claude-work/projects"));
    assert_eq!(links[0].target, Some(home.join(".claude/projects")));
    assert!(links[0].own && links[0].folder);
}

/// a home folder as the installer leaves it: `share/1.0.0/` holding `rules/` and `AGENTS.md`, `share/current` leading to
/// it (relative, as the installer writes it), and the user config's `rules` and `AGENTS.md` leading into `current`; `config`
/// is the folder holding `fx-agents/`
fn installed(home: &Path, config: &Path) -> (PathBuf, PathBuf) {
    let share = home.join(SKILLS_SHARE);
    std::fs::create_dir_all(share.join("1.0.0/rules")).unwrap();
    std::fs::write(share.join("1.0.0/rules/a.md"), "rule").unwrap();
    std::fs::write(share.join("1.0.0/AGENTS.md"), "x").unwrap();
    symlink("1.0.0", share.join("current")).unwrap();
    let config = config.join("fx-agents");
    std::fs::create_dir_all(&config).unwrap();
    for name in ["rules", "AGENTS.md"] {
        symlink(share.join("current").join(name), config.join(name)).unwrap();
    }
    (share, config)
}

fn env_of(pairs: &[(&str, &Path)]) -> std::collections::BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string_lossy().into_owned())).collect()
}

#[test]
fn an_empty_table_declares_the_installer_s_links() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (share, config) = installed(&home, &home.join(".config"));
    let links = Links { entries: own_links(&env_of(&[("HOME", &home)])) };
    // the config links that stand, by their targets (no `skills`: it is no link here), and `current` in the within form
    let found: Vec<(&Path, &Path, bool, bool)> = links.entries.iter().map(|l| (l.path.as_path(), l.target.as_deref().unwrap(), l.within, l.folder)).collect();
    assert_eq!(found, [(config.join("AGENTS.md").as_path(), share.join("current/AGENTS.md").as_path(), false, false),
                       (config.join("rules").as_path(), share.join("current/rules").as_path(), false, true),
                       (share.join("current").as_path(), share.as_path(), true, true)]);
    assert!(links.entries.iter().all(|l| l.own && !l.secret));
    for at in [config.join("rules"), config.join("AGENTS.md"), share.join("current")] {
        assert!(links.declares(&at), "{}", at.display());
    }
    // the walk follows both links to the installed release
    let read = microprotocol_util::nofollow::read_file(&config.join("rules/a.md"), &links.declared()).unwrap();
    assert_eq!(read, b"rule");
    assert_eq!(links.within().map(|l| l.path.as_path()).collect::<Vec<_>>(), [share.join("current").as_path()]);
    // `$XDG_CONFIG_HOME` moves the user config
    let other = home.join("xdg");
    let dir2 = tempfile::tempdir().unwrap();
    let home2 = dir2.path().canonicalize().unwrap();
    let (_, config2) = installed(&home2, &other);
    let moved = own_links(&env_of(&[("HOME", &home2), ("XDG_CONFIG_HOME", &other)]));
    assert!(moved.iter().any(|l| l.path == config2.join("rules")), "{moved:?}");
    // no installer at all costs nothing
    let bare = tempfile::tempdir().unwrap();
    assert!(own_links(&env_of(&[("HOME", bare.path())])).is_empty());
}

#[test]
fn current_goes_to_the_toolbox_only_in_the_within_form() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (share, _) = installed(&home, &home.join(".config"));
    let links = Links { entries: own_links(&env_of(&[("HOME", &home)])) };
    let current = share.join("current").to_string_lossy().into_owned();
    let with = links.to_wire(true, true);
    let entry = with.iter().find(|w| w.path == current).expect("current goes to a toolbox with within-links");
    assert_eq!((entry.target.as_deref(), entry.within.as_deref()), (None, Some(share.to_str().unwrap())));
    assert!(with.iter().filter(|w| w.path != current).all(|w| w.target.is_some() && w.within.is_none()), "{with:?}");
    // an older toolbox gets the rest, and never a path-only entry
    let without = links.to_wire(false, true);
    assert_eq!(without.len(), with.len() - 1);
    assert!(without.iter().all(|w| w.path != current && w.target.is_some()), "{without:?}");
}

#[test]
fn current_is_declared_only_while_it_leads_to_a_folder_directly_in_the_share() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (share, _) = installed(&home, &home.join(".config"));
    let links = Links { entries: own_links(&env_of(&[("HOME", &home)])) };
    let current = share.join("current");
    // a new release's folder, as each install moves it
    std::fs::create_dir(share.join("2.0.0")).unwrap();
    std::fs::write(share.join("notes"), "x").unwrap();
    std::fs::create_dir(home.join("elsewhere")).unwrap();
    for (target, declared) in [(share.join("2.0.0"), true), (PathBuf::from("2.0.0"), true), (share.join("1.0.0/rules"), false),
                               (share.join("notes"), false), (home.join("elsewhere"), false), (share.join("missing"), false)] {
        std::fs::remove_file(&current).unwrap();
        symlink(&target, &current).unwrap();
        assert_eq!(links.declares(&current), declared, "{}", target.display());
    }
}

fn write_rule(op: &str, path: &Path) -> SandboxRule {
    SandboxRule::new("allow", op).with_path(path.to_str().unwrap())
}

#[test]
fn a_write_allow_over_the_share_folder_is_warned_of_under_a_fencing_toolbox() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    installed(&home, &home.join(".config"));
    let links = Links { entries: own_links(&env_of(&[("HOME", &home)])) };
    let verdict = within_verdict(&links, &[write_rule("files-write", &home.join(".local"))], true, true);
    assert!(verdict.unfollow.is_empty());
    let warning = verdict.notices.first().expect("a warning");
    assert!(warning.contains("files-write") && warning.contains("/.local") && warning.contains("fence keeps it"), "{warning}");
    assert!(!warning.contains("still holds"), "{warning}");
    // a pattern rule is named by its pattern, not as every path
    let mut patterned = write_rule("files-write", &home);
    patterned.pattern = Some(r"\.md$".into());
    let warning = within_verdict(&links, &[patterned], true, true).notices.remove(0);
    assert!(warning.contains(r"(pattern \.md$)") && !warning.contains("every path"), "{warning}");
    // a read allow, or a write allow elsewhere, says nothing; nor does any rule with no `current`
    let quiet = within_verdict(&links, &[write_rule("files-read", &home), write_rule("files-write", &home.join("work"))], true, true);
    assert_eq!(quiet, WithinVerdict::default());
    assert_eq!(within_verdict(&links.without_within(), &[write_rule("files-write", &home)], false, false), WithinVerdict::default());
}

#[test]
fn an_old_toolbox_and_a_write_allow_over_the_share_folder_stop_the_walk_following_current() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (_, config) = installed(&home, &home.join(".config"));
    let links = Links { entries: own_links(&env_of(&[("HOME", &home)])) };
    let verdict = within_verdict(&links, &[write_rule("files-*", &home)], false, false);
    assert_eq!(verdict.unfollow.len(), 1);
    let notice = verdict.notices.into_iter().next().expect("a notice");
    // it says why: the rule, by its op and path, and the toolbox's missing feature
    let rule = format!("files-* rule for {}", home.display());
    for part in [rule.as_str(), "within-links", "does not follow", "not loaded", "1.143.0", "narrowed"] {
        assert!(notice.contains(part), "{part}: {notice}");
    }
    // the walk then refuses what `current` leads to, through the config link too
    let path = config.join("rules/a.md");
    assert!(microprotocol_util::nofollow::read_file(&path, &links.declared()).is_ok());
    assert!(microprotocol_util::nofollow::read_file(&path, &links.without_within().declared()).is_err());
    // once stopped, the walk keeps `current` out at every later config load (a live reload); nextest runs each test in its own process
    assert!(microprotocol_util::nofollow::read_file(&path, &links.walked()).is_ok());
    stop_following_within(&links, &verdict.unfollow);
    assert!(microprotocol_util::nofollow::read_file(&path, &links.walked()).is_err());
    // with no such rule, an old toolbox leaves the walk as it is, and says its tools refuse `current`
    let verdict = within_verdict(&links, &[write_rule("files-write", &home.join("work"))], false, false);
    assert!(verdict.unfollow.is_empty());
    let notice = verdict.notices.into_iter().next().expect("a notice");
    assert!(notice.contains("its tools refuse") && notice.contains("still follow") && notice.contains("1.143.0"), "{notice}");
}

/// a `within` entry of the installer's: `path` may lead to any folder directly inside `share`
fn within_link(path: PathBuf, share: &Path) -> Link {
    Link { path, target: Some(share.to_path_buf()), within: true, folder: true, secret: false, own: true }
}

#[test]
fn each_within_entry_is_judged_alone_and_wow_s_needs_the_installer_feature() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (skills, _) = installed(&home, &home.join(".config"));
    symlink("1.0.0", skills.join("last-known-good")).unwrap();
    let wow = home.join(crate::install::WOW_SHARE);
    std::fs::create_dir_all(wow.join("1.0.0/rules")).unwrap();
    std::fs::write(wow.join("1.0.0/rules/w.md"), "wow").unwrap();
    symlink("1.0.0", wow.join("current")).unwrap();
    // three `within` entries in two folders: fx-microskills' `current` and `last-known-good`, and wow's `current`
    let links = Links { entries: vec![within_link(skills.join("current"), &skills), within_link(skills.join("last-known-good"), &skills),
                                      within_link(wow.join("current"), &wow)] };
    assert_eq!(links.within().count(), 3);
    let skills_read = skills.join("current/rules/a.md");
    let wow_read = wow.join("current/rules/w.md");
    let read = |p: &Path| microprotocol_util::nofollow::read_file(p, &links.walked()).is_ok();
    // a write allow over wow's folder alone, with a toolbox that fences `current` but not wow's: wow's entry alone is unfollowed
    let rules = [write_rule("files-write", &wow)];
    let verdict = within_verdict(&links, &rules, true, false);
    assert_eq!(verdict.unfollow, [wow.join("current")]);
    assert_eq!(verdict.notices.len(), 1, "{:?}", verdict.notices);
    for part in ["installer-links-fenced", "does not follow", "not loaded"] {
        assert!(verdict.notices[0].contains(part), "{part}: {:?}", verdict.notices);
    }
    assert!(read(&skills_read) && read(&wow_read));
    stop_following_within(&links, &verdict.unfollow);
    assert!(read(&skills_read), "fx-microskills' `current` is still followed");
    assert!(!read(&wow_read), "wow's `current` is not");
    // with a toolbox that fences wow's too, the same rule is a warning only
    let verdict = within_verdict(&links, &rules, true, true);
    assert!(verdict.unfollow.is_empty());
    assert_eq!(verdict.notices.len(), 1);
    assert!(verdict.notices[0].contains("fence keeps it"), "{:?}", verdict.notices);
    // with no rule, a toolbox with `within-links` and without the new feature follows wow's `current` unfenced: its own notice
    let verdict = within_verdict(&links, &[], true, false);
    assert!(verdict.unfollow.is_empty());
    assert_eq!(verdict.notices.len(), 1, "{:?}", verdict.notices);
    for part in ["within-links", "installer-links-fenced", "without fencing it"] {
        assert!(verdict.notices[0].contains(part), "{part}: {:?}", verdict.notices);
    }
    assert!(!verdict.notices[0].contains("refuse"), "{:?}", verdict.notices);
    // one with neither feature: every entry says its tools refuse it
    assert_eq!(within_verdict(&links, &[], false, false).notices.len(), 3);
    // one with both says nothing
    assert_eq!(within_verdict(&links, &[], true, true), WithinVerdict::default());
}

#[test]
fn a_path_only_entry_is_declared_by_its_path_with_its_kind_from_the_path() {
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        "/a/rules/": {},
        "/a/AGENTS.md": { "secret": "ok" },
    }))]);
    assert!(said.is_empty(), "{said:?}");
    let users = users(&links);
    let rules = users.iter().find(|l| l.path == Path::new("/a/rules")).expect("the path's `/` dropped");
    assert_eq!((rules.target.as_deref(), rules.folder, rules.secret, rules.path_only()), (None, true, false, true));
    let agents = users.iter().find(|l| l.path == Path::new("/a/AGENTS.md")).unwrap();
    assert_eq!((agents.target.as_deref(), agents.folder, agents.secret), (None, false, true));
    // no `fenced_links` names them yet, so `--links` leaves them out
    assert!(links.to_wire(true, true).iter().all(|w| w.path != "/a/rules" && w.path != "/a/AGENTS.md"));
}

#[test]
fn the_kind_check_reads_a_path_only_link_s_current_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("folder")).unwrap();
    std::fs::write(root.join("file"), "x").unwrap();
    symlink(root.join("folder"), root.join("to-folder")).unwrap();
    symlink(root.join("file"), root.join("to-file")).unwrap();
    let at = |name: &str| root.join(name).display().to_string();
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        format!("{}/", at("to-folder")): {},
        at("to-file"): {},
        at("to-file-as-folder") + "/": {},
        at("missing"): {},
    }))]);
    assert!(said.is_empty(), "{said:?}");
    assert_eq!(users(&links).len(), 4, "a link missing at start is kept");
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        at("to-folder"): {},
        format!("{}/", at("to-file")): {},
    }))]);
    assert!(users(&links).is_empty(), "{links:?}");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|s| s.contains("to-folder") && s.contains("is a folder")), "{said:?}");
    assert!(said.iter().any(|s| s.contains("to-file") && s.contains("is no folder")), "{said:?}");
}

#[test]
fn the_shared_loader_keeps_each_entry_s_written_kind_and_refuses_a_per_window_root() {
    // mitp's loader drops the trailing `/`: the kind as written is kept, a missing target's too
    let (links, said) = load(&[tier(config_tiers::TIER_GLOBAL_LOCAL, json!({
        "/a/folder": { "target": "/missing/folder/" },
        "/a/file": { "target": "/missing/file" },
        "/a/path-only/": {},
        "$/x": {},
    }))]);
    let kind = |at: &str| users(&links).iter().find(|l| l.path == Path::new(at)).map(|l| l.folder);
    assert_eq!((kind("/a/folder"), kind("/a/file"), kind("/a/path-only")), (Some(true), Some(false), Some(true)));
    // a path-only entry's path must expand the same in every window
    assert!(said.iter().any(|s| s.contains("$/x") && s.contains("path-only entry may not use it")), "{said:?}");
}

/// a folder `real/` holding `a.md`, a link `link` to it, and a path-only entry for the link
fn path_only_link(root: &Path) -> (PathBuf, Links) {
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/a.md"), "x").unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    let link = Link { path: root.join("link"), target: None, within: false, folder: true, secret: false, own: false };
    (root.join("link"), Links { entries: vec![link] })
}

#[test]
fn a_path_only_entry_under_a_write_allow_warns_naming_the_rule_and_still_counts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (at, links) = path_only_link(&root);
    let said = write_check(&links, &[write_rule("files-write", &root)]);
    assert_eq!(said.len(), 1, "{said:?}");
    let rule = format!("files-write rule for {}", root.display());
    // (the home folder written as `~`)
    let line = format!("\"{}\" = {{ target = \"{}/\" }}", tilde(&at), tilde(&root.join("real")));
    for part in [rule.as_str(), tilde(&at).as_str(), line.as_str()] {
        assert!(said[0].contains(part), "{part}: {}", said[0]);
    }
    // a read allow, or a write allow beside it, says nothing; and a target-form entry is never judged
    assert!(write_check(&links, &[write_rule("files-read", &root), write_rule("files-write", &root.join("real"))]).is_empty());
    let target_form = Links { entries: vec![Link { target: Some(root.join("real")), ..links.entries[0].clone() }] };
    assert!(write_check(&target_form, &[write_rule("files-write", &root)]).is_empty());
}

#[test]
fn the_walk_follows_a_path_only_link_only_while_fenced_links_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (at, links) = path_only_link(&root);
    let file = at.join("a.md");
    let both = [microprotocol_sandbox::links::TOOLBOX_FEATURE_PATH_ONLY_LINKS, TOOLBOX_FEATURE_SELF_LOADED_LINKS];
    // a toolbox lacking either feature: not followed, and start-up says so, with the line that works today
    for listed in [&[][..], &both[..1], &both[1..]] {
        let listed: Vec<String> = listed.iter().map(|s| s.to_string()).collect();
        let verdict = path_only_verdict(&links, &listed);
        assert!(!verdict.follow, "{listed:?}");
        let notice = verdict.notice.expect("a notice");
        for part in ["path-only-links", "self-loaded-links", tilde(&at).as_str(), "target = "] {
            assert!(notice.contains(part), "{part}: {notice}");
        }
    }
    assert!(microprotocol_util::nofollow::read_file(&file, &links.walked()).is_err());
    assert!(!links.declares(&at));
    // the hint for it is the target form meanwhile
    assert!(hint_for(&at, &[]).unwrap().contains("target = "));
    // without FXMacroscope it is refused, and start-up says so, with the line that works
    let alone = alone_notice(&links).expect("a notice");
    assert!(alone.contains("without FXMacroscope") && alone.contains("target = "), "{alone}");
    assert_eq!(self_fenced(&links), Vec::<String>::new());
    // with both, this process fences it, and `hello` names it; the walk still waits for `fenced_links`
    let listed: Vec<String> = both.iter().map(|s| s.to_string()).collect();
    assert_eq!(path_only_verdict(&links, &listed), LinkVerdict { follow: true, notice: None });
    toolbox_fences_path_only();
    let named = at.to_string_lossy().into_owned();
    assert_eq!(self_fenced(&links), vec![named.clone()]);
    assert!(microprotocol_util::nofollow::read_file(&file, &links.walked()).is_err());
    assert!(!links.declares(&at));
    assert!(links.to_wire(true, true).iter().all(|w| w.path != named));
    // a `harness` line naming another path changes nothing; one naming it, and it is followed, wherever it leads
    set_fenced(&links, &["/elsewhere".to_string()]);
    assert!(!links.declares(&at));
    set_fenced(&links, std::slice::from_ref(&named));
    assert_eq!(microprotocol_util::nofollow::read_file(&file, &links.walked()).unwrap(), b"x");
    assert!(links.declares(&at));
    // and `--links` carries it, as a path-only entry, but only to a toolbox that reports `path-only-links`
    let wire = links.to_wire(true, true);
    let entry = wire.iter().find(|w| w.path == named).expect("fenced, so sent");
    assert_eq!((entry.target.as_deref(), entry.within.as_deref()), (None, None));
    assert!(links.to_wire(true, false).iter().all(|w| w.path != named));
    std::fs::create_dir(root.join("other")).unwrap();
    std::fs::remove_file(&at).unwrap();
    symlink(root.join("other"), &at).unwrap();
    assert!(links.declares(&at));
    // the hint is then the path-only line, unless a write allow could cover the link
    assert_eq!(hint_for(&at, &[]).unwrap(), format!("\"{}/\" = {{}}", tilde(&at)));
    assert!(hint_for(&at, &[write_rule("files-write", &root)]).unwrap().contains("target = "));
    // a later line without the field: refused again
    set_fenced(&links, &[]);
    assert!(!links.declares(&at));
    assert!(microprotocol_util::nofollow::read_file(&file, &links.walked()).is_err());
    // no path-only entry: nothing to say
    assert_eq!(path_only_verdict(&Links::default(), &[]), LinkVerdict { follow: true, notice: None });
    assert_eq!(alone_notice(&Links::default()), None);
}

#[test]
fn a_write_allow_that_could_cover_last_known_goods_folder_is_warned_of() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let said = install_write_check(&home, &[write_rule("files-write", &home.join(".local"))]).expect("a warning");
    assert!(said.contains("last known good"), "{said}");
    assert!(said.contains("~/.local/share/fx-agents") || said.contains(".local/share/fx-agents"), "{said}");
    // a read allow, and a write allow somewhere else, say nothing
    assert_eq!(install_write_check(&home, &[write_rule("files-read", &home), write_rule("files-write", &home.join("work"))]), None);
}

#[test]
fn a_write_allow_below_last_known_goods_folder_is_warned_of() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let tier1 = home.join(".local/share/fx-agents/last-known-good/defaults/microspace.toml");
    let said = install_write_check(&home, &[write_rule("files-write", &tier1)]).expect("a warning");
    assert!(said.contains("last known good"), "{said}");
    // a read allow there says nothing
    assert_eq!(install_write_check(&home, &[write_rule("files-read", &tier1)]), None);
}
