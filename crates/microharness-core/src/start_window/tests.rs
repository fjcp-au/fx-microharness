use serde_json::json;

use super::*;

/// 2026-11-14 10:00:00 UTC
const NOW: i64 = 1_794_564_000;

fn clock(hour: u32, minute: u32) -> LocalTime {
    LocalTime { year: 2026, month: 11, day: 14, hour, minute, second: 0, millis: 0, offset: 0, epoch: NOW }
}

fn on() -> Settings {
    Settings { enabled: true, hours: (7 * 60, 23 * 60) }
}

fn figures(five_hour_reset: i64) -> Map<String, Value> {
    let entry = json!({"source": "claude-subscription", "observed_at": NOW - 60, "status": "allowed",
                       "windows": [{"name": "five_hour", "utilization": 0.4, "resets_at": five_hour_reset},
                                   {"name": "seven_day", "utilization": 0.1, "resets_at": NOW + 86400}]});
    Map::from_iter([("claude-subscription".to_string(), entry)])
}

fn settings_of(text: &str) -> Fallible<Settings> {
    Settings::from_settings(&tiers::parse_shipped(text))
}

#[test]
fn hours_parse_as_local_minutes() {
    assert_eq!(parse_hours("07:00-23:00"), Some((420, 1380)));
    assert_eq!(parse_hours("22:30 - 6:15"), Some((1350, 375)));
    for bad in ["", "07:00", "07:00-07:00", "24:00-05:00", "07:60-08:00", "a-b", "07-08"] {
        assert_eq!(parse_hours(bad), None, "{bad}");
    }
}

#[test]
fn the_settings_default_to_off_and_the_day_and_refuse_nonsense() {
    assert_eq!(settings_of("").unwrap(), Settings { enabled: false, hours: (420, 1380) });
    assert_eq!(settings_of("[usage]\nstart-window = true\nstart-window-hours = \"22:00-06:00\"\n").unwrap(),
               Settings { enabled: true, hours: (1320, 360) });
    for (text, what) in [("[usage]\nstart-window = \"yes\"\n", "start-window"), ("[usage]\nstart-window-hours = 7\n", "start-window-hours"),
                         ("[usage]\nstart-window-hours = \"late\"\n", "start-window-hours")] {
        let Err(Fatal::Message(m)) = settings_of(text) else { panic!("{text}") };
        assert!(m.contains(&format!("invalid [usage] {what}")), "{m}");
    }
    // the shipped defaults: off, 07:00-23:00
    assert_eq!(Settings::from_settings(&tiers::defaults_table()).unwrap(), Settings { enabled: false, hours: (420, 1380) });
}

#[test]
fn the_decision_tells_off_open_outside_and_go_apart() {
    let day = 12 * 60;
    assert_eq!(decide(&figures(NOW + 600), &Settings { enabled: false, ..on() }, NOW, day), Decision::Off);
    assert_eq!(decide(&figures(NOW + 600), &on(), NOW, day), Decision::Open(NOW + 600));
    assert_eq!(decide(&figures(NOW - 600), &on(), NOW, 6 * 60 + 59), Decision::Outside);
    assert_eq!(decide(&figures(NOW - 600), &on(), NOW, 23 * 60), Decision::Outside);
    assert_eq!(decide(&figures(NOW - 600), &on(), NOW, 7 * 60), Decision::Go);
    assert_eq!(decide(&figures(NOW), &on(), NOW, day), Decision::Go, "a reset at this very second has passed");
    // an open window outside the hours is still just open
    assert_eq!(decide(&figures(NOW + 600), &on(), NOW, 3 * 60), Decision::Open(NOW + 600));
    // no figures, or none about the 5-hour window: no window is known to be open
    assert_eq!(decide(&Map::new(), &on(), NOW, day), Decision::Go);
    assert_eq!(decide(&Map::from_iter([("claude-subscription".to_string(), json!({"bogus": 1}))]), &on(), NOW, day), Decision::Go);
    // hours over midnight
    let night = Settings { enabled: true, hours: (22 * 60, 6 * 60) };
    assert_eq!(decide(&Map::new(), &night, NOW, 23 * 60), Decision::Go);
    assert_eq!(decide(&Map::new(), &night, NOW, 5 * 60), Decision::Go);
    assert_eq!(decide(&Map::new(), &night, NOW, 12 * 60), Decision::Outside);
}

#[test]
fn the_five_hour_reset_comes_from_its_window_or_the_limiting_one() {
    let limits = |v: Value| serde_json::from_value::<UsageLimits>(v).unwrap();
    assert_eq!(five_hour_reset(&limits(json!({"source": "s", "observed_at": 1, "resets_at": 9, "limiting_window": "five_hour"}))), Some(9));
    assert_eq!(five_hour_reset(&limits(json!({"source": "s", "observed_at": 1, "resets_at": 9, "limiting_window": "seven_day"}))), None);
    assert_eq!(five_hour_reset(&limits(json!({"source": "s", "observed_at": 1}))), None);
}

const STREAM: &str = r#"{"type":"system","subtype":"init"}
{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1794582000,"rateLimitType":"five_hour"}}
{"type":"result","is_error":false,"result":"ok"}
"#;

#[test]
fn the_output_gives_the_last_rate_limit_event() {
    let limits = parse_output(STREAM, NOW).unwrap();
    assert_eq!((limits.observed_at, five_hour_reset(&limits)), (NOW, Some(1_794_582_000)));
    assert!(parse_output("{\"type\":\"result\"}\nnot json\n", NOW).is_none());
    assert_eq!(failure("{\"type\":\"result\",\"is_error\":true,\"result\":\"Not logged in\"}"), Some("Not logged in".into()));
    assert_eq!(failure("{\"type\":\"result\",\"is_error\":true}"), Some("Claude Code reported an error".into()));
    assert_eq!(failure(STREAM), None);
    assert_eq!(failure("nothing"), None);
}

#[test]
fn a_run_says_why_it_did_nothing_and_never_sends_then() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage-limits.json");
    let never = || -> Result<String, String> { panic!("no request when there is nothing to do") };
    std::fs::write(&path, serde_json::to_string(&figures(NOW + 12_000)).unwrap()).unwrap();
    assert_eq!(run(&path, &Settings { enabled: false, ..on() }, &clock(12, 0), never),
               ("start-window: turned off ([usage] start-window)".into(), 0));
    assert_eq!(run(&path, &on(), &clock(12, 0), never), (format!("start-window: a window is open until {}", report::when(NOW + 12_000, NOW, false)), 0));
    std::fs::write(&path, serde_json::to_string(&figures(NOW - 60)).unwrap()).unwrap();
    assert_eq!(run(&path, &on(), &clock(3, 0), never), ("start-window: outside the hours (07:00-23:00)".into(), 0));
}

#[test]
fn a_go_sends_one_request_and_saves_its_figures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage-limits.json");
    std::fs::write(&path, serde_json::to_string(&figures(NOW - 60)).unwrap()).unwrap();
    let (line, code) = run(&path, &on(), &clock(12, 0), || Ok(STREAM.to_string()));
    assert_eq!(code, 0, "{line}");
    assert!(line.starts_with("start-window: opened a window: it resets "), "{line}");
    let saved = store::read(&path);
    let limits: UsageLimits = serde_json::from_value(saved["claude-subscription"].clone()).unwrap();
    assert_eq!((limits.observed_at, five_hour_reset(&limits)), (NOW, Some(1_794_582_000)));
    // now a window is open
    assert!(run(&path, &on(), &clock(12, 0), || panic!("no second request")).0.contains("a window is open until"));
    // a report on the file after the reset reads `free since`
    let after = report::render(&saved, 1_794_582_000 + 300);
    assert!(after.contains("free since "), "{after}");
}

#[test]
fn a_failed_request_is_a_failure_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage-limits.json");
    assert_eq!(run(&path, &on(), &clock(12, 0), || Err("claude is not on PATH".into())),
               ("start-window: failed: claude is not on PATH".into(), 1));
    let (line, code) = run(&path, &on(), &clock(12, 0), || Ok("{\"type\":\"result\",\"is_error\":true,\"result\":\"Not logged in\"}".into()));
    assert_eq!((line.as_str(), code), ("start-window: failed: Not logged in", 1));
    let (line, code) = run(&path, &on(), &clock(12, 0), || Ok(String::new()));
    assert_eq!((line.as_str(), code), ("start-window: failed: the request brought back no rate-limit figures", 1));
    assert!(!path.exists(), "nothing saved");
    // figures that can't be saved: the window is open all the same, but the run fails
    let blocker = dir.path().join("not-a-folder");
    std::fs::write(&blocker, "").unwrap();
    let (line, code) = run(&blocker.join("x.json"), &on(), &clock(12, 0), || Ok(STREAM.to_string()));
    assert_eq!(code, 1);
    assert!(line.contains("opened a window (resets ") && line.contains("weren't saved to"), "{line}");
}
