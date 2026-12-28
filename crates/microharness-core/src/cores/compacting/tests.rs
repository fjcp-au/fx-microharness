use microharness_events::events::{Severity, Voice};

use super::*;

fn notice(text: &str) -> Event {
    Event::Notice { text: text.into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info }
}

/// the `title` lines sent since the last call, as (activity, step)
fn titles() -> Vec<(String, Option<String>)> {
    let lines = events::test_recorded();
    events::test_record_on();
    lines.iter().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["type"] == "title")
        .map(|v| (v["activity"].as_str().unwrap_or("").to_string(), v["step"].as_str().map(str::to_string)))
        .collect()
}

fn compacting() -> (String, Option<String>) {
    ("working".into(), Some("compacting".into()))
}

fn working() -> (String, Option<String>) {
    ("working".into(), None)
}

#[test]
fn the_cores_lines_open_and_close_a_compaction() {
    let progress = |t: &str| Event::Progress { text: t.into() };
    let done = Event::ProgressDone { text: "done.".into(), blank_after: false };
    assert_eq!(signal(&progress("Compacting... "), false), Some(true), "the micro core's");
    assert_eq!(signal(&notice("Compacting..."), false), Some(true), "the claude core's");
    assert_eq!(signal(&done, true), Some(false));
    assert_eq!(signal(&notice("[compacted: 1 → 2 tokens]"), true), Some(false));
    assert_eq!(signal(&notice("[compaction failed: no]"), true), Some(false));
    assert_eq!(signal(&done, false), None, "another progress line's close, with none running");
    assert_eq!(signal(&notice("[compacted: 1 → 2 tokens]"), false), None);
    assert_eq!(signal(&progress("Loading... "), false), None);
}

#[test]
fn begin_and_end_send_the_step_once_each() {
    reset();
    events::test_record_on();
    begin();
    begin();
    assert_eq!(titles(), [compacting()]);
    end();
    end();
    assert_eq!(titles(), [working()]);
    events::test_record_off();
}

#[test]
fn a_compaction_in_a_turn_is_seen_in_the_core_s_lines_and_its_titles_keep_the_step() {
    reset();
    events::test_record_on();
    observe(&mut Event::Progress { text: "Compacting... ".into() });
    assert_eq!(titles(), [compacting()]);
    let mut title = Event::Title { activity: Activity::Working, step: None };
    observe(&mut title);
    assert_eq!(title, Event::Title { activity: Activity::Working, step: Some(STEP_COMPACTING.into()) }, "a core's title keeps the step");
    observe(&mut Event::ProgressDone { text: "done.".into(), blank_after: false });
    assert_eq!(titles(), [working()]);
    let mut title = Event::Title { activity: Activity::Working, step: None };
    observe(&mut title);
    assert_eq!(title, Event::Title { activity: Activity::Working, step: None }, "none once it is over");
    events::test_record_off();
}
