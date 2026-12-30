use super::*;

#[test]
fn with_no_stop_pending_nothing_is_refused() {
    let _serial = microprotocol_testkit::serial();
    clear();
    assert_eq!(refusal(), None);
    assert!(!backstop());
}

#[test]
fn a_pending_stop_refuses_a_call_that_has_not_started_and_names_who_and_when() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("arch/tech-lead".into(), "12:03+11:00".into(), true);
    assert_eq!(refusal().as_deref(),
               Some("not run: stopped by arch/tech-lead at 12:03+11:00; make no more calls, say you were stopped"));
}

#[test]
fn the_second_refusal_in_a_turn_asks_for_the_interrupt_and_a_new_turn_forgets_it() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("a".into(), "t".into(), true);
    refusal();
    assert!(!backstop());
    refusal();
    assert!(backstop());
    new_turn();
    assert!(!backstop());
    assert!(refusal().is_some(), "the stop outlives the turn's count");
}

#[test]
fn a_withdrawn_line_refuses_nothing() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("a".into(), "t".into(), true);
    refusal();
    refusal();
    set("a".into(), "t".into(), false);
    assert_eq!(refusal(), None);
    assert!(!backstop());
}

#[test]
fn a_result_gets_the_stop_note_once_a_stop_is_pending_and_a_refusal_does_not() {
    let _serial = microprotocol_testkit::serial();
    clear();
    assert_eq!(attach("built".into()), "built");
    set("a".into(), "t".into(), true);
    assert_eq!(attach("built".into()), "built\n\n[harness: stopped by a at t; no more calls will run: say you were stopped]");
    let refused = refusal().expect("pending");
    assert_eq!(attach(refused.clone()), refused);
}
