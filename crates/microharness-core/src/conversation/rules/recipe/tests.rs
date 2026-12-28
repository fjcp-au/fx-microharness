use super::*;

#[test]
fn a_directive_is_a_lowercase_word_at_the_line_start() {
    assert_eq!(parse_directive("@include a/b.md missing=ok\n"), Some(("include", "a/b.md missing=ok")));
    assert_eq!(parse_directive("@parent"), Some(("parent", "")));
    assert_eq!(parse_directive("@rules-on-demand  "), Some(("rules-on-demand", "")));
    assert_eq!(parse_directive("@Include a"), None);
    assert_eq!(parse_directive("@includes"), Some(("includes", "")));
    assert_eq!(parse_directive("@include:a"), None);
    assert_eq!(parse_directive("text @include a"), None);
    assert_eq!(parse_directive("@"), None);
}

#[test]
fn directives_in_a_fence_or_after_a_backslash_are_text() {
    assert!(has_directives("text\n@parent\n"));
    assert!(!has_directives("text\n```\n@parent\n```\n"));
    assert!(!has_directives("text\n\\@parent\n"));
    assert!(!has_directives("an @parent in a line\n"));
}

#[test]
fn tokens_keep_a_quoted_path_whole() {
    assert_eq!(tokens("a \"b c\" d").unwrap(), ["a", "b c", "d"]);
    assert!(tokens("\"unclosed").is_err());
    let (paths, opts) = split_options("x missing=ok undefined=critical").unwrap();
    assert_eq!(paths, ["x"]);
    assert_eq!((opts.missing, opts.undefined), (Policy::Ok, Policy::Critical));
    assert!(split_options("x missing=never").is_err());
}

#[test]
fn the_shipped_block_is_all_directives() {
    let block = config::prompt_file::include_block();
    assert!(block.starts_with("@include "));
    assert!(block.lines().filter(|l| !l.is_empty()).all(|l| parse_directive(l).is_some()), "{block}");
}

#[test]
fn a_tests_own_folders_replace_the_default_rules_and_skills_lines() {
    let dirs = [PathBuf::from("/x y/rules")];
    let block = block_for(&Spec { rules_dirs: Some(&dirs), skills_dirs: None, agents: false });
    assert!(block.contains("@rules \"/x y/rules\" missing=ok\n"));
    assert!(!block.contains("@rules $("));
    assert!(block.contains("@skills $(user-config)/skills"));
    assert!(!block.contains("@include"));
    assert!(!block.contains("@memory"));
    assert!(block.contains("@session-notes"));
}


// --- the engine, over a test's own folders ------------------------------------------

fn loose_spec(dirs: &[PathBuf]) -> Spec<'_> {
    Spec { rules_dirs: Some(dirs), skills_dirs: None, agents: true }
}

fn write_file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn an_include_is_framed_under_its_file_and_a_repeat_loads_once() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let a = write_file(&dir, "a.md", "from a");
    let rules = [dir.join("rules")];
    let base = format!("intro\n@include \"{0}\" missing=ok\n@include \"{0}\" missing=ok\ntail\n", a.display());
    let built = build(&Reader::new(), &base, &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert_eq!(built.whole.matches("from a").count(), 1, "{}", built.whole);
    assert!(built.whole.contains("== a.md [path]"), "{}", built.whole);
    let (intro, from_a, tail) = (built.whole.find("intro").unwrap(), built.whole.find("from a").unwrap(), built.whole.find("tail").unwrap());
    assert!(intro < from_a && from_a < tail);
    assert!(built.tree.iter().any(|l| l.note == "repeat"), "{:?}", built.tree);
}

#[test]
fn a_missing_file_warns_unless_the_line_allows_it() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    let gone = dir.join("gone.md");
    let warn = build(&Reader::new(), &format!("@include \"{}\"\n", gone.display()), &loose_spec(&rules));
    assert_eq!((warn.error, warn.warnings.len()), (None, 1));
    let ok = build(&Reader::new(), &format!("@include \"{}\" missing=ok\n", gone.display()), &loose_spec(&rules));
    assert_eq!((ok.error, ok.warnings.len()), (None, 0));
    let critical = build(&Reader::new(), &format!("@include \"{}\" missing=critical\n", gone.display()), &loose_spec(&rules));
    assert!(critical.error.is_some());
    assert!(critical.whole.contains("the prompt's recipe is broken"), "{}", critical.whole);
    // 113149: the note leads the pieces and the stable prompt stays the frozen text
    assert_eq!(critical.prompt, super::FROZEN);
    let first = &critical.pieces[0];
    assert_eq!(first.id, super::NOTE_SAFE_MODE);
    assert!(first.text.starts_with("the prompt's recipe is broken"), "{}", first.text);
    assert_eq!(critical.pieces.iter().filter(|p| p.id == super::NOTE_SAFE_MODE).count(), 1);
}

#[test]
fn a_cycle_and_an_unknown_word_break_the_recipe() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    let a = dir.join("SYSTEM-PROMPT.a.md");
    std::fs::write(&a, format!("@include \"{}\"\n", a.display())).unwrap();
    let cycle = build(&Reader::new(), &format!("@include \"{}\"\n", a.display()), &loose_spec(&rules));
    assert!(cycle.error.as_deref().is_some_and(|e| e.contains("cycle")), "{:?}", cycle.error);
    let unknown = build(&Reader::new(), "@frobnicate x\n", &loose_spec(&rules));
    assert!(unknown.error.as_deref().is_some_and(|e| e.contains("@frobnicate")), "{:?}", unknown.error);
}

#[test]
fn an_agents_file_takes_include_alone_and_its_front_matter_goes() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    let b = write_file(&dir, "b.md", "from b");
    let agents = write_file(&dir, "AGENTS.md", &format!("---\nx: y\n---\n@parent\n@include \"{}\"\n", b.display()));
    let built = build(&Reader::new(), &format!("@include \"{}\"\n", agents.display()), &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("@parent") && built.whole.contains("from b"), "{}", built.whole);
    assert!(!built.whole.contains("x: y"), "{}", built.whole);
}

#[test]
fn rules_come_by_name_and_scoped_ones_are_listed_on_demand() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = dir.join("rules");
    std::fs::create_dir(&rules).unwrap();
    write_file(&rules, "always.md", "ALWAYS");
    write_file(&rules, "py.md", "---\npaths: ['**/*.py']\n---\nPYONLY");
    let base = format!("@rules \"{}\"\n@rules-on-demand\n", rules.display());
    let built = build(&Reader::new(), &base, &loose_spec(std::slice::from_ref(&rules)));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("ALWAYS") && !built.whole.contains("PYONLY"), "{}", built.whole);
    assert!(built.whole.contains("py.md") && built.whole.contains("**/*.py"), "{}", built.whole);
}

// --- what an include may read ----------------------------------------------------------------

fn include_of(path: &Path) -> String {
    format!("@include \"{}\" missing=ok\n", path.display())
}

#[test]
fn an_include_never_reads_a_secret_whatever_the_allows_say() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let secrets = dir.join("a/.MicroSpace/Secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    let key = write_file(&secrets, "key.md", "TOP SECRET");
    std::os::unix::fs::symlink(&key, dir.join("innocent.md")).unwrap();
    let declared = config::toolbox::ShippedSecrets { tails: vec![".microspace/secrets/".into()], ..Default::default() };
    let rules = [dir.join("rules")];
    // the path itself, in any case of its folders, and a link to it
    for path in [key.clone(), dir.join("innocent.md")] {
        let built = build(&Reader::declaring(Default::default(), declared.clone()), &include_of(&path), &loose_spec(&rules));
        assert!(!built.whole.contains("TOP SECRET"), "{}: {}", path.display(), built.whole);
        assert!(built.warnings.iter().any(|w| w.contains("no include reads one")), "{}: {:?}", path.display(), built.warnings);
    }
    // a literal secret of the shipped file, under a folder the user declared and accepted
    let ssh = dir.join("home/.ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    let id = write_file(&ssh, "id.md", "PRIVATE KEY");
    let declared = config::toolbox::ShippedSecrets { paths: vec![(ssh.clone(), true)], ..Default::default() };
    let built = build(&Reader::declaring(Default::default(), declared), &include_of(&id), &loose_spec(&rules));
    assert!(!built.whole.contains("PRIVATE KEY") && built.warnings.iter().any(|w| w.contains("no include reads one")), "{:?}", built.warnings);
    // a file beside them is read
    let fine = write_file(&dir, "fine.md", "FINE");
    let built = build(&Reader::new(), &include_of(&fine), &loose_spec(&rules));
    assert!(built.whole.contains("FINE"), "{:?}", built.warnings);
}

#[test]
fn an_include_obeys_the_chains_denies_by_folder_and_by_pattern() {
    let m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (blocked, open) = (dir.join("blocked"), dir.join("open"));
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::create_dir_all(&open).unwrap();
    let (denied, plain, private) = (write_file(&blocked, "a.md", "DENIED"), write_file(&open, "b.md", "PLAIN"), write_file(&open, "c.private", "PRIVATE"));
    use config::tests::TierWrite;
    m.env.write_tier("ms/.microspace/config.toml", &format!(
        "[toolbox]\nrules = [{{ action = \"deny\", op = \"files-read\", path = \"{0}/\" }}, \
         {{ action = \"deny\", op = \"files-read\", path = \"{1}/\", pattern = '\\.private$' }}, \
         {{ action = \"allow\", op = \"files-read\", path = \"{2}/\" }}]\n\
         [toolbox.env]\nTMPDIR = {{ path = \"$/tmp/\", override = \"ok\" }}\n", blocked.display(), open.display(), dir.display()));
    m.reload().unwrap();
    let rules = [dir.join("rules")];
    let said = |path: &Path| build(&Reader::new(), &include_of(path), &loose_spec(&rules));
    let built = said(&denied);
    assert!(!built.whole.contains("DENIED") && built.warnings.iter().any(|w| w.contains("the sandbox does not let the agent read it")), "{:?}", built.warnings);
    let built = said(&private);
    assert!(!built.whole.contains("PRIVATE") && built.warnings.iter().any(|w| w.contains("does not let")), "{:?}", built.warnings);
    let built = said(&plain);
    assert!(built.whole.contains("PLAIN"), "{:?}", built.warnings);
}

#[test]
fn an_allow_of_the_root_folder_covers_the_root_node_alone_not_what_is_below() {
    let m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let below = write_file(&dir, "below.md", "BELOW");
    use config::tests::TierWrite;
    // an allow of `/` first, then a deny of the folder: were the allow to cover what is below `/`, the file would be read
    m.env.write_tier("ms/.microspace/config.toml", &format!(
        "[toolbox]\nrules = [{{ action = \"allow\", op = \"files-read\", path = \"/\" }}, {{ action = \"deny\", op = \"files-read\", path = \"{}/\" }}]\n\
         [toolbox.env]\nTMPDIR = {{ path = \"$/tmp/\", override = \"ok\" }}\n", dir.display()));
    m.reload().unwrap();
    let rules = [dir.join("rules")];
    let built = build(&Reader::new(), &include_of(&below), &loose_spec(&rules));
    assert!(!built.whole.contains("BELOW"), "{:?}", built.warnings);
}


// --- the directives' edges -------------------------------------------------------------------

#[test]
fn the_report_lists_the_tree_then_what_it_leaves_out() {
    let built = Built {
        tree: vec![Line { depth: 1, text: "a.md".into(), note: "user".into() }],
        unreached: vec![PathBuf::from("/x/AGENTS.md")],
        no_parent: vec![PathBuf::from("/y/SYSTEM-PROMPT.md")],
        error: Some("bad".into()),
        ..Built::default()
    };
    assert_eq!(built.report(), vec![
        "  a.md --- user".to_string(),
        "not reached by any line: /x/AGENTS.md".to_string(),
        "/y/SYSTEM-PROMPT.md has no @parent line: it replaces the harness text and every broader file".to_string(),
        "broken recipe: bad".to_string(),
    ]);
}

#[test]
fn a_fence_and_a_backslash_keep_an_at_line_as_text_and_the_broadest_parent_is_said() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let rules = [tmp.path().join("rules")];
    let built = build(&Reader::new(), "```\n@include nowhere\n```\n\\@not a directive\n@parent\n@session-notes\n", &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("@include nowhere") && built.whole.contains("@not a directive"), "{}", built.whole);
    assert!(built.tree.iter().any(|l| l.note.contains("broadest file")), "{:?}", built.tree);
}

#[test]
fn a_directive_with_the_wrong_number_of_paths_breaks_the_recipe() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let rules = [tmp.path().join("rules")];
    for (base, says) in [("@include a b\n", "takes one path"), ("@rules\n", "takes one folder"), ("@skills a b c\n", "takes one folder")] {
        let built = build(&Reader::new(), base, &loose_spec(&rules));
        assert!(built.error.as_deref().is_some_and(|e| e.contains(says)), "{base}: {:?}", built.error);
    }
}

#[test]
fn a_glob_includes_each_match_and_one_with_none_warns() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    write_file(&dir, "x1.md", "ONE");
    write_file(&dir, "x2.md", "TWO");
    write_file(&dir, "y.md", "WHY");
    let built = build(&Reader::new(), &format!("@include \"{}/x*.md\"\n", dir.display()), &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("ONE") && built.whole.contains("TWO") && !built.whole.contains("WHY"), "{}", built.whole);
    let none = build(&Reader::new(), &format!("@include \"{}/z*.md\"\n", dir.display()), &loose_spec(&rules));
    assert!(none.warnings.iter().any(|w| w.contains("matches no file")), "{:?}", none.warnings);
}

#[test]
fn an_oversize_file_is_refused_and_a_long_memory_is_told_to_prune() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    let big = write_file(&dir, "big.md", &"x".repeat(MAX_FILE + 1));
    let built = build(&Reader::new(), &include_of(&big), &loose_spec(&rules));
    assert!(built.warnings.iter().any(|w| w.contains("KiB")), "{:?}", built.warnings);
    assert!(built.tree.iter().any(|l| l.note.starts_with("refused: over")), "{:?}", built.tree);
    let memory = write_file(&dir, "MEMORY.md", &"- 2026-11-30: a fact\n".repeat(super::super::MEMORY_PRUNE_LINES + 1));
    let built = build(&Reader::new(), &format!("@memory \"{}\"\n", memory.display()), &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("prune it"), "{}", &built.whole[built.whole.len().saturating_sub(400)..]);
}

#[test]
fn includes_nested_too_deep_break_the_recipe() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let rules = [dir.join("rules")];
    let name = |i: usize| dir.join(format!("SYSTEM-PROMPT.{i}.md"));
    for i in 0..=MAX_DEPTH + 1 {
        std::fs::write(name(i), format!("level {i}\n@include \"{}\" missing=ok\n", name(i + 1).display())).unwrap();
    }
    let built = build(&Reader::new(), &format!("@include \"{}\"\n", name(0).display()), &loose_spec(&rules));
    assert!(built.error.as_deref().is_some_and(|e| e.contains("deep")), "{:?}", built.error);
}

#[test]
fn skills_come_in_a_manifest_and_a_missing_folder_warns_unless_allowed() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let skills = dir.join("skills");
    std::fs::create_dir_all(skills.join("tidy")).unwrap();
    write_file(&skills.join("tidy"), "SKILL.md", "---\nname: tidy\ndescription: tidies things\n---\nbody");
    let rules = [dir.join("rules")];
    let built = build(&Reader::new(), &format!("@skills \"{}\"\n@skills-manifest\n", skills.display()), &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert!(built.whole.contains("**tidy** --- tidies things") && !built.whole.contains("body"), "{}", built.whole);
    let gone = dir.join("gone");
    let warn = build(&Reader::new(), &format!("@rules \"{}\"\n", gone.display()), &loose_spec(&rules));
    assert!(warn.warnings.iter().any(|w| w.contains("no such folder")), "{:?}", warn.warnings);
    let ok = build(&Reader::new(), &format!("@rules \"{}\" missing=ok\n", gone.display()), &loose_spec(&rules));
    assert!(ok.warnings.is_empty(), "{:?}", ok.warnings);
}

#[test]
fn without_loose_folders_a_path_outside_every_level_is_refused() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let a = write_file(&dir, "a.md", "OUTSIDE");
    let spec = Spec { rules_dirs: None, skills_dirs: None, agents: false };
    let built = build(&Reader::new(), &format!("{}@rules \"{}\"\n", include_of(&a), dir.display()), &spec);
    assert!(!built.whole.contains("OUTSIDE"), "{}", built.whole);
    assert!(built.warnings.iter().filter(|w| w.contains("level folders")).count() >= 2, "{:?}", built.warnings);
}

// --- a role's lines (135630) --------------------------------------------------------------------

#[test]
fn a_roles_lines_load_its_own_folder_and_nothing_without_a_role() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for (role, text) in [("designer", "DESIGNER TEXT"), ("engineer", "ENGINEER TEXT")] {
        std::fs::create_dir_all(dir.join("roles").join(role).join("rules")).unwrap();
        write_file(&dir.join("roles").join(role), "AGENTS.md", text);
        write_file(&dir.join("roles").join(role).join("rules"), "r.md", &format!("RULE OF {text}"));
    }
    let rules = [dir.join("rules")];
    let base = format!("common\n@include \"{0}/roles/$(role)/AGENTS.md\" missing=ok undefined=ok\n\
                        @rules \"{0}/roles/$(role)/rules\" missing=ok undefined=ok\n", dir.display());
    let convo = dir.join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    // no role: the lines are left out, quietly
    let none = build(&Reader::new(), &base, &loose_spec(&rules));
    assert_eq!((none.error.as_deref(), none.warnings.len()), (None, 0), "{:?}", none.warnings);
    assert!(none.whole.contains("common") && !none.whole.contains("TEXT"), "{}", none.whole);
    // --check shows one row for all of them, not an "undefined" row each
    let no_role: Vec<_> = none.tree.iter().filter(|l| l.note == "no role (the agent has none)").collect();
    assert_eq!(no_role.len(), 1, "{:?}", none.tree);
    assert!(!none.tree.iter().any(|l| l.note == "undefined"), "{:?}", none.tree);
    // a role: its own folder's text and rules, and no other role's
    crate::roles::set(Some("designer")).unwrap();
    let designer = build(&Reader::new(), &base, &loose_spec(&rules));
    assert_eq!(designer.error, None);
    assert!(designer.whole.contains("DESIGNER TEXT") && designer.whole.contains("RULE OF DESIGNER TEXT"), "{}", designer.whole);
    assert!(!designer.whole.contains("ENGINEER"), "{}", designer.whole);
    // a role with no folder loads nothing, and says nothing (missing=ok)
    crate::roles::set(Some("janitor")).unwrap();
    let janitor = build(&Reader::new(), &base, &loose_spec(&rules));
    assert_eq!((janitor.error.as_deref(), janitor.warnings.len()), (None, 0), "{:?}", janitor.warnings);
    assert!(!janitor.whole.contains("TEXT"), "{}", janitor.whole);
    // taken away, the role's lines go again
    crate::roles::set(None).unwrap();
    assert!(!build(&Reader::new(), &base, &loose_spec(&rules)).whole.contains("TEXT"));
}

#[test]
fn a_role_named_for_the_check_loads_its_lines_though_no_agent_has_it() {
    // 161731: `--check --role R` reads no agent, so the role comes from the check, ahead of the agent's own
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(dir.join("roles").join("designer")).unwrap();
    write_file(&dir.join("roles").join("designer"), "AGENTS.md", "DESIGNER TEXT");
    let rules = [dir.join("rules")];
    let base = format!("common\n@include \"{0}/roles/$(role)/AGENTS.md\" missing=ok undefined=ok\n", dir.display());
    let convo = dir.join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    let none = build(&Reader::new(), &base, &loose_spec(&rules));
    assert!(!none.whole.contains("TEXT"), "{}", none.whole);
    crate::roles::set_check_role(Some("designer"));
    let named = build(&Reader::new(), &base, &loose_spec(&rules));
    assert!(named.whole.contains("DESIGNER TEXT"), "{}", named.whole);
    assert!(!named.tree.iter().any(|l| l.note == "no role (the agent has none)"), "{:?}", named.tree);
    crate::roles::set_check_role(None);
    assert!(!build(&Reader::new(), &base, &loose_spec(&rules)).whole.contains("TEXT"));
}

// --- the skills list by role (075649) -----------------------------------------------------------

#[test]
fn an_agent_with_a_role_sees_its_roles_skills_in_full_and_the_others_by_name() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (common, own) = (dir.join("skills"), dir.join("roles").join("designer").join("skills"));
    for (root, name, text) in [(&common, "tidy", "Use when things are untidy. Then read the whole procedure."), (&own, "sketch", "Use when sketching. It has a second sentence.")] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        write_file(&root.join(name), "SKILL.md", &format!("---\nname: {name}\ndescription: {text}\n---\nbody"));
    }
    // a skill whose front matter name differs from its folder is listed by the folder, which the path uses
    std::fs::create_dir_all(common.join("folder-name")).unwrap();
    write_file(&common.join("folder-name"), "SKILL.md", "---\nname: other-name\ndescription: Use when odd.\n---\nbody");
    let rules = [dir.join("rules")];
    let base = format!("@skills \"{0}/skills\"\n@skills \"{0}/roles/$(role)/skills\" missing=ok undefined=ok\n@skills-manifest\n", dir.display());
    let convo = dir.join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    // no role: every skill in full, as before
    let none = build(&Reader::new(), &base, &loose_spec(&rules));
    assert!(none.whole.contains("Then read the whole procedure.") && !none.whole.contains("of your role"), "{}", none.whole);
    // a role: its own skill whole, the common one by name only
    crate::roles::set(Some("designer")).unwrap();
    let designer = build(&Reader::new(), &base, &loose_spec(&rules));
    assert!(designer.whole.contains("It has a second sentence.") && designer.whole.contains("full procedure"), "{}", designer.whole);
    assert!(designer.whole.contains("tidy") && !designer.whole.contains("Use when things are untidy") && !designer.whole.contains("Then read the whole"), "{}", designer.whole);
    assert!(designer.whole.contains(&format!("in {}: folder-name, tidy", common.display())) && !designer.whole.contains("other-name"), "{}", designer.whole);
    crate::roles::set(None).unwrap();
}


// --- cache points and the split lists (112645) -------------------------------------------

/// the pieces' (id, cache_point) of a recipe over files `a.md`, `b.md`, `c.md` made in a fresh folder
fn marks_of(recipe: &str) -> (Built, Vec<(String, bool)>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    for name in ["a", "b", "c"] {
        write_file(&dir, &format!("{name}.md"), &format!("from {name}"));
    }
    let rules = [dir.join("rules")];
    let base = recipe.replace("DIR", &dir.display().to_string());
    let built = build(&Reader::new(), &base, &loose_spec(&rules));
    let marks = built.pieces.iter().map(|p| (p.id.rsplit(':').next().unwrap_or("").to_string(), p.cache_point)).collect();
    (built, marks)
}

#[test]
fn a_cache_point_marks_the_last_piece_since_the_previous_point() {
    let _m = crate::test_config::micro();
    let (built, marks) = marks_of("@include \"DIR/a.md\"\n@include \"DIR/b.md\"\n@cache-point\n@include \"DIR/c.md\"\n@cache-point\n");
    assert_eq!(built.error, None);
    assert_eq!(marks, [("a.md".to_string(), false), ("b.md".to_string(), true), ("c.md".to_string(), true)]);
    assert!(built.whole.contains("from c"), "a point adds no text of its own: {}", built.whole);
}

#[test]
fn a_cache_point_with_no_piece_since_the_last_marks_nothing() {
    let _m = crate::test_config::micro();
    let (built, marks) = marks_of("@cache-point\n@include \"DIR/a.md\"\n@cache-point\n@include \"DIR/gone.md\" missing=ok\n");
    assert_eq!(built.error, None);
    assert_eq!(marks, [("a.md".to_string(), true)]);
    // two points in a row mark one piece, not two
    let (_, twice) = marks_of("@include \"DIR/a.md\"\n@cache-point\n@cache-point\n");
    assert_eq!(twice, [("a.md".to_string(), true)]);
}

#[test]
fn more_than_the_most_cache_points_break_the_recipe() {
    let _m = crate::test_config::micro();
    let (built, _) = marks_of("@include \"DIR/a.md\"\n@cache-point\n@include \"DIR/b.md\"\n@cache-point\n@include \"DIR/c.md\"\n@cache-point\n");
    let error = built.error.expect("a third point is an error");
    assert!(error.contains("at most 2 `@cache-point` lines"), "{error}");
}

#[test]
fn a_later_list_line_emits_only_what_the_lines_since_the_last_gathered_and_adds_its_place_to_the_id() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let (first, second) = (dir.join("one"), dir.join("two"));
    for (root, name) in [(&first, "tidy"), (&second, "sketch")] {
        std::fs::create_dir_all(root.join("skills").join(name)).unwrap();
        write_file(&root.join("skills").join(name), "SKILL.md", &format!("---\nname: {name}\ndescription: Use for {name}.\n---\nbody"));
        std::fs::create_dir_all(root.join("rules")).unwrap();
        write_file(&root.join("rules"), &format!("{name}.md"), &format!("---\npaths: ['**/*.{name}']\n---\nTEXT"));
    }
    let base = format!("@rules \"{0}/rules\"\n@skills \"{0}/skills\"\n@rules-on-demand\n@skills-manifest\n@rules \"{1}/rules\"\n@skills \"{1}/skills\"\n@rules-on-demand\n@skills-manifest\n",
                       first.display(), second.display());
    let rules = [dir.join("none")];
    let built = build(&Reader::new(), &base, &loose_spec(&rules));
    assert_eq!(built.error, None);
    let find = |id: &str| built.pieces.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no piece {id}: {:?}", built.pieces.iter().map(|p| &p.id).collect::<Vec<_>>()));
    let (a, b) = (find("skills"), find("skills:2"));
    assert!(a.text.contains("**tidy**") && !a.text.contains("sketch"), "{}", a.text);
    assert!(b.text.contains("**sketch**") && !b.text.contains("tidy"), "{}", b.text);
    assert!(a.text.contains("read its SKILL.md") && !b.text.contains("read its SKILL.md"), "only the first list leads");
    assert_eq!(b.path, "skills:2", "the place is in the path too");
    let (r1, r2) = (find("rules-on-demand"), find("rules-on-demand:2"));
    assert!(r1.text.contains("tidy.md") && !r1.text.contains("sketch.md"), "{}", r1.text);
    assert!(r2.text.contains("sketch.md") && !r2.text.contains("tidy.md"), "{}", r2.text);
}

#[test]
fn the_first_skills_list_written_leads_even_when_an_earlier_one_was_empty() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(dir.join("skills/tidy")).unwrap();
    write_file(&dir.join("skills/tidy"), "SKILL.md", "---\nname: tidy\ndescription: Use for tidy.\n---\nbody");
    // the shared list is empty (no shared skills): the role's list is the first written
    let text = format!("@skills-manifest\n@skills \"{0}/skills\"\n@skills-manifest\n", dir.display());
    let rules = [dir.join("none")];
    let built = build(&Reader::new(), &text, &loose_spec(&rules));
    assert_eq!(built.error, None);
    assert_eq!(built.pieces.len(), 1, "{:?}", built.pieces.iter().map(|p| &p.id).collect::<Vec<_>>());
    assert_eq!(built.pieces[0].id, "skills:2");
    assert!(built.pieces[0].text.contains("read its SKILL.md"), "{}", built.pieces[0].text);
}

#[test]
fn the_shipped_recipe_holds_two_points_the_lists_twice_and_the_notes_last() {
    let block = config::prompt_file::include_block();
    let words: Vec<&str> = block.lines().filter_map(|l| parse_directive(l).map(|(w, _)| w)).collect();
    assert_eq!(words.iter().filter(|w| **w == "cache-point").count(), MAX_CACHE_POINTS);
    assert_eq!(words.iter().filter(|w| **w == "rules-on-demand").count(), 2);
    assert_eq!(words.iter().filter(|w| **w == "skills-manifest").count(), 2);
    assert_eq!(words.last(), Some(&"session-notes"));
    let memory = words.iter().position(|w| *w == "memory").unwrap();
    let points: Vec<usize> = words.iter().enumerate().filter(|(_, w)| **w == "cache-point").map(|(i, _)| i).collect();
    assert!(points[0] < words.iter().position(|w| *w == "memory").unwrap() && memory < points[1], "memory sits in group 2: {words:?}");
}

// --- packages (050101) --------------------------------------------------------------------------

#[test]
fn a_levels_package_loads_before_the_levels_own_files() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().canonicalize().unwrap().join("pkg");
    std::fs::create_dir_all(pkg.join("rules")).unwrap();
    write_file(&pkg, "AGENTS.md", "PKG TEXT");
    write_file(&pkg.join("rules"), "r.md", "PKG RULE");
    let micro = config::cfg().microspace_dotdir.clone();
    std::fs::create_dir_all(micro.join("rules")).unwrap();
    write_file(&micro, "AGENTS.md", "OWN TEXT");
    write_file(&micro.join("rules"), "s.md", "OWN RULE");
    write_file(&micro, "config.toml", &format!("format = \"fx-microspace-config\"\nversion = 2\n\n[level]\npackages = [\"{}\"]\n", pkg.display()));
    let base = "@include $(microspace-config)/AGENTS.md missing=ok\n@rules $(microspace-config)/rules $(microspace-config)/rules.local missing=ok\n";
    let built = build(&Reader::new(), base, &Spec { rules_dirs: None, skills_dirs: None, agents: true });
    assert_eq!(built.error, None);
    let at = |s: &str| built.whole.find(s).unwrap_or_else(|| panic!("{s} missing from {}", built.whole));
    assert!(at("PKG TEXT") < at("OWN TEXT") && at("PKG RULE") < at("OWN RULE"), "{}", built.whole);
    std::fs::remove_file(micro.join("config.toml")).unwrap();
}

/// the microspace's `config.toml` naming `packages`, taken away when dropped (a failed assert too)
struct PackagesKey(PathBuf);

impl PackagesKey {
    fn set(packages: &[&Path]) -> PackagesKey {
        let list: Vec<String> = packages.iter().map(|p| format!("\"{}\"", p.display())).collect();
        let path = config::cfg().microspace_dotdir.join("config.toml");
        write_file(&config::cfg().microspace_dotdir, "config.toml",
                   &format!("format = \"fx-microspace-config\"\nversion = 2\n\n[level]\npackages = [{}]\n", list.join(", ")));
        PackagesKey(path)
    }
}

impl Drop for PackagesKey {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn a_name_in_a_package_and_in_a_level_refuses_the_start_naming_both_files() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().canonicalize().unwrap().join("pkg");
    std::fs::create_dir_all(pkg.join("rules")).unwrap();
    write_file(&pkg.join("rules"), "dup.md", "IN PACKAGE");
    let micro = config::cfg().microspace_dotdir.clone();
    std::fs::create_dir_all(micro.join("rules")).unwrap();
    write_file(&micro.join("rules"), "dup.md", "IN LEVEL");
    let _key = PackagesKey::set(&[&pkg]);
    let found = config::clashes::current(&micro, false);
    std::fs::remove_file(micro.join("rules/dup.md")).unwrap();
    let clash = found.iter().find(|l| l.contains("dup.md")).unwrap_or_else(|| panic!("no refusal in {found:?}"));
    assert!(clash.contains(&pkg.join("rules/dup.md").display().to_string()), "{clash}");
    assert!(clash.contains(&micro.join("rules/dup.md").display().to_string()), "{clash}");
}

#[test]
fn a_package_folder_that_is_not_there_refuses_the_start_naming_the_key_and_the_file() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let gone = tmp.path().canonicalize().unwrap().join("not-there");
    let _key = PackagesKey::set(&[&gone]);
    let found = config::clashes::current(&config::cfg().microspace_dotdir, false);
    let line = found.iter().find(|l| l.contains("packages")).unwrap_or_else(|| panic!("no refusal in {found:?}"));
    assert!(line.contains("not-there") && line.contains("config.toml"), "{line}");
}

#[test]
fn a_role_that_lives_only_in_a_package_loads_its_text_and_its_config_but_not_its_memory() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().canonicalize().unwrap().join("pkg");
    let role = pkg.join("roles/pkgonly");
    std::fs::create_dir_all(&role).unwrap();
    write_file(&role, "AGENTS.md", "PKG ROLE TEXT");
    write_file(&role, "MEMORY.md", "PKG ROLE MEMORY");
    write_file(&role, "config.toml", "[inference]\ntier = \"pkg-tier\"\n");
    let micro = config::cfg().microspace_dotdir.clone();
    let _key = PackagesKey::set(&[&pkg]);
    // the role's config tier is read from the package's folder
    let levels = config::roles::levels_of(micro.parent().unwrap());
    assert_eq!(config::roles::config_in(&levels, "pkgonly").tier.as_deref(), Some("pkg-tier"));
    // its AGENTS.md loads; its MEMORY.md, which the agent writes in the level's own folder, does not
    let convo = tmp.path().canonicalize().unwrap().join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    crate::roles::set(Some("pkgonly")).unwrap();
    let base = "@include $(microspace-config)/roles/$(role)/AGENTS.md missing=ok undefined=ok\n\
                @memory $(microspace-config)/roles/$(role)/MEMORY.md missing=ok undefined=ok\n";
    let built = build(&Reader::new(), base, &Spec { rules_dirs: None, skills_dirs: None, agents: true });
    crate::roles::set(None).unwrap();
    assert_eq!(built.error, None);
    assert!(built.whole.contains("PKG ROLE TEXT"), "{}", built.whole);
    assert!(!built.whole.contains("PKG ROLE MEMORY"), "{}", built.whole);
}

#[test]
fn a_packages_files_are_pieces_of_their_own_in_load_order_under_their_levels_label() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let pkg = dir.join("pkg");
    std::fs::create_dir_all(pkg.join("roles/r")).unwrap();
    write_file(&pkg, "AGENTS.md", "PKG TEXT");
    write_file(&pkg.join("roles/r"), "AGENTS.md", "PKG ROLE TEXT");
    let micro = config::cfg().microspace_dotdir.clone();
    write_file(&micro, "AGENTS.md", "OWN TEXT");
    let _key = PackagesKey::set(&[&pkg]);
    let convo = dir.join("convo");
    std::fs::create_dir(&convo).unwrap();
    crate::conversation::set_current_path(convo);
    crate::roles::set(Some("r")).unwrap();
    let base = "@include $(microspace-config)/AGENTS.md missing=ok\n@include $(microspace-config)/roles/$(role)/AGENTS.md missing=ok undefined=ok\n";
    let built = build(&Reader::new(), base, &Spec { rules_dirs: None, skills_dirs: None, agents: true });
    crate::roles::set(None).unwrap();
    assert_eq!(built.error, None);
    let of_package: Vec<_> = built.pieces.iter().filter(|p| p.id.starts_with("package:")).collect();
    assert_eq!(of_package.len(), 2, "{:?}", built.pieces.iter().map(|p| &p.id).collect::<Vec<_>>());
    assert_ne!(of_package[0].id, of_package[1].id);
    assert!(of_package.iter().all(|p| p.level == "microspace" && p.id.starts_with("package:microspace:")), "{of_package:?}");
    assert!(of_package[0].text.contains("PKG TEXT") && of_package[1].text.contains("PKG ROLE TEXT"), "{of_package:?}");
    // the package's own text comes before the level's, and the role's after both
    let at = |s: &str| built.whole.find(s).unwrap_or_else(|| panic!("{s} missing from {}", built.whole));
    assert!(at("PKG TEXT") < at("OWN TEXT") && at("OWN TEXT") < at("PKG ROLE TEXT"), "{}", built.whole);
}

#[test]
fn a_skill_that_lives_only_in_a_package_is_listed_before_the_levels_own() {
    let _m = crate::test_config::micro();
    let tmp = tempfile::tempdir().unwrap();
    let pkg = tmp.path().canonicalize().unwrap().join("pkg");
    let micro = config::cfg().microspace_dotdir.clone();
    for (root, name, what) in [(&pkg, "pkgskill", "from the package"), (&micro, "ownskill", "from the level")] {
        let skill = root.join("skills").join(name);
        std::fs::create_dir_all(&skill).unwrap();
        write_file(&skill, "SKILL.md", &format!("---\nname: {name}\ndescription: {what}\n---\nbody"));
    }
    let _key = PackagesKey::set(&[&pkg]);
    let base = "@skills $(microspace-config)/skills $(microspace-config)/skills.local missing=ok\n@skills-manifest\n";
    let built = build(&Reader::new(), base, &Spec { rules_dirs: None, skills_dirs: None, agents: true });
    assert_eq!(built.error, None);
    let at = |s: &str| built.whole.find(s).unwrap_or_else(|| panic!("{s} missing from {}", built.whole));
    assert!(at("**pkgskill** --- from the package") < at("**ownskill** --- from the level"), "{}", built.whole);
    std::fs::remove_dir_all(micro.join("skills/ownskill")).unwrap();
}
