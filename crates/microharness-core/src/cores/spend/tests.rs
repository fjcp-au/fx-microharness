//! The kept figures, the `--usage` line, and the file it reads.

use microprotocol::ui_events::Money;

use super::*;

const NOW: i64 = 1_794_400_000;

fn usd(amount_minor: i64) -> Money {
    Money { amount_minor, currency: "USD".into(), exponent: 2 }
}

fn spend(source: &str, fetched_at: i64) -> UsageSpend {
    UsageSpend::empty(source, fetched_at)
}

fn kept(source: &str) -> Option<UsageSpend> {
    LAST.lock().unwrap().get(source).cloned()
}

#[test]
fn the_newest_figures_of_each_source_are_kept() {
    let (a, b) = ("test-spend-a", "test-spend-b");
    assert!(seen(&spend(a, 100)));
    assert!(seen(&spend(b, 50)));
    let mut older = spend(a, 99);
    older.enabled = Some(true);
    assert!(!seen(&older), "older figures are superseded");
    assert_eq!(kept(a).unwrap().enabled, None);
    let mut tie = spend(a, 100);
    tie.enabled = Some(true);
    assert!(seen(&tie), "the same second is newer news");
    assert_eq!(kept(a).unwrap().enabled, Some(true));
    assert_eq!(kept(b).unwrap().fetched_at, 50, "another source keeps its own");
}

#[test]
fn the_kept_figures_are_sent_again() {
    let mut figures = spend("test-spend-resend", 7);
    figures.used = Some(usd(541));
    assert!(seen(&figures));
    events::test_record_on();
    resend();
    let lines = events::test_recorded();
    events::test_record_off();
    assert!(lines.iter().any(|l| l.contains(r#""type":"usage-spend""#) && l.contains(r#""source":"test-spend-resend""#)), "{lines:?}");
}

#[test]
fn the_line_says_the_spend_the_cap_what_is_left_and_the_balance() {
    let mut s = spend("s", NOW);
    s.enabled = Some(true);
    s.used = Some(usd(541));
    s.capped = Some(true);
    s.limit = Some(usd(2000));
    let text = line(&s, NOW);
    assert!(text.starts_with("extra usage: US$5.41 of US$20.00 this month (US$14.59 left); balance unknown; as of "), "{text}");
    s.balance = Some(usd(1250));
    assert!(line(&s, NOW).contains("; balance US$12.50; as of "));
}

#[test]
fn the_line_copes_with_a_cap_passed_no_cap_off_and_nothing_known() {
    let mut s = spend("s", NOW);
    s.used = Some(usd(2005));
    s.limit = Some(usd(2000));
    s.limit_hit = Some(true);
    let text = line(&s, NOW);
    assert!(text.contains("US$20.05 of US$20.00 this month (over by US$0.05); limit reached; balance unknown"), "{text}");
    let mut uncapped = spend("s", NOW);
    uncapped.used = Some(usd(541));
    uncapped.capped = Some(false);
    assert!(line(&uncapped, NOW).starts_with("extra usage: US$5.41 this month, no cap; balance unknown"));
    let mut off = spend("s", NOW);
    off.enabled = Some(false);
    assert!(line(&off, NOW).starts_with("extra usage: off; as of "));
    assert!(line(&spend("s", NOW), NOW).starts_with("extra usage: no spend figures; balance unknown; as of "));
    let mut mixed = spend("s", NOW);
    mixed.used = Some(usd(541));
    mixed.limit = Some(Money { amount_minor: 2000, currency: "AUD".into(), exponent: 2 });
    assert!(line(&mixed, NOW).starts_with("extra usage: US$5.41 of A$20.00 this month; "));
}

#[test]
fn a_failed_fetch_is_said_beside_the_old_figures() {
    let mut s = spend("s", NOW - 600);
    s.used = Some(usd(541));
    let failed = s.failed(NOW - 60, "rate-limited");
    let text = line(&failed, NOW);
    assert!(text.contains("US$5.41 this month") && text.ends_with("failed: rate-limited"), "{text}");
}

#[test]
fn the_report_reads_the_file_micl_keeps_and_ignores_its_extra_keys() {
    let dir = std::env::temp_dir().join(format!("mica-spend-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(FILE_NAME);
    assert_eq!(report(&file, NOW), "", "no file, no line");
    std::fs::write(&file, "not json").unwrap();
    assert_eq!(report(&file, NOW), "", "an unreadable file, no line");
    std::fs::write(&file, r#"{"source":"claude-subscription","fetched_at":1794390000,"enabled":true,"used":{"amount_minor":541,"currency":"USD","exponent":2},"capped":true,"limit":{"amount_minor":2000,"currency":"USD","exponent":2},"next_after":1794390300,"backoff":300}"#).unwrap();
    let text = report(&file, NOW);
    assert!(text.starts_with("extra usage: US$5.41 of US$20.00 this month (US$14.59 left); balance unknown; as of ") && text.ends_with('\n'), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn each_accounts_spend_has_its_own_fixed_file_that_a_switch_never_renames() {
    let state = Path::new("/state");
    assert_eq!(file_for(state, "default"), Some(state.join("usage-spend.json")));
    assert_eq!(file_for(state, "work"), Some(state.join("usage-spend-work.json")));
    assert_eq!(file_for(state, "my-2nd-acct"), Some(state.join("usage-spend-my-2nd-acct.json")));
    assert_eq!(FILE_NAME, "usage-spend.json");
    for bad in ["", "a b", "../x", "a/b", "x.json"] {
        assert_eq!(file_for(state, bad), None, "{bad:?}");
    }
}

#[test]
fn another_accounts_line_carries_its_age() {
    let mut s = spend("s", NOW - 300);
    s.enabled = Some(false);
    let text = summary(&s, NOW);
    assert!(text.starts_with("extra usage: off; as of ") && text.ends_with("(5 min ago)"), "{text}");
}
