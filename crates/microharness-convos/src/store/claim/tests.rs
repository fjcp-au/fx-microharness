use std::path::{Path, PathBuf};

use microprotocol_util::clock::LocalTime;

use super::*;
use crate::store::AGENTS_DIR;

fn space() -> (tempfile::TempDir, PathBuf, Store) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("m");
    std::fs::create_dir_all(root.join(".microspace").join(AGENTS_DIR)).unwrap();
    let store = Store::for_microspace(&root).with_tmp(root.join("tmp"));
    (dir, root, store)
}

fn claims(root: &Path) -> PathBuf {
    root.join("tmp").join(CLAIMS_DIR)
}

/// claim the stamps of the next `secs` seconds, as other creators would
fn claim_ahead(root: &Path, secs: u64) -> Vec<String> {
    std::fs::create_dir_all(claims(root)).unwrap();
    let now = SystemTime::now();
    (0..secs).map(|s| {
        let stamp = LocalTime::at(now + Duration::from_secs(s)).stamp();
        std::fs::write(claims(root).join(&stamp), "").unwrap();
        stamp
    }).collect()
}

#[test]
fn a_new_agent_claims_its_id_and_steps_past_the_ids_others_have_claimed() {
    let (_d, root, store) = space();
    let taken = claim_ahead(&root, 3);
    let path = store.new_agent(&root, None, |_| false).unwrap();
    let stamp = crate::meta::Meta::read(&path).stamp().unwrap().to_string();
    assert!(!taken.contains(&stamp), "{stamp} was claimed already: {taken:?}");
    assert!(claims(&root).join(&stamp).is_file(), "its own claim is made");
}

#[test]
fn two_creators_racing_in_one_second_claim_different_ids() {
    let (_d, root, _store) = space();
    let start = std::sync::Arc::new(std::sync::Barrier::new(2));
    let racers: Vec<_> = (0..2).map(|_| {
        let (root, start) = (root.clone(), start.clone());
        std::thread::spawn(move || {
            let store = Store::for_microspace(&root).with_tmp(root.join("tmp")); // each its own, as two processes
            start.wait();
            store.claim_stamp(&|_| false).unwrap()
        })
    }).collect();
    let ids: Vec<String> = racers.into_iter().map(|r| r.join().unwrap()).collect();
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn creation_gives_up_naming_the_microspace_when_no_id_can_be_claimed() {
    let (_d, root, store) = space();
    claim_ahead(&root, 5);
    let err = store.claim_stamp_within(&|_| false, Duration::ZERO).unwrap_err();
    assert!(err.to_string().contains(&root.display().to_string()), "{err}");
}

#[test]
fn the_sweep_removes_old_claims_and_keeps_fresh_ones() {
    let (_d, root, store) = space();
    std::fs::create_dir_all(claims(&root)).unwrap();
    for name in ["old", "fresh"] {
        std::fs::write(claims(&root).join(name), "").unwrap();
    }
    let old = std::fs::File::options().write(true).open(claims(&root).join("old")).unwrap();
    old.set_modified(SystemTime::now() - CLAIM_MAX_AGE - Duration::from_secs(60)).unwrap();
    store.claim_stamp(&|_| false).unwrap();
    assert!(!claims(&root).join("old").exists() && claims(&root).join("fresh").exists());
}

#[test]
fn a_tmp_that_is_a_link_is_left_alone_and_the_scan_alone_decides() {
    let (d, root, store) = space();
    let elsewhere = d.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("tmp")).unwrap();
    assert!(store.claim_stamp(&|_| false).is_ok());
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none(), "nothing is made through the link");
}
