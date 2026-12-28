use super::*;

/// the record is one per process: tests that write one take turns (nextest runs each alone; `cargo test` doesn't)
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// the names of the files in `folder`, sorted
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn a_record_is_written_whole_with_its_lock_held_and_dropped_with_it() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("fenced");
    let pid = std::process::id();
    write(&folder, &["/a/notes".to_string()]).unwrap();
    assert!(held());
    assert_eq!(names(&folder), vec![record_name(pid), lock_name(pid)]);
    let body: serde_json::Value = serde_json::from_slice(&std::fs::read(folder.join(record_name(pid))).unwrap()).unwrap();
    assert_eq!(body["paths"], serde_json::json!(["/a/notes"]));
    assert!(body["written"].as_str().is_some_and(|w| !w.is_empty()));

    // the lock is held: another open of it can't take it
    let other = File::open(folder.join(lock_name(pid))).unwrap();
    assert!(!flock(&other, libc::LOCK_EX | libc::LOCK_NB));

    // written again, it is replaced whole, and no part file stays
    write(&folder, &[]).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&std::fs::read(folder.join(record_name(pid))).unwrap()).unwrap();
    assert_eq!(body["paths"], serde_json::json!([]));
    assert_eq!(names(&folder), vec![record_name(pid), lock_name(pid)]);

    drop_record();
    assert!(!held());
    assert!(names(&folder).is_empty());
    assert!(flock(&other, libc::LOCK_EX | libc::LOCK_NB), "the lock is free once dropped");
    drop_record(); // nothing to drop: no harm
}

#[test]
fn a_writer_sweeps_stale_records_and_keeps_live_ones() {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("fenced");
    std::fs::create_dir(&folder).unwrap();
    // 4000004: a lone lock; 4000005: a record half written, its lock left; 4000006: a part with no lock
    for name in ["4000001.json", "4000001.lock", "4000002.json", "4000003.json", "4000003.lock", "4000003.json.part", "4000004.lock",
                 "4000005.json.part", "4000005.lock", "4000006.json.part", "notes.txt"] {
        std::fs::write(folder.join(name), b"{}").unwrap();
    }
    // 4000003's writer is alive: its lock is held
    let live = File::open(folder.join("4000003.lock")).unwrap();
    assert!(flock(&live, libc::LOCK_EX));

    write(&folder, &[]).unwrap();
    let pid = std::process::id();
    let mut want = vec!["4000003.json".to_string(), "4000003.json.part".to_string(), "4000003.lock".to_string(), "notes.txt".to_string(),
                        record_name(pid), lock_name(pid)];
    want.sort();
    assert_eq!(names(&folder), want, "the stale files are gone (records, lone locks, half-written records); a live writer's stay");
    drop_record();
}

#[test]
fn the_folder_is_mitps_under_the_state_folder() {
    let folder = folder();
    assert!(folder.starts_with(microprotocol_util::locations::state_dir()));
    assert!(folder.ends_with("macroharness/fenced"));
}
