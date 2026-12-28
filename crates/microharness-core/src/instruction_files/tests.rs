use super::*;

fn set_mtime(path: &Path, secs: u64) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
}

#[test]
fn the_first_start_records_and_says_nothing_then_a_change_is_named_once() {
    let dir = tempfile::tempdir().unwrap();
    let (user, macro_dir, state_dir) = (dir.path().join("user"), dir.path().join("macro"), dir.path().join("state"));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::create_dir_all(&macro_dir).unwrap();
    std::fs::write(user.join("AGENTS.md"), "x").unwrap();
    std::fs::write(macro_dir.join("AGENTS.md"), "x").unwrap();
    set_mtime(&user.join("AGENTS.md"), 1_000);
    set_mtime(&macro_dir.join("AGENTS.md"), 1_000);
    let files = watched(&user, Some(&macro_dir));
    let state = state_file(&state_dir, "/some/microspace");
    assert!(state.starts_with(state_dir.join("instruction-files")));
    // the first start: nothing to compare with
    assert_eq!(changed_since_last_start(&state, &files), None);
    assert!(state.is_file());
    // nothing changed
    assert_eq!(changed_since_last_start(&state, &files), None);
    // one edited, one made, as another agent would: both named, with whose they are
    std::fs::write(macro_dir.join("AGENTS.md"), "edited").unwrap();
    std::fs::write(user.join("MEMORY.md"), "x").unwrap();
    let said = changed_since_last_start(&state, &files).expect("a line");
    assert!(said.contains("the macrospace's AGENTS.md (changed)") && said.contains("the user config's MEMORY.md (made)"), "{said}");
    assert!(!said.contains("the user config's AGENTS.md"), "{said}");
    // said once: the record is now as the files are
    assert_eq!(changed_since_last_start(&state, &files), None);
    // a file that goes is named too
    std::fs::remove_file(user.join("MEMORY.md")).unwrap();
    let said = changed_since_last_start(&state, &files).expect("a line");
    assert!(said.contains("the user config's MEMORY.md (removed)"), "{said}");
}

#[test]
fn a_file_is_followed_through_its_declared_link_and_a_microspace_has_its_own_record() {
    let dir = tempfile::tempdir().unwrap();
    let (user, state_dir) = (dir.path().join("user"), dir.path().join("state"));
    std::fs::create_dir_all(&user).unwrap();
    let target = dir.path().join("checkout-AGENTS.md");
    std::fs::write(&target, "x").unwrap();
    set_mtime(&target, 1_000);
    std::os::unix::fs::symlink(&target, user.join("AGENTS.md")).unwrap();
    let real = |p: &Path| std::fs::canonicalize(p.parent().unwrap()).unwrap().join(p.file_name().unwrap());
    microharness_convos::confined::set_declared(microharness_convos::confined::Declared::new([(real(&user.join("AGENTS.md")), real(&target))]));
    let files = watched(&user, None);
    assert!(files.iter().all(|(whose, _)| *whose == "the user config's"), "no macrospace, no macrospace files");
    let (mine, theirs) = (state_file(&state_dir, "/a"), state_file(&state_dir, "/b"));
    assert_ne!(mine, theirs);
    assert_eq!(changed_since_last_start(&mine, &files), None);
    std::fs::write(&target, "edited").unwrap();
    // the other microspace has not started since: its first start still says nothing
    assert_eq!(changed_since_last_start(&theirs, &files), None);
    let said = changed_since_last_start(&mine, &files).expect("the target's edit shows through the link");
    assert!(said.contains("the user config's AGENTS.md (changed)"), "{said}");
}

#[test]
fn an_unreadable_record_is_a_first_start() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("AGENTS.md"), "x").unwrap();
    let state = dir.path().join("state.json");
    std::fs::write(&state, "{not json").unwrap();
    assert_eq!(changed_since_last_start(&state, &watched(&user, None)), None);
    assert!(serde_json::from_str::<Value>(&std::fs::read_to_string(&state).unwrap()).is_ok(), "rewritten whole");
}

#[test]
fn an_edit_with_the_old_modification_time_put_back_is_still_named_and_a_bare_touch_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let (user, state_dir) = (dir.path().join("user"), dir.path().join("state"));
    std::fs::create_dir_all(&user).unwrap();
    let file = user.join("AGENTS.md");
    std::fs::write(&file, "original").unwrap();
    set_mtime(&file, 1_000);
    let files = watched(&user, None);
    let state = state_file(&state_dir, "/a");
    assert_eq!(changed_since_last_start(&state, &files), None);
    // a touch changes the time, not the content: nothing to say
    set_mtime(&file, 5_000);
    assert_eq!(changed_since_last_start(&state, &files), None);
    // an edit that puts the old time back (touch -r) is still seen
    std::fs::write(&file, "injected").unwrap();
    set_mtime(&file, 5_000);
    let said = changed_since_last_start(&state, &files).expect("the content changed");
    assert!(said.contains("the user config's AGENTS.md (changed)"), "{said}");
}

#[test]
fn a_record_of_modification_times_from_an_older_version_is_not_compared() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    std::fs::create_dir_all(&user).unwrap();
    let file = user.join("AGENTS.md");
    std::fs::write(&file, "x").unwrap();
    let state = dir.path().join("state.json");
    std::fs::write(&state, serde_json::json!({ file.to_string_lossy(): "1700000000000000000" }).to_string()).unwrap();
    assert_eq!(changed_since_last_start(&state, &watched(&user, None)), None);
    // and the record is now in the new form, so a later edit shows
    std::fs::write(&file, "edited").unwrap();
    assert!(changed_since_last_start(&state, &watched(&user, None)).is_some());
}

#[test]
fn rule_files_outside_the_microspace_are_watched_once_under_their_real_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = microprotocol_util::realpath(dir.path());
    let (ms, shared) = (root.join("ms"), root.join("shared"));
    std::fs::create_dir_all(ms.join("rules")).unwrap();
    std::fs::create_dir_all(&shared).unwrap();
    let (own, theirs, agents) = (ms.join("rules/own.md"), shared.join("theirs.md"), shared.join("AGENTS.md"));
    for f in [&own, &theirs, &agents] {
        std::fs::write(f, "x").unwrap();
    }
    let link = root.join("link.md");
    std::os::unix::fs::symlink(&theirs, &link).unwrap();
    let files = vec![("an instruction file of", agents.clone())];
    // the microspace's own rule is left out; a rule reached by a link is watched under its real path, once; a file already watched is not repeated
    let got = with_rules(files, &[own, theirs.clone(), link, agents.clone()], &ms);
    let paths: Vec<_> = got.iter().map(|(_, p)| p.clone()).collect();
    assert_eq!(paths, vec![agents, theirs]);
    assert_eq!(got[1].0, "a rule file of");
}
