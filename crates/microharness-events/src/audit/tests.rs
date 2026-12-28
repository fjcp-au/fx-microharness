//! The agent's own audit writes, into a temporary directory (each test in its own process under nextest).

use super::*;
use std::path::Path;

fn fields(pairs: &[(&str, Value)]) -> Map<String, Value> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// every entry written to `dir`, oldest first
fn entries(dir: &Path) -> Vec<Value> {
    let mut files: Vec<_> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "jsonl"));
    files.sort();
    files.iter().flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Value>>()).collect()
}

fn who() -> Who {
    Who::new(Some("miha/engineer"), Some("2026-11-22-125428+0800-engineer"), "/ms")
}

/// a log pointed at a fresh directory, with a writer set
fn log() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    use_dir(Some(dir.path().to_path_buf()));
    set_who(who());
    dir
}

#[test]
fn nothing_is_written_until_the_log_is_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    set_who(who());
    tool_call(fields(&[("tool", json!("read-file"))]));
    pass_approval("unsandboxed run-shell");
    assert!(entries(dir.path()).is_empty());
    assert!(!state().on);
}

#[test]
fn a_tool_call_entry_carries_its_fields_and_who_wrote_it() {
    let dir = log();
    tool_call(fields(&[("tool", json!("run-shell")), ("call_id", json!("toolu_01b")), ("args", json!({"command": "ls"})), ("sandboxed", json!(true)),
                       ("outcome", json!("ok")), ("duration_ms", json!(212)), ("exit_code", json!(0))]));
    let all = entries(dir.path());
    assert_eq!(all.len(), 1);
    let entry = &all[0];
    assert_eq!(entry["kind"], "tool-call");
    assert_eq!((entry["v"].as_u64(), entry["seq"].as_u64()), (Some(1), Some(1)));
    assert_eq!(entry["agent"], "miha/engineer");
    assert_eq!(entry["conversation"], "2026-11-22-125428+0800-engineer");
    assert_eq!(entry["microspace"], "/ms");
    assert_eq!((entry["tool"].as_str(), entry["outcome"].as_str(), entry["exit_code"].as_i64()), (Some("run-shell"), Some("ok"), Some(0)));
    assert_eq!(entry["args"]["command"], "ls");
    assert!(audit::hash_matches(entry), "the entry's hash is the chain's");
}

#[test]
fn entries_chain_one_to_the_next() {
    let dir = log();
    for tool in ["read-file", "edit-file", "run-shell"] {
        tool_call(fields(&[("tool", json!(tool))]));
    }
    let all = entries(dir.path());
    assert_eq!(all.iter().map(|e| e["seq"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(all[1]["prev"], all[0]["hash"]);
    assert_eq!(all[2]["prev"], all[1]["hash"]);
    assert!(audit::verify_dir(dir.path()).unwrap().breaks.is_empty());
}

#[test]
fn a_huge_argument_is_cut_to_the_entry_cap_and_marked() {
    let dir = log();
    tool_call(fields(&[("tool", json!("write-file")), ("args", json!({"content": "x".repeat(40_000)}))]));
    let entry = entries(dir.path()).remove(0);
    assert_eq!(entry["truncated"], true);
    assert!(entry["args"]["content"].as_str().unwrap().ends_with('\u{2026}'));
    let line = std::fs::read_dir(dir.path()).unwrap().flatten().find(|e| e.path().extension().is_some_and(|x| x == "jsonl")).unwrap().path();
    assert!(std::fs::read_to_string(line).unwrap().trim_end().len() <= audit::ENTRY_MAX);
}

#[test]
fn a_failed_write_is_swallowed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-directory");
    std::fs::write(&file, "x").unwrap();
    use_dir(Some(file.join("audit")));
    set_who(who());
    tool_call(fields(&[("tool", json!("read-file"))])); // no panic, nothing returned
}

#[test]
fn an_answer_at_a_terminal_is_an_approval_naming_the_tool_and_the_call() {
    let dir = log();
    serving("run-shell-unsandboxed", "toolu_9");
    approval("unsandboxed run-shell: rm -rf x", true);
    approval("unsandboxed run-shell: rm -rf y", false);
    served();
    let all = entries(dir.path());
    assert_eq!(all.len(), 2);
    for (entry, answer) in all.iter().zip(["approved", "declined"]) {
        assert_eq!(entry["kind"], "approval");
        assert_eq!((entry["subject"].as_str(), entry["answer"].as_str(), entry["via"].as_str(), entry["call_id"].as_str()),
                   (Some("run-shell-unsandboxed"), Some(answer), Some("terminal"), Some("toolu_9")));
    }
}

#[test]
fn a_gate_with_no_call_names_its_command_cut_short_and_has_no_call_id() {
    let dir = log();
    approval(&format!("run-slash-command --- {}", "y".repeat(500)), true);
    let entry = entries(dir.path()).remove(0);
    assert_eq!(entry["subject"].as_str().unwrap().chars().count(), SUBJECT_MAX);
    assert!(entry.get("call_id").is_none());
}

#[test]
fn under_a_macro_harness_an_answered_gate_is_not_written_but_a_pass_is() {
    let dir = log();
    set_hosted(true);
    serving("write-file-unsandboxed", "toolu_3");
    approval("unsandboxed write-file: /x", true);
    assert!(entries(dir.path()).is_empty(), "the harness writes the answers a client gave");
    pass_approval("unsandboxed write-file");
    served();
    let all = entries(dir.path());
    assert_eq!(all.len(), 1);
    assert_eq!((all[0]["via"].as_str(), all[0]["answer"].as_str(), all[0]["subject"].as_str()), (Some("pass"), Some("approved"), Some("write-file-unsandboxed")));
    set_hosted(false);
    approval("unsandboxed write-file: /y", true);
    assert_eq!(entries(dir.path()).len(), 2, "with no harness it is written again");
}

#[test]
fn the_record_writes_an_approval_to_both_the_conversation_and_the_audit_log() {
    let dir = log();
    crate::record::approval("unsandboxed run-shell: ls", "y", true);
    let all = entries(dir.path());
    assert_eq!(all.len(), 1);
    assert_eq!((all[0]["kind"].as_str(), all[0]["answer"].as_str()), (Some("approval"), Some("approved")));
}

// ---- the sandbox's denials ----------------------------------------------------------------

#[test]
fn a_denied_host_in_a_call_is_one_entry_joined_to_it_with_how_many_times() {
    let dir = log();
    crate::events::with_call("toolu_5", "run-shell", &Map::new(), true, || {
        denied_network("toolu_5", Some("evil.example"), Some(443), false);
        denied_network("toolu_5", Some("evil.example"), Some(443), false);
        denied_network("toolu_5", Some("other.example"), Some(80), false);
        assert!(entries(dir.path()).is_empty(), "written when the call ends");
    });
    flush_denials("toolu_5", "toolu_5");
    let all = entries(dir.path());
    assert_eq!(all.len(), 2);
    let first = &all[0];
    assert_eq!((first["kind"].as_str(), first["event"].as_str(), first["op"].as_str()), (Some("sandbox"), Some("denied"), Some("network")));
    assert_eq!((first["call_id"].as_str(), first["target_host"].as_str(), first["target_port"].as_u64(), first["count"].as_u64()),
               (Some("toolu_5"), Some("evil.example"), Some(443), Some(2)));
    assert_eq!(first["unsandboxed"], json!(false));
    assert!(first.get("fence").is_none() && first.get("detail").is_none());
    assert_eq!((all[1]["target_host"].as_str(), all[1]["count"].as_u64()), (Some("other.example"), Some(1)));
    flush_denials("toolu_5", "toolu_5");
    assert_eq!(entries(dir.path()).len(), 2, "each is written once");
}

#[test]
fn a_reported_web_read_is_its_own_entry_with_notify_only_when_set_and_a_cap_is_the_detail() {
    let dir = log();
    crate::events::with_call("toolu_7", "fetch-url", &Map::new(), true, || {
        reported_network("toolu_7", Some("a.example"), Some(443), false, false);
        reported_network("toolu_7", Some("a.example"), Some(443), false, false);
        reported_network("toolu_7", Some("b.example"), Some(443), false, true);
        denied_network("toolu_7", Some("a.example"), Some(443), false);
        capped_network("toolu_7", Some("c.example"), Some(443), false, Some("read-cap"));
    });
    flush_denials("toolu_7", "toolu_7");
    let all = entries(dir.path());
    let shown: Vec<Value> = all.iter()
        .map(|e| json!([e["event"], e["target_host"], e["count"], e.get("notify"), e.get("detail")]))
        .collect();
    assert_eq!(shown, vec![
        json!(["reported", "a.example", 2, null, null]),
        json!(["reported", "b.example", 1, true, null]),
        json!(["denied", "a.example", 1, null, null]),
        json!(["denied", "c.example", 1, null, "read-cap"]),
    ]);
    assert!(all.iter().all(|e| e["kind"] == json!("sandbox") && e["op"] == json!("network")));
}

#[test]
fn a_denial_with_no_call_is_written_at_once_with_no_call_id() {
    let dir = log();
    denied_network("", Some("api.example"), Some(443), true);
    let entry = entries(dir.path()).remove(0);
    assert!(entry.get("call_id").is_none());
    assert_eq!(entry["unsandboxed"], json!(true));
}

#[test]
fn a_file_denial_keeps_its_line_cut_short_and_the_fence_only_when_true() {
    let dir = log();
    crate::events::with_call("toolu_6", "run-shell", &Map::new(), true, || {
        denied_file("toolu_6", &"x".repeat(500), false);
        denied_file("toolu_6", "touch: /state/audit/a: Operation not permitted", true);
    });
    flush_denials("toolu_6", "toolu_6");
    let all = entries(dir.path());
    assert_eq!(all.len(), 2);
    assert_eq!((all[0]["op"].as_str(), all[0]["detail"].as_str().unwrap().chars().count()), (Some("file"), DETAIL_MAX));
    assert!(all[0].get("fence").is_none() && all[0].get("unsandboxed").is_none() && all[0].get("target_host").is_none());
    assert_eq!(all[1]["fence"], json!(true));
}

// ---- the passes an answer opens -----------------------------------------------------------

#[test]
fn an_answer_that_opens_a_pass_says_so_and_another_does_not() {
    let dir = log();
    approval_granting("unsandboxed run-shell: ls", true, Some(Grant { kind: "five-minutes", host: None }));
    approval_granting("chrome-read", true, Some(Grant { kind: "read-pass", host: Some("example.org".into()) }));
    approval_granting("chrome-tabs", true, Some(Grant { kind: "read-pass", host: Some(String::new()) }));
    approval_granting("unsandboxed run-shell: rm x", false, Some(Grant { kind: "five-minutes", host: None }));
    approval("unsandboxed run-shell: ls", true);
    let all = entries(dir.path());
    assert_eq!((all[0]["grants"].as_str(), all[0].get("pass_host")), (Some("five-minutes"), None));
    assert_eq!((all[1]["grants"].as_str(), all[1]["pass_host"].as_str()), (Some("read-pass"), Some("example.org")));
    assert_eq!((all[2]["grants"].as_str(), all[2].get("pass_host")), (Some("read-pass"), None));
    assert!(all[3].get("grants").is_none(), "a declined answer opens nothing");
    assert!(all[4].get("grants").is_none());
    assert!(all.iter().all(|e| e["host"] != json!("example.org")), "`host` is the machine's");
}

#[test]
fn an_answer_at_a_gate_with_choices_names_the_choice_and_only_cancel_is_declined() {
    let dir = log();
    serving("ask-yes-no", "toolu_x");
    approval_choice("ask-yes-no: Ship it?", true, "yes");
    approval_choice("ask-yes-no: Ship it?", true, "no");
    approval_choice("ask-yes-no: Ship it?", false, "cancel");
    served();
    approval("unsandboxed run-shell: ls", true);
    let all = entries(dir.path());
    let seen: Vec<_> = all.iter().map(|e| (e["answer"].as_str(), e["choice"].as_str())).collect();
    assert_eq!(seen, [(Some("approved"), Some("yes")), (Some("approved"), Some("no")), (Some("declined"), Some("cancel")),
                      (Some("approved"), None)]);
    assert!(all[..3].iter().all(|e| e["subject"] == json!("ask-yes-no")), "the subject is the tool's name");
    assert!(all.iter().all(|e| !e.to_string().contains("Ship it")), "the question never reaches the audit");
}

#[test]
fn the_end_of_the_session_writes_the_denials_of_a_call_it_cut_short() {
    let dir = log();
    crate::events::with_call("toolu_cut", "run-shell", &Map::new(), true, || {
        denied_network("toolu_cut", Some("evil.example"), Some(443), false);
        denied_file("toolu_cut", "touch: /x: Operation not permitted", false);
        assert!(entries(dir.path()).is_empty());
        flush_all_denials(); // the harness is quitting with the call still running
    });
    let all = entries(dir.path());
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|e| e["kind"] == "sandbox" && e["call_id"] == "toolu_cut"), "{all:?}");
    flush_all_denials();
    flush_denials("toolu_cut", "toolu_cut");
    assert_eq!(entries(dir.path()).len(), 2, "each is written once");
}
