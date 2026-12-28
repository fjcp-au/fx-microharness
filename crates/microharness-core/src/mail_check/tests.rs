use super::*;

#[test]
fn the_ids_are_the_file_names_check_prints() {
    let out = "20261116021715-arch-miha.md\n20261116030000-maha-miha.md\n";
    assert_eq!(ids(out), vec!["20261116021715-arch-miha", "20261116030000-maha-miha"]);
}

#[test]
fn an_empty_inbox_names_no_ids() {
    assert!(ids("No mail for miha: the inbox is empty.\n").is_empty());
    assert!(ids("").is_empty());
}

#[test]
fn other_lines_are_not_ids() {
    assert!(ids("see notes.md here\n.md\n  \nplain\n").is_empty());
    assert_eq!(ids("  a-b-c.md  \n"), vec!["a-b-c"]);
}

#[test]
fn the_notice_names_each_id_and_the_mail_read_tool() {
    let text = notice(&["a-b-c".to_string(), "d-e-f".to_string()]);
    assert!(text.starts_with("Mail for you: a-b-c, d-e-f. "), "{text}");
    assert!(text.contains("`<macromail>` blocks") && text.contains("`mail-read` (`new` true) only if its block is missing"), "{text}");
}

#[test]
fn a_notice_made_for_a_turn_carries_its_mail_ids_as_files() {
    crate::mail_prompt::take();
    let text = tell(&["a-b-c".to_string(), "d-e-f".to_string()]);
    assert_eq!(text, notice(&["a-b-c".to_string(), "d-e-f".to_string()]));
    assert_eq!(crate::mail_prompt::take(), vec!["a-b-c.md", "d-e-f.md"], "the ids wait for the turn, as the message files are named");
    assert!(crate::mail_prompt::take().is_empty(), "taken once");
}

#[test]
fn the_followup_after_a_turn_hands_its_mail_to_the_next_turn() {
    crate::mail_prompt::take();
    let mut notified = Notified::default();
    followup_from(|| Some("a-b-c.md\nd-e-f.md\n".to_string()), &mut notified).expect("a notice");
    assert_eq!(crate::mail_prompt::take(), vec!["a-b-c.md", "d-e-f.md"]);
    // an id already told is not carried again
    crate::mail_prompt::take();
    assert_eq!(followup_from(|| Some("a-b-c.md\n".to_string()), &mut notified), None);
    assert!(crate::mail_prompt::take().is_empty());
}

#[test]
fn an_id_is_notified_once() {
    let mut notified = Notified::default();
    assert_eq!(notified.fresh(vec!["a".into(), "b".into()]), vec!["a", "b"]);
    assert!(notified.fresh(vec!["a".into(), "b".into()]).is_empty());
    assert_eq!(notified.fresh(vec!["b".into(), "c".into()]), vec!["c"]);
}

#[test]
fn mail_starts_one_notice_and_the_same_mail_never_a_second() {
    let mut notified = Notified::default();
    let waiting = || Some("a-b-c.md\nd-e-f.md\n".to_string());
    let first = followup_from(waiting, &mut notified).expect("a notice");
    assert!(first.starts_with("Mail for you: a-b-c, d-e-f."), "{first}");
    assert_eq!(followup_from(waiting, &mut notified), None);
    let more = followup_from(|| Some("a-b-c.md\ng-h-i.md\n".to_string()), &mut notified).expect("a notice for the new one");
    assert!(more.starts_with("Mail for you: g-h-i."), "{more}");
}

#[test]
fn no_mail_and_a_failed_check_start_nothing() {
    let mut notified = Notified::default();
    assert_eq!(followup_from(|| Some("No mail for miha: the inbox is empty.\n".to_string()), &mut notified), None);
    assert_eq!(followup_from(|| None, &mut notified), None);
}

#[test]
fn a_turn_that_did_not_end_normally_checks_nothing() {
    let mut notified = Notified::default();
    for end in [TurnEnd::Failed, TurnEnd::Interrupted, TurnEnd::Repointed] {
        assert_eq!(followup(end, &mut notified), None);
    }
}

#[test]
fn check_marks_after_the_file_name_are_read() {
    let out = "a-b-c.md\nd-e-f.md\n  g-h-i.md  \nnote.md is here\n\nnote: [low] a-b-c.md: nobody must act on it within minutes\nnote: [kept] d-e-f.md: marked kept\n";
    let w = waiting(out);
    assert_eq!(w.iter().map(|w| (w.id.as_str(), w.low, w.kept)).collect::<Vec<_>>(), vec![("a-b-c", true, false), ("d-e-f", false, true), ("g-h-i", false, false)]);
    assert_eq!(ids(out), vec!["d-e-f", "g-h-i"], "the ids that start a turn leave the low one out");
}

#[test]
fn low_mail_alone_starts_no_follow_up_and_is_not_counted_as_told() {
    crate::mail_prompt::take();
    let mut notified = Notified::default();
    assert_eq!(followup_from(|| Some("a-b-c.md\nnote: [low] a-b-c.md: wait\n".to_string()), &mut notified), None);
    assert!(crate::mail_prompt::take().is_empty(), "nothing waits for a turn");
    assert!(!notified.knows("a-b-c"), "it is still new when other mail comes");
    let line = followup_from(|| Some("a-b-c.md\nd-e-f.md\nnote: [low] a-b-c.md: wait\n".to_string()), &mut notified).expect("normal mail starts a turn");
    assert!(line.starts_with("Mail for you: a-b-c, d-e-f."), "the low mail rides along: {line}");
    assert_eq!(crate::mail_prompt::take(), vec!["a-b-c.md", "d-e-f.md"]);
}

#[test]
fn a_turn_of_any_other_kind_carries_the_low_mail_not_kept() {
    let out = "a-b-c.md\nd-e-f.md\ng-h-i.md\nj-k-l.md\nnote: [kept] g-h-i.md: marked kept\nnote: [low] a-b-c.md, g-h-i.md, j-k-l.md: wait\n";
    assert_eq!(low_from(out), vec!["a-b-c.md", "j-k-l.md"], "low only; a kept one is not carried again every turn");
    assert!(low_from("No mail for miha: the inbox is empty.\n").is_empty());
}

#[test]
fn kept_mail_alone_starts_no_follow_up_and_is_not_counted_as_told() {
    let mut notified = Notified::default();
    let kept = "a-b-c.md\nnote: [kept] a-b-c.md: marked kept\n";
    assert_eq!(followup_from(|| Some(kept.to_string()), &mut notified), None);
    assert!(!notified.knows("a-b-c"), "kept mail is not counted as told");
    assert_eq!(ids(kept), vec!["a-b-c"], "ids still lists it, so end-agent refuses");
}

#[test]
fn kept_mail_does_not_ride_along_with_fresh_mail() {
    let mut notified = Notified::default();
    let out = "a-b-c.md\nd-e-f.md\nnote: [kept] a-b-c.md: marked kept\n";
    let line = followup_from(|| Some(out.to_string()), &mut notified).expect("fresh mail starts a turn");
    assert!(line.starts_with("Mail for you: d-e-f."), "{line}");
    assert!(!line.contains("a-b-c"), "{line}");
}
