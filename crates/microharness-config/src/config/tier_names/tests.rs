use super::*;

#[test]
fn small_is_medium_and_tiny_is_small_and_nothing_else_moves() {
    assert_eq!((renamed("small"), renamed("tiny")), (Some("medium"), Some("small")));
    assert_eq!((renamed("large"), renamed("medium"), renamed("huge"), renamed("")), (None, None, None, None));
}

#[test]
fn the_config_tier_is_renamed_keeping_its_comment_and_its_quotes() {
    let text = "[inference]\ntier = \"small\"   # my choice\n";
    assert_eq!(rename_text(text).unwrap(), "[inference]\ntier = \"medium\"   # my choice\n");
    assert_eq!(rename_text("[inference]\ntier='tiny'\n").unwrap(), "[inference]\ntier='small'\n");
    assert_eq!(rename_text("[inference]\n  tier   =   \"small\"\n").unwrap(), "[inference]\n  tier   =   \"medium\"\n");
}

#[test]
fn a_tier_outside_inference_or_one_that_is_not_old_is_left_alone() {
    assert_eq!(rename_text("[inference]\ntier = \"large\"\n"), None);
    assert_eq!(rename_text("[inference]\ntier = \"medium\"\n"), None);
    assert_eq!(rename_text("[agent]\ntier = \"small\"\n"), None);
    assert_eq!(rename_text("[inference]\ntiers = \"small\"\n"), None);
    assert_eq!(rename_text("[inference]\n# tier = \"small\"\n"), None);
    assert_eq!(rename_text("[inference.providers.x.models.small]\nid = \"small\"\n"), None);
}

#[test]
fn the_keys_of_a_tiers_table_are_renamed_at_once_and_its_models_are_not() {
    let text = "[inference.providers.claude-code.tiers]\nlarge = \"fable\"\nsmall = \"tiny\"   # a model called tiny\ntiny = \"small\"\n\n[other]\nsmall = 1\n";
    let new = "[inference.providers.claude-code.tiers]\nlarge = \"fable\"\nmedium = \"tiny\"   # a model called tiny\nsmall = \"small\"\n\n[other]\nsmall = 1\n";
    assert_eq!(rename_text(text).unwrap(), new);
    assert_eq!(rename_text("[ inference . providers . \"x\" . tiers ]\n\"small\" = \"a\"\n").unwrap(),
               "[ inference . providers . \"x\" . tiers ]\n\"medium\" = \"a\"\n");
}

#[test]
fn an_inline_tiers_table_and_a_dotted_key_are_renamed_the_same_way() {
    let text = "[inference.providers.x]\ndefault-model = \"small\"\ntiers = { large = \"a\", small = \"b\", \"tiny\" = \"small\" }  # small, tiny\ntiers.small = \"c\"\n";
    let new = "[inference.providers.x]\ndefault-model = \"small\"\ntiers = { large = \"a\", medium = \"b\", \"small\" = \"small\" }  # small, tiny\ntiers.medium = \"c\"\n";
    assert_eq!(rename_text(text).unwrap(), new);
    assert_eq!(rename_text("[inference.providers.x]\ntiers = { large = \"small, tiny = x\" }\n"), None);
}

#[test]
fn a_text_with_nothing_to_rename_comes_back_as_none() {
    assert_eq!(rename_text(""), None);
    assert_eq!(rename_text("format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = []\n"), None);
}

fn dir_with(files: &[(&str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = files.iter().map(|(name, text)| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }).collect();
    let state = dir.path().join("state").join(STATE_FILE);
    (dir, paths, state)
}

const OLD: &str = "format = \"fx-microspace-config\"\nversion = 2\n\n[inference]\ntier = \"small\"\n";

#[test]
fn a_file_is_renamed_once_marked_and_reported_and_a_second_start_leaves_it_alone() {
    let (_dir, files, state) = dir_with(&[("a.toml", OLD)]);
    let said = migrate_files(&files, &state);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("a.toml") && !said[0].warning, "{said:?}");
    let once = std::fs::read_to_string(&files[0]).unwrap();
    assert_eq!(once, format!("{}\n{MARK}\n", OLD.replace("small", "medium")));
    // run again: the file is not read as old, so its medium does not move
    assert!(migrate_files(&files, &state).is_empty());
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), once);
}

#[test]
fn a_small_written_after_the_rename_means_haiku_and_stays() {
    let (_dir, files, state) = dir_with(&[("a.toml", "format = \"fx-microspace-config\"\nversion = 2\n")]);
    assert!(migrate_files(&files, &state).is_empty());
    // the file had nothing to rename when it was looked at; the person now picks small, the new small
    std::fs::write(&files[0], OLD).unwrap();
    assert!(migrate_files(&files, &state).is_empty());
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), OLD);
    // a file that did not exist then is the same, once its path has been listed
    let later = files[0].with_file_name("b.toml");
    let all = vec![files[0].clone(), later.clone()];
    assert!(migrate_files(&all, &state).is_empty());
    std::fs::write(&later, OLD).unwrap();
    assert!(migrate_files(&all, &state).is_empty());
    assert_eq!(std::fs::read_to_string(&later).unwrap(), OLD);
}

#[test]
fn a_marked_file_from_another_machine_is_not_renamed_again() {
    let marked = format!("{OLD}\n{MARK}\n");
    let (_dir, files, state) = dir_with(&[("a.toml", &marked)]);
    assert!(migrate_files(&files, &state).is_empty());
    assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), marked);
}

#[test]
fn a_missing_file_is_skipped_and_the_others_are_still_renamed() {
    let (dir, mut files, state) = dir_with(&[("a.toml", OLD), ("c.toml", "[inference.providers.x.tiers]\ntiny = \"m\"\n")]);
    files.insert(0, dir.path().join("missing.toml"));
    assert_eq!(migrate_files(&files, &state).len(), 2);
    assert!(std::fs::read_to_string(&files[2]).unwrap().starts_with("[inference.providers.x.tiers]\nsmall = \"m\"\n"));
    let listed = std::fs::read_to_string(&state).unwrap();
    assert_eq!(listed.lines().count(), 3, "{listed}");
}


fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn listed(state: &Path) -> String {
    std::fs::read_to_string(state).unwrap_or_default()
}

#[test]
fn a_link_at_the_file_is_not_followed_and_is_warned_of_and_looked_at_again() {
    let (dir, files, state) = dir_with(&[("real.toml", OLD)]);
    let link = dir.path().join("link.toml");
    std::os::unix::fs::symlink(&files[0], &link).unwrap();
    let said = migrate_files(std::slice::from_ref(&link), &state);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].warning && said[0].text.contains("link.toml") && said[0].text.contains("real.toml"), "{said:?}");
    assert_eq!(read(&files[0]), OLD);
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(!listed(&state).contains("link.toml"), "left out of the state file");
    assert_eq!(migrate_files(&[link], &state).len(), 1);
}

#[test]
fn a_link_at_the_temp_name_is_not_written_through() {
    let (dir, files, _state) = dir_with(&[("a.toml", OLD), ("victim.txt", "keep")]);
    std::os::unix::fs::symlink(&files[1], dir.path().join(".a.toml.fixed.tmp")).unwrap();
    let (list, notice) = migrate_one(&files[0], &|_| ".a.toml.fixed.tmp".to_string());
    assert!(!list && notice.is_none(), "{notice:?}");
    assert_eq!(read(&files[1]), "keep");
    assert_eq!(read(&files[0]), OLD);
}

#[test]
fn the_new_file_keeps_the_mode_and_no_temp_file_is_left() {
    let (dir, files, state) = dir_with(&[("a.toml", OLD), ("b.toml", OLD)]);
    std::fs::set_permissions(&files[0], std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(&files[1], std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(migrate_files(&files, &state).len(), 2);
    for (file, mode) in files.iter().zip([0o600, 0o640]) {
        assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o7777, mode, "{}", file.display());
    }
    let mut names: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["a.toml", "b.toml", "state"]);
}

#[test]
fn a_shape_the_line_editor_misses_leaves_the_file_as_it_is_and_names_the_old_names() {
    let top = "format = \"fx-microspace-config\"\nversion = 2\ninference.tier = \"small\"\n";
    let dotted = "[inference]\nproviders.x.tiers.small = \"a\"\n";
    let in_string = "note = '''\n[inference]\ntier = \"small\"\n'''\n\n[inference]\ntier = \"tiny\"\n";
    for (n, text) in [top, dotted, in_string].into_iter().enumerate() {
        let (_dir, files, state) = dir_with(&[("a.toml", text)]);
        let said = migrate_files(&files, &state);
        assert_eq!(said.len(), 1, "case {n}: {said:?}");
        assert!(said[0].warning, "case {n}: {said:?}");
        assert_eq!(read(&files[0]), text, "case {n}");
        assert!(listed(&state).contains("a.toml"), "case {n}: said once");
        if n == 0 {
            assert!(said[0].text.contains("inference.tier = \"small\" to \"medium\""), "{said:?}");
        }
    }
}

#[test]
fn a_tiers_table_that_would_collide_is_left_alone() {
    let text = "[inference.providers.x.tiers]\nsmall = \"a\"\nmedium = \"b\"\n";
    let (_dir, files, state) = dir_with(&[("a.toml", text)]);
    let said = migrate_files(&files, &state);
    assert!(said.len() == 1 && said[0].warning, "{said:?}");
    assert_eq!(read(&files[0]), text);
}

#[test]
fn a_file_that_does_not_parse_is_left_alone_and_looked_at_again() {
    let (_dir, files, state) = dir_with(&[("a.toml", "[inference\ntier = \"small\"\n")]);
    assert!(migrate_files(&files, &state).is_empty());
    assert_eq!(read(&files[0]), "[inference\ntier = \"small\"\n");
    assert!(!listed(&state).contains("a.toml"));
}

#[test]
fn the_shipped_defaults_are_not_renamed_and_an_edited_copy_is() {
    let shipped = config_tiers::with_defaults_header("1.0.0", OLD);
    let edited = format!("{shipped}# mine\n");
    let (_dir, files, state) = dir_with(&[("shipped.toml", &shipped), ("edited.toml", &edited)]);
    let said = migrate_files(&files, &state);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("edited.toml"), "{said:?}");
    assert_eq!(read(&files[0]), shipped);
    assert!(read(&files[1]).contains("tier = \"medium\""));
}
