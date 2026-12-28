//! The live output: cleaned, throttled, tailed, and never after the call.

use super::*;

use serde_json::Value;

/// the `tool-output` events `f` sends, as their wire JSON
fn sent(f: impl FnOnce()) -> Vec<Value> {
    events::test_record_on();
    f();
    let lines = events::test_recorded();
    events::test_record_off();
    lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(|v| v["type"] == "tool-output").collect()
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn a_call_keeps_the_model_s_id_or_gets_one_of_its_own() {
    assert_eq!(call_id("toolu_01abc"), "toolu_01abc");
    let (a, b) = (call_id(""), call_id(""));
    assert!(a.starts_with("mica-") && b.starts_with("mica-") && a != b, "{a} {b}");
}

#[test]
fn the_first_output_goes_at_once_and_the_rest_at_most_four_times_a_second() {
    let t0 = Instant::now();
    begin(1, "c1");
    frame(1, OutputStream::Stdout, "a\n", 0);
    let first = sent(|| pump_at(1, t0));
    assert_eq!(first.len(), 1);
    assert_eq!(first[0], serde_json::json!({"type": "tool-output", "call": "c1", "stream": "stdout", "text": "a\n"}));
    frame(1, OutputStream::Stdout, "b\n", 0);
    frame(1, OutputStream::Stdout, "c\n", 0);
    assert!(sent(|| pump_at(1, t0 + ms(100))).is_empty(), "inside the gap: held");
    let next = sent(|| pump_at(1, t0 + MIN_GAP));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0]["text"], "b\nc\n", "coalesced");
    assert!(sent(|| pump_at(1, t0 + ms(900))).is_empty(), "nothing new, nothing sent");
}

#[test]
fn over_the_rate_the_newest_run_goes_with_what_was_skipped_counted() {
    let t0 = Instant::now();
    begin(2, "c2");
    frame(2, OutputStream::Stdout, "xx", 3);
    frame(2, OutputStream::Stderr, "yyy", 0);
    let out = sent(|| pump_at(2, t0));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["stream"], "stderr");
    assert_eq!(out[0]["text"], "yyy");
    assert_eq!(out[0]["dropped"], 5, "the runner's 3 and the skipped run's 2");
    frame(2, OutputStream::Stderr, "z", 0);
    let out = sent(|| pump_at(2, t0 + MIN_GAP));
    assert!(out[0].get("dropped").is_none(), "counted once: {out:?}");
}

#[test]
fn escapes_are_stripped_even_when_a_frame_cuts_one_and_returns_are_kept() {
    let t0 = Instant::now();
    begin(3, "c3");
    frame(3, OutputStream::Stdout, "\x1b[1;3", 0);
    assert!(sent(|| pump_at(3, t0)).is_empty(), "a cut escape alone is held, not shown");
    frame(3, OutputStream::Stdout, "1mred\x1b[0m 50%\r 60%\r\x1b]0;title\x07", 0);
    let out = sent(|| pump_at(3, t0));
    assert_eq!(out[0]["text"], "red 50%\r 60%\r");
    assert_eq!(clean("a\x1bqb\n"), ("aqb\n".to_string(), String::new()), "a stray escape character goes too");
    assert_eq!(clean("a\x1b[3"), ("a".to_string(), "\x1b[3".to_string()), "held: it may end in the next frame");
    let long = format!("a\x1b[{}", "1;".repeat(40));
    assert_eq!(clean(&long).1, "", "too long to be one: not held");
}

#[test]
fn a_late_watcher_gets_the_running_call_s_last_16_kib_as_its_tail() {
    let t0 = Instant::now();
    begin(4, "c4");
    frame(4, OutputStream::Stdout, &"o".repeat(10 * 1024), 0);
    frame(4, OutputStream::Stderr, &"e".repeat(10 * 1024), 0);
    let tail = sent(resend_tails);
    assert_eq!(tail.len(), 2, "a run per stream");
    assert_eq!(tail[0]["tail"], true, "the first replaces what the watcher holds");
    assert!(tail[1].get("tail").is_none(), "the rest follow it");
    assert_eq!(tail[0]["stream"], "stdout");
    let kept: usize = tail.iter().map(|t| t["text"].as_str().unwrap().len()).sum();
    assert_eq!(kept, TAIL_BYTES);
    assert!(tail.iter().all(|t| t["call"] == "c4"));
    end_at(4, t0);
    assert!(sent(resend_tails).is_empty(), "the tail goes with the call");
}

#[test]
fn the_end_sends_what_is_left_only_if_the_rate_allows_and_then_nothing() {
    let t0 = Instant::now();
    begin(5, "c5");
    frame(5, OutputStream::Stdout, "quick\n", 0);
    assert_eq!(sent(|| end_at(5, t0))[0]["text"], "quick\n", "a quick command's output still shows");
    frame(5, OutputStream::Stdout, "late\n", 0);
    assert!(sent(|| pump_at(5, t0 + ms(1000))).is_empty(), "a frame after the end is skipped");

    begin(6, "c6");
    frame(6, OutputStream::Stdout, "a", 0);
    sent(|| pump_at(6, t0));
    frame(6, OutputStream::Stdout, "b", 0);
    assert!(sent(|| end_at(6, t0 + ms(10))).is_empty(), "over the rate at the end: the result replaces it");
}

#[test]
fn an_exec_not_begun_here_is_never_shown() {
    frame(77, OutputStream::Stdout, "x", 0);
    assert!(sent(|| pump(77)).is_empty());
    assert!(sent(|| end(77)).is_empty());
}

#[test]
fn cuts_keep_whole_characters() {
    assert_eq!(last_bytes("aé", 1), "");
    assert_eq!(last_bytes("aé", 2), "é");
    let mut runs = vec![(OutputStream::Stdout, "abc".to_string()), (OutputStream::Stderr, "dé".to_string())];
    trim_runs(&mut runs, 4);
    assert_eq!(runs, vec![(OutputStream::Stdout, "c".to_string()), (OutputStream::Stderr, "dé".to_string())]);
    trim_runs(&mut runs, 2);
    assert_eq!(runs, vec![(OutputStream::Stderr, "é".to_string())]);
}
