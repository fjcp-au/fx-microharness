//! The tool-call entry's fields, who writes, and the warning at a gate (each test in its own process under nextest).

use super::*;
use std::path::PathBuf;

use microprotocol_sandbox::policy::SandboxRule;

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn a_tool_call_entry_has_the_spec_fields() {
    let fields = tool_call_fields("run-shell", &json!("toolu_1"), &args(json!({"command": "git commit -m x"})), true, Outcome::Ok, 212, Some(0));
    let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
    for key in ["tool", "call_id", "args", "sandboxed", "outcome", "duration_ms", "clock", "exit_code", "category"] {
        assert!(keys.contains(&key), "{key} in {keys:?}");
    }
    assert_eq!(fields["clock"], "wall");
    assert_eq!(fields["tool"], "run-shell");
    assert_eq!(fields["call_id"], "toolu_1");
    assert_eq!(fields["args"]["command"], "git commit -m x");
    assert_eq!((fields["sandboxed"].clone(), fields["outcome"].clone(), fields["duration_ms"].clone()), (json!(true), json!("ok"), json!(212)));
    assert_eq!((fields["exit_code"].clone(), fields["category"].clone()), (json!(0), json!("commit")));
}

#[test]
fn sandboxed_is_the_calls_one_value_not_its_name() {
    for (tool, sandboxed) in [("run-shell", true), ("run-shell", false), ("read-file", true), ("fetch-url", false), ("run-safe-script", false)] {
        let fields = tool_call_fields(tool, &json!("c"), &Map::new(), sandboxed, Outcome::Ok, 1, None);
        assert_eq!((fields["tool"].clone(), fields["sandboxed"].clone()), (json!(tool), json!(sandboxed)), "{tool}");
    }
}

#[test]
fn no_exit_code_and_no_category_leave_their_keys_out() {
    let fields = tool_call_fields("read-file", &Value::Null, &args(json!({"path": "a"})), true, Outcome::Error, 5, None);
    assert!(fields.get("exit_code").is_none() && fields.get("category").is_none());
    assert_eq!(fields["call_id"], "", "a call with no id has an empty one");
    assert_eq!(fields["outcome"], "error");
}

#[test]
fn a_saved_result_names_its_path_and_size_never_its_content() {
    let mut fields = tool_call_fields("docs__search", &json!("c"), &Map::new(), true, Outcome::Ok, 5, None);
    put_saved(&mut fields, None);
    assert!(fields.get("saved").is_none(), "no save, no key");
    note_saved("tmp/a.json", 2048);
    put_saved(&mut fields, take_saved());
    assert_eq!(fields["saved"], json!({"path": "tmp/a.json", "bytes": 2048}));
    assert_eq!(take_saved(), None, "the next call starts clean");
}

#[test]
fn every_outcome_has_its_word() {
    let words: Vec<_> = [Outcome::Ok, Outcome::Error, Outcome::Declined, Outcome::Interrupted].iter().map(|o| o.word()).collect();
    assert_eq!(words, ["ok", "error", "declined", "interrupted"]);
}

#[test]
fn a_huge_duration_stays_an_integer() {
    let fields = tool_call_fields("read-file", &json!("c"), &Map::new(), true, Outcome::Ok, u128::MAX, None);
    assert_eq!(fields["duration_ms"], json!(u64::MAX));
    assert!(fields["duration_ms"].is_u64());
}

#[test]
fn the_exit_code_comes_from_the_header_of_a_shell_result() {
    assert_eq!(exit_code_of("cwd: $/\nshell: 1\nexit code: 0\n--- output ---\nhi"), Some(0));
    assert_eq!(exit_code_of("cwd: $/\nshell: 1\nexit code: 127\n--- output ---\nnot found"), Some(127));
    assert_eq!(exit_code_of("exit code: -1\n--- output ---"), Some(-1));
    // the command's own output never counts
    assert_eq!(exit_code_of("cwd: $/\nshell: 1\n--- output ---\nexit code: 9"), None);
    assert_eq!(exit_code_of("error: timed out"), None);
    assert_eq!(exit_code_of("exit code: soon\n--- output ---"), None);
}

/// a held shell's bare reply: its last line `exit status N`, when N is not 0; the output's own rows never count
#[test]
fn the_exit_code_comes_from_a_held_shells_last_line() {
    assert_eq!(exit_code_of("ls: nope\nexit status 2\n"), Some(2));
    assert_eq!(exit_code_of("a.txt\n"), None);
    assert_eq!(exit_code_of("exit code: 5\nmore\n"), None);
    assert_eq!(exit_code_for("run-shell", "x\nexit status 1"), Some(1));
}

/// a quiet one-shot run (the toolbox's run without its shells) has its header rows and no output section
#[test]
fn a_quiet_one_shot_run_keeps_its_exit_code() {
    assert_eq!(exit_code_of("cwd: /x\nexit code: 1"), Some(1));
    assert_eq!(exit_code_of("cwd: /x\nexit code: 0\nworking directory is now $/a/"), Some(0));
}

#[test]
fn only_the_shells_have_an_exit_code() {
    let text = "cwd: $/\nexit code: 2\n--- output ---";
    assert_eq!(exit_code_for("run-shell", text), Some(2));
    assert_eq!(exit_code_for("mcp__mica__run-shell", text), Some(2));
    assert_eq!(exit_code_for("run-safe-script", text), None);
    assert_eq!(exit_code_for("read-file", text), None);
}

#[test]
fn the_writer_is_the_mail_address_and_the_conversation() {
    let named = PathBuf::from("/c/agents/2026-11-07-212936+1100-engineer");
    let who = who_for(Some("miha"), &named, None, "/ms");
    assert_eq!(who.agent.as_deref(), Some("miha/engineer"));
    assert_eq!(who.conversation.as_deref(), Some("2026-11-07-212936+1100-engineer"));
    assert_eq!(who.microspace, "/ms");
    // an unnamed conversation is the microspace's own address; no mail leaves no agent
    let plain = PathBuf::from("/c/agents/2026-11-07-212936+1100");
    assert_eq!(who_for(Some("miha"), &plain, None, "/ms").agent.as_deref(), Some("miha"));
    assert_eq!(who_for(None, &named, None, "/ms").agent, None);
    assert_eq!(who_for(None, &named, None, "/ms").conversation.as_deref(), Some("2026-11-07-212936+1100-engineer"));
    // an agent the macro harness started has a bare stamp for a folder and its name in meta.json: that name wins,
    // slugged as macromail does; a blank one falls back to the folder's slug; the stamp stays the conversation
    let started = who_for(Some("miha"), &plain, Some("Reviewer 2"), "/ms");
    assert_eq!((started.agent.as_deref(), started.conversation.as_deref()), (Some("miha/reviewer-2"), Some("2026-11-07-212936+1100")));
    assert_eq!(who_for(Some("miha"), &named, Some("Tester"), "/ms").agent.as_deref(), Some("miha/tester"), "meta's name wins over the folder's");
    assert_eq!(who_for(Some("miha"), &named, Some(" "), "/ms").agent.as_deref(), Some("miha/engineer"));
    assert_eq!(who_for(Some("miha"), &plain, Some(""), "/ms").agent.as_deref(), Some("miha"));
    assert_eq!(who_for(None, &plain, Some("Reviewer"), "/ms").agent, None, "no mail, no agent");
}

#[test]
fn the_mail_address_is_read_from_the_microspace_config() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(mail_address(dir.path()), None, "no config");
    std::fs::write(dir.path().join("config.toml"), "[mail]\naddress = \"miha\"\n").unwrap();
    assert_eq!(mail_address(dir.path()).as_deref(), Some("miha"));
    std::fs::write(dir.path().join("config.toml"), "[mail]\naddress = \"  \"\n").unwrap();
    assert_eq!(mail_address(dir.path()), None, "a blank one is none");
    std::fs::write(dir.path().join("config.toml"), "[tools]\nx = 1\n").unwrap();
    assert_eq!(mail_address(dir.path()), None, "no [mail]");
    std::fs::write(dir.path().join("config.toml"), "not toml [[").unwrap();
    assert_eq!(mail_address(dir.path()), None, "unreadable");
}

fn redacted_args(tool: &str, v: Value) -> Value {
    Value::Object(redact_args(tool, &args(v)))
}

#[test]
fn a_files_content_is_kept_as_its_size_and_its_path_as_it_is() {
    for tool in ["write-file", "mcp__mica__write-file"] {
        let kept = redacted_args(tool, json!({"path": "a/b.txt", "content": "TOPSECRET é"}));
        assert_eq!(kept, json!({"path": "a/b.txt", "content": {"redacted": true, "len": 12}}), "{tool}: len is bytes");
    }
}

#[test]
fn an_edits_strings_are_kept_as_sizes_in_one_edit_and_in_a_batch() {
    let one = redacted_args("edit-file", json!({"path": "p", "old_string": "aaa", "new_string": "bb", "expected_sha": "abc123"}));
    assert_eq!(one, json!({"path": "p", "old_string": {"redacted": true, "len": 3}, "new_string": {"redacted": true, "len": 2}, "expected_sha": "abc123"}));
    let batch = redacted_args("edit-file", json!({"path": "p", "edits": [{"old_string": "x", "new_string": "yyyy"}, {"old_string": "z", "new_string": ""}]}));
    assert_eq!(batch["edits"], json!([{"old_string": {"redacted": true, "len": 1}, "new_string": {"redacted": true, "len": 4}},
                                      {"old_string": {"redacted": true, "len": 1}, "new_string": {"redacted": true, "len": 0}}]));
    assert_eq!(batch["path"], "p");
}

#[test]
fn a_scripts_stdin_and_a_bodys_text_are_kept_as_sizes_but_its_name_and_arguments_are_not() {
    for tool in ["run-safe-script", "run-unsafe-script", "run-reported-script"] {
        let kept = redacted_args(tool, json!({"name": "git-commit", "arguments": {"message": "m"}, "stdin": "secret input"}));
        assert_eq!(kept, json!({"name": "git-commit", "arguments": {"message": "m"}, "stdin": {"redacted": true, "len": 12}}), "{tool}");
    }
    let body = redacted_args("some-new-tool", json!({"body": "long body", "title": "t"}));
    assert_eq!(body, json!({"body": {"redacted": true, "len": 9}, "title": "t"}));
}

#[test]
fn only_the_text_typed_into_a_page_is_bulk() {
    let typed = redacted_args("chrome-act", json!({"action": "type", "host": "h", "ref": "e1", "text": "my password"}));
    assert_eq!(typed["text"], json!({"redacted": true, "len": 11}));
    assert_eq!((typed["action"].clone(), typed["ref"].clone()), (json!("type"), json!("e1")));
    let key = redacted_args("chrome-act", json!({"action": "key", "host": "h", "text": "Enter"}));
    assert_eq!(key["text"], "Enter", "a key to press says what was done");
    // another tool's `text` is its own
    assert_eq!(redacted_args("set-progress", json!({"label": "x", "text": "t"}))["text"], "t");
}

#[test]
fn what_identifies_the_action_is_kept_however_long() {
    let long = "x".repeat(5000);
    for key in KEPT_WHEN_LONG {
        let mut one = Map::new();
        one.insert(key.to_string(), json!(long));
        assert_eq!(redact_args("some-tool", &one)[*key], json!(long), "{key}");
    }
    let command = redacted_args("run-shell", json!({"command": format!("echo {long}"), "timeout": 60}));
    assert_eq!(command["command"].as_str().unwrap().len(), 5005);
    assert_eq!(command["timeout"], 60);
}

#[test]
fn a_long_string_of_a_tool_the_table_does_not_know_is_kept_as_its_size() {
    let short = "y".repeat(LONG_STRING);
    let long = "y".repeat(LONG_STRING + 1);
    let kept = redacted_args("new-tool", json!({"blob": long, "fits": short, "nested": {"also": long, "list": [long, "ok"]}, "n": 7, "flag": true, "none": null}));
    assert_eq!(kept["blob"], json!({"redacted": true, "len": LONG_STRING + 1}));
    assert_eq!(kept["fits"], json!(short));
    assert_eq!(kept["nested"], json!({"also": {"redacted": true, "len": LONG_STRING + 1}, "list": [{"redacted": true, "len": LONG_STRING + 1}, "ok"]}));
    assert_eq!((kept["n"].clone(), kept["flag"].clone(), kept["none"].clone()), (json!(7), json!(true), Value::Null));
}

#[test]
fn the_entry_has_the_redacted_args_and_the_category_from_the_real_ones() {
    let fields = tool_call_fields("run-safe-script", &json!("c"), &args(json!({"name": "git-commit", "arguments": {"message": "m"}, "stdin": "TOPSECRET"})), false, Outcome::Ok, 1, None);
    assert_eq!(fields["args"]["stdin"], json!({"redacted": true, "len": 9}));
    assert!(!Value::Object(fields.clone()).to_string().contains("TOPSECRET"));
    assert_eq!(fields["category"], "commit");
}

fn touched(text: &str) -> bool {
    touches_in(text, Path::new("/Users/alice/.local/state/fx-agents"), Path::new("/Users/alice"))
}

#[test]
fn the_audit_directory_is_named_by_every_form_of_its_path() {
    for text in [
        "rm -rf $(user-state)/audit",
        "cat '$(user-state)/audit/2026-11-22.jsonl'",
        "ls ~/.local/state/fx-agents/audit",
        "echo x >> $HOME/.local/state/fx-agents/audit/.lock",
        "echo x >> ${HOME}/.local/state/fx-agents/audit/2026-11-22.jsonl",
        "sed -i '' s/a/b/ /Users/alice/.local/state/fx-agents/audit/2026-11-22.jsonl",
        "chflags nouappnd /Users/alice/.local/state/fx-agents/audit/",
        "{\"path\": \"/Users/alice/.local/state/fx-agents/audit\"}",
    ] {
        assert!(touched(text), "{text}");
    }
}

#[test]
fn the_whole_user_state_directory_is_the_audit_log_too() {
    for text in ["rm -rf $(user-state)", "rm -rf $(user-state)/", "tar c ~/.local/state/fx-agents", "ls /Users/alice/.local/state/fx-agents ", "du -sh \"$(user-state)\""] {
        assert!(touched(text), "{text}");
    }
}

#[test]
fn other_things_in_the_user_state_directory_are_not() {
    for text in [
        "cat $(user-state)/reports/runs.jsonl",
        "ls ~/.local/state/fx-agents/emergency",
        "ls /Users/alice/.local/state/fx-agents/audit-old",
        "ls /Users/alice/.local/state/fx-agents-other",
        "cat $(user-state)/auditor.log",
        "ls ~/.local/bin",
        "rm -rf ~/.local/share",
        "cat /Users/alice/.local/stateful",
        "ls ~",
        "ls /Users/alice",
        "cargo build",
        "",
    ] {
        assert!(!touched(text), "{text}");
    }
}

#[test]
fn each_folder_above_the_state_directory_up_to_the_home_is_the_audit_log_too() {
    for text in [
        "rm -rf ~/.local/state",
        "rm -rf ~/.local",
        "mv ~/.local /tmp/x",
        "rm -rf $HOME/.local/state/",
        "rm -rf ${HOME}/.local",
        "rm -rf /Users/alice/.local/state",
        "tar c /Users/alice/.local; ls",
        "ls ~/.local/state",
    ] {
        assert!(touched(text), "{text}");
    }
    // the home itself and what is above it are not the log's folders, and nothing of the audit directory's neighbours is
    for text in ["ls ~", "rm -rf $HOME", "ls /Users", "ls /Users/alice", "cat ~/.local/state/other/x", "cat ~/.local/state/audit"] {
        assert!(!touched(text), "{text}");
    }
}

#[test]
fn a_user_state_outside_the_home_is_matched_by_its_absolute_path() {
    let outside = |text: &str| touches_in(text, Path::new("/var/state/fx-agents"), Path::new("/Users/alice"));
    assert!(outside("rm /var/state/fx-agents/audit/x.jsonl"));
    assert!(outside("rm -r $(user-state)/audit"));
    assert!(!outside("ls /var/state/fx-agents/reports"));
    // its folders above are the log's too, down to (not including) the root
    assert!(outside("rm -rf /var/state") && outside("rm -rf /var"));
    assert!(!outside("ls /") && !outside("ls /var/log"));
}

#[test]
fn the_live_state_directory_is_what_the_check_uses() {
    let live = microprotocol_util::state_dir();
    assert!(touches_the_log(&format!("rm -rf {}/audit", live.display())));
    assert!(touches_the_log("rm -rf $(user-state)/audit"));
    assert!(!touches_the_log("ls"));
}

/// the gate's red line goes out once when any of its texts names the log, and not otherwise
#[test]
fn the_gate_says_so_when_a_call_touches_the_log() {
    assert!(warning(&["unsandboxed run-shell: ls", "{}"]).is_none());
    // one notice, however many of its texts name the log, or only the detail does
    for texts in [&["unsandboxed run-shell: rm -rf $(user-state)/audit", "{\"command\": \"rm -rf $(user-state)/audit\"}"][..], &["unsandboxed write-file: x", "{\"path\": \"$(user-state)/audit/x\"}"][..]] {
        match warning(texts) {
            Some(events::Event::Notice { text, severity, .. }) => assert_eq!((text.as_str(), severity), (TOUCHES_THE_LOG, events::Severity::Error)),
            other => panic!("{other:?}"),
        }
    }
}

// ---- the sandbox's denials, and the rules, in the log --------------------------------------

/// every entry written to `dir`, oldest first
fn written(dir: &Path) -> Vec<Value> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    files.sort();
    files.iter().flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Value>>()).collect()
}

/// the audit log pointed at a fresh directory
fn log() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    dir
}

#[test]
fn a_denied_host_writes_a_sandbox_entry_joined_to_its_tool_call() {
    let dir = log();
    let call = json!("toolu_net");
    events::with_call("toolu_net", "run-shell", &args(json!({"command": "curl evil.example"})), true, || {
        crate::tools::netproxy::relay(&json!({"event": "denied", "host": "evil.example", "port": 443, "reason": "no rule"}));
    });
    record_tool_call("run-shell", &call, &args(json!({"command": "curl evil.example"})), true,
                     Ran { outcome: Outcome::Error, started: WallInstant::now(), exit_code: Some(6), direct: false });
    microharness_events::audit::flush_denials("toolu_net", "toolu_net");
    let all = written(dir.path());
    let kinds: Vec<&str> = all.iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["tool-call", "sandbox"]);
    let denied = &all[1];
    assert_eq!((denied["event"].as_str(), denied["op"].as_str(), denied["call_id"].as_str()), (Some("denied"), Some("network"), Some("toolu_net")));
    assert_eq!((denied["target_host"].as_str(), denied["target_port"].as_u64(), denied["count"].as_u64()), (Some("evil.example"), Some(443), Some(1)));
    assert_eq!(all[0]["call_id"], denied["call_id"], "a view joins them by it");
    // an allowed host is no denial
    events::with_call("toolu_ok", "run-shell", &Map::new(), true, || {
        crate::tools::netproxy::relay(&json!({"event": "allowed", "host": "ok.example", "port": 443}));
    });
    microharness_events::audit::flush_denials("toolu_ok", "toolu_ok");
    assert_eq!(written(dir.path()).len(), 2);
}

#[test]
fn a_kernel_denial_in_the_toolbox_reply_writes_a_file_entry_with_the_fence_only_for_the_audit_directory() {
    let dir = log();
    let denied = args(json!({"ok": true, "result": "r", "sandbox_denials": ["ls: y: Operation not permitted"]}));
    events::with_call("toolu_f1", "run-shell", &args(json!({"command": "ls y"})), true, || sandbox_denials(&denied));
    microharness_events::audit::flush_denials("toolu_f1", "toolu_f1");
    events::with_call("toolu_f2", "run-shell", &args(json!({"command": "echo x >> $(user-state)/audit/2026-11-27.jsonl"})), true, || sandbox_denials(&denied));
    microharness_events::audit::flush_denials("toolu_f2", "toolu_f2");
    events::with_call("toolu_f3", "read-file", &args(json!({"path": "/x"})), true, || {
        sandbox_denials(&args(json!({"ok": true, "result": "r", "sandbox_denials": ["cat: $(user-state)/audit/a: Operation not permitted"]})));
    });
    microharness_events::audit::flush_denials("toolu_f3", "toolu_f3");
    events::with_call("toolu_f4", "read-file", &args(json!({"path": "/x"})), true, || sandbox_denials(&args(json!({"ok": true, "result": "r"}))));
    microharness_events::audit::flush_denials("toolu_f4", "toolu_f4");
    let all = written(dir.path());
    assert_eq!(all.len(), 3, "a reply with no `sandbox_denials` writes none: {all:?}");
    assert_eq!((all[0]["op"].as_str(), all[0]["detail"].as_str(), all[0].get("fence")), (Some("file"), Some("ls: y: Operation not permitted"), None));
    assert_eq!(all[1]["fence"], json!(true), "the command names the audit directory");
    assert_eq!(all[2]["fence"], json!(true), "the denial line does");
}

#[test]
fn a_change_to_the_rules_writes_one_config_entry_and_the_same_rules_write_none() {
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("microharness").join("rules-seen.json");
    let rule = |host: &str| SandboxRule { action: "allow".into(), op: "network".into(), path: None, host: Some(host.into()), port: Some(443),
                                          symlink: "warn".into(), missing: "warn".into(), source: "microspace".into(), resolved: None, private: false, secret: false,
                                          pattern: None };
    let files = || vec!["/ms/.microspace/config.toml".to_string()];
    let block = microharness_config::config::toolbox::WebReads::Block;
    let first = rules::changed(&seen, "/ms", &[rule("a.example")], block, block, files()).expect("the first start writes one");
    assert_eq!(first["event"], "rules");
    assert_eq!(first["sha"].as_str().unwrap().len(), 64);
    assert!(first.get("previous").is_none(), "the first time has none");
    assert_eq!(first["files"], json!(["/ms/.microspace/config.toml"]));
    assert_eq!(first["web_reads"], "block");
    assert!(first.get("web_reads_configured").is_none(), "the mode ran as configured");
    assert!(rules::changed(&seen, "/ms", &[rule("a.example")], block, block, files()).is_none(), "the same rules, no entry");
    let second = rules::changed(&seen, "/ms", &[rule("a.example"), rule("b.example")], block, block, files()).expect("a change writes one");
    assert_eq!(second["previous"], first["sha"]);
    assert_ne!(second["sha"], first["sha"]);
    assert!(rules::changed(&seen, "/ms", &[rule("a.example"), rule("b.example")], block, block, files()).is_none());
    // another microspace is its own
    assert!(rules::changed(&seen, "/other", &[rule("a.example")], block, block, files()).is_some());
    // the file holds the hashes only, never the rules
    let text = std::fs::read_to_string(&seen).unwrap();
    assert!(!text.contains("a.example") && text.contains("/ms"), "{text}");
    // the text is the rules in order, one a line
    assert_eq!(rules::text(&[rule("a.example"), rule("b.example")]).lines().count(), 2);
}

#[test]
fn a_change_of_web_reads_mode_writes_a_config_entry_naming_it() {
    use microharness_config::config::toolbox::WebReads;
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("rules-seen.json");
    let rule = SandboxRule { action: "allow".into(), op: "network".into(), path: None, host: Some("a.example".into()), port: Some(443),
                             symlink: "warn".into(), missing: "warn".into(), source: "microspace".into(), resolved: None, private: false, secret: false,
                             pattern: None };
    let rules = std::slice::from_ref(&rule);
    let block = rules::changed(&seen, "/ms", rules, WebReads::Block, WebReads::Block, Vec::new()).unwrap();
    assert_eq!(block["sha"], json!(rules::sha(rules, WebReads::Block)));
    let report = rules::changed(&seen, "/ms", rules, WebReads::Report, WebReads::Report, Vec::new()).expect("the same rules in another mode are a change");
    assert_eq!((report["web_reads"].as_str(), &report["previous"]), (Some("report"), &block["sha"]));
    assert!(rules::changed(&seen, "/ms", rules, WebReads::Report, WebReads::Report, Vec::new()).is_none(), "the same mode, no entry");
    let notify = rules::changed(&seen, "/ms", rules, WebReads::Notify, WebReads::Notify, Vec::new()).expect("notify is its own mode");
    assert_eq!(notify["web_reads"], "notify");
}

#[test]
fn the_entry_records_the_running_web_reads_mode_and_the_configured_one_when_they_differ() {
    use microharness_config::config::toolbox::WebReads;
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("rules-seen.json");
    let rule = SandboxRule { action: "allow".into(), op: "network".into(), path: None, host: Some("a.example".into()), port: Some(443),
                             symlink: "warn".into(), missing: "warn".into(), source: "microspace".into(), resolved: None, private: false, secret: false,
                             pattern: None };
    let rules = std::slice::from_ref(&rule);
    // a proxy older than 1.68.0: `report` is configured, but the gate fell back to `block`
    let entry = rules::changed(&seen, "/ms", rules, WebReads::Block, WebReads::Report, Vec::new()).unwrap();
    assert_eq!((entry["web_reads"].as_str(), entry["web_reads_configured"].as_str()), (Some("block"), Some("report")));
    assert_eq!(entry["sha"], json!(rules::sha(rules, WebReads::Block)), "the hash is of what runs");
}

#[test]
fn the_files_are_the_tiers_the_rules_came_from() {
    let rule = |source: &str| SandboxRule { action: "allow".into(), op: "network".into(), path: None, host: None, port: None,
                                            symlink: "warn".into(), missing: "warn".into(), source: source.into(), resolved: None, private: false, secret: false,
                                            pattern: None };
    let files = rules::files(&[rule("global"), rule("microspace"), rule("microspace")], Path::new("/u"), Path::new("/ms/c.toml"), Path::new("/ms/c.local.toml"));
    assert_eq!(files, ["/ms/c.toml", "/u/microspace.toml"]);
}

#[test]
fn rules_that_cannot_be_remembered_are_still_written_and_written_again_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, "x").unwrap();
    let seen = blocker.join("microharness").join("rules-seen.json"); // a directory can't be made under a file
    let rule = SandboxRule { action: "allow".into(), op: "network".into(), path: None, host: Some("a.example".into()), port: None,
                             symlink: "warn".into(), missing: "warn".into(), source: "microspace".into(), resolved: None, private: false, secret: false,
                             pattern: None };
    for _ in 0..2 {
        let block = microharness_config::config::toolbox::WebReads::Block;
        assert!(rules::changed(&seen, "/ms", std::slice::from_ref(&rule), block, block, Vec::new()).is_some(),
                "a gap in the log is worse than a repeat");
    }
}

#[test]
fn a_file_denial_is_joined_to_the_call_of_its_own_thread_not_the_newest_one_served() {
    let dir = log();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    events::with_call("toolu_older", "run-shell", &args(json!({"command": "ls y"})), true, || {
        let newer = std::thread::spawn(move || {
            events::with_call("toolu_newer", "run-shell", &args(json!({"command": "ls $(user-state)/audit"})), true, || {
                started_tx.send(()).unwrap();
                done_rx.recv().unwrap();
            });
        });
        started_rx.recv().unwrap(); // the newer call is being served too: it is `report_call`'s
        sandbox_denials(&args(json!({"ok": true, "result": "r", "sandbox_denials": ["ls: y: Operation not permitted"]})));
        done_tx.send(()).unwrap();
        newer.join().unwrap();
    });
    microharness_events::audit::flush_denials("toolu_newer", "toolu_newer");
    assert!(written(dir.path()).is_empty(), "nothing is the newer call's");
    microharness_events::audit::flush_denials("toolu_older", "toolu_older");
    let all = written(dir.path());
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["call_id"], "toolu_older");
    assert!(all[0].get("fence").is_none(), "the newer call's arguments name the log, the older's do not");
}

#[test]
fn the_fence_is_the_line_or_the_arguments_naming_the_audit_directory() {
    let dir = log();
    let state = microprotocol_util::state_dir();
    let run = |id: &str, command: &str, line: &str| {
        events::with_call(id, "run-shell", &args(json!({"command": command})), true, || {
            sandbox_denials(&args(json!({"ok": true, "result": "r", "sandbox_denials": [line]})));
        });
        microharness_events::audit::flush_denials(id, id);
    };
    // a call that names the log: its denials are fenced, even an unrelated one (an over-alert is the safe way to fail)
    run("c1", "ls $(user-state)/audit; touch /etc/x", "touch: /etc/x: Operation not permitted");
    // the line names the real audit path, and the arguments a relative one: the line fences
    run("c2", "cd .. && touch a", &format!("touch: {}/audit/a: Operation not permitted", state.display()));
    // the tool repeats the path as it was given: a relative line, a command that names the directory
    run("c3", "cd $(user-state) && rm -rf audit", "rm: audit/2026-11-27.jsonl: Operation not permitted");
    run("c4", "echo x >> $(user-state)/audit/a", "sh: Operation not permitted");
    // neither names it
    run("c5", "echo x >> /tmp/a", "sh: /tmp/a: Operation not permitted");
    let fenced: Vec<bool> = written(dir.path()).iter().map(|e| e.get("fence") == Some(&json!(true))).collect();
    assert_eq!(fenced, [true, true, true, true, false]);
}
