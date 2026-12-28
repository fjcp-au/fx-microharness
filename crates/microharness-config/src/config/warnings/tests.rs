//! The start-up semantic warnings (symlinked, dead and bare-directory rule
//! paths, env overrides, writable curated-script directories, a higher tier's
//! wildcard shadowing tier 1's denies).

use crate::config::tests::TierWrite;
use std::path::PathBuf;

use microprotocol_sandbox::policy::{SandboxEnvEntry, SandboxRule};
use serde_json::json;

use super::*;
use crate::config::tests::{fatal, micro, symlink, write};

fn rule(action: &str, op: &str, path: &str) -> SandboxRule {
    SandboxRule::new(action, op).with_path(path)
}

fn with(mut r: SandboxRule, f: impl FnOnce(&mut SandboxRule)) -> SandboxRule {
    f(&mut r);
    r
}

/// (op, path, source) of each symlink warning
fn symlinks(rules: &[SandboxRule]) -> Vec<(String, String, String)> {
    symlink_warnings(rules).ok().unwrap().into_iter().map(|w| (w.op, w.path, w.source)).collect()
}

fn dead(rules: &[SandboxRule]) -> Vec<(String, String)> {
    dead_path_warnings(rules).ok().unwrap().into_iter().map(|w| (w.path, w.source)).collect()
}

fn bare(rules: &[SandboxRule]) -> Vec<(String, String, String)> {
    bare_dir_warnings(rules).into_iter().map(|w| (w.op, w.path, w.source)).collect()
}

fn s3(a: &str, b: &str, c: &str) -> (String, String, String) {
    (a.into(), b.into(), c.into())
}

fn parameterless() -> Vec<Vec<SandboxRule>> {
    vec![vec![SandboxRule::new("deny", "network")], vec![SandboxRule::new("deny", "*")]]
}

// --- _symlink_warnings --------------------------------------------------------------

#[test]
fn test_symlink_warning_for_dir_rule() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    assert_eq!(symlinks(&[rule("allow", "files-read", "link/")]), [s3("files-read", "link/", "global")]);
}

#[test]
fn test_symlink_warning_for_node_rule() {
    let m = micro();
    write(&m.root.join("real.txt"), "x\n");
    symlink(&m.root.join("real.txt"), &m.root.join("link.txt"));
    assert_eq!(symlinks(&[rule("allow", "files-read", "link.txt")]), [s3("files-read", "link.txt", "global")]);
}

#[test]
fn a_write_allow_or_unix_sockets_rule_with_the_default_symlink_is_judged_by_the_load_not_here() {
    // `toolbox::load` leaves out one a command could have planted a link in; one still here has no such link, whatever
    // links lie above it (`/var` -> `/private/var`), and this warning, which sees every link in a path, stays out
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    let guarded = [rule("allow", "files-write", "link/"), rule("allow", "files-*", "link/"), rule("allow", "unix-sockets", "link/")];
    assert!(symlinks(&guarded).is_empty());
    // a read allow and a deny are not the load's to judge, and still warn
    let others = [rule("allow", "files-read", "link/"), rule("deny", "files-write", "link/")];
    assert_eq!(symlinks(&others).len(), 2);
    // `critical` is the user's own demand that no link lies anywhere in the path, and still is
    let critical = with(rule("allow", "files-write", "link/"), |r| r.symlink = "critical".into());
    assert!(symlink_warnings(&[critical]).is_err());
}

#[test]
fn test_symlink_warning_for_symlinked_intermediate_directory() {
    let m = micro();
    std::fs::create_dir(m.root.join("realdir")).unwrap();
    symlink(&m.root.join("realdir"), &m.root.join("linkdir"));
    assert_eq!(symlinks(&[rule("allow", "files-read", "linkdir/real.txt")]), [s3("files-read", "linkdir/real.txt", "global")]);
}

#[test]
fn test_no_symlink_warning_for_real_paths() {
    let m = micro();
    write(&m.root.join("sub/f.txt"), "x\n");
    let rules = vec![rule("allow", "files-read", "sub/"), rule("allow", "files-read", "sub/f.txt"),
                     rule("allow", "files-read", "sub/../sub/f.txt"), SandboxRule::new("allow", "network").with_host("*", None),
                     SandboxRule::new("deny", "*")];
    assert!(symlinks(&rules).is_empty());
}

#[test]
fn test_no_symlink_warning_for_phantom_paths() {
    let m = micro();
    assert!(symlinks(&[rule("allow", "files-read", &format!("{}/missing-dir/", m.root.display()))]).is_empty());
}

#[test]
fn test_symlink_warning_for_dangling_symlink() {
    let m = micro();
    symlink(&m.root.join("nowhere"), &m.root.join("link"));
    assert_eq!(symlinks(&[rule("allow", "files-read", "link/")]), [s3("files-read", "link/", "global")]);
}

#[test]
fn test_symlink_policy_ok_suppresses_the_warning() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    assert!(symlinks(&[with(rule("allow", "files-read", "link/"), |r| r.symlink = "ok".into())]).is_empty());
}

#[test]
fn test_symlink_policy_critical_exits_the_harness() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    let msg = fatal(symlink_warnings(&[with(rule("allow", "files-read", "link/"), |r| r.symlink = "critical".into())]));
    assert!(msg.contains(&format!("'link/' -> {}/real", m.root.display())), "{msg}");
}

#[test]
fn test_symlink_policy_critical_names_the_microspace_file() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    let r = with(rule("allow", "files-read", "link/"), |r| {
        r.symlink = "critical".into();
        r.source = "microspace".into();
    });
    assert!(fatal(symlink_warnings(&[r])).contains("in the microspace's .microspace/config.toml"));
}

#[test]
fn test_symlink_policy_critical_passes_unresolved_paths_through() {
    let m = micro();
    std::fs::create_dir(m.root.join("sub")).unwrap();
    let rules = vec![with(rule("allow", "files-read", "sub/"), |r| r.symlink = "critical".into()),
                     with(rule("allow", "files-read", &format!("{}/sub/", m.root.display())), |r| r.symlink = "critical".into())];
    assert!(symlinks(&rules).is_empty());
}

#[test]
fn test_symlink_policy_critical_is_not_mollified_by_ok_elsewhere() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    let rules = vec![with(rule("allow", "files-read", "real/"), |r| r.symlink = "ok".into()),
                     with(rule("allow", "files-read", "link/"), |r| r.symlink = "critical".into())];
    assert!(fatal(symlink_warnings(&rules)).contains("resolves elsewhere"));
}

#[test]
fn test_no_symlink_warning_for_relative_rules_without_symlinks() {
    let _m = micro();
    assert!(symlinks(&[rule("allow", "files-read", "sub/")]).is_empty());
}

#[test]
fn test_symlink_warning_skips_parameterless_ops() {
    for rules in parameterless() {
        assert!(symlinks(&rules).is_empty());
    }
    // a path of "*" is no path either
    assert!(symlinks(&[rule("allow", "files-read", "*")]).is_empty());
}

// --- _dead_path_warnings --------------------------------------------------------------

#[test]
fn test_dead_path_warning_for_phantom_paths() {
    let m = micro();
    let ms = m.root.display();
    let rules = vec![rule("allow", "files-read", &format!("{ms}/missing-dir/")), rule("allow", "files-write", &format!("{ms}/retired-file.txt"))];
    assert_eq!(dead(&rules), [(format!("{ms}/missing-dir/"), "global".into()), (format!("{ms}/retired-file.txt"), "global".into())]);
}

#[test]
fn test_no_dead_path_warning_for_existing_paths() {
    let m = micro();
    // ~ must resolve somewhere that exists: the fixture's HOME
    std::fs::create_dir_all(m.env.home().join("Development/fx-microharness")).unwrap();
    write(&m.root.join("sub/f.txt"), "x\n");
    let ms = m.root.display();
    let rules = vec![rule("allow", "files-read", &format!("{ms}/sub/")), rule("allow", "files-write", &format!("{ms}/sub/f.txt")),
                     rule("allow", "files-read", "~/Development/fx-microharness/"),
                     SandboxRule::new("allow", "network").with_host("*", None), SandboxRule::new("deny", "*")];
    assert!(dead(&rules).is_empty());
}

#[test]
fn test_no_dead_path_warning_for_dangling_symlink() {
    let m = micro();
    symlink(&m.root.join("nowhere"), &m.root.join("link"));
    assert!(dead(&[rule("allow", "files-read", &format!("{}/link/", m.root.display()))]).is_empty());
}

#[test]
fn test_dead_path_warning_skips_parameterless_ops() {
    for rules in parameterless() {
        assert!(dead(&rules).is_empty());
    }
}

#[test]
fn test_missing_policy_ok_suppresses_the_warning() {
    let m = micro();
    let r = with(rule("allow", "files-read", &format!("{}/missing-dir/", m.root.display())), |r| r.missing = "ok".into());
    assert!(dead(&[r]).is_empty());
}

#[test]
fn test_missing_policy_critical_exits_the_harness() {
    let m = micro();
    let r = with(rule("allow", "files-read", &format!("{}/missing-dir/", m.root.display())), |r| r.missing = "critical".into());
    let msg = fatal(dead_path_warnings(&[r]));
    assert!(msg.contains("matches nothing") && msg.contains("(-> "), "{msg}");
}

#[test]
fn test_missing_policy_critical_names_the_microspace_file() {
    let m = micro();
    let r = with(rule("allow", "files-read", &format!("{}/missing-dir/", m.root.display())), |r| {
        r.missing = "critical".into();
        r.source = "microspace".into();
    });
    assert!(fatal(dead_path_warnings(&[r])).contains("in the microspace's .microspace/config.toml"));
}

#[test]
fn test_missing_policy_critical_passes_live_paths_through() {
    let m = micro();
    std::fs::create_dir(m.root.join("sub")).unwrap();
    let r = with(rule("allow", "files-read", &format!("{}/sub/", m.root.display())), |r| r.missing = "critical".into());
    assert!(dead(&[r]).is_empty());
}

#[test]
fn test_warnings_carry_their_rule_source() {
    let m = micro();
    let ms = m.root.display();
    let rules = vec![rule("allow", "files-read", &format!("{ms}/missing/")),
                     with(rule("allow", "files-read", &format!("{ms}/missing-too/")), |r| r.source = "microspace".into())];
    assert_eq!(dead(&rules).into_iter().map(|(_, s)| s).collect::<Vec<_>>(), ["global", "microspace"]);
    assert!(symlinks(&rules).is_empty()); // phantom paths resolve to themselves
}

// --- _bare_dir_warnings --------------------------------------------------------------------

#[test]
fn test_bare_dir_warning_for_existing_directory_without_slash() {
    let m = micro();
    std::fs::create_dir(m.root.join("sub")).unwrap();
    let path = format!("{}/sub", m.root.display());
    assert_eq!(bare(&[rule("allow", "files-write", &path)]), [s3("files-write", &path, "global")]);
}

#[test]
fn test_no_bare_dir_warning_for_slash_or_file_or_missing() {
    let m = micro();
    std::fs::create_dir(m.root.join("sub")).unwrap();
    write(&m.root.join("f.txt"), "x\n");
    let ms = m.root.display();
    let rules = vec![rule("allow", "files-write", &format!("{ms}/sub/")), rule("allow", "files-write", &format!("{ms}/f.txt")),
                     rule("allow", "files-write", &format!("{ms}/later-dir"))];
    assert!(bare(&rules).is_empty());
}

#[test]
fn test_bare_dir_warning_carries_the_source() {
    let m = micro();
    std::fs::create_dir(m.root.join("sub")).unwrap();
    let path = format!("{}/sub", m.root.display());
    let r = with(rule("allow", "files-read", &path), |r| r.source = "microspace".into());
    assert_eq!(bare(&[r]), [s3("files-read", &path, "microspace")]);
}

#[test]
fn test_bare_dir_warning_skips_parameterless_ops() {
    for rules in parameterless() {
        assert!(bare(&rules).is_empty());
    }
}

// --- root_node_warnings --------------------------------------------------------------------

fn root(rules: &[SandboxRule]) -> Vec<(String, String, String)> {
    root_node_warnings(rules).into_iter().map(|w| (w.op, w.path, w.source)).collect()
}

#[test]
fn test_root_node_warning_for_a_root_rule() {
    let r = with(rule("allow", "files-read", "/"), |r| r.source = "microspace".into());
    assert_eq!(root(&[r, rule("deny", "files-write", "/")]),
               [s3("files-read", "/", "microspace"), s3("files-write", "/", "global")]);
}

#[test]
fn test_no_root_node_warning_for_star_or_other_paths() {
    let m = micro();
    let rules = vec![rule("allow", "files-read", "*"), rule("allow", "files-read", &format!("{}/", m.root.display())),
                     rule("allow", "files-read", "/tmp/")];
    assert!(root(&rules).is_empty());
    for rules in parameterless() {
        assert!(root(&rules).is_empty());
    }
}

#[test]
fn test_a_root_rule_covers_the_root_node_alone() {
    assert!(rule_covers(&rule("allow", "files-write", "/"), Path::new("/")));
    assert!(!rule_covers(&rule("allow", "files-write", "/"), Path::new("/tmp/x")));
    assert!(rule_covers(&rule("allow", "files-write", "*"), Path::new("/tmp/x")));
}

// --- _override_warnings ([toolbox.env] clobbering the outside environment) ----------------
//
// A probe variable of its own, not PATH, keeps the in-process
// tests from changing the PATH concurrently spawned children inherit.

const PROBE: &str = "MICA_PY_TEST_OVERRIDE_PROBE";
const UNSET: &str = "MICA_PY_TEST_NEVER_SET_PROBE";

fn env_entry(value: &str, policy: &str, source: &str) -> SandboxEnvEntry {
    SandboxEnvEntry { value: value.into(), override_policy: policy.into(), kind: "text".into(), source: source.into() }
}

#[test]
fn test_override_warnings_reports_host_clobbers() {
    let _m = micro();
    std::env::set_var(PROBE, "/usr/bin:/bin");
    std::env::remove_var(UNSET);
    let env = vec![(UNSET.to_string(), env_entry("/tmp/uv-cache", "warn", "global")), (PROBE.to_string(), env_entry("/opt/bin", "warn", "global"))];
    let got: Vec<(String, String, String)> = override_warnings(&env).ok().unwrap().into_iter().map(|w| (w.key, w.host_value, w.source)).collect();
    std::env::remove_var(PROBE);
    assert_eq!(got, [s3(PROBE, "/usr/bin:/bin", "global")]);
}

#[test]
fn test_override_policy_ok_suppresses_the_warning() {
    let _m = micro();
    std::env::set_var(PROBE, "/usr/bin:/bin");
    let n = override_warnings(&vec![(PROBE.to_string(), env_entry("/opt/bin", "ok", "global"))]).ok().unwrap().len();
    std::env::remove_var(PROBE);
    assert_eq!(n, 0);
}

#[test]
fn test_override_policy_critical_exits_the_harness() {
    let _m = micro();
    std::env::set_var(PROBE, "/usr/bin:/bin");
    let msg = fatal(override_warnings(&vec![(PROBE.to_string(), env_entry("/opt/bin", "critical", "global"))]));
    std::env::remove_var(PROBE);
    assert!(msg.contains("overrides the environment's"), "{msg}");
    assert!(msg.starts_with(&format!("error: {PROBE} = '/opt/bin' in [toolbox.env] in ")), "{msg}");
    assert!(msg.ends_with(&format!("{PROBE}='/usr/bin:/bin' (override = \"critical\")")), "{msg}");
}

#[test]
fn a_secret_override_never_shows_either_value() {
    let _m = micro();
    let key = "MICA_PY_TEST_OVERRIDE_TOKEN";
    std::env::set_var(key, "host-secret");
    let msg = fatal(override_warnings(&vec![(key.to_string(), env_entry("row-secret", "critical", "global"))]));
    std::env::remove_var(key);
    assert!(msg.contains(key) && msg.contains("(hidden)"), "{msg}");
    assert!(!msg.contains("host-secret") && !msg.contains("row-secret"), "{msg}");
    // the warning's text (startup and --check) hides it the same way, as it does a URL with credentials
    assert_eq!(shown_value(key, "host-secret"), "(hidden)");
    assert_eq!(shown_value("INDEX_URL", "https://u:p@host/"), "(hidden)");
    assert_eq!(shown_value(PROBE, "/usr/bin"), "'/usr/bin'");
}

#[test]
fn test_override_policy_critical_names_the_microspace_file() {
    let _m = micro();
    std::env::set_var(PROBE, "/usr/bin:/bin");
    let msg = fatal(override_warnings(&vec![(PROBE.to_string(), env_entry("/opt/bin", "critical", "microspace"))]));
    std::env::remove_var(PROBE);
    assert!(msg.contains("in the microspace's .microspace/config.toml"));
}

#[test]
fn test_override_warning_skips_unset_host_vars() {
    let _m = micro();
    std::env::remove_var(UNSET);
    assert!(override_warnings(&vec![(UNSET.to_string(), env_entry("/w/uv", "warn", "global"))]).ok().unwrap().is_empty());
}

#[test]
fn test_override_warning_skips_restatements() {
    let _m = micro();
    std::env::set_var(PROBE, "/usr/bin:/bin");
    let mut counts = Vec::new();
    for policy in ["warn", "critical"] {
        counts.push(override_warnings(&vec![(PROBE.to_string(), env_entry("/usr/bin:/bin", policy, "global"))]).ok().unwrap().len());
    }
    std::env::remove_var(PROBE);
    assert_eq!(counts, [0, 0]);
}

#[test]
fn override_warnings_reach_the_frozen_config() {
    let m = micro();
    std::env::set_var(PROBE, "host");
    m.env.write_tier("ms/.microspace/config.toml", &format!("[toolbox.env]\n{PROBE} = \"cfg\"\n[inference]\nallowed-providers = \"all\"\n"));
    let loaded = m.reload();
    let got: Vec<(String, String, String)> = crate::config::cfg().warnings.overrides.iter()
        .map(|w| (w.key.clone(), w.host_value.clone(), w.source.clone())).collect();
    m.env.write_tier("ms/.microspace/config.toml", &format!("[toolbox.env]\n{PROBE} = {{ text = \"cfg\", override = \"critical\" }}\n\
                                                            [inference]\nallowed-providers = \"all\"\n"));
    let refused = m.reload();
    std::env::remove_var(PROBE);
    loaded.unwrap();
    assert_eq!(got, [s3(PROBE, "host", "microspace")]);
    assert!(fatal(refused).contains("(override = \"critical\")"));
}

// --- _rule_covers / _trusted_script_dirs_writable --------------------------------------------

#[test]
fn test_rule_covers_paths() {
    let m = micro();
    let ms = m.root.clone();
    let star = rule("allow", "files-write", "*");
    let everything = SandboxRule::new("allow", "*");
    let node = rule("allow", "files-write", &ms.join("tmp").display().to_string());
    let subtree = rule("allow", "files-write", &format!("{}/", ms.join("tmp").display()));
    assert!(rule_covers(&star, &ms.join("anywhere")));
    assert!(rule_covers(&everything, &ms.join("anywhere")));
    assert!(!rule_covers(&node, &ms.join("tmp/child")));
    assert!(rule_covers(&node, &ms.join("tmp")));
    assert!(rule_covers(&subtree, &ms.join("tmp/child")));
    assert!(rule_covers(&subtree, &ms.join("tmp"))); // the directory itself
    assert!(!rule_covers(&subtree, &ms.join("tmpfoo")));
}

fn writable(raw: serde_json::Value, source: &str, dotdir: &std::path::Path) -> Vec<(PathBuf, String, String)> {
    let rules = microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), source, None).unwrap();
    trusted_script_dirs_writable(&rules, dotdir)
}

#[test]
fn test_trusted_script_writable_detects_broad_microspace_grant() {
    let m = micro();
    assert!(!writable(json!([{"action": "allow", "op": "files-write", "path": format!("{}/", m.root.display())}]), "microspace",
                      &m.dotdir()).is_empty());
}

#[test]
fn test_trusted_script_writable_honors_deny_ahead_of_allow() {
    let m = micro();
    let ms = m.root.display();
    assert!(writable(json!([{"action": "deny", "op": "files-write", "path": format!("{ms}/.microspace/")},
                            {"action": "allow", "op": "files-write", "path": format!("{ms}/")}]), "global", &m.dotdir()).is_empty());
}

#[test]
fn test_trusted_script_writable_detects_op_star_default_allow() {
    let m = micro();
    let found = writable(json!([{"action": "allow", "op": "*"}]), "microspace", &m.dotdir());
    assert!(found.contains(&(m.dotdir().join("safe-scripts"), "microspace".into(), "safe".into())));
}

#[test]
fn test_trusted_script_writable_detects_a_single_script_grant() {
    let m = micro();
    let script = m.dotdir().join("safe-scripts/check-code.py");
    let found = writable(json!([{"action": "allow", "op": "files-write", "path": script.display().to_string(), "missing": "ok"}]),
                         "microspace", &m.dotdir());
    assert_eq!(found, [(m.dotdir().join("safe-scripts"), "microspace".to_string(), "safe".to_string())]);
}

#[test]
fn test_trusted_script_writable_single_script_grant_behind_a_deny() {
    let m = micro();
    let dotdir = m.dotdir();
    assert!(writable(json!([{"action": "deny", "op": "files-write", "path": format!("{}/", dotdir.display())},
                            {"action": "allow", "op": "files-write", "path": dotdir.join("safe-scripts/x.py").display().to_string(),
                             "missing": "ok"}]), "global", &dotdir).is_empty());
}

#[test]
fn test_trusted_script_writable_reports_the_trust_class() {
    let m = micro();
    let found = writable(json!([{"action": "allow", "op": "*"}]), "microspace", &m.dotdir());
    let class = |d: PathBuf| found.iter().find(|(dir, _, _)| *dir == d).map(|(_, _, t)| t.clone());
    assert_eq!(class(m.dotdir().join("safe-scripts")).as_deref(), Some("safe"));
    assert_eq!(class(m.dotdir().join("unsafe-scripts")).as_deref(), Some("unsafe"));
    assert_eq!(class(m.dotdir().join("reported-scripts")).as_deref(), Some("reported"));
    // each tier's .local sibling is checked too, with its tier's class
    assert_eq!(class(m.dotdir().join("safe-scripts.local")).as_deref(), Some("safe"));
    assert_eq!(class(m.dotdir().join("unsafe-scripts.local")).as_deref(), Some("unsafe"));
    assert_eq!(class(m.dotdir().join("reported-scripts.local")).as_deref(), Some("reported"));
    // the global dotdir is reached too, labelled as such
    assert!(found.iter().any(|(d, s, _)| *d == crate::config::config_dir().join("safe-scripts") && s == "global"));
    assert!(found.iter().any(|(d, s, t)| *d == crate::config::config_dir().join("reported-scripts.local") && s == "global" && t == "reported"));
}

#[test]
fn trusted_script_writable_ignores_non_write_and_deny_rules() {
    let m = micro();
    let ms = m.root.display();
    // a read grant and a denied single-file grant expose nothing
    assert!(writable(json!([{"action": "allow", "op": "files-read", "path": format!("{ms}/")},
                            {"action": "deny", "op": "files-write", "path": m.dotdir().join("safe-scripts/x.py").display().to_string(),
                             "missing": "ok"}]), "global", &m.dotdir()).is_empty());
}

// --- unit cases ------------------------------------------------------------

#[test]
fn script_dir_writability() {
    let dir = tempfile::tempdir().unwrap();
    let dotdir = dir.path().join(".microspace");
    std::fs::create_dir_all(dotdir.join("safe-scripts")).unwrap();
    let ms = format!("{}/", dir.path().display());
    let open = vec![rule("allow", "files-write", &ms)];
    let found = trusted_script_dirs_writable(&open, &dotdir);
    assert!(found.iter().any(|(d, s, t)| d.ends_with("safe-scripts") && s == "microspace" && t == "safe"));
    let guarded = vec![rule("deny", "files-write", &format!("{}/", dotdir.display())), rule("allow", "files-write", &ms)];
    assert!(trusted_script_dirs_writable(&guarded, &dotdir).iter().all(|(_, s, _)| s != "microspace"));
}

#[test]
fn git_dir_writability() {
    let dir = tempfile::tempdir().unwrap();
    let ms = dir.path().to_path_buf();
    let root = format!("{}/", ms.display());
    let open = vec![rule("allow", "files-*", &root)];
    assert_eq!(git_dir_writable(&open, &ms), None, "not a repo: nothing to warn about");
    std::fs::create_dir_all(ms.join(".git/hooks")).unwrap();
    assert_eq!(git_dir_writable(&open, &ms), Some(ms.join(".git")));
    assert!(git_dir_writable(&[SandboxRule::new("allow", "*")], &ms).is_some(), "op * with no path covers all");
    let guarded = vec![rule("deny", "files-write", &format!("{root}.git/")), rule("allow", "files-*", &root)];
    assert_eq!(git_dir_writable(&guarded, &ms), None);
    let allowlist = vec![rule("allow", "files-*", &format!("{root}src/")), rule("allow", "files-read", &root),
                         rule("deny", "files-write", &root)];
    assert_eq!(git_dir_writable(&allowlist, &ms), None);
    let just_hooks = vec![rule("allow", "files-write", &format!("{root}.git/hooks/"))];
    assert!(git_dir_writable(&just_hooks, &ms).is_some());
    let just_config = vec![rule("allow", "files-write", &format!("{root}.git/config"))];
    assert!(git_dir_writable(&just_config, &ms).is_some());
    // `/` is the root node alone, so neither denies nor grants the repo
    let root_deny = vec![rule("deny", "files-write", "/"), rule("allow", "files-*", &root)];
    assert!(git_dir_writable(&root_deny, &ms).is_some());
    assert_eq!(git_dir_writable(&[rule("allow", "files-write", "/")], &ms), None);
}

#[test]
fn path_warnings() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display().to_string();
    let rules = vec![rule("allow", "files-read", &d), rule("allow", "files-read", &format!("{d}/missing"))];
    assert_eq!(bare_dir_warnings(&rules).len(), 1);
    assert_eq!(dead_path_warnings(&rules).ok().unwrap().len(), 1);
    let mut critical = rule("allow", "files-read", &format!("{d}/missing"));
    critical.missing = "critical".into();
    assert!(dead_path_warnings(&[critical]).is_err());
}

// --- a higher tier's file wildcard shadowing tier 1's denies

fn from(source: &str, r: SandboxRule) -> SandboxRule {
    with(r, |r| r.source = source.into())
}

/// tier 1's credential denies and its closing read wildcard, as the shipped defaults have them
fn tier1() -> Vec<SandboxRule> {
    vec![from("global", rule("deny", "files-*", "~/.ssh/")), from("global", rule("deny", "files-*", "~/.config/gh/")),
         from("global", rule("deny", "files-write", "$/")), from("global", rule("allow", "files-read", "*"))]
}

fn shadows(higher: Vec<SandboxRule>) -> Vec<(String, String, Vec<String>)> {
    let dotdir = PathBuf::from("/ms/.microspace");
    let rules: Vec<SandboxRule> = higher.into_iter().chain(tier1()).collect();
    shadowing_wildcards(&rules, &dotdir).into_iter().map(|w| (w.rule, w.file.display().to_string(), w.shadowed)).collect()
}

#[test]
fn a_wildcard_in_any_higher_tier_that_shadows_tier_1_denies_warns() {
    let _m = micro();
    let ssh_gh = vec!["~/.ssh/".to_string(), "~/.config/gh/".to_string()];
    for (source, file) in [("global-local", microprotocol_sandbox::config_tiers::global_local_config_file().display().to_string()),
                           ("microspace", "/ms/.microspace/config.toml".into()),
                           ("local", "/ms/.microspace/config.local.toml".into())] {
        assert_eq!(shadows(vec![from(source, rule("allow", "files-read", "*"))]),
                   vec![("allow files-read *".to_string(), file, ssh_gh.clone())], "{source}");
    }
    // a write wildcard also shadows the write deny of $/; op = "*" governs both verbs
    let all = vec!["~/.ssh/".to_string(), "~/.config/gh/".to_string(), "$/".to_string()];
    assert_eq!(shadows(vec![from("local", rule("allow", "files-*", "*"))])[0].2, all);
    assert_eq!(shadows(vec![from("local", SandboxRule::new("allow", "*"))])[0].0, "allow * *");
}

#[test]
fn what_cannot_open_a_denied_path_stays_quiet() {
    let _m = micro();
    // tier 1's own wildcard; a path rule; a deny wildcard (it only closes more)
    assert!(shadows(vec![]).is_empty());
    assert!(shadows(vec![from("microspace", rule("allow", "files-read", "/tmp/"))]).is_empty());
    assert!(shadows(vec![from("microspace", rule("deny", "files-read", "*"))]).is_empty());
    // a verb tier 1 has no deny of
    let dotdir = PathBuf::from("/ms/.microspace");
    let rules = vec![from("microspace", rule("allow", "files-read", "*")), from("global", rule("deny", "files-write", "/etc/"))];
    assert!(shadowing_wildcards(&rules, &dotdir).is_empty());
    // a second wildcard of a verb the first already decided
    let quiet = shadows(vec![from("local", rule("deny", "files-read", "*")), from("microspace", rule("allow", "files-read", "*"))]);
    assert!(quiet.is_empty(), "{quiet:?}");
}



#[test]
fn a_file_is_writable_by_the_first_write_rule_that_covers_it_when_that_rule_allows() {
    let dir = tempfile::tempdir().unwrap();
    let real = microprotocol_util::realpath(dir.path());
    let file = real.join("config.local.toml");
    let root = format!("{}/", real.display());
    let found = writable_by(&[rule("allow", "files-write", &root)], &file).expect("an allow covers it");
    assert!(found.starts_with("allow files-write "), "{found}");
    assert_eq!(writable_by(&[rule("deny", "files-write", &root), rule("allow", "files-write", &root)], &file), None);
    assert_eq!(writable_by(&[rule("allow", "files-read", &root)], &file), None, "a read allow writes nothing");
}

// --- the writable checks of the OK files, servers and foreign dotdirs --------------------------

fn server(name: &str, defined_in: &str) -> microprotocol_sandbox::mcp_config::McpServer {
    use microprotocol_sandbox::mcp_config::{McpServer, McpTransport};
    use microprotocol_util::mcp_policy::{Approval, Trust};
    McpServer {
        name: name.into(), enabled: true, trust: Trust::Sandbox, approval: Approval::Never, tools: None, always: false, defer: false,
        transport: McpTransport::Stdio { command: "x".into(), args: vec![], cwd: None, env: Default::default(), env_from: Default::default() },
        rules: vec![], defined_in: defined_in.into(), oauth: None,
    }
}

/// the loaded toolbox, with `rules` for its chain and no head denies
fn toolbox_with(rules: Vec<SandboxRule>) -> Toolbox {
    let mut toolbox = crate::config::cfg().toolbox.clone();
    toolbox.rules = rules;
    toolbox.head_denies = 0;
    toolbox
}

#[test]
fn an_oked_server_whose_defining_file_a_command_could_write_is_refused_by_name() {
    use microprotocol_sandbox::mcp_config::McpLoad;
    let m = micro();
    let dotdir = m.dotdir();
    let mut mcp = McpLoad::default();
    for (name, level) in [("mine", "microspace"), ("users", "global")] {
        mcp.servers.insert(name.into(), server(name, level));
    }
    let folder = format!("{}/", microprotocol_util::realpath(&dotdir).display());
    let open = toolbox_with(vec![rule("allow", "files-write", &folder)]);
    let found = writable_servers(&open, &mcp, &dotdir);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "mine");
    assert!(found[0].1.contains("is OK'd, but a command could rewrite its defining file") && found[0].1.contains("config"), "{found:?}");
    assert_eq!(writable_server_refusals(&open, &mcp, &dotdir), vec![found[0].1.clone()]);
    // no write rule, or a deny first: nothing to refuse (the user's server is the user's own to hold)
    assert!(writable_servers(&toolbox_with(vec![]), &mcp, &dotdir).is_empty());
    assert!(writable_servers(&toolbox_with(vec![rule("deny", "files-write", &folder), rule("allow", "files-write", &folder)]), &mcp, &dotdir).is_empty());
}

#[test]
fn another_microspaces_dotdir_a_command_could_write_is_reported() {
    let m = micro();
    let dotdir = m.dotdir();
    let macrospace = m.root.parent().unwrap().to_path_buf();
    let other = macrospace.join("other");
    std::fs::create_dir_all(other.join(".microspace")).unwrap();
    let real_other = microprotocol_util::realpath(&other);
    // the own microspace is never foreign; another one is, whether its dotdir or its folder is writable
    assert!(foreign_dotdirs_writable(&[], &dotdir).is_empty());
    let own = format!("{}/", microprotocol_util::realpath(&m.root).display());
    assert!(foreign_dotdirs_writable(&[rule("allow", "files-write", &own)], &dotdir).is_empty());
    for path in [real_other.join(".microspace"), real_other.clone()] {
        let found = foreign_dotdirs_writable(&[rule("allow", "files-write", &format!("{}/", path.display()))], &dotdir);
        assert_eq!(found.len(), 1, "{}: {found:?}", path.display());
        assert!(found[0].1.starts_with("allow files-write "), "{found:?}");
    }
}

#[test]
fn a_guarded_file_with_a_writable_folder_above_it_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let real = microprotocol_util::realpath(dir.path());
    // `link` is the config folder as written; the checkout it leads into is the real one
    let (checkout, link) = (real.join("work/checkout/fx"), real.join("config-fx"));
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(checkout.join("microspace.local.toml"), "").unwrap();
    std::os::unix::fs::symlink(&checkout, &link).unwrap();
    let file = link.join("microspace.local.toml");
    let allow = |p: &Path| vec![rule("allow", "files-write", &format!("{}/", p.display()))];
    // a folder above the real file, and one above the link
    for open in [real.join("work"), real.join("work/checkout"), real.clone()] {
        let said = guard_ancestor_refusals(&allow(&open), std::slice::from_ref(&file), None);
        assert_eq!(said.len(), 1, "{}: {said:?}", open.display());
        assert!(said[0].contains("could rename a folder above it"), "{said:?}");
    }
    // nothing writable, a deny first, and a rule beside the folders: nothing to refuse
    assert!(guard_ancestor_refusals(&[], std::slice::from_ref(&file), None).is_empty());
    let beside = real.join("elsewhere");
    assert!(guard_ancestor_refusals(&allow(&beside), std::slice::from_ref(&file), None).is_empty());
    let denied = vec![rule("deny", "files-write", &format!("{}/", real.display())), rule("allow", "files-write", &format!("{}/", real.display()))];
    assert!(guard_ancestor_refusals(&denied, &[file], None).is_empty());
}

#[test]
fn a_guarded_file_that_is_not_there_is_guarded_too() {
    let dir = tempfile::tempdir().unwrap();
    let real = microprotocol_util::realpath(dir.path());
    let allow = |p: &Path| vec![rule("allow", "files-write", &format!("{}/", p.display()))];
    // a file planted by renaming a folder in (`mv z $(macrospace-config)`): the folders above where it would be are judged
    for missing in [real.join("nothing.toml"), real.join("new/deeper/nothing.toml")] {
        let said = guard_ancestor_refusals(&allow(&real), std::slice::from_ref(&missing), None);
        assert_eq!(said.len(), 1, "{}: {said:?}", missing.display());
    }
    // through a link that leads to a folder a command may write, though the file is not there
    let checkout = real.join("work/checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    std::os::unix::fs::symlink(&checkout, real.join("config-fx")).unwrap();
    let said = guard_ancestor_refusals(&allow(&real.join("work")), &[real.join("config-fx/microspace.local.toml")], None);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(guard_ancestor_refusals(&[], &[real.join("nothing.toml")], None).is_empty());
}

#[test]
fn a_microspaces_own_tree_is_not_judged_only_what_is_above_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let real = microprotocol_util::realpath(dir.path());
    let root = real.join("macro/micro");
    let file = root.join(".microspace/config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let allow = |p: &Path| vec![rule("allow", "files-write", &format!("{}/", p.display()))];
    // `$/` (and the dot folder) are the command's to write by design; a folder above the root is not
    assert!(guard_ancestor_refusals(&allow(&root), std::slice::from_ref(&file), Some(&root)).is_empty());
    assert!(guard_ancestor_refusals(&allow(&root.join(".microspace")), std::slice::from_ref(&file), Some(&root)).is_empty());
    for open in [real.join("macro"), real.clone()] {
        assert_eq!(guard_ancestor_refusals(&allow(&open), std::slice::from_ref(&file), Some(&root)).len(), 1, "{}", open.display());
    }
}

#[test]
fn a_pattern_deny_leaves_a_folder_writable_and_a_pattern_allow_covers_it() {
    let dir = tempfile::tempdir().unwrap();
    let real = microprotocol_util::realpath(dir.path());
    let folder = format!("{}/", real.display());
    let with_pattern = |action: &str| {
        let mut r = rule(action, "files-write", &folder);
        r.pattern = Some(r"\.lock$".into());
        r
    };
    // a narrow deny ahead of a broad allow does not make the folder safe: the kernel lets a rename of the folder through
    let rules = vec![with_pattern("deny"), rule("allow", "files-write", &folder)];
    assert!(writable_by(&rules, &real).is_some());
    assert!(writable_by(&rules, &real.join("a.toml")).is_some());
    // an allow with a pattern may let some file be written there
    assert!(writable_by(&[with_pattern("allow")], &real.join("a.toml")).is_some());
    // and a deny with none still decides
    assert!(writable_by(&[rule("deny", "files-write", &folder), rule("allow", "files-write", &folder)], &real).is_none());
}
