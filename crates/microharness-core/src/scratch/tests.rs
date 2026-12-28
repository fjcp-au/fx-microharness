use super::*;

fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("scratch");
    (dir, root)
}

fn agent(folder: &Path, dir_name: &str) {
    std::fs::create_dir_all(folder.join(".microspace/agents").join(dir_name)).unwrap();
}

#[test]
fn the_first_start_makes_the_macrospace_and_the_one_microspace() {
    let (_keep, root) = root();
    let folder = open(&root, None).unwrap();
    assert_eq!(folder, root.join("scratch"));
    assert!(root.join(".macrospace/config.toml").is_file());
    assert_eq!(std::fs::read_to_string(folder.join(".microspace/config.toml")).unwrap(), scratch::MICROSPACE_CONFIG);
    assert_eq!(std::fs::read_to_string(folder.join(".microspace/AGENTS.md")).unwrap(), scratch::AGENTS);
    assert!(folder.join("tmp").is_dir());
    assert!(scratch::is_scratch_in(&folder, &root));
}

#[test]
fn a_later_start_reuses_it_and_leaves_what_is_there_alone() {
    let (_keep, root) = root();
    let folder = open(&root, None).unwrap();
    std::fs::write(folder.join(".microspace/config.toml"), "mine\n").unwrap();
    std::fs::write(folder.join("MEMORY.md"), "notes\n").unwrap();
    assert_eq!(open(&root, Some("Trip plans")).unwrap(), folder);
    assert_eq!(std::fs::read_to_string(folder.join(".microspace/config.toml")).unwrap(), "mine\n");
    assert_eq!(std::fs::read_to_string(folder.join("MEMORY.md")).unwrap(), "notes\n");
    let others: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.')).collect();
    assert_eq!(others, vec!["scratch"]);
}

#[test]
fn a_missing_piece_is_made_again() {
    let (_keep, root) = root();
    let folder = open(&root, None).unwrap();
    std::fs::remove_dir_all(folder.join("tmp")).unwrap();
    std::fs::remove_file(folder.join(".microspace/AGENTS.md")).unwrap();
    open(&root, None).unwrap();
    assert!(folder.join("tmp").is_dir() && folder.join(".microspace/AGENTS.md").is_file());
}

#[test]
fn older_per_start_folders_are_left_as_they_are() {
    let (_keep, root) = root();
    let old = root.join("2026-11-20-scratch-101500");
    std::fs::create_dir_all(old.join(".microspace")).unwrap();
    open(&root, None).unwrap();
    assert!(old.join(".microspace").is_dir());
}

#[test]
fn a_name_that_makes_no_slug_is_refused_before_anything_is_made() {
    let (_keep, root) = root();
    let (reason, why) = open(&root, Some("!!!")).unwrap_err();
    assert_eq!(reason, "bad-name");
    assert!(why.contains("!!!"), "{why}");
    assert!(!root.exists());
}

#[test]
fn a_name_of_letters_the_agents_slug_drops_is_refused_too() {
    let (_keep, root) = root();
    assert_eq!(open(&root, Some("京都")).unwrap_err().0, "bad-name");
    assert!(!root.exists());
}

#[test]
fn a_blank_name_is_no_name() {
    let (_keep, root) = root();
    assert!(open(&root, Some("  ")).is_ok());
}

#[test]
fn a_name_an_agent_already_has_is_refused_by_its_slug() {
    let (_keep, root) = root();
    let folder = open(&root, None).unwrap();
    agent(&folder, "2026-11-22-120000+1100-trip-plans");
    let (reason, why) = open(&root, Some("Trip plans!")).unwrap_err();
    assert_eq!(reason, "name-taken");
    assert!(why.contains("2026-11-22-120000+1100-trip-plans"), "{why}");
    // another name, and none, are fine
    assert!(open(&root, Some("Kyoto")).is_ok() && open(&root, None).is_ok());
}

#[test]
fn an_archived_agents_name_is_free() {
    let (_keep, root) = root();
    let folder = open(&root, None).unwrap();
    agent(&folder, "z_archive/2026-11-22-120000+1100-trip-plans");
    assert!(open(&root, Some("Trip plans")).is_ok());
}
