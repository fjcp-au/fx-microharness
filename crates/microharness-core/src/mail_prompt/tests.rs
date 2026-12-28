use super::*;

const TWO: &str = "===== m1.md =====\n---\nfrom: a\n---\n\nfirst\n\n===== m2.md =====\n---\nfrom: b\nkept:  true\n---\n\nsecond\n";

#[test]
fn a_read_is_split_at_its_dividers_oldest_first() {
    let messages = split(TWO);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0], ("m1.md".to_string(), "---\nfrom: a\n---\n\nfirst".to_string()));
    assert_eq!(messages[1].0, "m2.md");
    assert!(messages[1].1.ends_with("second"), "{:?}", messages[1].1);
    assert!(split("no new mail\n").is_empty());
    assert_eq!(split("===== m3.md ===== [kept]\nhi\n"), vec![("m3.md".to_string(), "hi".to_string())]);
}

#[test]
fn a_divider_line_in_a_body_names_no_message_that_was_not_asked_for() {
    let quoting = "===== m1.md =====\n---\nfrom: a\n---\n\nquoted:\n===== other.md =====\nnot mine\n\n===== m1.md =====\ndup\n";
    let ids = vec!["m1.md".to_string()];
    let got = asked(split(quoting), &ids);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "m1.md");
    assert!(asked(split(quoting), &[]).is_empty());
}

#[test]
fn a_kept_message_is_found_even_when_another_id_is_gone() {
    // the agent archived m1 itself (its read fails) and kept m2: reading both at once would fail and hide m2's mark
    let read = |ids: &[String]| -> Option<String> {
        match ids {
            [one] if one == "m2.md" => Some("===== m2.md =====\n---\nfrom: b\nkept: true\n---\n\nsecond\n".to_string()),
            [one] if one == "m3.md" => Some("===== m3.md =====\n---\nfrom: c\n---\n\nthird\n".to_string()),
            _ => None, // m1 is gone, and so is any joint read that names it
        }
    };
    let ids: Vec<String> = ["m1.md", "m2.md", "m3.md"].iter().map(|s| s.to_string()).collect();
    assert_eq!(kept_among(&ids, read), vec!["m2.md".to_string()]);
    // a mail that quotes a kept divider of another id does not make its own id kept
    let quoting = |_: &[String]| Some("===== m1.md =====\n---\nfrom: a\n---\n\n===== m2.md =====\n---\nkept: true\n---\n".to_string());
    assert!(kept_among(&["m1.md".to_string()], quoting).is_empty());
}

#[test]
fn a_divider_with_an_unsafe_id_is_not_one() {
    assert!(split("===== -rf =====\nx\n").is_empty());
    assert!(split("===== a b =====\nx\n").is_empty());
    assert!(split("===== a b [low] =====\nx\n").is_empty());
}

// 123719: `fx-macromail read` of several messages prints marks after the id, and such a read carried nothing
#[test]
fn dividers_with_marks_split_as_fx_macromail_prints_them() {
    let out = "===== a.md [low] =====\nx\n\n===== b.md =====\ny\n\n===== c.md [URGENT] =====\nz\n\n===== d.md [low] [kept] =====\nw\n\n===== e.md [URGENT] [reply] [low] [kept] =====\nv\n";
    let messages = split(out);
    let ids: Vec<&str> = messages.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["a.md", "b.md", "c.md", "d.md", "e.md"]);
    assert_eq!(messages[0].1, "x");
}

#[test]
fn only_the_ids_that_fit_twelve_kilobytes_in_all_are_carried_oldest_first() {
    let big = |id: &str, n: usize| (id.to_string(), "x".repeat(n));
    let carried = cap(vec![big("m1", 7000), big("m2", 5000), big("m3", 500), big("m4", 10)]);
    // the third would pass the cap, so it and every later one wait: the agent reads them itself
    assert_eq!(carried.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m1", "m2"]);
    assert!(cap(vec![big("m1", CARRY_LIMIT + 1)]).is_empty(), "one past the cap alone is never carried");
    assert_eq!(cap(vec![big("m1", CARRY_LIMIT)]).len(), 1, "exactly the cap fits");
}

#[test]
fn a_kept_message_is_told_by_its_front_matter_alone() {
    let messages = split(TWO);
    assert!(!is_kept(&messages[0].1));
    assert!(is_kept(&messages[1].1), "the padded `kept:  true` counts");
    assert!(!is_kept("---\nfrom: a\n---\n\nkept: true in the body"), "a body line is not a mark");
}

#[test]
fn the_ids_of_a_line_wait_for_its_turn_and_a_next_line_replaces_them() {
    let _g = microprotocol_testkit::serial(); // the ids are process-wide
    arrived(vec!["m1".into(), "-bad".into(), "m 2".into(), "m3.md".into()]);
    assert_eq!(take(), ["m1", "m3.md"], "an id that is not one safe word is dropped");
    assert!(take().is_empty(), "taken once");
    arrived(vec!["m4".into()]);
    arrived(vec![]);
    assert!(take().is_empty(), "a line without ids clears the last one's");
}

#[test]
fn a_call_names_each_id_once_with_its_flag() {
    let ids = vec!["m1".to_string(), "m2".to_string()];
    assert_eq!(args_for("read", &ids), ["read", "-m", "m1", "-m", "m2"]);
}

// --- a read of one message has no divider (152202) --------------------------------------------

const LONE: &str = "---\nfrom: a\nkept: true\n---\n\nonly one\n";

#[test]
fn a_read_of_one_message_with_no_divider_is_that_message() {
    let ids = vec!["m1.md".to_string()];
    let got = asked(split_for(LONE, &ids), &ids);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "m1.md");
    assert!(got[0].1.ends_with("only one"), "{:?}", got[0].1);
    assert!(is_kept(&got[0].1));
}

#[test]
fn a_read_that_says_no_mail_or_prints_nothing_is_no_message() {
    let ids = vec!["m1.md".to_string()];
    assert!(split_for("No mail for miha: the inbox is empty.\n", &ids).is_empty());
    assert!(split_for("", &ids).is_empty());
    assert!(split_for("\n\n", &ids).is_empty());
}

#[test]
fn several_ids_without_dividers_name_no_message_and_dividers_still_split() {
    let two = vec!["m1.md".to_string(), "m2.md".to_string()];
    assert!(split_for(LONE, &two).is_empty());
    assert_eq!(split_for(TWO, &two).len(), 2);
}

#[test]
fn a_kept_lone_message_is_found_with_no_divider() {
    let read = |_: &[String]| Some(LONE.to_string());
    assert_eq!(kept_among(&["m1.md".to_string()], read), vec!["m1.md".to_string()]);
}

#[test]
fn an_id_without_md_matches_its_divider() {
    let ids = vec!["m1".to_string()];
    let got = asked(split(TWO), &ids);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "m1.md");
}
