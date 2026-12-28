use std::time::Duration;

use super::*;

const SHORT: Duration = Duration::from_millis(100);

#[test]
fn an_answer_for_the_waiting_req_is_delivered() {
    let waiter: Waiter<u32> = Waiter::new();
    let asked = waiter.ask("r1", SHORT, || assert!(waiter.heard("r1", 7)));
    assert_eq!(asked, Asked::Answer(7));
}

#[test]
fn another_req_s_answer_is_dropped() {
    let waiter: Waiter<u32> = Waiter::new();
    let asked = waiter.ask("r1", SHORT, || assert!(!waiter.heard("r2", 7), "r2 is not waiting"));
    assert_eq!(asked, Asked::Nothing);
}

#[test]
fn a_silence_gives_nothing() {
    let waiter: Waiter<u32> = Waiter::new();
    assert_eq!(waiter.ask("r1", SHORT, || {}), Asked::Nothing);
}

#[test]
fn a_ctrl_c_gives_interrupted() {
    let waiter: Waiter<u32> = Waiter::new();
    assert_eq!(waiter.ask_until("r1", Duration::from_secs(30), || {}, &|| true), Asked::Interrupted);
}

#[test]
fn the_slot_is_empty_before_and_after_a_call() {
    let waiter: Waiter<u32> = Waiter::new();
    assert_eq!(waiter.waiting(), None);
    assert!(!waiter.heard("r1", 7), "nobody waits");
    waiter.ask("r1", SHORT, || assert_eq!(waiter.waiting().as_deref(), Some("r1")));
    assert_eq!(waiter.waiting(), None);
    assert!(!waiter.heard("r1", 7), "a late answer is dropped");
}

#[test]
fn a_static_waiter_can_be_made() {
    static WAITER: Waiter<String> = Waiter::new();
    assert_eq!(WAITER.ask("r1", SHORT, || assert!(WAITER.heard("r1", "yes".into()))), Asked::Answer("yes".to_string()));
}
