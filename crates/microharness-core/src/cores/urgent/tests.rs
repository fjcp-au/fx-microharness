use super::*;

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn nothing_waiting_leaves_a_result_as_it_is() {
    let _serial = microprotocol_testkit::serial();
    clear();
    assert_eq!(attach("done".into()), ("done".to_string(), None));
    assert_eq!(take(), None);
}

#[test]
fn a_waiting_line_rides_on_the_next_result_once() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("[urgent mail from arch: stop (A)]".into(), ids(&["A"]));
    assert_eq!(attach("built".into()), ("built\n\n[urgent mail from arch: stop (A)]".to_string(), Some(ids(&["A"]))));
    // taken: the next result carries nothing
    assert_eq!(attach("again".into()), ("again".to_string(), None));
}

#[test]
fn a_second_line_replaces_the_first_text_and_keeps_both_sets_of_ids() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("first".into(), ids(&["A", "B"]));
    set("second".into(), ids(&["B", "C"]));
    assert_eq!(take(), Some(Pending { text: "second".into(), ids: ids(&["A", "B", "C"]) }));
}

#[test]
fn a_line_with_no_ids_is_still_shown() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("look".into(), Vec::new());
    assert_eq!(attach("r".into()), ("r\n\nlook".to_string(), Some(Vec::new())));
}

#[test]
fn clear_drops_a_waiting_line() {
    let _serial = microprotocol_testkit::serial();
    set("late".into(), ids(&["A"]));
    clear();
    assert_eq!(take(), None);
}

#[test]
fn only_one_of_several_takers_gets_it() {
    let _serial = microprotocol_testkit::serial();
    clear();
    set("once".into(), ids(&["A"]));
    let takers: Vec<_> = (0..8).map(|_| std::thread::spawn(take)).collect();
    let got = takers.into_iter().filter_map(|t| t.join().unwrap()).count();
    assert_eq!(got, 1);
}
