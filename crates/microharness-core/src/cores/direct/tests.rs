//! Direct output's own logic: the card, the note, the block id, and the queue of copies for the next turn (the
//! call's path through `OneCall::finish` is in `link`'s tests).

use super::*;
use microprotocol::entry::Body;

fn show(text: &str) -> Show {
    Show { format: ShowFormat::Text, text: text.into(), base: None }
}

// --- the card and the note ------------------------------------------------------------------

#[test]
fn a_run_shell_card_is_its_output_alone_without_colours() {
    let result = "cwd: $/\nshell: 1\nexit code: 0\n--- output ---\n\x1b[32mhello\x1b[0m\nworld\n\n";
    assert_eq!(card("run-shell", result, None), Some(show("hello\nworld")));
}

#[test]
fn a_run_shell_with_nothing_to_show_gets_no_card() {
    assert_eq!(card("run-shell", "cwd: $/\nshell: 1\nexit code: 0\n--- output ---\n\n", None), None, "no output");
    assert_eq!(card("run-shell", "user declined to run this command", None), None, "declined");
    assert_eq!(card("run-shell", "error: the shell has gone", None), None, "an error");
    assert_eq!(card("run-shell", "cwd: $/\nexit code: 0", None), None, "a quiet one-shot run");
    assert_eq!(card("run-shell", "cwd: $/\nexit code: 0\nworking directory is now $/a/", None), None, "a quiet one-shot run that moved");
    assert_eq!(card("run-shell", "\n\n", None), None, "a held shell's empty reply");
    assert_eq!(card("run-shell", "oops\nexit status 2\n", None), None, "a held shell's failed command");
    assert_eq!(card("shell-wait", "so far\nstill running in shell 1: shell-wait on it to collect the rest", None), None, "still running");
}

/// a held shell's reply is the bare output: all of it is the card, less the hints and the working-directory line,
/// which stay in the note
#[test]
fn a_held_shells_bare_reply_is_all_card() {
    let result = "\x1b[32m| a |\x1b[0m\n| b |\nworking directory is now $/x/";
    let card = card("run-shell", result, None).expect("a card");
    assert_eq!(card, show("| a |\n| b |"));
    assert_eq!(note("run-shell", result, &card),
               "direct output: sent straight to the transcript, 2 lines, 11 bytes; you get a copy with your next turn\n\
                working directory is now $/x/");
}

#[test]
fn any_other_tool_shows_its_whole_result_as_text() {
    assert_eq!(card("fetch-url", "\x1b[31m# Page\x1b[0m\nbody\n\n", None), Some(show("# Page\nbody")));
    assert_eq!(card("fetch-url", "  \n", None), None, "nothing to show");
}

#[test]
fn the_runners_own_card_is_used_as_it_is() {
    let own = Show { format: ShowFormat::Markdown, text: "# t\n".into(), base: Some("$/docs/".into()) };
    assert_eq!(card("read-file", "/a.md --- 1 line, sha=abc\n1 # t", Some(own.clone())), Some(own));
}

#[test]
fn a_card_past_the_cap_keeps_its_head_and_says_what_was_left_out() {
    let line = "0123456789abcdef\n";
    let big = line.repeat(CAP / line.len() + 10);
    let shown = card("fetch-url", &big, None).unwrap().text;
    assert!(shown.len() < CAP + 40, "{}", shown.len());
    assert!(shown.starts_with(line) && shown.ends_with(" bytes left out ...]"), "{}", &shown[shown.len() - 60..]);
    let head = shown.rsplit_once("[...").unwrap().0;
    assert!(head.ends_with('\n'), "cut at a line end");
    let left: usize = shown.rsplit_once("[... ").unwrap().1.split(' ').next().unwrap().parse().unwrap();
    assert_eq!(head.len() + left, big.trim_end().len());
}

#[test]
fn a_cut_never_splits_a_character() {
    let text = "é".repeat(CAP); // two bytes each
    let shown = card("fetch-url", &text, None).unwrap().text;
    assert!(shown.ends_with(" bytes left out ...]"));
}

#[test]
fn the_note_gives_the_size_then_a_run_shells_header_and_foot() {
    let result = "cwd: $/\nshell: 1\nexit code: 0\n--- output ---\nhello\nworld\nworking directory is now $/src";
    let card = card("run-shell", result, None).unwrap();
    assert_eq!(note("run-shell", result, &card),
               "direct output: sent straight to the transcript, 2 lines, 11 bytes; you get a copy with your next turn\n\
                cwd: $/\nshell: 1\nexit code: 0\nworking directory is now $/src");
}

#[test]
fn the_note_of_a_read_gives_its_path_lines_and_sha_so_the_file_can_be_edited() {
    let result = "/a.txt --- 1 line, sha=0123456789ab\n     1\tone";
    assert_eq!(note("read-file", result, &show("one")),
               "direct output: sent straight to the transcript, 1 line, 3 bytes; you get a copy with your next turn\n\
                /a.txt --- 1 line, sha=0123456789ab");
}

#[test]
fn the_note_of_any_other_tool_is_the_size_alone() {
    let text = "x\n".repeat(600);
    assert_eq!(note("fetch-url", &text, &show(&text)),
               "direct output: sent straight to the transcript, 600 lines, 1,200 bytes; you get a copy with your next turn");
}

#[test]
fn thousands_are_marked_with_commas() {
    for (n, want) in [(0, "0"), (7, "7"), (999, "999"), (1000, "1,000"), (9812, "9,812"), (1_234_567, "1,234,567")] {
        assert_eq!(thousands(n), want);
    }
}

#[test]
fn a_block_id_is_eight_hex_digits_of_the_call_and_its_seq() {
    assert_eq!(block_id("toolu_01A", 7), "24ae0e5e"); // sha256 of "toolu_01A\n7"
    assert_ne!(block_id("toolu_01A", 8), block_id("toolu_01A", 7));
    assert_ne!(block_id("toolu_01B", 7), block_id("toolu_01A", 7));
}

#[test]
fn the_flag_holds_while_its_guard_lives_and_nests() {
    assert!(!current());
    {
        let _outer = mark(true);
        assert!(current());
        {
            let _inner = mark(false);
            assert!(!current());
        }
        assert!(current(), "the outer call's flag is back");
    }
    assert!(!current());
}

// --- the entry and the queue ----------------------------------------------------------------

/// a record open on a fresh conversation, and no queue loaded
fn recording() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let conversation = dir.path().join("conversation");
    std::fs::create_dir_all(&conversation).unwrap();
    record::create(&conversation).unwrap();
    restarted();
    dir
}

/// what a restart forgets: the queue in memory (the record is read again)
fn restarted() {
    *QUEUE.lock().unwrap() = None;
    CARDS.lock().unwrap().clear();
}

fn result_entry(call: &str, tool: &str) -> Entry {
    Entry::now(&Body::ToolResult { call_id: call.into(), tool: tool.into(), ok: true, content: "note".into(), attachments: vec![],
                                   show: None, direct: false })
}

/// a call the core files: its card remembered by `finish`, then its entry written as `pump_with` writes it
fn file(call: &str, text: Option<&str>) -> Entry {
    if let Some(text) = text {
        remember(call, &show(text));
    }
    let written = record::append(on_entry(result_entry(call, "run-shell"))).unwrap();
    filed(&written);
    written
}

fn user() {
    record::append(Entry::now(&Body::User { text: "next".into() })).unwrap();
}

#[test]
fn a_direct_calls_entry_gets_its_card_and_direct_and_no_other_entry_does() {
    remember("c1", &show("out"));
    let entry = on_entry(result_entry("c1", "run-shell"));
    assert!(matches!(entry.body(), Body::ToolResult { show: Some(s), direct: true, .. } if s == show("out")));
    let again = on_entry(result_entry("c1", "run-shell"));
    assert!(matches!(again.body(), Body::ToolResult { show: None, direct: false, .. }), "a card is used once");
    assert!(matches!(on_entry(result_entry("c2", "run-shell")).body(), Body::ToolResult { direct: false, .. }));
    let typed = Entry::now(&Body::User { text: "hi".into() });
    assert_eq!(on_entry(typed.clone()), typed);
}

#[test]
fn the_next_turn_takes_every_copy_oldest_first_each_with_its_block_id() {
    let _dir = recording();
    let first = file("c1", Some("one"));
    file("c2", None); // not direct
    let second = file("c3", Some("three"));
    let copies = take();
    assert_eq!(copies.iter().map(|c| (c.call.as_str(), c.tool.as_str(), c.text.as_str())).collect::<Vec<_>>(),
               [("c1", "run-shell", "one"), ("c3", "run-shell", "three")]);
    assert_eq!(copies[0].id, block_id("c1", first.seq().unwrap()));
    assert_eq!(copies[1].id, block_id("c3", second.seq().unwrap()));
    assert!(take().is_empty(), "a copy rides on one turn");
}

#[test]
fn the_queue_outlives_a_restart_and_stops_at_the_last_user_entry() {
    let _dir = recording();
    file("old", Some("taken already"));
    user();
    file("c1", Some("one"));
    file("c2", Some("two"));
    restarted();
    let copies = take();
    assert_eq!(copies.iter().map(|c| c.call.as_str()).collect::<Vec<_>>(), ["c1", "c2"]);
    assert!(take().is_empty());
}

#[test]
fn an_old_output_show_card_is_never_queued() {
    let _dir = recording();
    let old = Body::ToolResult { call_id: "c1".into(), tool: "output-show".into(), ok: true, content: "x".into(), attachments: vec![],
                                 show: Some(show("card")), direct: false };
    let written = record::append(Entry::now(&old)).unwrap();
    filed(&written);
    assert!(take().is_empty());
    record::append(Entry::now(&old)).unwrap();
    restarted();
    assert!(take().is_empty(), "nor found again on a restart");
}

#[test]
fn context_clear_drops_the_copies_and_the_cards() {
    let _dir = recording();
    file("c1", Some("one"));
    remember("c2", &show("two"));
    drop_queue();
    assert!(take().is_empty());
    assert!(matches!(on_entry(result_entry("c2", "run-shell")).body(), Body::ToolResult { direct: false, .. }));
}

#[test]
fn a_copy_is_queued_once_whatever_files_it_twice() {
    let _dir = recording();
    let written = file("c1", Some("one"));
    filed(&written);
    assert_eq!(take().len(), 1);
}

fn calls(copies: &[DirectOutput]) -> Vec<&str> {
    copies.iter().map(|c| c.call.as_str()).collect()
}

#[test]
fn a_withdrawn_turn_gives_its_copies_back_for_the_next() {
    let _dir = recording();
    file("c1", Some("one"));
    file("c2", Some("two"));
    user();
    assert_eq!(calls(&take()), ["c1", "c2"], "the submit took them");
    record::retract(tp::entry::KIND_USER, "the core withdrew it").unwrap();
    withdrawn();
    assert_eq!(calls(&take()), ["c1", "c2"], "the next submit carries them again");
    // and a restart finds them the same way
    user();
    record::retract(tp::entry::KIND_USER, "withdrawn again").unwrap();
    restarted();
    assert_eq!(calls(&take()), ["c1", "c2"]);
}

#[test]
fn a_compaction_keeps_the_copies_waiting() {
    let _dir = recording();
    file("c1", Some("one"));
    keep();
    record::compacted("the summary", "claude", 0, None, None);
    assert_eq!(calls(&take()), ["c1"]);
}

#[test]
fn a_shell_wait_or_interrupt_is_shaped_as_a_run_shell() {
    let result = "cwd: $/\nshell: build\nexit code: 0\n--- output ---\ndone\n";
    for tool in ["shell-wait", "shell-interrupt"] {
        let card = card(tool, result, None).unwrap();
        assert_eq!(card.text, "done");
        assert_eq!(note(tool, result, &card), "direct output: sent straight to the transcript, 1 line, 4 bytes; you get a copy with your next turn\n\
                                               cwd: $/\nshell: build\nexit code: 0");
    }
    let running = "cwd: $/\nshell: build\nstill running after 60s\n--- output so far ---\nhalf\n";
    assert_eq!(card("shell-wait", running, None).unwrap().text, "half");
}
