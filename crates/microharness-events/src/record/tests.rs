use super::*;

// the recorder is one per process: the whole flow is one test
#[test]
fn the_emergency_marks_raise_the_version_and_the_two_views_follow() {
    let dir = tempfile::tempdir().unwrap();
    let conversation = dir.path().join("2026-11-28-conv");
    std::fs::create_dir_all(&conversation).unwrap();
    create(&conversation).unwrap();
    record(&Body::User { text: "main one".into() });

    // no emergency entry yet: version 1, the whole segment in both views
    assert_eq!(header_version(), 1);
    assert_eq!(entries_for_send(false).len(), 1);
    assert!(!on_emergency_provider());

    // the `on` mark raises the header, and appends after it still reach the same file
    let on = emergency_mark(Mark::On, "fireworks", "alice").unwrap();
    assert_eq!(on.seq(), Some(2));
    assert_eq!(header_version(), 2);
    assert!(on_emergency_provider());
    record(&Body::User { text: "emergency one".into() });
    record(&Body::User { text: "emergency two".into() });
    sync();
    let on_disk = segment::load(&conversation).unwrap();
    assert_eq!(on_disk.header.version, 2);
    assert_eq!(on_disk.entries.len(), 4);
    assert_eq!(texts(&entries_for_send(true)), vec!["emergency one", "emergency two"]);
    assert_eq!(texts(&entries_for_send(false)), vec!["main one", "emergency one", "emergency two"]);
    assert_eq!(latest_emergency_mark(), Some((true, "fireworks".to_string(), "alice".to_string())));

    // a compaction while on is of the emergency context alone: the summary, and the copies the core kept
    compacted("S", "micro", 1, Some(100), Some(10));
    sync();
    let view = entries_for_send(true);
    assert_eq!(view.len(), 2);
    assert_eq!(view[0].str_field("text"), context::compaction_text("S"));
    assert_eq!(view[1].str_field("text"), "emergency two");
    assert!(view[1].kept());
    let normal = entries_for_send(false);
    assert_eq!(texts(&normal), vec!["main one".to_string(), context::compaction_text("S"), "emergency two".into()]);
    assert_eq!(segment::load(&conversation).unwrap().name, on_disk.name, "no new segment");

    // a clear
    emergency_cleared("test").unwrap();
    assert!(entries_for_send(true).is_empty());
    assert_eq!(texts(&entries_for_send(false)), vec!["main one"]);

    // back: the whole segment, a normal compaction carries the normal view and no marks into version 1
    emergency_mark(Mark::Off, "fireworks", "alice").unwrap();
    assert!(!on_emergency_provider());
    record(&Body::User { text: "main two".into() });
    assert_eq!(texts(&entries_for_send(false)), vec!["main one", "main two"]);
    compacted("T", "micro", 2, None, None);
    let after = segment::load(&conversation).unwrap();
    assert_eq!(after.header.version, 1);
    assert!(after.entries.iter().all(|e| !e.kind().starts_with("emergency")));
    assert_eq!(after.entries.iter().filter(|e| e.kept()).count(), 2);

    // a compaction that reports what its request cost writes it on the compaction entry; one that does not writes none
    let compaction = |entries: &[Entry]| entries.iter().find_map(|e| match e.body() {
        Body::Compaction { usage, .. } => Some(usage),
        _ => None,
    });
    assert_eq!(compaction(&after.entries), Some(None), "the plain call records no usage");
    let usage = microprotocol::core_wire::CompactionUsage { input: Some(9_000), cache_read: Some(8_000), output: Some(300), ..Default::default() };
    compacted_with_usage("U", "micro", 1, Some(9_000), Some(400), Some(usage.clone()));
    let last = segment::load(&conversation).unwrap();
    assert_eq!(compaction(&last.entries), Some(Some(usage)), "the entry carries the request's usage");
    close();
}

fn header_version() -> u64 {
    let path = segment_path().unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let header: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    header["version"].as_u64().unwrap()
}

fn texts(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.str_field("text").to_string()).collect()
}
