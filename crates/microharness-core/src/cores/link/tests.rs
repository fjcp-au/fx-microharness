//! The link's own logic: promoting a tool's attachments out of the transfer
//! dir (the turns themselves run through the real binaries: the harness tests).

use super::*;
use crate::tools::tests::ctx;
use microharness_events::gates::{GateEnd, Prompted};

#[test]
fn promote_attachments_moves_transfer_files() {
    let _c = ctx();
    let transfer = crate::tools::transfer_dir();
    std::fs::create_dir_all(&transfer).unwrap();
    std::fs::write(transfer.join("img.png"), "x").unwrap();
    // the agent's folder is there (promotion never makes it)
    std::fs::create_dir_all(conversation::current_path()).unwrap();
    let attached = ToolOutput::Attached { text: "text".into(), names: vec!["img.png".into()] };
    assert_eq!(promote_attachments(attached), ("text".to_string(), vec!["img.png".to_string()]));
    assert!(conversation::attachments_dir().join("img.png").exists());
    assert!(!transfer.join("img.png").exists());
    // the plain-result fast path
    assert_eq!(promote_attachments(ToolOutput::Text("plain".into())), ("plain".to_string(), Vec::<String>::new()));
}

/// a stored PNG over 2000 px is fitted to it before either core reads it, the original kept; a failed fit sends the original
#[test]
fn promotion_fits_a_big_image_to_2000_px_and_keeps_the_original() {
    use std::os::unix::fs::PermissionsExt;
    use crate::conversation::attachments::{image_size, SIPS_OVERRIDE, ORIGINALS_DIR};
    let _c = ctx();
    let transfer = crate::tools::transfer_dir();
    std::fs::create_dir_all(&transfer).unwrap();
    std::fs::create_dir_all(conversation::current_path()).unwrap();
    let png = |w: u32, h: u32| [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &w.to_be_bytes(), &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
    let sips = transfer.parent().unwrap().join("sips");
    let fake = |script: &str| {
        std::fs::write(&sips, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&sips, std::fs::Permissions::from_mode(0o755)).unwrap();
        *SIPS_OVERRIDE.lock().unwrap() = Some(sips.clone());
    };
    fake(r"[ $2 = 2000 ] && printf '\211PNG\r\n\032\n\0\0\0\rIHDR\0\0\007\320\0\0\005\334' > $3");
    std::fs::write(transfer.join("big.png"), png(4032, 3024)).unwrap();
    let attached = ToolOutput::Attached { text: "text".into(), names: vec!["big.png".into()] };
    assert_eq!(promote_attachments(attached), ("text".to_string(), vec!["big.png".to_string()]));
    let stored = conversation::attachments_dir();
    let size = |p: &Path| image_size(&std::fs::read(p).unwrap());
    assert_eq!(size(&stored.join("big.png")), Some(("PNG", 2000, 1500)));
    assert_eq!(size(&stored.join(ORIGINALS_DIR).join("big.png")), Some(("PNG", 4032, 3024)));
    // sips fails: the original stays, and is sent
    fake("echo 'sips: no can do' >&2; exit 1");
    std::fs::write(transfer.join("wide.png"), png(5000, 100)).unwrap();
    let attached = ToolOutput::Attached { text: "text".into(), names: vec!["wide.png".into()] };
    assert_eq!(promote_attachments(attached).1, vec!["wide.png".to_string()]);
    assert_eq!(size(&stored.join("wide.png")), Some(("PNG", 5000, 100)));
    assert!(!stored.join(ORIGINALS_DIR).join("wide.png").exists());
}

/// a name the transfer dir cannot supply is passed on regardless, never an error
#[test]
fn promotion_of_a_missing_transfer_copy_is_tolerated() {
    let _c = ctx();
    std::fs::create_dir_all(crate::tools::transfer_dir()).unwrap(); // empty: the promised name is missing
    let attached = ToolOutput::Attached { text: "text".into(), names: vec!["gone.png".into()] };
    assert_eq!(promote_attachments(attached), ("text".to_string(), vec!["gone.png".to_string()]));
    assert!(!conversation::attachments_dir().join("gone.png").exists());
}

/// a symlink or directory in the transfer dir is never promoted, whatever its name
#[test]
fn promotion_moves_only_regular_files() {
    let c = ctx();
    let transfer = crate::tools::transfer_dir();
    std::fs::create_dir_all(transfer.join("adir.png")).unwrap();
    let secret = c.env.root.join("secret");
    std::fs::write(&secret, "s").unwrap();
    std::os::unix::fs::symlink(&secret, transfer.join("link.png")).unwrap();
    promote_attachments(ToolOutput::Attached { text: "t".into(), names: vec!["adir.png".into(), "link.png".into()] });
    let attachments = conversation::attachments_dir();
    assert_eq!(std::fs::read_dir(&attachments).map(|d| d.count()).unwrap_or(0), 0);
    assert!(transfer.join("adir.png").is_dir());
    assert!(std::fs::symlink_metadata(transfer.join("link.png")).unwrap().file_type().is_symlink());
}

#[test]
fn result_summary_reads_the_runner_exit_code() {
    let shell = "cwd: /tmp/ms\nexit code: 0\n--- stdout ---\nhello\n";
    assert_eq!(result_summary("run-shell", shell), (true, "exit code 0".to_string()));
    let failed = "cwd: /tmp/ms\nexit code: 2\n--- stderr ---\nls: nope\n";
    assert_eq!(result_summary("run-shell", failed), (false, "exit code 2".to_string()));
}

/// a held shell's reply is the bare output, with `exit status N` as its last line when N is not 0
#[test]
fn result_summary_reads_a_held_shells_exit_status() {
    assert_eq!(result_summary("run-shell", "ls: nope\nexit status 2\n"), (false, "exit status 2".to_string()));
    assert_eq!(result_summary("shell-wait", "done\nexit status 1\nworking directory is now $/a/"), (false, "exit status 1".to_string()));
    assert_eq!(result_summary("run-shell", "| a |\n"), (true, "| a |".to_string()));
    // only a shell's result ends with its status: another tool's is content
    assert_eq!(result_summary("read-file", "a\nexit status 2\n"), (true, "a".to_string()));
}

#[test]
fn result_summary_takes_the_first_line_and_flags_failures() {
    assert_eq!(result_summary("read-file", "\n  /a/b.rs --- 12 lines, sha=abc\n1 fn main\n"), (true, "/a/b.rs --- 12 lines, sha=abc".to_string()));
    assert!(!result_summary("read-file", "error: file not found: 'x'").0);
    assert!(!result_summary("run-shell", "user declined to run this command: not now").0);
    assert!(!result_summary("run-shell", "aborted by user (CTRL-C)").0);
    assert_eq!(result_summary("version", ""), (true, String::new()));
    // an `exit code:` deep in a file's text is content, not the runner's line
    assert_eq!(result_summary("read-file", "a\nb\nc\nexit code: 1\n"), (true, "a".to_string()));
}

#[test]
fn a_declined_result_is_an_error_to_the_core() {
    assert!(is_declined("user declined to run this command"));
    assert!(is_declined("user declined to run this call: not now"));
    assert!(!is_declined("error: file not found"));
    assert!(!is_declined("the user declined to run it, said the file"));
    // the exact prefix `tools::declined` builds, nothing looser
    assert!(!is_declined("User declined to run this command"));
    assert!(!is_declined("  user declined to run this command"));
    assert!(!is_declined("user declined"));
}

#[test]
fn result_summary_is_one_short_line() {
    let long = "x".repeat(500);
    let (_, summary) = result_summary("read-file", &long);
    assert_eq!(summary.chars().count(), SUMMARY_CHARS);
    assert!(summary.ends_with('\u{2026}'));
}

// --- the core protocol, enforced at `ready` ----------------------------------

fn ready(protocol: Value) -> Value {
    let mut line = json!({"type": "ready", "messages": 0, "status": Status::default()});
    if !protocol.is_null() {
        line["protocol"] = protocol;
    }
    line
}

#[test]
fn a_core_speaking_this_protocol_is_taken() {
    assert_eq!(protocol_refusal("fx-microloop", &ready(json!(CORE_PROTOCOL))), None);
}

#[test]
fn a_core_on_another_protocol_or_none_is_refused_by_name() {
    let other = protocol_refusal("fx-microloop", &ready(json!(CORE_PROTOCOL - 1))).unwrap();
    assert!(other.starts_with(&format!("fx-microloop speaks core protocol {}, and this harness speaks {CORE_PROTOCOL}",
                                       CORE_PROTOCOL - 1)), "{other}");
    assert!(other.contains("reinstall fx-microloop from its repo"), "{other}");
    let none = protocol_refusal("fx-microclaude", &ready(Value::Null)).unwrap();
    assert!(none.starts_with("fx-microclaude speaks no core protocol this harness can read"), "{none}");
    // a line that is not a well-formed ready is no proof of the protocol either
    assert!(protocol_refusal("fx-microloop", &json!({"type": "ready"})).is_some());
}

#[test]
fn the_micro_core_compacts_at_its_providers_threshold_else_the_global_one() {
    let m = crate::test_config::micro_unloaded();
    let text = m.env.default_global_config()
        .replace("effort   = \"high\"\n", "effort   = \"high\"\ncompact-at-tokens = 40000\n")
        .replace("[agent]\n", "[agent]\n[agent.context]\ncompact-at-tokens = 90000\nkeep-recent-messages = 4\n");
    m.env.write_global_config(&text);
    m.reload().unwrap();
    assert_eq!(core_config(Core::Micro).compact_at, 90000); // fake sets none: the global one
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(core_config(Core::Micro).compact_at, 40000); // what a /provider switch's configure carries
    assert_eq!(core_config(Core::Claude).compact_at, 40000); // the bound provider's own
}

#[test]
fn the_core_is_told_which_agent_it_serves_for_its_usage_log_rows() {
    let m = crate::test_config::micro_unloaded();
    m.reload().unwrap();
    let agent = core_config(Core::Micro).agent;
    assert_eq!(agent, Some(crate::conversation::env_id()), "the agent as the `[agent: ...]` line names it");
    assert!(agent.is_some_and(|a| !a.is_empty()));
    assert_eq!(core_config(Core::Claude).agent, Some(crate::conversation::env_id()));
}

#[test]
fn only_an_error_notice_about_an_image_size_earns_the_hint() {
    let notice = |text: &str, severity| Event::Notice { text: text.into(), voice: Voice::Harness, blank_after: false,
                                                        separate: true, severity };
    let refusal = "API error 400: image exceeds max allowed size: 8000 pixels";
    assert!(refusal_hint(&notice(refusal, Severity::Error)).unwrap().contains("/attachments"));
    assert_eq!(refusal_hint(&notice(refusal, Severity::Warning)), None);
    assert_eq!(refusal_hint(&notice("API error 500: overloaded", Severity::Error)), None);
}

#[test]
fn the_claude_core_restarts_on_a_new_model_or_effort_and_the_micro_core_never() {
    let m = crate::test_config::micro_unloaded();
    m.reload().unwrap();
    let bind = |model: &str, effort: &str| config::inference::restore_provider(
        config::inference::claude_code_binding("claude-code-x", model, effort.to_string()), Default::default());
    bind("claude-opus-5-5", "medium");
    assert_eq!(claude_model(), "claude-opus-5-5");
    assert_eq!(run_key(Core::Claude), "claude-opus-5-5|medium");
    bind("claude-sonnet-5-5", "high");
    assert_eq!((claude_model().as_str(), run_key(Core::Claude).as_str()), ("claude-sonnet-5-5", "claude-sonnet-5-5|high"));
    assert_eq!(run_key(Core::Micro), "");
    assert_eq!(compact_at(Core::Claude), config::cfg().conversation.compact_at);
}

/// whether a piece of the instructions (not the stable prompt) holds `text`
fn in_pieces(text: &str) -> bool {
    rules::build_split(&config::cfg().system_prompt).1.iter().any(|p| p.text.contains(text))
}

/// 135630: the claude core reads its prompt only at its start, so `/role` gives it a new run key: the next turn's
/// `ensure` starts it again, and its `configure` carries the role's files; the micro core is configured live
#[test]
fn a_new_role_starts_the_claude_core_again_with_the_roles_prompt() {
    let m = crate::test_config::micro();
    let convo = m.root.join("convo");
    std::fs::create_dir_all(&convo).unwrap();
    conversation::set_current_path(convo);
    let write = |path: PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    // the shipped recipe's role lines read it
    write(m.dotdir().join("roles/designer/AGENTS.md"), "DESIGNER ONLY\n");
    let (claude, micro) = (run_key(Core::Claude), run_key(Core::Micro));
    assert!(!in_pieces("DESIGNER ONLY"));
    crate::roles::slash("designer", &mut Session::default());
    assert_eq!(run_key(Core::Claude), format!("{claude}|role designer"), "a new key: the claude core starts again");
    assert_eq!(run_key(Core::Micro), micro, "the micro core takes the new prompt in configure");
    assert!(in_pieces("DESIGNER ONLY"));
    assert!(in_pieces("DESIGNER ONLY"), "the micro core's prompt is built again");
    // taken away: the old key, and the role's files go
    crate::roles::slash("default", &mut Session::default());
    assert_eq!(run_key(Core::Claude), claude);
    assert!(!in_pieces("DESIGNER ONLY"));
    conversation::reset();
}

fn flight(reads: usize, shells: &[Option<&str>]) -> Flight {
    Flight { reads, shells: shells.iter().map(|s| s.map(String::from)).collect() }
}

fn shell(name: Option<&str>) -> Kind {
    Kind::Shell(name.map(String::from))
}

#[test]
fn reads_run_beside_each_other_up_to_the_cap() {
    assert_eq!(next_step(&Kind::Read, &flight(0, &[])), Step::Spawn);
    assert_eq!(next_step(&Kind::Read, &flight(MAX_WORKERS - 1, &[])), Step::Spawn);
    assert_eq!(next_step(&Kind::Read, &flight(MAX_WORKERS, &[])), Step::Wait);
}

/// the barrier: any other call waits for every read and shell call in flight, then runs alone
#[test]
fn a_call_outside_the_two_sets_waits_for_the_calls_in_flight() {
    assert_eq!(next_step(&Kind::Barrier, &flight(1, &[])), Step::Wait);
    assert_eq!(next_step(&Kind::Barrier, &flight(MAX_WORKERS, &[])), Step::Wait);
    assert_eq!(next_step(&Kind::Barrier, &flight(0, &[None])), Step::Wait);
    assert_eq!(next_step(&Kind::Barrier, &flight(0, &[])), Step::Serve);
}

#[test]
fn shell_calls_run_beside_each_other_up_to_the_shells_there_are() {
    assert_eq!(next_step(&shell(None), &flight(0, &[])), Step::Spawn);
    let busy = [None; tp::shell::MAX_SANDBOXED - 1];
    assert_eq!(next_step(&shell(None), &flight(0, &busy)), Step::Spawn);
    let full = [None; tp::shell::MAX_SANDBOXED];
    assert_eq!(next_step(&shell(None), &flight(0, &full)), Step::Wait);
}

#[test]
fn a_shell_call_naming_a_shell_in_use_waits_for_it_and_others_do_not() {
    assert_eq!(next_step(&shell(Some("2")), &flight(0, &[Some("2")])), Step::Wait);
    assert_eq!(next_step(&shell(Some("2")), &flight(0, &[Some("1"), None])), Step::Spawn);
    assert_eq!(next_step(&shell(None), &flight(0, &[Some("2")])), Step::Spawn);
}

#[test]
fn reads_and_shell_calls_never_run_together() {
    assert_eq!(next_step(&shell(None), &flight(1, &[])), Step::Wait);
    assert_eq!(next_step(&Kind::Read, &flight(0, &[None])), Step::Wait);
}

#[test]
fn only_the_pinned_tools_are_reads_and_run_shell_is_a_shell_call_only_with_shells() {
    let call = |tool: &str| json!({"type": "call", "id": 1, "tool": tool, "args": {}});
    for tool in toolhost::READ_ONLY_TOOLS {
        assert_eq!(OneCall::kind(&call(tool), true), Kind::Read, "{tool}");
        assert_eq!(OneCall::kind(&call(tool), false), Kind::Read, "{tool}");
    }
    for tool in ["write-file", "read-file-unsandboxed", "run-shell-unsandboxed", "shell-wait", "shell-interrupt",
                 "emergency-on", ""] {
        assert_eq!(OneCall::kind(&call(tool), true), Kind::Barrier, "{tool}");
    }
    assert_eq!(OneCall::kind(&call("run-shell"), true), shell(None));
    assert_eq!(OneCall::kind(&call("run-shell"), false), Kind::Barrier);
    // an unsandboxed call asks the human: never beside another, whichever way it says so
    let given = |tool: &str, args: Value| json!({"type": "call", "id": 1, "tool": tool, "args": args});
    assert_eq!(OneCall::kind(&given("run-shell", json!({"command": "ls", "unsandboxed": true})), true), Kind::Barrier);
    assert_eq!(OneCall::kind(&given("read-file", json!({"path": "a", "unsandboxed": true})), true), Kind::Barrier);
    assert_eq!(OneCall::kind(&given("read-file", json!({"path": "a", "unsandboxed": "yes"})), true), Kind::Barrier);
}

#[test]
fn a_call_that_saves_to_a_file_is_a_barrier() {
    let given = |tool: &str, args: Value| json!({"type": "call", "id": 1, "tool": tool, "args": args});
    assert_eq!(OneCall::kind(&given("fetch-url", json!({"url": "u"})), true), Kind::Read, "a plain fetch is a read");
    assert_eq!(OneCall::kind(&given("fetch-url", json!({"url": "u", "save_to": "tmp/"})), true), Kind::Barrier);
    assert_eq!(OneCall::kind(&given("fetch-url", json!({"url": "u", "save_to": null})), true), Kind::Read, "a null is no save");
    assert_eq!(OneCall::kind(&given("run-shell", json!({"command": "ls", "save_to": "tmp/"})), true), Kind::Barrier);
}

#[test]
fn a_shell_call_names_its_shell_as_the_tool_reads_it() {
    let call = |args: Value| json!({"type": "call", "id": 1, "tool": "run-shell", "args": args});
    assert_eq!(OneCall::kind(&call(json!({"command": "ls", "shell": "2"})), true), shell(Some("2")));
    assert_eq!(OneCall::kind(&call(json!({"command": "ls", "shell": 2})), true), shell(Some("2")));
    assert_eq!(OneCall::kind(&call(json!({"command": "ls", "shell": ""})), true), shell(None));
    assert_eq!(OneCall::kind(&call(json!({"command": "ls"})), true), shell(None));
}

#[test]
fn a_worker_gives_up_its_place_in_the_flight_when_it_ends() {
    let _one_at_a_time = FLIGHT_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let before = FLIGHT.lock().unwrap().shells.len();
    let a = Counted::enter(Slot::Shell(Some("2".into())));
    let b = Counted::enter(Slot::Shell(None));
    assert_eq!(FLIGHT.lock().unwrap().shells.len(), before + 2);
    drop(a);
    assert!(shell_calls_in_flight());
    assert!(!FLIGHT.lock().unwrap().shells.contains(&Some("2".to_string())));
    drop(b);
    assert_eq!(FLIGHT.lock().unwrap().shells.len(), before);
}

/// the tests that read or write `FLIGHT` take turns
static FLIGHT_TEST: Mutex<()> = Mutex::new(());

#[test]
fn a_compaction_is_logged_with_its_tokens_and_whether_it_came_mid_turn() {
    let usage = tp::core_wire::CompactionUsage { input: Some(150_000), cache_read: Some(140_000), output: Some(2_000), ..Default::default() };
    let v = compacted_fields("micro", true, 4, Some(150_000), Some(12_000), Some(&usage));
    assert_eq!(v["usage"], json!({"input": 150_000, "cache_read": 140_000, "output": 2_000}), "the summarising request's usage is kept");
    assert_eq!(v["core"], "micro");
    assert_eq!(v["mid_turn"], true);
    assert_eq!(v["kept"], 4);
    assert_eq!(v["pre_tokens"], 150_000);
    assert_eq!(v["post_tokens"], 12_000);
    let v = compacted_fields("claude", false, 0, None, None, None);
    assert!(v.get("usage").is_none(), "no usage reported, none logged");
    assert_eq!(v["mid_turn"], false);
    assert!(v["pre_tokens"].is_null() && v["post_tokens"].is_null());
}

/// 112327: every call is one `usage` line, with the cause the pump's calls give it: a compaction record with usage, then
/// two usage events (the pump calls `on_usage` before `cold::usage`, which keeps the request in cache.json)
#[test]
fn each_call_is_one_usage_line_with_its_cause_across_a_compaction() {
    use super::super::{cold, usage_line};
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    let conv = dir.path();
    let summary = tp::core_wire::CompactionUsage { input: Some(150_000), cache_read: Some(140_000), cache_created: Some(10_000), output: Some(2_000), ..Default::default() };
    let call = |input, read, created| {
        usage_line::on_usage(conv, Core::Micro, Some(input), Some(read), Some(created), Some(30), Some(10));
        cold::usage(conv, Some(input), Some(read), Some(created));
    };
    let ((), log) = crate::test_log::logged(|| {
        usage_line::on_compaction(conv, Some(&summary));
        call(12_000, 0, 12_000);
        call(12_500, 12_000, 500);
    });
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("event: usage ")).collect();
    assert_eq!(lines.len(), 3, "{log}");
    assert!(lines[0].contains(r#""cause":"compaction""#) && lines[0].contains(r#""cache_created":10000"#), "{}", lines[0]);
    assert!(lines[1].contains(r#""cause":"after-compaction""#) && lines[1].contains(r#""cache_created":12000"#), "{}", lines[1]);
    assert!(lines[2].contains(r#""cause":"normal""#) && lines[2].contains(r#""cache_read":12000"#), "{}", lines[2]);
    let ((), none) = crate::test_log::logged(|| usage_line::on_compaction(conv, None));
    assert!(!none.contains("event: usage "), "a compaction with no figures logs no call: {none}");
}

#[test]
fn the_compaction_log_line_prints_plain_numbers() {
    assert_eq!(compacted_line(Some(168_811), Some(6_706), 0), "compacted: 168811 to 6706 tokens, 0 kept");
    assert_eq!(compacted_line(None, Some(6_706), 2), "compacted: ? to 6706 tokens, 2 kept");
}

#[test]
fn a_stopped_core_says_how_it_ended_and_why_when_not_cleanly() {
    use std::os::unix::process::ExitStatusExt;
    let ended = |code: i32, killed| exe::Ended { pid: 7, status: Some(std::process::ExitStatus::from_raw(code << 8)), killed };
    assert_eq!(stopped_line("core", &ended(0, false), true), "core stopped, pid 7, exit status: 0");
    assert_eq!(stopped_line("core", &ended(1, false), true),
               "core stopped, pid 7, exit status: 1: after a planned stop (its input closed), so expected; its own log says why");
    let killed = exe::Ended { pid: 7, status: Some(std::process::ExitStatus::from_raw(9)), killed: true };
    for planned in [true, false] {
        let line = stopped_line("fx-microproxy", &killed, planned);
        assert!(line.starts_with("fx-microproxy stopped, pid 7, killed after the wait (signal: 9"), "{line}");
        assert!(line.ends_with(": it did not end within the wait after its input closed"), "{line}");
    }
}

#[test]
fn an_unplanned_end_never_reads_as_planned_or_expected() {
    use std::os::unix::process::ExitStatusExt;
    // `close` after `gone`: the core exited on its own, and the error line has said so
    let ended = exe::Ended { pid: 7, status: Some(std::process::ExitStatus::from_raw(1 << 8)), killed: false };
    assert_eq!(stopped_line("core", &ended, false), "core stopped, pid 7, exit status: 1");
}

#[test]
fn usage_is_the_reported_figures_named_as_on_the_wire_and_nothing_when_none_were() {
    let event = Event::Usage { input: Some(100), cache_read: Some(30), cache_created: None, cached: None, output: Some(5),
                               reasoning: Some(2), latency_ms: Some(900), ttft_ms: None };
    assert_eq!(usage_object(&event), Some(json!({"input": 100, "cache_read": 30, "output": 5, "reasoning": 2, "latency_ms": 900})));
    let none = Event::Usage { input: None, cache_read: None, cache_created: None, cached: None, output: None, reasoning: None,
                              latency_ms: None, ttft_ms: None };
    assert_eq!(usage_object(&none), None);
    assert_eq!(usage_object(&Event::ContextStatus { percent: Some(1), cache_expires_at: None, tokens: None, max_tokens: None, estimate: false }), None);
}

#[test]
fn only_an_assistant_entry_takes_the_usage() {
    let usage = Some(json!({"input": 1}));
    let reply = tp::entry::Entry::new(&tp::entry::Body::Assistant { text: "hi".into(), calls: 0, native: None }, "2026-11-26T08:00:00+08:00");
    assert_eq!(with_usage(reply.clone(), usage.clone()).get("usage"), Some(&json!({"input": 1})));
    assert_eq!(with_usage(reply.clone(), None), reply);
    let call = tp::entry::Entry::new(&tp::entry::Body::ToolCall { call_id: "c".into(), tool: "t".into(), arguments: Default::default() },
                                     "2026-11-26T08:00:00+08:00");
    assert_eq!(with_usage(call.clone(), usage), call);
}

#[test]
fn each_call_s_assistant_entry_carries_that_call_s_usage() {
    // 020130: the claude core sends `usage` before each call's entries, as the link loop keeps and takes it
    // (`usage = usage_object(..)` on the event, `usage.take()` on the assistant entry); the idle countdown
    // (`idle::request_seen`) runs on every `usage` event as before, so more events change nothing there
    let event = |input: i64, read: i64| Event::Usage { input: Some(input), cache_read: Some(read), cache_created: None, cached: None,
                                                        output: Some(5), reasoning: None, latency_ms: None, ttft_ms: None };
    let reply = |text: &str| tp::entry::Entry::new(&tp::entry::Body::Assistant { text: text.into(), calls: 0, native: None }, "2026-11-26T08:00:00+08:00");
    let mut usage: Option<Value> = None;
    let mut filed = Vec::new();
    for (text, input, read) in [("one", 1_000, 0), ("two", 1_100, 1_000), ("three", 1_200, 1_100)] {
        usage = usage_object(&event(input, read));
        filed.push(with_usage(reply(text), usage.take()));
    }
    let carried: Vec<_> = filed.iter().map(|e| (e.get("usage").unwrap()["input"].as_i64(), e.get("usage").unwrap()["cache_read"].as_i64())).collect();
    assert_eq!(carried, [(Some(1_000), Some(0)), (Some(1_100), Some(1_000)), (Some(1_200), Some(1_100))]);
    assert!(usage.is_none(), "a taken usage is not carried to the next entry");
}

#[test]
fn a_tool_call_entry_says_where_its_call_runs() {
    let _c = ctx();
    let at = "2026-12-01T16:00:00+11:00";
    let call = |tool: &str, arguments: Value| {
        let arguments = arguments.as_object().cloned().unwrap_or_default();
        with_where_it_runs(tp::entry::Entry::new(&Body::ToolCall { call_id: "c".into(), tool: tool.into(), arguments }, at)).sandboxed()
    };
    assert_eq!(call("run-shell", json!({"command": "ls"})), Some(true));
    assert_eq!(call("run-shell", json!({"command": "ls", "unsandboxed": true})), Some(false));
    assert_eq!(call("run-safe-script", json!({"name": "greet"})), Some(false), "a tool that always runs on the host");
    // a moved tool runs outside the sandbox, with no `unsandboxed`; a harness tool that didn't move keeps its value
    assert_eq!(call("set-progress", json!({"done": 1, "total": 2})), Some(false));
    assert_eq!(call("version", json!({})), Some(false));
    assert_eq!(call("reminder-cancel", json!({"id": "r1"})), Some(true));
    // a call normalise refuses ran nowhere
    assert_eq!(call("run-shell", json!({"command": "ls", "unsandboxed": "yes"})), Some(true));
    assert_eq!(call("run-slash-command", json!({"line": "/quit"})), Some(true));
    // any other entry comes as it was
    let reply = tp::entry::Entry::new(&Body::Assistant { text: "hi".into(), calls: 0, native: None }, at);
    assert_eq!(with_where_it_runs(reply.clone()), reply);
}

#[test]
fn the_started_by_line_names_the_starter_and_the_role() {
    assert_eq!(started_line(None, None), None, "an agent a human opened has none");
    assert_eq!(started_line(Some("arch/20261119-141516"), None).as_deref(), Some("[started by: arch]"));
    assert_eq!(started_line(Some("arch/20261119-141516"), Some("review")).as_deref(), Some("[started by: arch, role: review]"));
    assert_eq!(started_line(Some("alice"), Some("review")).as_deref(), Some("[started by: alice, role: review]"));
    assert_eq!(started_line(None, Some("review")).as_deref(), Some("[role: review]"));
}

#[test]
fn the_started_by_line_rides_with_the_session_line_from_meta() {
    use microharness_convos::meta::{ROLE_KEY, STARTER_KEY};
    let _c = ctx();
    let path = conversation::current_path();
    std::fs::create_dir_all(&path).unwrap();
    microharness_convos::Meta::update(&path, |m| {
        m.set_extra(STARTER_KEY, "arch/20261119-141516");
        m.set_extra(ROLE_KEY, "coding");
    }).unwrap();
    resend_session_line();
    let first = context_lines("[session: test]");
    let name = conversation::file_name(&path);
    assert!(first.starts_with(&format!("[session: test]\n[agent: {name}]\n[started by: arch, role: coding]\n")), "{first}");
    let again = context_lines("[session: test]");
    assert!(!again.contains("started by") && !again.contains("[session") && !again.contains("[agent"), "{again}");
}

#[test]
fn the_agent_line_names_the_directory_and_the_address_when_there_is_mail() {
    let dir = Path::new("/ms/.microspace/agents/2026-11-21-112916+1100-reading-news");
    assert_eq!(agent_line(dir, Some("arch/reading-news")).as_deref(),
               Some("[agent: 2026-11-21-112916+1100-reading-news, address arch/reading-news]"));
    assert_eq!(agent_line(dir, None).as_deref(), Some("[agent: 2026-11-21-112916+1100-reading-news]"));
    assert_eq!(agent_line(Path::new(""), Some("arch")), None, "no name, no line");
}

#[test]
fn the_agent_line_carries_the_microspace_s_mail_address() {
    let c = ctx();
    let dotdir = config::cfg().microspace_dotdir.clone();
    std::fs::write(dotdir.join("config.toml"), "[mail]\naddress = \"miha\"\n").unwrap();
    let path = conversation::current_path();
    std::fs::create_dir_all(&path).unwrap();
    resend_session_line();
    let name = conversation::file_name(&path);
    let slug = conversation::names::slug_of(&path);
    let address = slug.map_or_else(|| "miha".to_string(), |s| format!("miha/{s}"));
    let first = context_lines("[session: test]");
    assert!(first.starts_with(&format!("[session: test]\n[agent: {name}, address {address}]\n")), "{first}");
    // an agent a macro harness started has a bare stamp for a folder and its name in meta.json
    microharness_convos::Meta::update(&path, |m| m.name = Some("Reviewer 2".into())).unwrap();
    assert_eq!(crate::audit::current_address(&path).as_deref(), Some("miha/reviewer-2"));
    drop(c);
}

/// every entry written to the audit directory `dir`, oldest first
fn audited(dir: &Path) -> Vec<Value> {
    let mut files: Vec<_> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    files.retain(|p| p.extension().is_some_and(|e| e == "jsonl"));
    files.sort();
    files.iter().flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect::<Vec<Value>>()).collect()
}

/// a finished call is one `tool-call` entry in the audit log: how it ended, how long it took, the
/// shell's exit code, and no result
#[test]
fn a_finished_call_is_a_tool_call_entry_in_the_audit_log() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let call = |tool: &str, args: Value| json!({"id": 7, "tool": tool, "call_id": format!("toolu_{tool}"), "args": args});
    let ran = OneCall::logged(&call("run-shell", json!({"command": "git commit -m wip"})));
    ran.finish(Ok(ToolOutput::Text("cwd: $/\nshell: 1\nexit code: 3\n--- stdout ---\nSECRET OUTPUT\n".into())));
    let said_no = OneCall::logged(&call("run-shell", json!({"command": "rm x", "unsandboxed": true})));
    said_no.finish(Ok(ToolOutput::Text("user declined to run this command".into())));
    let cut = OneCall::logged(&call("read-file", json!({"path": "a"})));
    cut.finish(Err(Fail::Interrupted));
    let bad = OneCall::logged(&call("read-file", json!({"path": "b"})));
    bad.finish(Err(Fail::BadArgument("offset".into())));
    let fine = OneCall::logged(&call("read-file", json!({"path": "c"})));
    fine.finish(Ok(ToolOutput::Text("1 line".into())));
    let wrote = OneCall::logged(&call("write-file", json!({"path": "w.txt", "content": "TOPSECRET FILE BODY"})));
    wrote.finish(Ok(ToolOutput::Text("wrote w.txt".into())));
    let all = audited(dir.path());
    let seen: Vec<(&str, &str)> = all.iter().map(|e| (e["tool"].as_str().unwrap(), e["outcome"].as_str().unwrap())).collect();
    assert_eq!(seen, [("run-shell", "error"), ("run-shell", "declined"), ("read-file", "interrupted"), ("read-file", "error"), ("read-file", "ok"), ("write-file", "ok")]);
    assert_eq!((all[0]["exit_code"].as_i64(), all[0]["category"].as_str(), all[0]["sandboxed"].as_bool()), (Some(3), Some("commit"), Some(true)));
    assert_eq!((all[0]["call_id"].as_str(), all[0]["args"]["command"].as_str()), (Some("toolu_run-shell"), Some("git commit -m wip")));
    assert!(all[0]["duration_ms"].is_u64());
    assert_eq!(all[0]["clock"], "wall");
    assert_eq!(all[1]["sandboxed"], false);
    assert!(all[1].get("exit_code").is_none() && all[4].get("exit_code").is_none());
    assert!(!all.iter().any(|e| e.to_string().contains("SECRET OUTPUT")), "results are not stored");
    // a file's content is stored as its size, its path as it is
    assert!(!all.iter().any(|e| e.to_string().contains("TOPSECRET")), "content is not stored");
    assert_eq!(all[5]["args"], json!({"path": "w.txt", "content": {"redacted": true, "len": 19}}));
    microharness_events::audit::use_dir(None);
}

/// a call as the core sends it, made with `direct_output` (`direct`) or not
fn called(tool: &str, call_id: &str, args: Value, direct: bool) -> OneCall {
    OneCall::logged(&json!({"id": 7, "tool": tool, "call_id": call_id, "args": args, "direct": direct}))
}

fn model_text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn a_direct_run_shell_gives_the_model_a_note_and_the_human_its_card() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let ran = called("run-shell", "toolu_d1", json!({"command": "ls"}), true);
    let result = ran.finish(Ok(ToolOutput::Text("cwd: $/\nshell: 1\nexit code: 0\n--- output ---\na.txt\nb.txt\n".into())));
    assert_eq!(model_text(&result), "direct output: sent straight to the transcript, 2 lines, 11 bytes; you get a copy with your next turn\n\
                                     cwd: $/\nshell: 1\nexit code: 0");
    assert_eq!(result["show"], json!({"format": "text", "text": "a.txt\nb.txt"}));
    assert_eq!(result["is_error"], false);
    // the core's `tool_result` entry gets the card and `direct`
    let entry = super::direct::on_entry(tp::entry::Entry::now(&tp::entry::Body::ToolResult {
        call_id: "toolu_d1".into(), tool: "run-shell".into(), ok: true, content: "note".into(), attachments: vec![], show: None, direct: false }));
    assert!(matches!(entry.body(), tp::entry::Body::ToolResult { show: Some(_), direct: true, .. }));
    microharness_events::audit::use_dir(None);
}

/// the toolbox's held shells answer with the bare output (no cwd, shell or exit code rows, no `--- output ---`
/// line): all of it is the card, and the note has no rows to repeat
#[test]
fn a_direct_run_shell_on_a_held_shell_cards_the_bare_output() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let ran = called("run-shell", "toolu_d2", json!({"command": "markdown-tools format"}), true);
    let result = ran.finish(Ok(ToolOutput::Text("| a |\n".into())));
    assert_eq!(model_text(&result), "direct output: sent straight to the transcript, 1 line, 5 bytes; you get a copy with your next turn");
    assert_eq!(result["show"], json!({"format": "text", "text": "| a |"}));
    assert_eq!(result["is_error"], false);
    // the working-directory line the harness adds after it stays with the model
    let ran = called("run-shell", "toolu_d3", json!({"command": "cd a && ls"}), true);
    let result = ran.finish(Ok(ToolOutput::Text("b.txt\nworking directory is now $/a/".into())));
    assert_eq!(model_text(&result), "direct output: sent straight to the transcript, 1 line, 5 bytes; you get a copy with your next turn\n\
                                     working directory is now $/a/");
    assert_eq!(result["show"], json!({"format": "text", "text": "b.txt"}));
    microharness_events::audit::use_dir(None);
}

/// a held shell's command that failed (`exit status N`) or goes on (`still running` or `still queued`) gets no
/// card: the model gets the whole result, as for any failure, and `shell-wait` gives the rest
#[test]
fn a_direct_run_shell_that_failed_or_goes_on_gets_no_card() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let ends = ["exit status 1",
                "still running in shell 1: shell-wait on it to collect the rest, shell-interrupt to stop it",
                "still queued in shell build: shell-wait on it to collect the rest, shell-interrupt to stop it"];
    for (n, end) in ends.iter().enumerate() {
        let ran = called("run-shell", &format!("toolu_f{n}"), json!({"command": "make"}), true);
        let result = ran.finish(Ok(ToolOutput::Text(format!("partial\n{end}\n"))));
        assert!(result.get("show").is_none_or(Value::is_null), "{end}: {result}");
        assert!(model_text(&result).contains(end), "{end}: {}", model_text(&result));
    }
    microharness_events::audit::use_dir(None);
}

/// a moved tool's entry says it ran outside the sandbox, as the toolbox runs it; any other keeps its flag
#[test]
fn a_moved_tools_tool_call_entry_says_unsandboxed() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    called("set-progress", "toolu_p", json!({"done": 1, "total": 2}), false).finish(Ok(ToolOutput::Text("ok".into())));
    called("version", "toolu_v", json!({}), false).finish(Ok(ToolOutput::Text("MICA".into())));
    called("read-file", "toolu_r", json!({"path": "a"}), false).finish(Ok(ToolOutput::Text("1 line".into())));
    let all = audited(dir.path());
    let seen: Vec<(&str, Option<bool>)> = all.iter().map(|e| (e["tool"].as_str().unwrap(), e["sandboxed"].as_bool())).collect();
    assert_eq!(seen, [("set-progress", Some(false)), ("version", Some(false)), ("read-file", Some(true))]);
    microharness_events::audit::use_dir(None);
}

/// a moved tool the human declined comes back from the toolbox as `error: user declined ...`: still a decline,
/// an error to the model (`is_error`, so the core's `tool_result` reads `ok: false`) and `declined` in the audit
#[test]
fn a_declined_moved_tool_is_an_error_and_audited_as_declined() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let result = called("version", "toolu_v", json!({}), false)
        .finish(Ok(ToolOutput::Text("error: user declined to run this command".into())));
    assert_eq!(result["is_error"], true);
    assert_eq!(model_text(&result), "error: user declined to run this command");
    let all = audited(dir.path());
    assert_eq!((all[0]["tool"].as_str(), all[0]["outcome"].as_str()), (Some("version"), Some("declined")));
    microharness_events::audit::use_dir(None);
}

/// a call made with direct_output says so in its `tool-call` entry; any other call leaves `direct` out
#[test]
fn a_direct_calls_tool_call_entry_says_direct() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let out = "cwd: $/\nshell: 1\nexit code: 0\n--- output ---\na.txt\n";
    called("run-shell", "toolu_a1", json!({"command": "ls"}), true).finish(Ok(ToolOutput::Text(out.into())));
    called("run-shell", "toolu_a2", json!({"command": "ls"}), false).finish(Ok(ToolOutput::Text(out.into())));
    let all = audited(dir.path());
    assert_eq!((all[0]["call_id"].as_str(), all[0]["direct"].as_bool()), (Some("toolu_a1"), Some(true)));
    assert!(all[1].get("direct").is_none());
    microharness_events::audit::use_dir(None);
}

#[test]
fn a_failed_direct_call_gives_the_model_the_whole_result_and_no_card() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let text = "cwd: $/\nshell: 1\nexit code: 3\n--- output ---\nno such file\n";
    let result = called("run-shell", "toolu_d2", json!({"command": "ls x"}), true).finish(Ok(ToolOutput::Text(text.into())));
    assert!(model_text(&result).contains("no such file") && result.get("show").is_none());
    let declined = called("run-shell", "toolu_d3", json!({"command": "rm x", "unsandboxed": true}), true)
        .finish(Ok(ToolOutput::Text("user declined to run this command".into())));
    assert!(declined.get("show").is_none() && declined["is_error"] == true);
    let bad = called("read-file", "toolu_d4", json!({"path": "a"}), true).finish(Err(Fail::BadArgument("offset".into())));
    assert!(bad.get("show").is_none() && model_text(&bad).starts_with("error: bad argument"));
    microharness_events::audit::use_dir(None);
}

#[test]
fn a_direct_read_is_never_a_stub_and_leaves_none_behind() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    let file = "/a.txt --- 1 line, sha=0123456789ab\n     1\tone";
    let read = |call: &str, direct: bool| called("read-file", call, json!({"path": "a.txt"}), direct).finish(Ok(ToolOutput::Text(file.into())));
    // a direct re-read of an unchanged file: the whole file is its card
    assert!(model_text(&read("r1", false)).contains("1\tone"));
    let again = read("r2", true);
    assert_eq!(again["show"]["text"], file);
    // a direct read first: a normal read after it is whole, never a stub
    let other = "/b.txt --- 1 line, sha=ba9876543210\n     1\ttwo";
    let read_b = |call: &str, direct: bool| called("read-file", call, json!({"path": "b.txt"}), direct).finish(Ok(ToolOutput::Text(other.into())));
    assert!(read_b("r3", true).get("show").is_some());
    assert!(model_text(&read_b("r4", false)).contains("1\ttwo"), "the model never saw the direct read");
    microharness_events::audit::use_dir(None);
}

#[test]
fn an_urgent_line_rides_on_a_direct_calls_note() {
    let _c = ctx();
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    urgent::set("[urgent mail from arch: stop]".into(), vec!["m1".into()]);
    let result = called("fetch-url", "toolu_d5", json!({"url": "https://example.com"}), true).finish(Ok(ToolOutput::Text("# Example\n".into())));
    let text = model_text(&result);
    assert!(text.starts_with("direct output: sent straight to the transcript, 1 line, 9 bytes"), "{text}");
    assert!(text.ends_with("\n\n[urgent mail from arch: stop]"), "{text}");
    assert_eq!(result["show"]["text"], "# Example");
    microharness_events::audit::use_dir(None);
}

#[test]
fn a_submit_carries_the_copies_of_the_last_turns_direct_calls() {
    let copy = tp::entry::DirectOutput { call: "toolu_01A".into(), tool: "run-shell".into(), id: "24ae0e5e".into(), text: "out".into() };
    let submit = submit_message("next", "[now: x]", None, vec![copy], vec![]);
    assert_eq!(submit["direct_output"], json!([{"call": "toolu_01A", "tool": "run-shell", "id": "24ae0e5e", "text": "out"}]));
    assert!(submit_message("next", "[now: x]", None, vec![], vec![]).get("direct_output").is_none(), "left out when empty");
}

#[test]
fn only_a_line_with_no_origin_is_a_humans() {
    assert!(is_human_line("hello", None) && is_human_line("hello", Some("")));
    for origin in ["mail", "agent", "harness", "something-later"] {
        assert!(!is_human_line("hello", Some(origin)), "{origin}");
    }
}

#[test]
fn a_blank_line_is_no_one_speaking() {
    for blank in ["", " ", "\t", "  \n "] {
        assert!(!is_human_line(blank, None), "{blank:?}");
        assert!(!is_human_line(blank, Some("")), "{blank:?}");
    }
}

#[test]
fn a_submit_carries_the_origin_of_the_line_and_leaves_it_out_for_the_human() {
    let mail = submit_message("check your macromail", "[now: x]", Some("mail"), vec![], vec![]);
    assert_eq!(mail, json!({"type": "submit", "text": "check your macromail", "context": "[now: x]", "origin": "mail"}));
    let typed = submit_message("hello", "[now: x]", None, vec![], vec![]);
    assert_eq!(typed, json!({"type": "submit", "text": "hello", "context": "[now: x]"}));
    assert_eq!(submit_message("hello", "[now: x]", Some(""), vec![], vec![]), typed, "an empty origin is none");
}

#[test]
fn a_submit_carries_the_mail_a_nudge_named_and_leaves_it_out_when_there_is_none() {
    let m = tp::entry::Mail { id: "m1".into(), text: "---\nfrom: a\n---\n\nhi".into() };
    let with = submit_message_with_mail("check your macromail", "[now: x]", Some("mail"), vec![], vec![], vec![m.clone()]);
    assert_eq!(with["mail"], json!([{"id": "m1", "text": "---\nfrom: a\n---\n\nhi"}]));
    // the core shows it as a `<macromail>` block inside the turn-context block (mitp's `user_content_with_mail`)
    let content = microprotocol::context::user_content_with_mail("check your macromail", with["context"].as_str(), with["origin"].as_str(), &[], &[m]);
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.contains("<macromail id=\"m1\">") && text.contains("</macromail id=\"m1\">") && text.contains("[harness: check your macromail]"), "{text}");
    assert!(submit_message_with_mail("x", "", Some("mail"), vec![], vec![], vec![]).get("mail").is_none());
    assert!(submit_message("x", "", Some("mail"), vec![], vec![]).get("mail").is_none());
}

#[test]
fn the_model_reads_a_harness_origin_line_as_one_harness_block_and_a_typed_one_as_two_blocks() {
    // what the cores make of the submit (mitp's `user_content`, the one function): the harness's own line is a
    // `[harness: ...]` line in the context block, never the human's text
    use microprotocol::context::user_content;
    let sent = |origin| {
        let m = submit_message("check your macromail", "[now: x]", origin, vec![], vec![]);
        user_content(m["text"].as_str().unwrap(), m["context"].as_str(), m["origin"].as_str())
    };
    assert_eq!(sent(Some("mail")), json!([{"type": "text", "text": "<turn-context>\n[harness: check your macromail]\n[now: x]\n</turn-context>"}]));
    assert_eq!(sent(Some("harness")), sent(Some("mail")));
    assert_eq!(sent(None), json!([{"type": "text", "text": "check your macromail"}, {"type": "text", "text": "\n<turn-context>\n[now: x]\n</turn-context>"}]));
}

// --- the toolbox's receiver outlives the core ---------------------------------------------------

/// a cold Clear stops the core and starts another in the same conversation, whose toolbox keeps running: the
/// receiver that carries the toolbox's calls must stay, or every call of the new core is dropped (101208)
#[test]
fn stopping_the_core_leaves_the_toolbox_receiver_in_place() {
    let (tx, rx) = mpsc::channel::<FromToolbox>();
    *TOOLBOX.lock().unwrap() = Some(rx);
    stop();
    assert!(TOOLBOX.lock().unwrap().is_some(), "stop took the toolbox's receiver");
    tx.send(FromToolbox::Gone).unwrap(); // still connected: a send finds a receiver
    assert!(matches!(TOOLBOX.lock().unwrap().as_ref().unwrap().try_recv(), Ok(FromToolbox::Gone)));
    *TOOLBOX.lock().unwrap() = None;
}

#[test]
fn an_announced_tool_use_with_no_call_is_late_after_the_limit_and_reported_once() {
    let (t0, limit) = (Instant::now(), Duration::from_secs(20));
    let mut waiting = Waiting::default();
    waiting.announced("toolu_a", t0);
    waiting.announced("toolu_b", t0 + Duration::from_secs(5));
    assert!(waiting.stalled(t0 + Duration::from_secs(19), false, limit).is_empty());
    assert_eq!(waiting.stalled(t0 + Duration::from_secs(20), false, limit), ["toolu_a"]);
    assert_eq!(waiting.stalled(t0 + Duration::from_secs(30), false, limit), ["toolu_b"]);
    assert!(waiting.stalled(t0 + Duration::from_secs(99), false, limit).is_empty(), "reported again");
}

#[test]
fn a_tool_use_whose_call_came_is_never_late_even_when_the_call_came_first() {
    let (t0, limit) = (Instant::now(), Duration::from_secs(20));
    let mut waiting = Waiting::default();
    waiting.announced("toolu_a", t0);
    waiting.called("toolu_a");
    waiting.called("toolu_b"); // the call before its tool_use
    waiting.announced("toolu_b", t0);
    waiting.announced("", t0); // no id: nothing to match
    assert!(waiting.stalled(t0 + Duration::from_secs(60), false, limit).is_empty());
}

#[test]
fn only_a_tool_use_served_through_the_toolbox_is_waited_for() {
    for name in ["", "read-file", "run-shell", "mcp__mica__read-file"] {
        assert!(through_toolbox(name), "{name}");
    }
    for name in ["ToolSearch", "Task", "mcp__other__lookup", "WebSearch"] {
        assert!(!through_toolbox(name), "{name}");
    }
}

#[test]
fn a_call_with_no_id_answers_the_tool_use_waiting_longest() {
    let (t0, limit) = (Instant::now(), Duration::from_secs(20));
    let mut waiting = Waiting::default();
    waiting.called(""); // nothing waits: nothing happens
    waiting.announced("toolu_b", t0 + Duration::from_secs(5));
    waiting.announced("toolu_a", t0);
    waiting.called("");
    assert_eq!(waiting.stalled(t0 + Duration::from_secs(30), false, limit), ["toolu_b"]);
}

#[test]
fn nothing_is_late_while_calls_are_queued_or_running_and_the_clocks_start_again_after() {
    let (t0, limit) = (Instant::now(), Duration::from_secs(20));
    let mut waiting = Waiting::default();
    waiting.announced("toolu_a", t0);
    assert!(waiting.stalled(t0 + Duration::from_secs(50), true, limit).is_empty());
    assert!(waiting.stalled(t0 + Duration::from_secs(60), false, limit).is_empty(), "the clock did not restart");
    assert_eq!(waiting.stalled(t0 + Duration::from_secs(70), false, limit), ["toolu_a"]);
}

/// a front end that keeps every event
struct Keeping {
    events: Mutex<Vec<Event>>,
}

impl events::Frontend for Keeping {
    fn event(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    fn prompt(&self, _p: i64, _c: &str, _pr: &str, _d: Option<Instant>) -> Result<Prompted, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn approve(&self, _command: &str, _detail: &str, _host: Option<&str>, _five_minutes: bool) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn reply(&self, _request: &str) -> Result<String, GateEnd> {
        Err(GateEnd::Eof)
    }

    fn shell(&self, _command: &str, _shared: bool) -> Result<events::ShellOut, GateEnd> {
        Err(GateEnd::Eof)
    }
}

#[test]
fn a_stalled_call_is_a_warning_notice_and_a_session_log_event() {
    let _c = ctx();
    let front: &'static Keeping = Box::leak(Box::new(Keeping { events: Mutex::new(Vec::new()) }));
    events::set_frontend(front);
    let notices = || -> Vec<(String, Severity)> {
        front.events.lock().unwrap().iter()
            .filter_map(|e| if let Event::Notice { text, severity, .. } = e { Some((text.clone(), *severity)) } else { None })
            .collect()
    };
    report_stalled(&[]);
    assert!(notices().is_empty(), "nothing late, nothing said");
    let ((), log) = crate::test_log::logged(|| report_stalled(&["toolu_a".to_string(), "toolu_b".to_string()]));
    let said = notices();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.contains("has not reached MICA") && said[0].0.contains("toolu_a, toolu_b"), "{said:?}");
    assert_eq!(said[0].1, Severity::Warning);
    assert!(log.contains(" warning pid "), "logged as a warning: {log}");
    assert!(log.contains("event: tool-call-stalled") && log.contains("toolu_a"), "{log}");
}

/// 152845: an edit to an instruction file changes a piece, never the stable prompt (so the cache holds)
#[test]
fn an_edit_to_an_instruction_file_leaves_the_stable_prompt_alone() {
    let m = crate::test_config::micro();
    let file = m.dotdir().join("AGENTS.md");
    std::fs::write(&file, "FIRST WORDS\n").unwrap();
    let base = config::cfg().system_prompt.clone();
    let (stable, pieces) = rules::build_split(&base);
    assert!(!stable.contains("FIRST WORDS"));
    assert!(pieces.iter().any(|p| p.text.contains("FIRST WORDS")));
    std::fs::write(&file, "SECOND WORDS\n").unwrap();
    let (again, pieces) = rules::build_split(&base);
    assert_eq!(stable, again, "the stable prompt is byte-identical");
    assert!(pieces.iter().any(|p| p.text.contains("SECOND WORDS")));
}

/// 113149: the stable prompt is the frozen text alone; the recipe's own lines (the user's SYSTEM-PROMPT.md) are pieces
#[test]
fn the_stable_prompt_is_the_frozen_text() {
    let _m = crate::test_config::micro();
    let base = config::cfg().system_prompt.clone();
    let (stable, pieces) = rules::build_split(&base);
    assert_eq!(stable, crate::conversation::rules::recipe::FROZEN);
    assert!(!pieces.is_empty(), "everything else rides as pieces");
}

/// the fake `fx-macromail` of the 020010 tests: it logs each run's arguments, and a `read` of `kept1` prints it as kept
fn mail_fx() -> (microharness_config::config::tests::Micro, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let m = crate::test_config::micro();
    std::fs::create_dir_all(config::cfg().microspace_dotdir.join("mail")).unwrap();
    let bin = m.root.join("fake-macromail");
    std::fs::write(&bin, "#!/bin/sh\necho \"$@\" >> \"$0.log\"\nif [ \"$1\" = read ]; then case \"$*\" in *kept1*) printf '===== kept1 =====\\n---\\nkept: true\\n---\\nbody\\n';; esac; fi\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("MICA_TEST_MACROMAIL", &bin);
    let log = m.root.join("fake-macromail.log");
    (m, log)
}

fn mails(ids: &[&str]) -> Vec<tp::entry::Mail> {
    ids.iter().map(|id| tp::entry::Mail { id: (*id).into(), text: "---\n---\nbody\n".into() }).collect()
}

/// the archive calls the fake saw
fn archives(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter(|l| l.starts_with("archive")).map(str::to_string).collect()
}

/// close a turn that ended `end`, carried `ids` and had a command queued (as a tool's `/context-clear` is)
fn close_with_a_queued_command(end: TurnEnd, ids: &[&str]) -> TurnEnd {
    let mut s = Session::default();
    let (end, _) = microharness_events::events::intercept(|| {
        assert!(slash_commands::run_for_tool("/role other", &mut s).starts_with("queued:"));
        close_turn(&mut s, end, &mails(ids))
    });
    end
}

// 020010: on main a turn that queued a command ended `Repointed` and the archive was skipped
#[test]
fn an_answered_turn_that_queued_a_command_archives_its_mail() {
    let (_m, log) = mail_fx();
    assert_eq!(close_with_a_queued_command(TurnEnd::Answered, &["m1", "m2"]), TurnEnd::Repointed);
    assert_eq!(archives(&log), vec!["archive -m m1 -m m2"]);
}

#[test]
fn a_failed_or_cut_off_turn_archives_nothing_even_with_a_queued_command() {
    for end in [TurnEnd::Failed, TurnEnd::Interrupted] {
        let (_m, log) = mail_fx();
        assert_eq!(close_with_a_queued_command(end, &["m1"]), TurnEnd::Repointed);
        assert_eq!(archives(&log), Vec::<String>::new(), "{end:?}");
    }
}

#[test]
fn a_kept_message_stays_when_a_queued_command_runs() {
    let (_m, log) = mail_fx();
    assert_eq!(close_with_a_queued_command(TurnEnd::Answered, &["m1", "kept1"]), TurnEnd::Repointed);
    assert_eq!(archives(&log), vec!["archive -m m1"]);
}

#[test]
fn a_turn_with_nothing_queued_still_archives_and_ends_as_it_did() {
    let (_m, log) = mail_fx();
    let mut s = Session::default();
    let (end, _) = microharness_events::events::intercept(|| close_turn(&mut s, TurnEnd::Answered, &mails(&["m1"])));
    assert_eq!(end, TurnEnd::Answered);
    assert_eq!(archives(&log), vec!["archive -m m1"]);
}

#[test]
fn the_core_is_told_its_providers_cache_points_and_left_to_its_own_default_when_unset() {
    let m = crate::test_config::micro_unloaded();
    let text = m.env.default_global_config().replace("effort   = \"high\"\n", "effort   = \"high\"\nprompt-cache-points = 0\n");
    m.env.write_global_config(&text);
    m.reload().unwrap();
    assert_eq!(core_config(Core::Micro).cache_points, None, "fake sets none");
    config::inference::override_provider("fake-anthropic").unwrap();
    assert_eq!(core_config(Core::Micro).cache_points, Some(0), "0 is a value: it turns marking off");
    assert_eq!(core_config(Core::Claude).cache_points, Some(0));
    assert!(serde_json::to_value(core_config(Core::Micro)).unwrap().get("cache_points").is_some());
}

#[test]
fn the_core_is_sent_the_compact_instructions_only_when_set() {
    let m = crate::test_config::micro_unloaded();
    m.reload().unwrap();
    assert_eq!(core_config(Core::Micro).compact_instructions, None);
    assert!(serde_json::to_value(core_config(Core::Claude)).unwrap().get("compact_instructions").is_none());
    let text = m.env.default_global_config().replace("[agent]\n", "[agent]\n[agent.context]\ncompact-instructions = \"Keep the file names.\"\n");
    m.env.write_global_config(&text);
    m.reload().unwrap();
    assert_eq!(core_config(Core::Micro).compact_instructions.as_deref(), Some("Keep the file names."));
    assert_eq!(core_config(Core::Claude).compact_instructions.as_deref(), Some("Keep the file names."));
}

use crate::cores::stop_pending;

/// a call that has not started while a stop is pending: its result is the refusal, with no stop note after it, and its
/// command never starts; a call that finishes after the flag rose keeps its result and gets the note
#[test]
fn a_pending_stop_refuses_a_call_not_started_and_notes_the_one_that_finished() {
    let _c = ctx(); // holds the global serial lock
    stop_pending::clear();
    // running when the flag rises: it was started before, so its own result stands, with the note
    let running = called("version", "toolu_s1", json!({}), false);
    let first: Result<ToolOutput, Fail> = Ok(ToolOutput::Text("MICA".into())); // its run, ended
    stop_pending::set("arch/tech-lead".into(), "12:03+11:00".into(), true);
    let kept = running.finish(first);
    assert!(model_text(&kept).ends_with("[harness: stopped by arch/tech-lead at 12:03+11:00; no more calls will run: say you were stopped]"),
            "{}", model_text(&kept));
    // not started yet: refused, and the refusal carries no note
    let next = called("run-shell", "toolu_s2", json!({"command": "touch should-not-exist"}), false);
    let refused = next.run(None);
    assert!(matches!(&refused, Ok(ToolOutput::Text(t)) if t.starts_with("not run: stopped by arch/tech-lead at 12:03+11:00")));
    let result = next.finish(refused);
    assert!(!model_text(&result).contains("[harness:"), "{}", model_text(&result));
    assert!(!std::path::Path::new("should-not-exist").exists(), "the refused command never started");
    stop_pending::clear();
}

/// the second refused call in a turn asks for the interrupt (`pump_with` sends it once no call is in flight); a
/// withdrawn flag refuses nothing
#[test]
fn the_second_refused_call_asks_for_the_interrupt_and_a_withdrawn_stop_refuses_nothing() {
    let _c = ctx(); // holds the global serial lock
    stop_pending::clear();
    stop_pending::set("a".into(), "t".into(), true);
    called("version", "toolu_b1", json!({}), false).run(None).ok();
    assert!(!stop_pending::backstop());
    called("version", "toolu_b2", json!({}), false).run(None).ok();
    assert!(stop_pending::backstop());
    stop_pending::set("a".into(), "t".into(), false);
    assert!(!stop_pending::backstop());
    assert_eq!(stop_pending::refusal(), None, "a call now would run: no refusal");
}

/// the stop tool called on the agent's own address: the stop line reaches the link while that call runs, so its own
/// result (the agent's closing words come after it) carries the stop note, as any call that was running does
#[test]
fn a_self_stop_result_carries_the_stop_note_so_the_model_closes_with_it() {
    let _c = ctx(); // holds the global serial lock
    stop_pending::clear();
    let own = called("stop-agent-after-turn", "toolu_self", json!({"agent": "miha/me"}), false);
    let answer: Result<ToolOutput, Fail> = Ok(ToolOutput::Text("miha/me stops when its current tool call ends (at once, if it is idle); carry-on-agent lets it go on".into()));
    stop_pending::set("miha/me".into(), "12:05+11:00".into(), true);
    let result = own.finish(answer);
    let text = model_text(&result);
    assert!(text.starts_with("miha/me stops when its current tool call ends"), "{text}");
    assert!(text.ends_with("[harness: stopped by miha/me at 12:05+11:00; no more calls will run: say you were stopped]"), "{text}");
    stop_pending::clear();
}

/// `pump_with` sends one `{"type":"interrupt"}` to the core once a second call was refused and no call is in flight, and
/// it does so only while a turn is awaited
#[test]
fn pump_with_sends_the_interrupt_after_a_second_refused_call() {
    let _c = ctx(); // holds the global serial lock
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("stdin.txt");
    let run = |refused: usize| -> String {
        stop_pending::clear();
        stop_pending::set("arch/tech-lead".into(), "12:03+11:00".into(), true);
        for n in 0..refused {
            assert!(stop_pending::refusal().is_some(), "refusal {n}");
        }
        let mut child = std::process::Command::new("sh").arg("-c").arg(format!("cat > '{}'", seen.display()))
            .stdin(std::process::Stdio::piped()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(FromCore::Event(json!({"type": "turn_end", "outcome": "interrupted"}))).unwrap();
        let mut link = Link { child, stdin, conversation: dir.path().to_path_buf(), core: Core::Micro, events: rx,
                              key: String::new(), compact_account: false };
        let mut session = Session::default();
        let pumped = pump_with(&mut link, &mut session, &Wait::TurnEnd, None);
        assert!(matches!(pumped, Pumped::TurnEnd(ref outcome, None) if outcome == "interrupted"));
        let Link { mut child, stdin, .. } = link;
        drop(stdin);
        child.wait().unwrap();
        stop_pending::clear();
        std::fs::read_to_string(&seen).unwrap()
    };
    let sent: Vec<Value> = run(2).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(sent, vec![json!({"type": "interrupt"})], "the second refusal cuts the turn, once");
    assert_eq!(run(1), "", "one refusal is only a refusal: the model may still say it was stopped");
}
