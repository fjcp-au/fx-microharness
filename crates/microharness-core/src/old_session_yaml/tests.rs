use super::*;

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// a file at `path` with `text`, last written `ago` before `now`
fn file(path: &Path, text: &str, now: SystemTime, ago: Duration) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(now - ago).unwrap();
}

const LOG: &str = "---\nformat: mica-session-log\nversion: 1\n---\nlog-entry: {}\n";

#[test]
fn the_old_logs_move_with_their_times_and_nothing_else_is_touched() {
    let dir = tempfile::tempdir().unwrap();
    let (state, into) = (dir.path().join("state"), dir.path().join("state/logs/fx-microharness/session-yaml"));
    let now = SystemTime::now();
    file(&state.join("ms-2026-10-05-180213+1100.yaml"), LOG, now, HOUR);
    file(&state.join("ms-2026-10-06-090000+1100.unversioned.yaml"), "log-entry: {}\n", now, HOUR);
    file(&state.join("session-log.yaml"), "", now, DAY);
    // from before the header: its first document is an entry
    file(&state.join("fx-agents-arch-2026-10-24-170527+1100.yaml"), "---\nlog-entry:\n  kind: start\n", now, DAY * 3);
    file(&state.join("short.yaml"), "---\nlog-entry:", now, DAY);
    // not a session log, still written, not YAML, in a folder: all stay where they are
    file(&state.join("other.yaml"), "format: something-else\n", now, HOUR);
    file(&state.join("entries.yaml"), "---\nlog-entries: []\n", now, HOUR);
    file(&state.join("ms-2026-12-06-000000+0800.yaml"), LOG, now, Duration::from_secs(60));
    file(&state.join("usage-limits.json"), "{}", now, DAY);
    file(&state.join("audit/ms-2026-10-05-180213+1100.yaml"), LOG, now, DAY);
    file(&state.join("archive/session-log.yaml"), LOG, now, DAY);
    std::os::unix::fs::symlink(state.join("audit/ms-2026-10-05-180213+1100.yaml"), state.join("linked.unversioned.yaml")).unwrap();

    let tidied = tidy_in(&state, &into, now);
    assert_eq!(tidied, Tidied {
        moved: vec!["fx-agents-arch-2026-10-24-170527+1100.yaml".into(), "ms-2026-10-05-180213+1100.yaml".into(),
                    "ms-2026-10-06-090000+1100.unversioned.yaml".into(), "session-log.yaml".into(), "short.yaml".into()],
        deleted: vec![], failed: vec![],
    });
    let moved = std::fs::metadata(into.join("ms-2026-10-05-180213+1100.yaml")).unwrap();
    assert_eq!(moved.modified().unwrap(), now - HOUR, "its modification time is kept");
    for stays in ["other.yaml", "entries.yaml", "ms-2026-12-06-000000+0800.yaml", "usage-limits.json", "audit/ms-2026-10-05-180213+1100.yaml",
                  "archive/session-log.yaml"] {
        assert!(state.join(stays).is_file(), "{stays} is untouched");
    }
    assert!(std::fs::symlink_metadata(state.join("linked.unversioned.yaml")).unwrap().file_type().is_symlink(), "a link stays");
}

#[test]
fn a_name_already_moved_stays_for_a_later_start() {
    let dir = tempfile::tempdir().unwrap();
    let (state, into) = (dir.path().join("state"), dir.path().join("moved"));
    let now = SystemTime::now();
    file(&state.join("session-log.yaml"), "new", now, HOUR);
    file(&into.join("session-log.yaml"), "old", now, DAY);
    assert_eq!(tidy_in(&state, &into, now), Tidied::default());
    assert_eq!(std::fs::read_to_string(into.join("session-log.yaml")).unwrap(), "old");
    assert!(state.join("session-log.yaml").is_file());
}

#[test]
fn a_moved_file_goes_after_thirty_days_and_the_folder_once_empty() {
    let dir = tempfile::tempdir().unwrap();
    let (state, into) = (dir.path().join("state"), dir.path().join("moved"));
    let now = SystemTime::now();
    file(&into.join("a.yaml"), LOG, now, DAY * 31);
    file(&into.join("b.yaml"), LOG, now, DAY * 29);
    let tidied = tidy_in(&state, &into, now);
    assert_eq!((tidied.deleted, tidied.failed), (vec!["a.yaml".to_string()], vec![]));
    assert!(into.join("b.yaml").is_file());

    let tidied = tidy_in(&state, &into, now + DAY * 2);
    assert_eq!(tidied.deleted, vec!["b.yaml".to_string()]);
    assert!(!into.exists(), "the empty folder goes");
}

#[test]
fn no_state_dir_and_no_folder_is_nothing_to_do() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(tidy_in(&dir.path().join("none"), &dir.path().join("moved"), SystemTime::now()), Tidied::default());
    assert!(!dir.path().join("moved").exists(), "no folder is made for nothing");
}
