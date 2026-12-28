//! The reader of the prompt's files: a link is followed only when it is declared, and any other is kept to be said.

use std::os::unix::fs::symlink;

use super::*;

fn world() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("ms")).unwrap();
    std::fs::create_dir_all(root.join("shared/rules")).unwrap();
    std::fs::write(root.join("shared/AGENTS.md"), "shared text").unwrap();
    std::fs::write(root.join("shared/rules/a.md"), "a rule").unwrap();
    (dir, root)
}

/// a reader that follows the links `pairs` declares (each a link and its target), with the shipped secrets `secrets`
fn declaring_with(pairs: &[(PathBuf, PathBuf)], secrets: &[(PathBuf, bool)]) -> Reader {
    Reader::declaring(Declared::new(pairs.to_vec()), ShippedSecrets { paths: secrets.to_vec(), ..ShippedSecrets::default() })
}

fn declaring(pairs: &[(PathBuf, PathBuf)]) -> Reader {
    declaring_with(pairs, &[])
}

fn os(name: &str) -> &OsStr {
    OsStr::new(name)
}

#[test]
fn a_plain_file_and_folder_are_read_and_nothing_is_said() {
    let (_t, root) = world();
    let reader = declaring(&[]);
    let dir = reader.open(&Spot::under(&root, &["shared"])).unwrap();
    assert_eq!(reader.file(&dir, os("AGENTS.md")).as_deref(), Some("shared text"));
    assert_eq!(reader.file_in(&Spot::under(&root, &["shared", "rules"]), "a.md").as_deref(), Some("a rule"));
    assert!(reader.file(&dir, os("missing.md")).is_none());
    assert!(reader.open(&Spot::under(&root, &["nowhere"])).is_none());
    assert!(reader.refused().is_empty());
}

#[test]
fn a_linked_file_is_followed_only_when_the_link_is_declared() {
    let (_t, root) = world();
    symlink(root.join("shared/AGENTS.md"), root.join("ms/AGENTS.md")).unwrap();
    let ms = Spot::alone(&root.join("ms"));
    // nothing declared, another link declared, or this link declared to another target: left out, and kept to be said
    for reader in [declaring(&[]),
                   declaring(&[(root.join("ms/MEMORY.md"), root.join("shared/AGENTS.md"))]),
                   declaring(&[(root.join("ms/AGENTS.md"), root.join("shared/other.md"))])] {
        assert!(reader.file_in(&ms, "AGENTS.md").is_none());
        let refused = reader.refused();
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].path, root.join("ms/AGENTS.md"));
        assert_eq!(refused[0].real.as_deref(), Some(root.join("shared/AGENTS.md").as_path()));
    }
    let reader = declaring(&[(root.join("ms/AGENTS.md"), root.join("shared/AGENTS.md"))]);
    assert_eq!(reader.file_in(&ms, "AGENTS.md").as_deref(), Some("shared text"));
    assert!(reader.refused().is_empty());
}

#[test]
fn a_linked_folder_is_followed_only_when_the_link_is_declared() {
    let (_t, root) = world();
    symlink(root.join("shared/rules"), root.join("ms/rules")).unwrap();
    let rules = Spot::under(&root, &["ms", "rules"]);
    assert!(declaring(&[]).open(&rules).is_none());
    let reader = declaring(&[(root.join("ms/rules"), root.join("shared/rules"))]);
    let dir = reader.open(&rules).expect("followed");
    assert_eq!(dir.path(), root.join("shared/rules"));
    assert_eq!(reader.files_with(&dir, "md"), [OsString::from("a.md")]);
    assert_eq!(reader.file(&dir, os("a.md")).as_deref(), Some("a rule"));
    assert!(reader.refused().is_empty());
}

#[test]
fn a_declared_folder_does_not_carry_an_undeclared_link_below_it() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::fs::write(root.join("elsewhere/key"), "private").unwrap();
    symlink(root.join("elsewhere/key"), root.join("shared/rules/b.md")).unwrap();
    symlink(root.join("shared/rules"), root.join("ms/rules")).unwrap();
    let reader = declaring(&[(root.join("ms/rules"), root.join("shared/rules"))]);
    let dir = reader.open(&Spot::under(&root, &["ms", "rules"])).expect("followed");
    assert!(reader.file(&dir, os("b.md")).is_none());
    assert_eq!(reader.refused().len(), 1);
}

#[test]
fn a_link_into_the_microspace_is_no_more_followed_than_one_out_of_it() {
    let (_t, root) = world();
    std::fs::write(root.join("ms/notes.md"), "notes").unwrap();
    symlink(root.join("ms/notes.md"), root.join("ms/AGENTS.md")).unwrap();
    let reader = declaring(&[]);
    assert!(reader.file_in(&Spot::alone(&root.join("ms")), "AGENTS.md").is_none());
    assert_eq!(reader.refused().len(), 1);
}

#[test]
fn a_link_that_leads_nowhere_is_said_and_not_followed() {
    let (_t, root) = world();
    symlink(root.join("gone"), root.join("ms/AGENTS.md")).unwrap();
    let reader = declaring(&[]);
    assert!(reader.file_in(&Spot::alone(&root.join("ms")), "AGENTS.md").is_none());
    let refused = reader.refused();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].real, None);
    assert!(refused[0].warning().contains("nowhere"), "{}", refused[0].warning());
}

#[test]
fn a_link_met_twice_is_said_once() {
    let (_t, root) = world();
    symlink(root.join("shared/AGENTS.md"), root.join("ms/AGENTS.md")).unwrap();
    let (reader, ms) = (declaring(&[]), Spot::alone(&root.join("ms")));
    for _ in 0..3 {
        assert!(reader.file_in(&ms, "AGENTS.md").is_none());
    }
    assert_eq!(reader.refused().len(), 1);
}

#[test]
fn a_warning_escapes_and_caps_what_an_agent_chose_and_names_the_entry_to_add() {
    let refused = Refused { path: PathBuf::from("/ms/AGENTS\n\x1b[2J.md"), target: PathBuf::from("/x"), real: Some(PathBuf::from(format!("/{}", "long".repeat(200)))) };
    let text = refused.warning();
    assert!(!text.contains('\n') && !text.contains('\x1b'), "{text:?}");
    assert!(text.contains("AGENTS\\n\\u{1b}[2J.md") && text.contains("..."), "{text}");
    assert!(text.contains("[toolbox.links]"), "{text}");
}

#[test]
fn a_file_with_another_hard_link_is_not_read_and_is_said_once() {
    let (_t, root) = world();
    // a second name for a file the sandbox keeps a command from reading, made inside the folder the prompt reads
    std::fs::hard_link(root.join("shared/AGENTS.md"), root.join("ms/AGENTS.md")).unwrap();
    std::fs::write(root.join("ms/plain.md"), "plain").unwrap();
    let ms = Spot::alone(&root.join("ms"));
    let reader = declaring(&[]);
    assert!(reader.file_in(&ms, "AGENTS.md").is_none());
    assert!(reader.file_in(&ms, "AGENTS.md").is_none());
    assert_eq!(reader.file_in(&ms, "plain.md").as_deref(), Some("plain"));
    let hard = reader.hard_linked();
    assert_eq!(hard, [(root.join("ms/AGENTS.md"), 2)]);
    assert!(reader.refused().is_empty());
    assert!(hard_link_warning(&hard[0].0, hard[0].1).contains("2 hard links"));
    // the same through a declared symlink: the target's other name is refused too
    std::fs::remove_file(root.join("ms/AGENTS.md")).unwrap();
    symlink(root.join("shared/AGENTS.md"), root.join("ms/AGENTS.md")).unwrap();
    std::fs::hard_link(root.join("shared/AGENTS.md"), root.join("shared/second.md")).unwrap();
    let reader = declaring(&[(root.join("ms/AGENTS.md"), root.join("shared/AGENTS.md"))]);
    assert!(reader.file_in(&ms, "AGENTS.md").is_none());
    assert_eq!(reader.hard_linked().len(), 1);
}

#[test]
fn a_declared_link_into_a_shipped_secret_is_never_followed_and_is_kept_to_be_said() {
    let (_t, root) = world();
    std::fs::create_dir_all(root.join("shared/ssh")).unwrap();
    std::fs::write(root.join("shared/ssh/key"), "private").unwrap();
    symlink(root.join("shared/ssh/key"), root.join("ms/AGENTS.md")).unwrap();
    symlink(root.join("shared/ssh"), root.join("ms/rules")).unwrap();
    symlink(root.join("shared/AGENTS.md"), root.join("ms/MEMORY.md")).unwrap();
    let ms = Spot::alone(&root.join("ms"));
    // declared, even with `secret = "ok"` (the reader never sees it): left out, and said; a link beside the secret is followed
    let reader = declaring_with(&[(root.join("ms/AGENTS.md"), root.join("shared/ssh/key")),
                                  (root.join("ms/rules"), root.join("shared/ssh")),
                                  (root.join("ms/MEMORY.md"), root.join("shared/AGENTS.md"))],
                                &[(root.join("shared/ssh"), true)]);
    assert_eq!(reader.file_in(&ms, "AGENTS.md"), None);
    assert!(reader.open(&Spot::under(&root, &["ms", "rules"])).is_none());
    assert_eq!(reader.file_in(&ms, "MEMORY.md").as_deref(), Some("shared text"));
    assert!(reader.refused().is_empty());
    let into = reader.into_secrets();
    assert_eq!(into, [(root.join("ms/AGENTS.md"), root.join("shared/ssh/key"), root.join("shared/ssh")),
                      (root.join("ms/rules"), root.join("shared/ssh"), root.join("shared/ssh"))]);
    let said = secret_link_warning(&into[0].0, &into[0].1, &into[0].2);
    assert!(said.starts_with("[symlink: ") && said.contains("shared/ssh/key") && said.contains("is not followed"), "{said}");
}

#[test]
fn a_name_the_rewrite_sends_elsewhere_is_read_from_there() {
    let (_t, root) = world();
    std::fs::write(root.join("ms/AGENTS.md"), "production text").unwrap();
    std::fs::create_dir_all(root.join("ms/rules")).unwrap();
    std::fs::write(root.join("ms/rules/a.md"), "production rule").unwrap();
    // the rewrite names this test's own folder alone, so other tests in the process are not touched
    let (from, to) = (root.join("ms"), root.join("shared"));
    // the rewrite is process-wide and stays set: harmless, as nextest runs each test in its own process and this one names only its own folder
    confined::set_rewrite(move |p| p.strip_prefix(&from).map(|rest| to.join(rest)).unwrap_or_else(|_| p.to_path_buf()));
    let reader = declaring(&[]);
    let dir = reader.open(&Spot::under(&root, &["ms"])).unwrap();
    // the file in a folder, and a folder the file is then read from, both come from the install's own copy
    assert_eq!(reader.file(&dir, os("AGENTS.md")).as_deref(), Some("shared text"));
    let rules = reader.folder(&dir, os("rules")).unwrap();
    assert_eq!(reader.file(&rules, os("a.md")).as_deref(), Some("a rule"));
}
