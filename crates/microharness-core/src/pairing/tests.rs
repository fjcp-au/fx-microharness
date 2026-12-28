//! The ladder, the identity calls and the hash, on real files in a temporary microspace.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use super::*;

/// a microspace's directory (its `.microspace/` made)
fn microspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join(".microspace")).unwrap();
    dir
}

const TEXT: &str = "the quick brown fox jumps over the lazy dog, twice over, so that the text is long enough to search for\n";

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn hash(root: &Path, relative: &str) -> FileHash {
    hash_file(&root.join(relative)).expect("a hash")
}

#[test]
fn a_hash_is_the_sha256_of_the_bytes_with_the_size_and_a_time() {
    let root = microspace();
    write(root.path(), "abc.txt", "abc");
    let h = hash(root.path(), "abc.txt");
    assert_eq!(h.value, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!((h.algorithm.as_str(), h.size), ("sha256", 3));
    assert!(h.is_usable());
    assert!(h.at.contains('T'), "{}", h.at);
}

#[test]
fn a_file_too_big_to_hash_is_left_unhashed() {
    let root = microspace();
    let path = root.path().join("big.bin");
    fs::File::create(&path).unwrap().set_len(MAX_HASHED_BYTES + 1).unwrap();
    assert_eq!(hash_file(&path), None);
    assert_eq!(hash_file(&root.path().join("missing")), None);
    assert_eq!(hash_file(root.path()), None, "a directory");
}

#[test]
fn an_id_names_its_volume_on_macos_and_leads_back_to_its_path() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let id = file_id(&root.path().join("a.md")).expect("an ID");
    assert_eq!(id.volume.is_some(), cfg!(target_os = "macos"), "{id:?}");
    if let Some(volume) = &id.volume {
        assert_eq!(volume.len(), 36, "{volume}");
        assert!(volume.chars().all(|c| c == '-' || c.is_ascii_digit() || c.is_ascii_uppercase()), "upper-case hex: {volume}");
        assert_eq!(path_of(&id).map(|p| fs::canonicalize(p).unwrap()), Some(fs::canonicalize(root.path().join("a.md")).unwrap()));
        // a volume that is not mounted leads nowhere
        let elsewhere = FileId { volume: Some("00000000-0000-0000-0000-000000000000".into()), ..id.clone() };
        assert_eq!(path_of(&elsewhere), None);
    }
}

#[test]
fn a_folder_record_has_the_id_the_names_and_the_volume() {
    let root = microspace();
    write(root.path(), "docs/b.md", "b");
    write(root.path(), "docs/a.md", "a");
    write(root.path(), "docs/.hidden", "h");
    let record = cwd_id(&root.path().join("docs")).expect("a record");
    assert_eq!(record.children, [".hidden", "a.md", "b.md"]);
    assert!(record.dir_id.same_file(&FileId::of(&root.path().join("docs")).unwrap()));
    assert_eq!(record.dir_id.volume.is_some(), cfg!(target_os = "macos"));
    assert_eq!(cwd_id(&root.path().join("nowhere")), None);
}

#[test]
fn a_path_that_still_names_a_file_ends_the_ladder_whatever_the_hash_says() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let stale = FileHash::sha256("0".repeat(64), 5, "2026-11-19T10:00:00+11:00".to_string());
    assert_eq!(ladder(root.path(), "a.md", None, Some(&stale)), Pairing::Path);
}

#[cfg(target_os = "macos")]
#[test]
fn a_renamed_file_is_found_by_its_id() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let id = file_id(&root.path().join("a.md")).unwrap();
    fs::create_dir(root.path().join("sub")).unwrap();
    fs::rename(root.path().join("a.md"), root.path().join("sub/renamed.md")).unwrap();
    assert_eq!(ladder(root.path(), "a.md", Some(&id), None), Pairing::Moved { to: "sub/renamed.md".into(), by: Rung::FileId });
}

#[cfg(target_os = "macos")]
#[test]
fn an_id_that_leads_outside_the_microspace_or_into_its_private_places_finds_nothing() {
    let root = microspace();
    let outside = microspace();
    write(outside.path(), "a.md", TEXT);
    let id = file_id(&outside.path().join("a.md")).unwrap();
    assert_eq!(ladder(root.path(), "a.md", Some(&id), None), Pairing::Orphaned { candidates: vec![] });
    write(root.path(), ".microspace/a.md", TEXT);
    let private = file_id(&root.path().join(".microspace/a.md")).unwrap();
    assert_eq!(ladder(root.path(), "a.md", Some(&private), None), Pairing::Orphaned { candidates: vec![] });
}

#[test]
fn a_replaced_file_is_found_by_its_content() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let (id, h) = (file_id(&root.path().join("a.md")).unwrap(), hash(root.path(), "a.md"));
    fs::remove_file(root.path().join("a.md")).unwrap();
    write(root.path(), "archive/2026/a-copy.md", TEXT); // a new file: another inode
    write(root.path(), "archive/other.md", "something else entirely\n");
    assert_eq!(ladder(root.path(), "a.md", Some(&id), Some(&h)), Pairing::Moved { to: "archive/2026/a-copy.md".into(), by: Rung::Hash });
}

#[test]
fn several_matches_go_to_the_one_with_the_old_name_else_they_are_candidates() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let h = hash(root.path(), "a.md");
    fs::remove_file(root.path().join("a.md")).unwrap();
    write(root.path(), "x/a.md", TEXT);
    write(root.path(), "y/b.md", TEXT);
    assert_eq!(ladder(root.path(), "a.md", None, Some(&h)), Pairing::Moved { to: "x/a.md".into(), by: Rung::Hash }, "the old name");
    write(root.path(), "z/a.md", TEXT);
    assert_eq!(
        ladder(root.path(), "a.md", None, Some(&h)),
        Pairing::Orphaned { candidates: vec!["x/a.md".into(), "z/a.md".into(), "y/b.md".into()] },
        "two with the old name: neither is chosen, those first"
    );
    fs::remove_file(root.path().join("x/a.md")).unwrap();
    fs::remove_file(root.path().join("z/a.md")).unwrap();
    write(root.path(), "y/c.md", TEXT);
    assert_eq!(
        ladder(root.path(), "a.md", None, Some(&h)),
        Pairing::Orphaned { candidates: vec!["y/b.md".into(), "y/c.md".into()] },
        "none with the old name"
    );
}

#[test]
fn candidates_are_at_most_the_most_an_about_may_list() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let h = hash(root.path(), "a.md");
    fs::remove_file(root.path().join("a.md")).unwrap();
    for n in 0..MAX_CANDIDATES + 3 {
        write(root.path(), &format!("copy-{n}.md"), TEXT);
    }
    let Pairing::Orphaned { candidates } = ladder(root.path(), "a.md", None, Some(&h)) else { panic!("an orphan") };
    assert_eq!(candidates.len(), MAX_CANDIDATES);
}

#[test]
fn nothing_matching_is_an_orphan() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let (id, h) = (file_id(&root.path().join("a.md")).unwrap(), hash(root.path(), "a.md"));
    fs::remove_file(root.path().join("a.md")).unwrap();
    write(root.path(), "b.md", "not the same\n");
    assert_eq!(ladder(root.path(), "a.md", Some(&id), Some(&h)), Pairing::Orphaned { candidates: vec![] });
    assert_eq!(ladder(root.path(), "a.md", None, None), Pairing::Orphaned { candidates: vec![] }, "nothing to go by");
}

#[test]
fn a_file_too_small_or_too_big_is_not_searched_for() {
    let root = microspace();
    write(root.path(), "tiny.md", "short\n");
    let tiny = hash(root.path(), "tiny.md");
    fs::remove_file(root.path().join("tiny.md")).unwrap();
    write(root.path(), "copy.md", "short\n");
    assert_eq!(ladder(root.path(), "tiny.md", None, Some(&tiny)), Pairing::Orphaned { candidates: vec![] });
    let empty = FileHash::sha256("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", 0, "2026-11-19T10:00:00+11:00".to_string());
    write(root.path(), "empty.md", "");
    assert_eq!(ladder(root.path(), "gone.md", None, Some(&empty)), Pairing::Orphaned { candidates: vec![] });
    let big = FileHash::sha256("a".repeat(64), MAX_HASHED_BYTES + 1, "2026-11-19T10:00:00+11:00".to_string());
    assert_eq!(ladder(root.path(), "gone.md", None, Some(&big)), Pairing::Orphaned { candidates: vec![] });
}

#[test]
fn the_search_leaves_out_private_places_nested_microspaces_and_symlinks() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let h = hash(root.path(), "a.md");
    fs::remove_file(root.path().join("a.md")).unwrap();
    write(root.path(), ".git/objects/a.md", TEXT);
    write(root.path(), ".microspace/notes/a.md", TEXT);
    write(root.path(), "nested/.microspace/keep", "");
    write(root.path(), "nested/a.md", TEXT);
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "a.md", TEXT);
        std::os::unix::fs::symlink(outside.path().join("a.md"), root.path().join("link.md")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("linked-dir")).unwrap();
        assert_eq!(search(root.path(), &h), Vec::<String>::new());
    }
    #[cfg(not(unix))]
    assert_eq!(search(root.path(), &h), Vec::<String>::new());
    write(root.path(), "deep/er/a.md", TEXT);
    assert_eq!(search(root.path(), &h), ["deep/er/a.md"]);
}

#[test]
fn the_search_skips_what_git_ignores() {
    let root = microspace();
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };
    if !git(&["init", "-q"]) {
        eprintln!("skipped: git can't make a repository here");
        return;
    }
    write(root.path(), ".gitignore", "*.log\nbuild/\n");
    write(root.path(), "a.md", TEXT);
    let h = hash(root.path(), "a.md");
    fs::remove_file(root.path().join("a.md")).unwrap();
    write(root.path(), "build/a.md", TEXT);
    write(root.path(), "run.log", TEXT);
    assert_eq!(search(root.path(), &h), Vec::<String>::new());
    write(root.path(), "kept/a.md", TEXT);
    assert_eq!(search(root.path(), &h), ["kept/a.md"]);
}

#[test]
fn the_search_stops_at_its_limits() {
    let root = microspace();
    write(root.path(), "a.md", TEXT);
    let h = hash(root.path(), "a.md");
    fs::remove_file(root.path().join("a.md")).unwrap();
    // the same size, another content: each costs a hash
    for n in 0..4 {
        write(root.path(), &format!("d{n}.md"), &TEXT.replace("fox", &format!("f{n}x")));
    }
    write(root.path(), "z.md", TEXT);
    assert_eq!(search_within(root.path(), &h, 4, Duration::from_secs(60)), Vec::<String>::new(), "four files hashed, the match was fifth");
    assert_eq!(search_within(root.path(), &h, 5, Duration::from_secs(60)), ["z.md"]);
    assert_eq!(search_within(root.path(), &h, 200, Duration::ZERO), Vec::<String>::new(), "out of time");
}

/// a mounted volume other than the one the temporary directory is on, where a
/// directory can be made (None: there is none, or it can't be written)
#[cfg(target_os = "macos")]
fn external_volume() -> Option<tempfile::TempDir> {
    let here = platform::volume_uuid(&std::env::temp_dir())?;
    for entry in fs::read_dir("/Volumes").ok()?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if platform::volume_uuid(&path).is_some_and(|v| v != here) {
            if let Ok(dir) = tempfile::tempdir_in(&path) {
                return Some(dir);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
#[test]
fn a_file_on_an_external_volume_is_found_on_that_volume() {
    let Some(external) = external_volume() else {
        eprintln!("skipped: no writable external volume is mounted");
        return;
    };
    let root = external.path();
    fs::create_dir(root.join(".microspace")).unwrap();
    write(root, "a.md", TEXT);
    let id = file_id(&root.join("a.md")).unwrap();
    let here = file_id(&std::env::temp_dir()).unwrap();
    assert_ne!(id.volume, here.volume, "the volume is what tells them apart");
    fs::rename(root.join("a.md"), root.join("moved.md")).unwrap();
    assert_eq!(ladder(root, "a.md", Some(&id), None), Pairing::Moved { to: "moved.md".into(), by: Rung::FileId });
}
