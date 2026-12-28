use super::*;

/// a git work tree with a `.microspace/` holding `gitignore` (when given); the dotdir's path
fn repo(gitignore: Option<&str>) -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let ok = Command::new("git").arg("-C").arg(root.path()).args(["init", "-q"]).status().unwrap().success();
    assert!(ok, "git init");
    let dotdir = root.path().join(".microspace");
    std::fs::create_dir(&dotdir).unwrap();
    if let Some(text) = gitignore {
        std::fs::write(dotdir.join(".gitignore"), text).unwrap();
    }
    (root, dotdir)
}

const OLD: &str = "/config.local.toml\n/secrets/\n/claude/\n/MEMORY.local.md\n/rules.local/\n/skills.local/\n";

#[test]
fn the_template_lists_every_line_the_repair_keeps() {
    let template = microharness_config::assets::MICROSPACE_GITIGNORE;
    assert_eq!(missing(template), Vec::<&str>::new());
    for line in LOCAL_LINES {
        assert!(template.lines().any(|l| l == *line), "{line}");
    }
}

#[test]
fn the_missing_lines_are_those_not_listed_in_any_spelling() {
    assert_eq!(missing(OLD), ["/AGENTS.local.md", "/SYSTEM-PROMPT.local.md", "/safe-scripts.local/", "/unsafe-scripts.local/", "/reported-scripts.local/", "/agents/"]);
    assert_eq!(missing("config.local.toml\nAGENTS.local.md\n /MEMORY.local.md \nrules.local\nskills.local/\n"),
               ["/SYSTEM-PROMPT.local.md", "/safe-scripts.local/", "/unsafe-scripts.local/", "/reported-scripts.local/", "/agents/"]);
    assert_eq!(missing(""), LOCAL_LINES);
}

#[test]
fn the_repair_appends_the_missing_lines_and_keeps_the_rest_as_it_was() {
    let (_root, dotdir) = repo(Some(OLD));
    let Repair::Appended(lines) = repair(&dotdir) else { panic!("not repaired") };
    assert_eq!(lines, ["/AGENTS.local.md", "/SYSTEM-PROMPT.local.md", "/safe-scripts.local/", "/unsafe-scripts.local/", "/reported-scripts.local/", "/agents/"]);
    let text = std::fs::read_to_string(dotdir.join(".gitignore")).unwrap();
    assert_eq!(text, format!("{OLD}/AGENTS.local.md\n/SYSTEM-PROMPT.local.md\n/safe-scripts.local/\n/unsafe-scripts.local/\n/reported-scripts.local/\n/agents/\n"));
    // once: the next session finds nothing to do
    assert_eq!(repair(&dotdir), Repair::Current);
    assert_eq!(std::fs::read_to_string(dotdir.join(".gitignore")).unwrap(), text);
}

#[test]
fn a_file_with_no_final_newline_gets_one_before_the_new_lines() {
    let (_root, dotdir) = repo(Some("/config.local.toml"));
    assert!(matches!(repair(&dotdir), Repair::Appended(_)));
    let text = std::fs::read_to_string(dotdir.join(".gitignore")).unwrap();
    assert!(text.starts_with("/config.local.toml\n/AGENTS.local.md\n"), "{text}");
}

#[test]
fn a_file_with_none_of_the_harnesss_lines_is_left_alone_with_a_warning() {
    let (_root, dotdir) = repo(Some("target/\n*.log\n"));
    let Repair::Left(why) = repair(&dotdir) else { panic!("touched") };
    assert!(why.contains("/config.local.toml") && why.contains("none of the harness's own lines"), "{why}");
    assert_eq!(std::fs::read_to_string(dotdir.join(".gitignore")).unwrap(), "target/\n*.log\n");
    assert_eq!(notice(&dotdir, &Repair::Left(why.clone())), Some((why, true)));
}

#[test]
fn no_gitignore_is_a_warning_and_no_work_tree_is_silent() {
    let (_root, dotdir) = repo(None);
    let Repair::Left(why) = repair(&dotdir) else { panic!("nothing said") };
    assert!(why.contains("does not exist"), "{why}");
    assert!(!dotdir.join(".gitignore").exists());
    // outside any work tree, nothing is touched or said (a temp dir under no repo)
    let plain = tempfile::tempdir().unwrap();
    if !in_work_tree(plain.path()) {
        assert_eq!(repair(plain.path()), Repair::Current);
        assert!(unignored_local(plain.path()).is_empty());
    }
}

#[test]
fn the_notice_names_the_file_and_the_added_lines() {
    let (text, warning) = notice(Path::new("/x/.microspace"), &Repair::Appended(vec!["/a", "/b"])).unwrap();
    assert!(text.contains("/x/.microspace/.gitignore") && text.ends_with("/a /b") && !warning, "{text}");
    assert_eq!(notice(Path::new("/x"), &Repair::Current), None);
}

#[test]
fn a_local_name_is_one_ending_in_local_or_holding_local_dot() {
    for name in ["rules.local", "config.local.toml", "AGENTS.local.md", "safe-scripts.local"] {
        assert!(is_local(name), "{name}");
    }
    for name in ["rules", "local", "locale.md", "mylocal", "config.toml"] {
        assert!(!is_local(name), "{name}");
    }
}

#[test]
fn an_unignored_local_file_or_directory_is_found_and_an_ignored_one_is_not() {
    let (_root, dotdir) = repo(Some("/config.local.toml\n/rules.local/\n"));
    std::fs::write(dotdir.join("config.local.toml"), "").unwrap();
    std::fs::write(dotdir.join("AGENTS.local.md"), "").unwrap();
    std::fs::create_dir(dotdir.join("rules.local")).unwrap();
    std::fs::write(dotdir.join("rules.local/a.md"), "").unwrap();
    std::fs::create_dir(dotdir.join("safe-scripts.local")).unwrap();
    std::fs::write(dotdir.join("safe-scripts.local/s.md"), "").unwrap();
    // a nested one, and one in a directory that is not searched
    std::fs::create_dir_all(dotdir.join("skills/x")).unwrap();
    std::fs::write(dotdir.join("skills/x/NOTES.local.md"), "").unwrap();
    for store in ["agents", "convos"] {
        std::fs::create_dir_all(dotdir.join(store).join("c")).unwrap();
        std::fs::write(dotdir.join(store).join("c/x.local.json"), "").unwrap();
    }
    let names: Vec<String> = unignored_local(&dotdir).iter().map(|p| p.strip_prefix(&dotdir).unwrap().display().to_string()).collect();
    assert_eq!(names, ["AGENTS.local.md", "safe-scripts.local", "skills/x/NOTES.local.md"]);
}

#[test]
fn a_repaired_gitignore_leaves_nothing_unignored() {
    let (_root, dotdir) = repo(Some(OLD));
    for name in ["AGENTS.local.md", "MEMORY.local.md", "config.local.toml"] {
        std::fs::write(dotdir.join(name), "").unwrap();
    }
    for name in ["rules.local", "skills.local", "safe-scripts.local", "unsafe-scripts.local", "reported-scripts.local"] {
        std::fs::create_dir(dotdir.join(name)).unwrap();
        std::fs::write(dotdir.join(name).join("f"), "").unwrap();
    }
    assert_eq!(unignored_local(&dotdir).len(), 4); // before: the AGENTS file and the three scripts directories
    repair(&dotdir);
    assert_eq!(unignored_local(&dotdir), Vec::<PathBuf>::new());
}

#[test]
fn a_microspace_the_enclosing_repository_ignores_is_left_alone_silently() {
    let (root, dotdir) = repo(None);
    std::fs::write(root.path().join(".gitignore"), ".microspace/\n").unwrap();
    assert_eq!(repair(&dotdir), Repair::Current);
    assert!(!dotdir.join(".gitignore").exists());
    assert_eq!(unignored_local(&dotdir), Vec::<PathBuf>::new());
}
