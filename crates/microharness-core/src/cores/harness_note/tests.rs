use super::*;

#[test]
fn a_note_mid_turn_rides_on_the_next_tool_result_once() {
    let _serial = microprotocol_testkit::serial();
    clear();
    heard("FXMacroscope is quitting now: this turn will be cut within seconds".into());
    assert_eq!(attach("built".into()), "built\n\n[harness: FXMacroscope is quitting now: this turn will be cut within seconds]");
    assert_eq!(attach("again".into()), "again");
}

#[test]
fn nothing_kept_leaves_a_result_as_it_is() {
    let _serial = microprotocol_testkit::serial();
    clear();
    assert_eq!(attach("done".into()), "done");
    heard("   ".into());
    assert!(take_lines().is_empty());
}

#[test]
fn notes_keep_their_order_and_a_newer_one_of_a_kind_replaces_the_older() {
    let _serial = microprotocol_testkit::serial();
    clear();
    heard("FXMacroscope started at 17:47+08:00, after a quit at 17:46+08:00".into());
    heard("Claude account switched to anthropic2 at 20:41+08:00".into());
    heard("FXMacroscope started at 17:50+08:00, after an unexpected stop".into());
    assert_eq!(take_lines(), ["[harness: Claude account switched to anthropic2 at 20:41+08:00]",
                              "[harness: FXMacroscope started at 17:50+08:00, after an unexpected stop]"]);
    assert!(take_lines().is_empty());
}

#[test]
fn an_idle_note_comes_first_in_the_next_turn_context() {
    let _fx = crate::ui::slash_commands::tests::Fx::new(); // the turn context names the provider: a config is loaded
    clear();
    heard("FXMacroscope started at 17:47+08:00, after a quit at 17:46+08:00".into());
    let context = crate::cores::link::turn_context();
    assert!(context.starts_with("[harness: FXMacroscope started at 17:47+08:00, after a quit at 17:46+08:00]\n"), "{context}");
    // shown once
    assert!(!crate::cores::link::turn_context().contains("[harness:"));
}
