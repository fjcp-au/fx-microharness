use super::*;

#[test]
fn a_size_is_unknown_until_a_usage_and_is_what_the_last_usage_said() {
    TOKENS.store(-1, Ordering::SeqCst);
    assert_eq!(tokens(), None, "no usage yet: no figure, no flag");
    record_against(134_000, Some(100_000));
    assert_eq!(tokens(), Some(134_000));
    record_against(1_200, Some(100_000)); // a usage after a compaction is a small number
    assert_eq!(tokens(), Some(1_200));
}

#[test]
fn a_compaction_or_a_clear_resets_the_size_to_zero_and_rearms_the_line() {
    record_against(134_000, Some(100_000));
    reset();
    assert_eq!(tokens(), Some(0), "the next prompt carries tokens 0");
    assert!(record_against(134_000, Some(100_000)), "the crossing is logged again after a reset");
}

#[test]
fn the_over_line_is_logged_once_per_crossing_and_again_after_a_drop() {
    reset();
    assert!(record_against(134_000, Some(100_000)), "the first crossing");
    assert!(!record_against(140_000, Some(100_000)), "still over: no second line");
    assert!(!record_against(80_000, Some(100_000)), "under: nothing");
    assert!(record_against(120_000, Some(100_000)), "a new crossing after the drop");
}

#[test]
fn exactly_at_the_maximum_is_not_over_and_a_maximum_of_none_never_is() {
    reset();
    assert!(!record_against(100_000, Some(100_000)));
    assert!(!record_against(500_000, None), "the warning is off");
}

#[test]
fn an_estimate_takes_its_percent_of_the_threshold_and_a_real_usage_ends_it() {
    unknown();
    assert_eq!(estimate(), None, "no estimate until one is set");
    set_compacts_at(200_000);
    set_estimate(76_000, "sum");
    assert_eq!(estimate(), Some((Some(38), 76_000)));
    assert_eq!(tokens(), None, "the estimate is never the size: the warning and the gates read real figures only");
    assert!(!record_against(90_000, Some(100_000)), "a real usage under the maximum");
    assert_eq!(estimate(), None, "the first real figure ends the estimate");
    assert_eq!(tokens(), Some(90_000));
}

#[test]
fn an_estimate_with_no_threshold_has_tokens_and_no_percent_and_a_zero_figure_is_none() {
    unknown();
    set_compacts_at(0);
    set_estimate(5_000, "cache");
    assert_eq!(estimate(), Some((None, 5_000)));
    set_estimate(0, "sum");
    assert_eq!(estimate(), None);
}

#[test]
fn an_estimate_is_never_over_the_maximum_and_a_core_status_above_zero_ends_it() {
    unknown();
    set_compacts_at(100_000);
    set_estimate(150_000, "cache"); // a resumed agent's last request can be over the maximum
    assert!(estimate().is_some_and(|(p, _)| p == Some(100)), "the percent is capped");
    real_percent();
    assert_eq!(estimate(), None);
}

#[test]
fn the_overhead_is_kept_for_the_sum() {
    set_overhead(1_600);
    assert_eq!(overhead(), 1_600);
    set_overhead(-5);
    assert_eq!(overhead(), 0);
}

#[test]
fn a_reset_sets_no_estimate_and_leaves_the_one_a_compaction_just_set() {
    unknown();
    reset();
    assert_eq!(estimate(), None, "a clear's estimate comes with the core's next ready");
    set_compacts_at(200_000);
    let (guess, source) = compacted(Some(23_000), 70_000, 900);
    set_estimate(guess, source);
    reset(); // idle::forget runs after the compacted record
    assert_eq!(estimate(), Some((Some(11), 23_000)));
}

#[test]
fn a_ready_opens_with_the_sum_the_cache_figure_or_the_sum_and_the_entries() {
    unknown();
    assert_eq!(opening(0, 0, None, 70_000, 0), Some((70_000, "sum")), "a new conversation");
    assert_eq!(opening(0, 0, Some(50_000), 70_000, 0), Some((70_000, "sum")), "no messages: a stale cache.json is not read");
    assert_eq!(opening(0, 12, Some(50_000), 70_000, 4_000), Some((50_000, "cache")), "a resumed one with cache.json");
    assert_eq!(opening(0, 12, None, 70_000, 4_000), Some((74_000, "sum")), "a resumed one without it");
    assert_eq!(opening(0, 12, Some(0), 70_000, 4_000), Some((74_000, "sum")), "an empty cache figure is none");
}

#[test]
fn a_ready_keeps_a_real_figure_that_stands() {
    unknown();
    assert_eq!(opening(35, 12, None, 70_000, 0), None, "the core's own percent is real");
    record_against(80_000, None);
    assert_eq!(opening(0, 12, None, 70_000, 0), None, "a core restarted mid-session");
    reset();
    assert_eq!(opening(0, 0, None, 70_000, 0), Some((70_000, "sum")), "after a clear the size is 0: an estimate again");
}

#[test]
fn a_compaction_takes_post_tokens_else_the_sum_and_the_summary() {
    assert_eq!(compacted(Some(23_000), 70_000, 900), (23_000, "post-tokens"));
    assert_eq!(compacted(None, 70_000, 900), (70_900, "summary"));
    assert_eq!(compacted(Some(0), 70_000, 900), (70_900, "summary"));
}

#[test]
fn the_threshold_is_the_cores_else_the_harness_s() {
    assert_eq!(compacts_at_of(Some(180_000), 150_000), 180_000);
    assert_eq!(compacts_at_of(None, 150_000), 150_000);
}

#[test]
fn the_prompt_frame_carries_the_estimates_percent_and_size_together_while_one_stands() {
    unknown();
    set_compacts_at(200_000);
    record_against(40_000, None);
    assert_eq!(frame_figures(20), (20, Some(40_000), false), "a real figure: the given percent and the size");
    set_estimate(76_000, "sum");
    assert_eq!(frame_figures(0), (38, Some(76_000), true));
    assert_eq!(frame_figures(20), (38, Some(76_000), true), "never the core's percent beside the estimate's size");
    set_compacts_at(0);
    assert_eq!(frame_figures(7), (7, Some(76_000), true), "no threshold: no estimated percent");
}

#[test]
fn the_first_usage_ends_the_estimate_and_the_over_line_never_fires_on_it() {
    unknown();
    set_compacts_at(100_000);
    set_estimate(150_000, "cache");
    assert!(!over_line_fired_by_estimate());
    assert!(!record_against(90_000, Some(100_000)));
    assert_eq!(estimate(), None);
}

/// the estimate sets only `ESTIMATE`: the over-maximum flag is `record_against`'s alone
fn over_line_fired_by_estimate() -> bool {
    OVER.load(Ordering::SeqCst)
}
