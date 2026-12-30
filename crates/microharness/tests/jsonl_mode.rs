//! the core's protocol session, end to end: the real binary on pipes, the
//! client's side of the JSONL protocol (docs/protocol.md). Nothing but
//! protocol lines on stdout, the hello first, `$`/`$$` run by the client (the
//! core never runs one), interrupts, and a hang-up that ends the session
//! promptly --- at a gate or mid-turn.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

mod common;

use microprotocol_testkit::Env;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// a long enough wait for anything but a hang
const PATIENCE: Duration = Duration::from_secs(15);

/// the hello's `ui` handover, normalised for the test microspace: the paths
/// and the completion list vary, so the test pins their shapes
fn settings_fixture() -> Value {
    json!({
        "prompt_template": "{CWD-NAME} [{PROVIDER} {CONVO-TIME} @ {CONTEXT-USED}] > ",
        "tab_title_template": "{ACTIVITY} {PROVIDER} -> {CONVO-ID}",
        "alert_sound": "",
        "microspace": "ui-microspace",
        "history_file": "ui-history",
        "completions": ["bye", "clear-provider", "compact-agent", "delete-agent", "exit", "goodbye",
                        "new-agent", "provider", "quit", "remember", "rename-agent", "switch-agent",
                        "version"],
    })
}

/// the client: the JSONL-mode process, its stdin, and every stdout line as it
/// arrives (raw, so a non-JSON line is caught, not skipped)
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
    /// both directions in order, for the recorded-session fixture
    log: Vec<(&'static str, String)>,
    /// where this client runs `$`/`$$` lines; None: it can't, and answers
    /// the `shell` gate with EOF
    shell_cwd: Option<std::path::PathBuf>,
}

impl Client {
    fn start(env: &Env, args: &[&str]) -> Client {
        let mut command = env.command(BIN);
        command.args(args);
        Client::spawn(command, env)
    }

    /// a client on `command`, as `start` makes it (a test that needs another variable sets it first)
    fn spawn(mut command: std::process::Command, env: &Env) -> Client {
        let mut child = command
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().expect("spawn the core");
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        let stderr = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let (pipe, collected) = (child.stderr.take().unwrap(), std::sync::Arc::clone(&stderr));
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                collected.lock().unwrap().push_str(&(line + "\n"));
            }
        });
        let stdin = child.stdin.take();
        Client { child, stdin, lines, seen: Vec::new(), stderr, log: Vec::new(), shell_cwd: Some(env.ms()) }
    }

    /// a client that can't run `$` lines: it answers the `shell` gate with EOF
    fn without_a_shell(mut self) -> Client {
        self.shell_cwd = None;
        self
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        self.log.push(("in", line.to_string()));
    }

    /// the gate requests this client answers itself: a `shell` gate carries
    /// the escape's command line, which this client runs in the microspace
    /// and answers with its output (docs/protocol.md); a bare `$`, or a
    /// client with no shell, answers EOF
    fn answer_gates(&mut self, value: &Value) {
        if value["type"] != "shell" {
            return;
        }
        let command = value["command"].as_str().unwrap_or("").to_string();
        let Some(cwd) = self.shell_cwd.clone().filter(|_| !command.is_empty()) else {
            return self.send(r#"{"type":"eof"}"#);
        };
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(format!("exec 2>&1; {command}"))
            .current_dir(cwd).stdin(Stdio::null()).output().expect("run the escape");
        let output = String::from_utf8_lossy(&out.stdout).into_owned();
        let code = out.status.code().unwrap_or(-1);
        self.send(&json!({"type": "shell", "command": command, "output": output, "code": code}).to_string());
    }

    fn submit(&mut self, text: &str) {
        self.send(&json!({"type": "line", "text": text}).to_string());
    }

    /// the next line matching `pred`, every line on the way parsed as JSON
    fn expect(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {what} line; saw:\n{}\nstderr:\n{}", self.seen.join("\n"),
                                           self.stderr.lock().unwrap()));
            self.seen.push(line.clone());
            self.log.push(("out", line.clone()));
            let value: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}"));
            self.answer_gates(&value);
            if pred(&value) {
                return value;
            }
        }
    }

    fn expect_type(&mut self, kind: &str) -> Value {
        self.expect(kind, |v| v["type"] == kind)
    }

    /// close stdin and collect the rest: (exit code, how long the exit took)
    fn hang_up(&mut self) -> (i32, Duration) {
        let started = Instant::now();
        drop(self.stdin.take());
        let code = self.wait();
        (code, started.elapsed())
    }

    /// wait for the exit, every remaining stdout line still checked as JSON
    fn wait(&mut self) -> i32 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                // the reader thread ends at the pipe's EOF: take what is left
                while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(200)) {
                    serde_json::from_str::<Value>(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}"));
                    self.log.push(("out", line.clone()));
                    self.seen.push(line);
                }
                return status.code().unwrap_or(-1);
            }
            assert!(Instant::now() < deadline, "the session did not exit; saw:\n{}", self.seen.join("\n"));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn quit(&mut self) -> i32 {
        self.expect_type("prompt");
        self.send(r#"{"type": "quit"}"#);
        self.wait()
    }

    /// no line so far was a gate request of this type
    fn never_sent(&self, kind: &str) -> bool {
        self.seen.iter().all(|l| serde_json::from_str::<Value>(l).is_ok_and(|v| v["type"] != kind))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for_requests(env: &Env, n: usize) {
    let deadline = Instant::now() + PATIENCE;
    while env.model.requests().len() < n {
        assert!(Instant::now() < deadline, "the model never saw request {n}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// the current conversation's entries of `kind`
fn entries(env: &common::TestEnv, kind: &str) -> Vec<Value> {
    env.conversations().last().cloned().unwrap_or_default().as_array().cloned().unwrap_or_default()
        .into_iter().filter(|e| e["kind"] == kind).collect()
}

/// the human messages saved, each one's own text (the harness's lines are in `context`)
fn user_texts(env: &common::TestEnv) -> Vec<Value> {
    entries(env, "user").into_iter().map(|e| e["text"].clone()).collect()
}

// --- M1, M2: the hello first, nothing but protocol lines -------------------------------------

#[test]
fn the_hello_comes_first_and_startup_notices_are_events() {
    // the test microspace's script dirs are writable under its sandbox rules:
    // startup warnings, from before the REPL runs
    let env = common::env_tcp(); // the hello names the session proxy's ports
    let mut client = Client::start(&env, &[]);
    let mut hello = client.expect("first", |_| true);
    assert!(hello["proxy"]["port"].as_u64().is_some_and(|p| p > 0), "{hello}");
    hello.as_object_mut().unwrap().remove("proxy");
    let hello_ui = hello["ui"].take(); // the paths vary: pin their shapes instead
    assert_eq!(hello, json!({"type": "hello", "protocol": 2, "version": env!("CARGO_PKG_VERSION"),
                             "features": ["editor-context", "pause", "unpause", "rename-agent", "stay-awake", "prepare-cold", "place", "harness-event",
                                          "stop-pending", "agent-command-target", "mail-in-prompt"], "ui": null}),
               "the hello's features (no shell-sandboxed or shells-resumed since 105914); no fenced_links, as the test \
                microspace declares no path-only entry");
    assert_eq!(hello_ui["prompt_template"], settings_fixture()["prompt_template"]);
    assert_eq!(hello_ui["tab_title_template"], settings_fixture()["tab_title_template"]);
    assert_eq!(hello_ui["microspace"], env.ms().display().to_string(), "the microspace path");
    assert!(hello_ui["completions"].as_array().unwrap().contains(&json!("provider")));
    assert!(hello_ui["completions"].as_array().unwrap().contains(&json!("rename")), "the short forms are offered");
    assert_eq!(hello_ui["arguments"]["provider"][0], json!("default"), "the core fills in the arguments");
    assert_eq!(hello_ui["arguments"]["agent-wake"][0], json!("current"));
    let warning = client.expect("startup notice", |v| v["type"] != "hello");
    assert_eq!(warning["type"], json!("notice"), "{warning}");
    assert!(warning["text"].as_str().unwrap().starts_with("[WARNING: "), "{warning}");
    let changed = client.expect_type("conversation-changed");
    let stamp = changed["stamp"].as_str().expect("a stamp on every conversation-changed");
    let package = env.packages().into_iter().find(|p| std::fs::read_to_string(p.join("meta.json")).is_ok_and(|m| m.contains(stamp)))
        .unwrap_or_else(|| panic!("the stamp names the conversation: {stamp}"));
    let folder = package.parent().unwrap().file_name().unwrap().to_string_lossy() // packages() gives each one's conversation/
        .trim_end_matches(&microprotocol_util::locations::package_suffix()).to_string();
    let prompt = client.expect_type("prompt");
    // the prompt carries the display name (an unnamed agent's folder name), not conversation-changed's short id
    assert_eq!(prompt["conversation"], json!(folder), "the prompt names the agent by its display name");
    assert_eq!(prompt["cache_expires_at"], serde_json::Value::Null, "no request yet: no cache to count down");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn a_startup_failure_still_sends_the_hello_and_the_error_goes_to_stderr() {
    // a provider the microspace disallows is refused after the hello (a
    // missing key no longer stops a session, so it can't be the failure here)
    let env = common::env();
    env.write("ms/.microspace/config.toml", &format!("{}[inference]\nallowed-providers = [\"fake\"]\n", microprotocol_testkit::CONFIG_HEADER));
    let out = env.command(BIN).args(["--provider", "fake-anthropic"]).output().expect("spawn");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<Value> = stdout.lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l:?}"))).collect();
    assert_eq!(lines.first().map(|v| v["type"].clone()), Some(json!("hello")), "{stdout}");
    assert_ne!(out.status.code(), Some(0));
    assert!(!out.stderr.is_empty(), "the failure is reported on stderr");
}

#[test]
fn an_unknown_flag_is_a_usage_error_before_anything_runs() {
    let env = common::env();
    for args in [&["--jsonl"][..], &["--ui-host"], &["-c", "hi"], &["--command", "hi"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stdout.is_empty(), "{args:?}: {}", r.stdout);
        assert!(r.stderr.contains("unrecognized arguments"), "{args:?}: {}", r.stderr);
    }
}

#[test]
fn a_restart_s_handoff_is_taken_off_before_the_arguments_are_read() {
    let env = common::env();
    let r = env.run(BIN, &[r#"--restart-from={"agent":"x"}"#, "--version"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.starts_with("fx-microharness "), "{}", r.stdout);
    let r = env.run(BIN, &["--restart-from=not json", "--version"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("argument --restart-from: expected a JSON object"), "{}", r.stderr);
}

// --- M3: `$` and `$$` run client-side, never in the core ------------------------------------

#[test]
fn a_dollar_command_is_the_clients_to_run() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    client.submit("$echo one; echo two");
    let gate = client.expect_type("shell");
    assert_eq!(gate, json!({"type": "shell", "command": "echo one; echo two", "shared": false, "cwd": "."}));
    assert_eq!(client.quit(), 0); // quit waits for the prompt that follows
    assert!(client.never_sent("shell-started") && client.never_sent("shell-output") && client.never_sent("shell-done"),
            "the core streams nothing: {:?}", client.seen);
    assert!(env.model.requests().is_empty(), "a `$` line never reaches the model");
    assert!(env.log_events().contains(&"shell-escape".to_string()));
    // the client's run is filed as the human saw it, unshared (no `shared`): out of the model's context
    let filed = entries(&env, "shell");
    assert_eq!(filed.len(), 1, "{filed:?}");
    assert_eq!((filed[0]["command"].as_str(), filed[0]["output"].as_str(), filed[0]["code"].as_i64()),
               (Some("echo one; echo two"), Some("one\ntwo\n"), Some(0)), "{filed:?}");
    assert!(filed[0].get("shared").is_none(), "{filed:?}");
}

#[test]
fn a_double_dollar_command_reaches_the_conversation() {
    let env = common::env();
    env.model.script(json!([{"text": "a listing"}]));
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    client.submit("$$echo file.txt");
    assert_eq!(client.expect_type("shell")["shared"], json!(true));
    let added = client.expect_added();
    assert!(added.starts_with("[added to the agent's conversation --- "), "{added}");
    client.expect_type("prompt");
    client.submit("what is this?");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let shell = entries(&env, "shell");
    assert_eq!((&shell[0]["command"], &shell[0]["output"], &shell[0]["shared"]), (&json!("echo file.txt"), &json!("file.txt\n"), &json!(true)), "{shell:?}");
    assert_eq!(user_texts(&env), [json!("what is this?")]);
}

#[test]
fn a_failing_double_dollar_files_its_code() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("$$exit 4");
    let added = client.expect_added();
    assert!(added.starts_with("[added to the agent's conversation (exit code 4)"), "{added}");
    assert_eq!(client.quit(), 0);
    assert_eq!(entries(&env, "shell")[0]["code"], json!(4));
}

#[test]
fn a_bare_escape_sends_the_usage_and_runs_nothing() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    for line in ["$", "$$"] {
        client.submit_after_prompt(line);
        let usage = client.expect_type("notice");
        assert!(usage["text"].as_str().unwrap().starts_with("[usage: $command"), "{usage}");
    }
    assert_eq!(client.quit(), 0);
    assert!(user_texts(&env).is_empty() && entries(&env, "shell").is_empty(), "a bare $$ files nothing");
}

/// a client that can't run `$` lines answers EOF: the core says so and runs
/// nothing itself (before v1.58.0 it ran the line)
#[test]
fn an_eof_answer_runs_nothing_and_says_so() {
    let env = common::env();
    let mut client = Client::start(&env, &[]).without_a_shell();
    for (line, marker) in [("$touch ran-1", "ran-1"), ("$$touch ran-2", "ran-2")] {
        client.submit_after_prompt(line);
        let notice = client.expect_type("notice");
        assert_eq!(notice["text"], json!("[this front end can't run $ lines --- nothing ran]"), "{notice}");
        assert_eq!(notice["severity"], json!("warning"), "{notice}");
        assert!(!env.ms().join(marker).exists(), "the core ran {line:?}");
    }
    assert_eq!(client.quit(), 0);
    assert!(client.never_sent("shell-started") && client.never_sent("shell-done"));
    assert!(entries(&env, "shell").is_empty() && user_texts(&env).is_empty(), "nothing filed");
}

#[test]
fn a_json_interrupt_cuts_a_turn_short_and_the_next_line_still_runs() {
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "late"}, {"text": "pong"}]));
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    client.submit("hi");
    wait_for_requests(&env, 1); // the model holds it: the sleeping reply is the one cut short
    client.send(r#"{"type": "interrupt"}"#);
    client.expect("interrupted notice", |v| v["type"] == "notice" && v["text"] == "[interrupted]");
    client.submit_after_prompt("again");
    assert_eq!(client.expect_type("answer")["text"], json!("pong"));
    assert_eq!(client.quit(), 0);
}

// --- the shared REPL: what a terminal line means, a JSONL line means ---------------------

#[test]
fn a_bare_quit_word_ends_the_session_and_says_bye() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("quit");
    let bye = client.expect("bye", |v| v["type"] == "notice" && v["text"] == "Bye");
    assert_eq!(bye["voice"], json!("harness"));
    assert_eq!(client.wait(), 0);
    assert!(env.model.requests().is_empty(), "quit is no message for the model");
}

#[test]
fn a_resumed_conversation_says_so() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut first = Client::start(&env, &[]);
    first.submit_after_prompt("ping");
    first.expect_type("answer");
    assert_eq!(first.quit(), 0);
    let mut second = Client::start(&env, &[]);
    let resumed = second.expect("resumed notice", |v| v["type"] == "notice"
        && v["text"].as_str().unwrap().starts_with("Resumed 3 entries from 'agents/new-agent"));
    assert_eq!(resumed["separate"], json!(true));
    // the replay, bracketed: session, user, assistant, then history-done before the prompt
    let (begin, shown, done) = second.expect_bracket();
    assert_eq!((&begin["reason"], begin.get("tag")), (&json!("start"), None), "{begin}");
    assert!(!begin["conversation"].as_str().unwrap().is_empty(), "{begin}");
    assert_eq!(kinds(&shown), ["session", "user", "assistant"]);
    assert_eq!(done["omitted"], json!(0));
    assert_eq!(second.quit(), 0);
}

/// the figures of a reply's request are in the record, so a reload (a resume's replay, and a scroll
/// back through `replay-more`) shows them, as the live `usage` event did
#[test]
fn a_replay_keeps_the_usage_an_assistant_entry_was_filed_with() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut first = Client::start(&env, &[]);
    let stamp = first.expect_type("conversation-changed")["stamp"].as_str().unwrap().to_string();
    first.submit_after_prompt("ping");
    first.expect_type("answer");
    let usage = json!({"input": 100, "output": 5});
    // a scroll back through the entries before the next prompt's seq
    first.expect_type("prompt");
    first.send(&json!({"type": "replay-more", "before": 1000, "count": 5, "conversation": stamp, "tag": "scroll"}).to_string());
    let (_, shown, _) = first.expect_bracket();
    let reply = shown.iter().find(|e| e["entry"]["kind"] == "assistant").expect("the assistant entry");
    assert_eq!(reply["entry"]["usage"]["input"], usage["input"], "{reply}");
    assert_eq!(reply["entry"]["usage"]["output"], usage["output"], "{reply}");
    assert!(reply["entry"]["usage"].get("latency_ms").is_some(), "{reply}");
    first.send(r#"{"type": "quit"}"#);
    assert_eq!(first.wait(), 0);
    // and the replay of a resume
    let mut second = Client::start(&env, &[]);
    let (_, shown, _) = second.expect_bracket();
    let reply = shown.iter().find(|e| e["entry"]["kind"] == "assistant").expect("the assistant entry");
    assert_eq!(reply["entry"]["usage"]["input"], usage["input"], "{reply}");
    assert_eq!(reply["entry"]["usage"]["output"], usage["output"], "{reply}");
    assert_eq!(second.quit(), 0);
}

/// one agent that does not read (no segments/) never refuses the microspace:
/// the start names it on stderr, skips it, leaves its files alone and opens a
/// new agent
#[test]
fn an_unreadable_conversation_is_skipped_and_named_and_left_alone() {
    let env = common::env();
    let old_name = "2026-10-31-093512+1100-tabs";
    let old = env.ms().join(".microspace/agents").join(old_name);
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("conversation.json"), "[]").unwrap();
    let out = env.command(BIN).stdin(Stdio::null()).output().expect("run the core");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(old_name) && stderr.contains("left alone and skipped"), "{stderr}");
    assert!(!stderr.contains("--safe-mode"), "no refusal: {stderr}");
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(old.join("conversation.json").is_file(), "the old files are left alone");
    assert_eq!(env.packages().len(), 1, "a new agent beside it");
}

/// the folder a renamed agent's running core leaves behind (only
/// `claude-session`) is never a reason to refuse: startup, `--export-env` and
/// `--check-data` all open the microspace, and say nothing of it
#[test]
fn a_microspace_with_a_ghost_folder_opens_at_startup_export_env_and_check_data() {
    let env = common::env();
    let ghost = env.ms().join(".microspace/agents/2026-10-31-093512+1100-gone");
    std::fs::create_dir_all(&ghost).unwrap();
    std::fs::write(ghost.join("claude-session"), "abc").unwrap();
    let check = env.command(BIN).args(["--check-data"]).stdin(Stdio::null()).output().expect("run the core");
    assert_eq!((check.status.code(), check.stdout.len()), (Some(0), 0), "{}", String::from_utf8_lossy(&check.stderr));
    let export = env.command(BIN).args(["--export-env"]).stdin(Stdio::null()).output().expect("run the core");
    assert_eq!(export.status.code(), Some(0), "{}", String::from_utf8_lossy(&export.stderr));
    let start = env.command(BIN).stdin(Stdio::null()).output().expect("run the core");
    let stderr = String::from_utf8_lossy(&start.stderr);
    assert!(!stderr.contains("cannot be read") && !stderr.contains("2026-10-31-093512+1100-gone"), "{stderr}");
    assert_eq!(start.status.code(), Some(0), "{stderr}");
}

/// `--export-env` and `--check-data` skip an unreadable agent folder too
#[test]
fn export_env_opens_a_microspace_with_an_unreadable_agent_folder() {
    let env = common::env();
    let old = env.ms().join(".microspace/agents/2026-10-31-093512+1100-tabs");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("conversation.json"), "[]").unwrap();
    let export = env.command(BIN).args(["--export-env"]).stdin(Stdio::null()).output().expect("run the core");
    let stderr = String::from_utf8_lossy(&export.stderr);
    assert_eq!(export.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("2026-10-31-093512+1100-tabs"), "named: {stderr}");
}

/// the same check by command: the finding as a JSON line, exit 1; nothing for current data
#[test]
fn check_data_lists_what_the_session_would_refuse() {
    let env = common::env();
    let run = || env.command(BIN).args(["--check-data"]).stdin(Stdio::null()).output().expect("run the core");
    let clean = run();
    assert_eq!((clean.status.code(), clean.stdout.len()), (Some(0), 0), "{}", String::from_utf8_lossy(&clean.stderr));
    let old = env.ms().join(".microspace/agents/2026-10-31-093512+1100-tabs");
    std::fs::create_dir_all(&old).unwrap();
    let found = run();
    assert_eq!(found.status.code(), Some(1));
    let line: Value = serde_json::from_slice(&found.stdout).unwrap();
    assert!(line["path"].as_str().unwrap().ends_with("2026-10-31-093512+1100-tabs/segments"), "{line}");
    assert!(line["reason"].is_string());
}

// --- the replay wire: bracketed replays, requests, live entries ----------------------------------

#[test]
fn the_human_s_submission_and_a_double_dollar_come_back_as_live_entries() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("$$echo hi");
    let shell = client.expect("entry or added", |v| v["type"] == "entry" || v["type"] == "notice");
    assert_eq!((&shell["type"], &shell["entry"]["kind"], &shell["entry"]["shared"]), (&json!("entry"), &json!("shell"), &json!(true)),
               "the transcript's entry comes before the added notice: {shell}");
    assert!(shell["entry"]["seq"].is_u64(), "{shell}");
    client.expect_added();
    client.submit_after_prompt("ping");
    let user = client.expect("entry or answer", |v| v["type"] == "entry" || v["type"] == "answer");
    assert_eq!(user["entry"]["kind"], json!("user"), "the submission's entry comes before the turn: {user}");
    assert_eq!(user["entry"]["text"], json!("ping"), "as filed: {user}");
    assert!(user["entry"]["context"].as_str().unwrap().starts_with("[session: "), "as filed: {user}");
    client.expect_type("answer");
    client.submit_after_prompt("$echo private");
    client.submit_after_prompt("/version");
    assert_eq!(client.quit(), 0);
    let sent: Vec<Value> = client.seen.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "entry").collect();
    assert_eq!(kinds(&sent), ["shell", "user"], "a `$` run and a slash command send none");
}

/// the `last-human` of the one conversation in the microspace (None: no such key)
fn last_human_of(env: &Env) -> Option<String> {
    let metas: Vec<Value> = common::conversation_dirs(&env.ms()).into_iter()
        .filter_map(|dir| serde_json::from_str(&std::fs::read_to_string(dir.join("meta.json")).ok()?).ok()).collect();
    assert_eq!(metas.len(), 1, "{metas:?}");
    metas[0]["last-human"].as_str().map(str::to_string)
}

#[test]
fn only_a_turn_a_human_starts_sets_last_human_in_the_meta() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}, {"text": "two"}, {"text": "three"}, {"text": "four"}, {"text": "five"}, {"text": "six"}]));
    let mut client = Client::start(&env, &[]);
    for origin in ["mail", "agent", "harness"] {
        client.expect_type("prompt");
        client.send(&json!({"type": "line", "text": "not the human's", "origin": origin}).to_string());
        client.expect_type("answer");
    }
    client.expect_type("prompt");
    // a whitespace-only line with no origin (an empty one never gets this far: it is a resend, or nothing); it still
    // runs a turn today, and says nothing of a human speaking
    client.send(&json!({"type": "line", "text": "  "}).to_string());
    client.expect_type("answer");
    client.expect_type("prompt");
    assert_eq!(last_human_of(&env), None, "mail, an agent's task, the harness's own notes and a blank line are not a human speaking");
    client.submit("hello");
    client.expect_type("answer");
    client.expect_type("prompt");
    let at = last_human_of(&env).expect("a typed line sets it");
    assert!(regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d[+-]\d\d:\d\d$").unwrap().is_match(&at), "{at}");
    client.send(&json!({"type": "line", "text": "check your macromail", "origin": "mail"}).to_string());
    client.expect_type("answer");
    client.expect_type("prompt");
    assert_eq!(last_human_of(&env), Some(at), "a turn from mail afterwards leaves it as it was");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn a_replay_request_mid_turn_is_answered_whole() {
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "late"}]));
    let mut client = Client::start(&env, &[]);
    let stamp = client.expect_type("conversation-changed")["stamp"].clone();
    client.submit_after_prompt("hi");
    wait_for_requests(&env, 1); // mid-turn: the model holds the reply
    client.send(r#"{"type": "replay", "tag": "watcher-2"}"#);
    let (begin, shown, done) = client.expect_bracket();
    assert_eq!(begin, json!({"type": "history-begin", "conversation": stamp, "reason": "request", "tag": "watcher-2"}));
    assert_eq!(kinds(&shown), ["session", "user"], "every entry filed so far, the running turn's included");
    assert_eq!(done["omitted"], json!(0));
    client.send(r#"{"type": "interrupt"}"#);
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_running_command_s_output_streams_under_its_call_and_a_late_watcher_gets_the_tail() {
    let env = common::env();
    let command = json!({"command": "echo one; sleep 2; echo two"});
    env.model.script(json!([{"tools": [{"id": "c1", "name": "run-shell", "args": command}]}, {"text": "done"}]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("go");
    let banner = client.expect_type("tool-banner");
    assert_eq!(banner["call"], "c1", "the model's own id: {banner}");
    let first = client.expect_type("tool-output");
    assert_eq!(first, json!({"type": "tool-output", "call": "c1", "stream": "stdout", "text": "one\n"}));
    // a watcher attaches mid-call: its replay, then the call's tail so far
    client.send(r#"{"type": "replay", "tag": "late"}"#);
    let (_, shown, _) = client.expect_bracket();
    assert!(shown.iter().any(|e| e["entry"]["kind"] == "tool_call" && e["entry"]["call_id"] == "c1"),
            "the replay holds the call the tail belongs to: {shown:?}");
    let tail = client.expect_type("tool-output");
    assert_eq!(tail, json!({"type": "tool-output", "call": "c1", "stream": "stdout", "text": "one\n", "tail": true}));
    let second = client.expect_type("tool-output");
    assert_eq!((second["call"].as_str(), second["text"].as_str(), second.get("tail")), (Some("c1"), Some("two\n"), None));
    let result = client.expect_type("tool-result");
    assert_eq!(result["call"], "c1");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let after_result = client.seen.iter().skip_while(|l| !l.contains(r#""type":"tool-result""#)).collect::<Vec<_>>();
    assert!(after_result.iter().all(|l| !l.contains(r#""type":"tool-output""#)), "nothing after the result: {after_result:?}");
    // display only: the model's result is the whole output, as ever, and the
    // record holds no trace of the stream
    let sent = env.model.requests();
    let tool = sent[1]["body"]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool").cloned().unwrap();
    assert!(tool["content"].as_str().unwrap().contains("--- stdout ---\none\ntwo"), "{tool}");
    let record = env.conversations().last().cloned().unwrap().to_string();
    assert!(!record.contains("tool-output"), "{record}");
}

/// the text of the last tool message the model was sent
fn last_tool_text(env: &Env) -> String {
    let sent = env.model.requests();
    let tool = sent.last().unwrap()["body"]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool").cloned().unwrap();
    tool["content"].as_str().unwrap().to_string()
}

#[test]
fn an_urgent_mail_line_rides_on_the_next_tool_result_and_shows_as_a_notice() {
    let env = common::env();
    let command = json!({"command": "echo one; sleep 2; echo two"});
    env.model.script(json!([{"tools": [{"id": "c1", "name": "run-shell", "args": command}]}, {"text": "done"}]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("go");
    client.expect_type("tool-output"); // the call is running
    let line = "[urgent mail from arch: \"Stop: rows 10-40 are taken\" (A1). Read it now.]";
    client.send(&json!({"type": "urgent-mail", "text": line, "ids": ["A1"]}).to_string());
    let notice = client.expect("the notice", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains("urgent mail")));
    assert_eq!(notice["severity"], "warning", "{notice}");
    assert!(notice["text"].as_str().unwrap().contains("A1"), "{notice}");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let text = last_tool_text(&env);
    assert!(text.contains("--- stdout ---\none\ntwo"), "{text}");
    assert!(text.ends_with(&format!("\n\n{line}")), "the line follows the result: {text}");
}

#[test]
fn an_urgent_mail_line_with_no_turn_running_never_rides_on_a_later_turns_result() {
    let env = common::env();
    let command = json!({"command": "echo hi"});
    env.model.script(json!([{"text": "first"}, {"tools": [{"id": "c1", "name": "run-shell", "args": command}]}, {"text": "done"}]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("one");
    client.expect_type("answer");
    // at the prompt: the next turn's start drops it (the mail is unread, so the nudge carries it)
    client.send(&json!({"type": "urgent-mail", "text": "[urgent mail: LATE]", "ids": ["LATE"]}).to_string());
    client.submit_after_prompt("two");
    client.expect_type("tool-result");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let text = last_tool_text(&env);
    assert!(text.contains("hi") && !text.contains("LATE"), "{text}");
}

#[test]
fn replay_more_sends_the_entries_before_a_seq_and_a_stale_one_is_skipped() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}, {"text": "two"}]));
    let mut client = Client::start(&env, &[]);
    let stamp = client.expect_type("conversation-changed")["stamp"].as_str().unwrap().to_string();
    client.submit_after_prompt("first");
    client.expect_type("answer");
    client.submit_after_prompt("second");
    let second = client.expect_type("entry")["entry"]["seq"].as_u64().unwrap();
    client.expect_type("answer");
    client.expect_type("prompt");
    // a scroll for a conversation no longer current is skipped; the next request is still answered
    client.send(&json!({"type": "replay-more", "before": second, "conversation": "2001-01-01-000000+0000"}).to_string());
    client.send(&json!({"type": "replay-more", "before": second, "count": 2, "conversation": stamp, "tag": "scroll"}).to_string());
    let (begin, shown, done) = client.expect_bracket();
    assert_eq!(begin, json!({"type": "history-begin", "conversation": stamp, "reason": "more", "tag": "scroll"}));
    assert_eq!(kinds(&shown), ["user", "assistant"], "the last two before the second message");
    assert_eq!(shown[1]["entry"]["seq"].as_u64(), Some(second - 1));
    assert_eq!(done["omitted"], json!(1), "the session entry is still before them");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
    assert!(client.stderr.lock().unwrap().contains("skipped replay-more for conversation 2001-01-01-000000+0000"),
            "{}", client.stderr.lock().unwrap());
}

/// the whole meta (`starred`, false sent as such) at a start, on each change, and again on a resume
#[test]
fn star_and_unstar_send_meta_changed_and_a_start_sends_it_too() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut client = Client::start(&env, &[]);
    assert_eq!(client.expect_type("meta-changed"), json!({"type": "meta-changed", "starred": false, "stay_awake": false}));
    client.submit_after_prompt("ping");
    client.expect_type("answer");
    client.submit_after_prompt("/star");
    assert_eq!(client.expect_type("meta-changed"), json!({"type": "meta-changed", "starred": true, "stay_awake": false}));
    client.submit_after_prompt("/unstar");
    assert_eq!(client.expect_type("meta-changed"), json!({"type": "meta-changed", "starred": false, "stay_awake": false}));
    client.submit_after_prompt("/star");
    client.expect_type("meta-changed");
    assert_eq!(client.quit(), 0);
    let mut resumed = Client::start(&env, &[]);
    assert_eq!(resumed.expect_type("meta-changed"), json!({"type": "meta-changed", "starred": true, "stay_awake": false}));
    assert_eq!(resumed.quit(), 0);
}

/// a sent command (`send-command`: a `harness` line with `by`) runs as typed, names its sender and starts no turn;
/// each is followed by a fresh prompt, which is what lets the macro harness deliver the next line it holds
#[test]
fn a_sent_command_names_its_sender_starts_no_turn_and_a_fresh_prompt_follows_each() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    for line in ["/model other-model", "/tier low"] {
        client.expect_type("prompt");
        client.send(&json!({"type": "line", "text": line, "origin": "harness", "by": "zz/2026-12-06-000000+1100"}).to_string());
        let end = format!(" sent {line}]");
        let notice = client.expect("the sender's notice", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.ends_with(&end)));
        assert!(notice["text"].as_str().unwrap().starts_with("[zz/2026-12-06-000000+1100 sent"), "{notice}");
    }
    client.expect_type("prompt");
    assert!(env.model.requests().is_empty(), "a sent command starts no turn");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

/// a slash command, a bare `quit` and a `$` line run only from a typed line, a sent command or the emergency line:
/// from a reminder, a starter's message, mail, a `harness` line with no `by`, a `harness` line with `by` that is no
/// sent command, or an unknown origin, the line reaches the AI as text, after a notice that it was not run (164646)
#[test]
fn a_command_in_a_line_nobody_typed_reaches_the_ai_as_text() {
    let env = common::env();
    let by = Some("zz/2026-12-06-000000+1100");
    let lines = [("schedule", None, "/model other-model"), ("agent", None, "/tier low"), ("mail", None, "quit"),
                 ("harness", None, "$ echo hi"), ("harness", by, "/agent-delete x"), ("unknown", None, "/provider fake-anthropic")];
    env.model.script(json!(lines.map(|_| json!({"text": "ok"}))));
    let mut client = Client::start(&env, &[]);
    for (origin, by, line) in lines {
        client.expect_type("prompt");
        let mut sent = json!({"type": "line", "text": line, "origin": origin});
        if let Some(by) = by {
            sent["by"] = json!(by);
        }
        client.send(&sent.to_string());
        let notice = client.expect("the not-run notice", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains("not run")));
        assert!(notice["text"].as_str().unwrap().contains(origin), "{notice}");
        client.expect_type("answer");
    }
    let sent = env.model.requests();
    assert_eq!(sent.len(), lines.len(), "each line is a turn");
    for (request, (_, _, line)) in sent.iter().zip(lines) {
        let user = request["body"]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "user").cloned().unwrap();
        assert!(user.to_string().contains(line), "{line}: {user}");
    }
    assert_eq!(client.quit(), 0);
}

/// with no container, `/new-agent` and `/switch-agent X` re-execute onto the target: a new `hello` on the same pipes,
/// then the target's start (one agent per process: never a switch in place)
#[test]
fn a_switch_with_no_container_re_executes_onto_the_agent_switched_to() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut client = Client::start(&env, &[]);
    let first = client.expect_type("conversation-changed");
    client.submit_after_prompt("ping");
    client.expect_type("answer");
    client.submit_after_prompt("/new-agent");
    client.expect_type("hello");
    let fresh = client.expect_type("conversation-changed");
    assert_ne!(fresh["stamp"], first["stamp"], "the new agent's start");
    client.submit_after_prompt(&format!("/switch-agent {}", first["id"].as_str().unwrap()));
    client.expect_type("hello");
    let (begin, shown, _) = client.expect_bracket();
    assert_eq!((&begin["reason"], &begin["conversation"]), (&json!("start"), &first["stamp"]), "{begin}");
    assert_eq!(kinds(&shown)[..3], ["session", "user", "assistant"]);
    assert_eq!(client.quit(), 0);
    assert!(client.never_sent("conversation-divider") && client.never_sent("switch-requested"));
}

/// with `MICA_SWITCH_REQUESTED` set and no `harness` line, a switch sends `switch-requested` and exits 0: the
/// container starts the target
#[test]
fn a_switch_under_the_variable_sends_switch_requested_and_exits() {
    let env = common::env();
    let mut command = env.command(BIN);
    command.env("MICA_SWITCH_REQUESTED", "1");
    let mut client = Client::spawn(command, &env);
    let first = client.expect_type("conversation-changed");
    client.submit_after_prompt("/new-agent");
    let asked = client.expect_type("switch-requested");
    assert_eq!(client.wait(), 0);
    let agent = asked["agent"].as_str().unwrap_or_default();
    assert!(!agent.is_empty() && json!(agent) != first["stamp"], "names the new agent: {asked}");
    assert_eq!(client.seen.iter().filter(|l| l.contains(r#""type":"hello""#)).count(), 1, "no re-exec");
}

/// the entries' kinds, from `history` lines
fn kinds(lines: &[Value]) -> Vec<String> {
    lines.iter().map(|v| v["entry"]["kind"].as_str().unwrap_or("").to_string()).collect()
}

// --- set-progress: the agent's own progress --------------------------------------------------

#[test]
fn set_progress_is_announced_kept_across_a_restart_and_a_finished_bar_clears_at_the_turn_s_end() {
    let env = common::env();
    let set = |args: Value| json!([{"tools": [{"id": "p1", "name": "set-progress", "args": args}]}, {"text": "ok"}]);
    let mut first = Client::start(&env, &[]);
    // a start with none says so, straight after cwd-changed
    first.expect_type("cwd-changed");
    assert_eq!(first.next_type(), "agent-progress");
    env.model.script(set(json!({"done": 2, "total": 5, "label": "steps"})));
    first.submit_after_prompt("plan");
    let sent = first.expect_type("agent-progress");
    assert_eq!((&sent["progress"]["done"], &sent["progress"]["total"], &sent["progress"]["label"]), (&json!(2), &json!(5), &json!("steps")), "{sent}");
    assert!(sent["progress"]["at"].as_str().is_some_and(|at| at.len() == 25), "{sent}");
    first.expect_type("answer");
    assert_eq!(first.quit(), 0);

    // resumed: the bar comes back, after cwd-changed
    let mut second = Client::start(&env, &[]);
    second.expect_type("cwd-changed");
    assert_eq!(second.expect_type("agent-progress")["progress"]["done"], json!(2));
    // finished in the turn: it goes with the turn's end
    env.model.script(set(json!({"done": 5, "total": 5, "label": "steps"})));
    second.submit_after_prompt("finish");
    assert_eq!(second.expect_type("agent-progress")["progress"]["done"], json!(5));
    second.expect_type("answer");
    assert_eq!(second.expect_type("agent-progress"), json!({"type": "agent-progress"}));
    assert_eq!(second.quit(), 0);
}

// --- the audit log: what the agent did, hash-chained under the user state --------------------

#[test]
fn a_real_session_writes_a_tool_call_entry_to_the_audit_log_for_each_call() {
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "a1", "name": "set-progress", "args": {"done": 1, "total": 2}},
                                       {"id": "a2", "name": "set-progress", "args": {"done": 9, "total": 2}}]}, {"text": "ok"}]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("go");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let dir = env.state_dir().join("audit");
    let chain = microprotocol_util::audit::verify_dir(&dir).unwrap();
    assert!(chain.ok && chain.breaks.is_empty(), "{chain:?}");
    let mut lines = Vec::new();
    for file in microprotocol_util::audit::segments(&dir).unwrap() {
        lines.extend(std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>());
    }
    let calls: Vec<&Value> = lines.iter().filter(|e| e["kind"] == "tool-call").collect();
    assert_eq!(calls.iter().map(|e| e["call_id"].as_str().unwrap()).collect::<Vec<_>>(), ["a1", "a2"], "{lines:?}");
    assert_eq!((calls[0]["tool"].as_str(), calls[0]["outcome"].as_str(), calls[0]["sandboxed"].as_bool()), (Some("set-progress"), Some("ok"), Some(false)),
               "a moved tool runs outside the sandbox, and is recorded so");
    assert_eq!(calls[0]["args"]["total"], json!(2));
    // the second was refused (done over total): the call still ended, and says how
    assert_eq!(calls[1]["outcome"], "error");
    assert!(calls[0]["conversation"].as_str().is_some_and(|c| !c.is_empty()) && calls[0]["microspace"].as_str().is_some_and(|m| !m.is_empty()));
    assert!(calls[0]["duration_ms"].is_u64());
}

// --- --cwd: where the conversation starts ----------------------------------------------------

#[test]
fn cwd_at_launch_starts_a_new_conversation_there_and_overrides_a_resumed_one() {
    let env = common::env();
    std::fs::create_dir_all(env.ms().join("c4/deep")).unwrap();
    env.model.script(json!([{"text": "one"}, {"text": "two"}]));
    let mut first = Client::start(&env, &["--cwd", "c4"]);
    assert_eq!(first.expect_type("cwd-changed")["cwd"], json!("c4"));
    first.submit_after_prompt("$pwd");
    assert_eq!(first.expect_type("shell")["cwd"], json!("c4"), "a $ line runs there too");
    first.submit_after_prompt("hi");
    first.expect_type("answer");
    assert_eq!(first.quit(), 0);
    assert!(entries(&env, "user")[0]["context"].as_str().unwrap().ends_with("[cwd: $/c4/ (home $/)]"));
    // resumed with an absolute --cwd inside the microspace: it wins over the saved one
    let deep = env.ms().join("c4/deep").display().to_string();
    let mut second = Client::start(&env, &["--cwd", &deep]);
    assert_eq!(second.expect_type("cwd-changed")["cwd"], json!("c4/deep"));
    second.submit_after_prompt("where?");
    second.expect_type("answer");
    assert_eq!(second.quit(), 0);
    assert!(entries(&env, "user").last().unwrap()["context"].as_str().unwrap().ends_with("[cwd: $/c4/deep/ (home $/)]"));
}

#[test]
fn every_message_carries_the_now_line_directly_above_the_cwd_line() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}, {"text": "two"}]));
    // a fixed time in place of the clock (the tests' default is none at all)
    std::env::set_var("MICA_TEST_NOW", "2026-11-18 23:41:07+11:00 (Wed)");
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("hi");
    client.expect_type("answer");
    client.submit_after_prompt("again");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let users = entries(&env, "user");
    let contexts: Vec<&str> = users.iter().map(|e| e["context"].as_str().unwrap()).collect();
    assert_eq!(users.iter().map(|e| e["text"].as_str().unwrap()).collect::<Vec<_>>(), ["hi", "again"], "the human's words alone");
    assert!(contexts[0].starts_with("[session: fx-microharness v"), "{}", contexts[0]);
    // the agent's own name comes with the session line, and not again
    assert!(contexts[0].lines().nth(1).is_some_and(|l| l.starts_with("[agent: 20") && l.ends_with(']')), "{}", contexts[0]);
    assert!(!contexts[1].contains("[agent: "), "{}", contexts[1]);
    assert!(contexts[0].ends_with("]\n[now: 2026-11-18 23:41:07+11:00 (Wed)]\n[cwd: $/ (home)]"), "{}", contexts[0]);
    assert_eq!(contexts[1], "[now: 2026-11-18 23:41:07+11:00 (Wed)]\n[cwd: $/ (home)]");
}

#[test]
fn the_model_gets_the_turn_context_in_a_block_after_the_human_s_text() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}]));
    std::env::set_var("MICA_TEST_NOW", "2026-11-18 23:41:07+11:00 (Wed)");
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("again");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let sent = env.model.requests().iter().map(|r| r.to_string()).collect::<Vec<_>>().join("\n");
    assert!(sent.contains(r"<turn-context>\n"), "{sent}");
    assert!(sent.contains(r"[now: 2026-11-18 23:41:07+11:00 (Wed)]\n[cwd: $/ (home)]\n</turn-context>"), "{sent}");
}

#[test]
fn with_no_override_the_now_line_is_the_real_clock_s() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}]));
    std::env::remove_var("MICA_TEST_NOW");
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("hi");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let text = entries(&env, "user")[0]["context"].as_str().unwrap().to_string();
    let re = regex::Regex::new(r"\n\[now: \d{4}-\d\d-\d\d \d\d:\d\d:\d\d[+-]\d\d:\d\d \((Mon|Tue|Wed|Thu|Fri|Sat|Sun)\)\]\n\[cwd: \$/ \(home\)\]$").unwrap();
    assert!(re.is_match(&text), "{text}");
}

#[test]
fn a_bad_cwd_at_launch_is_a_usage_error_before_the_hello() {
    let env = common::env();
    std::fs::write(env.ms().join("file.txt"), "").unwrap();
    // an absolute folder outside: the test's own root (the sandbox refuses a look at /tmp, so it would read as missing)
    let outside = env.root.display().to_string();
    for (dir, said) in [("missing", "no such directory: missing"), ("file.txt", "not a directory: file.txt"),
                        ("..", "is outside the microspace"), (outside.as_str(), "is outside the microspace")] {
        let r = env.run(BIN, &["--cwd", dir]);
        assert_eq!(r.code, 2, "{dir}: {}", r.stderr);
        assert!(r.stdout.is_empty(), "{dir}: {}", r.stdout);
        assert!(r.stderr.contains(said), "{dir}: {}", r.stderr);
    }
}

// --- --anonymous: a plain folder, its state elsewhere ----------------------------------------

/// the test microspace made a plain folder (no .microspace/): every file in
/// it, so a test can check nothing was added
fn plain_folder(env: &Env) -> Vec<std::path::PathBuf> {
    std::fs::remove_dir_all(env.ms().join(".microspace")).unwrap();
    files_under(&env.ms())
}

fn files_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_under(&path));
        }
        out.push(path);
    }
    out.sort();
    out
}

#[test]
fn a_plain_folder_is_refused_without_the_flag() {
    let env = common::env();
    plain_folder(&env);
    let r = env.run(BIN, &[]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("is not a microspace") && r.stderr.contains("--anonymous"), "{}", r.stderr);
}

#[test]
fn an_anonymous_session_says_so_in_its_hello_and_keeps_its_conversation_in_the_state_dir() {
    let env = common::env();
    let before = plain_folder(&env);
    env.model.script(json!([{"text": "hi there"}]));
    let mut client = Client::start(&env, &["--anonymous"]);
    let hello = client.expect("first", |_| true);
    assert_eq!(hello["type"], json!("hello"));
    assert_eq!(hello["anonymous"], json!(true), "{hello}");
    let dotdir = std::path::PathBuf::from(hello["dotdir"].as_str().expect("the dotdir"));
    let anonymous = env.state_dir().join("anonymous");
    assert_eq!(dotdir.parent(), Some(anonymous.as_path()), "{hello}");
    let name = dotdir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&env.ms().display().to_string().trim_start_matches('/').replace('/', "-")), "{name}");
    client.expect_type("prompt");
    client.submit("hello");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let convos: Vec<_> = std::fs::read_dir(dotdir.join("agents")).unwrap().flatten().collect();
    assert_eq!(convos.len(), 1, "the conversation lives in the state dir");
    assert_eq!(files_under(&env.ms()), before, "nothing is written into the folder");
    // the system prompt says where $(microspace-config)/ is
    let request = env.model.requests()[0].to_string();
    assert!(request.contains(&format!("`$(microspace-config)/` is {}/", dotdir.display())), "{request}");
    // a microspace's hello says nothing of it
    let env = common::env();
    let mut client = Client::start(&env, &["--anonymous"]);
    let hello = client.expect("first", |_| true);
    assert!(hello.get("anonymous").is_none() && hello.get("dotdir").is_none(), "{hello}");
}

// --- --scratch: a microspace of its own, in the scratch macrospace ------------------------------

#[test]
fn a_scratch_session_makes_its_microspace_names_its_conversation_and_runs_a_turn() {
    let env = common::env();
    let before = files_under(&env.ms());
    env.model.script(json!([{"text": "hi there"}]));
    let mut client = Client::start(&env, &["--scratch", "Trip plans: Kyoto!"]);
    client.expect_type("prompt");
    client.submit("hello");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    assert_eq!(files_under(&env.ms()), before, "nothing is written where it was launched");
    let scratch = env.state_dir().join("scratch");
    assert!(scratch.join(".macrospace/config.toml").is_file());
    // one microspace, `scratch/`, and an agent in it
    let folders = |dir: &std::path::Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
        names.sort();
        names
    };
    assert_eq!(folders(&scratch), vec!["scratch"]);
    let folder = scratch.join("scratch");
    assert!(folder.join(".microspace/AGENTS.md").is_file() && folder.join("tmp").is_dir());
    let agents = |dir: &std::path::Path| -> Vec<String> { folders(dir).into_iter().filter(|n| n.ends_with(&common::t(".agent"))).collect() };
    let agents_folder = folder.join("agents");
    let convos = agents(&agents_folder);
    assert_eq!(convos, [common::t("trip-plans-kyoto.agent")]);
    let agent = std::fs::read_to_string(agents_folder.join(&convos[0]).join("agent.json")).unwrap();
    assert!(agent.contains("\"name\":\"Trip plans: Kyoto!\"") || agent.contains("\"name\": \"Trip plans: Kyoto!\""), "{agent}");
    // a bare --scratch: a second agent in the same microspace, no new folder
    let mut client = Client::start(&env, &["--scratch"]);
    assert_eq!(client.quit(), 0);
    assert_eq!(folders(&scratch), vec!["scratch"]);
    assert_eq!(agents(&agents_folder).len(), 2);
    // the name is taken now: refused, nothing started
    let r = env.run(BIN, &["--scratch", "Trip plans Kyoto"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("no scratch agent started (name-taken)"), "{}", r.stderr);
    assert_eq!(agents(&agents_folder).len(), 2);
    // refused with --anonymous, and a name that makes no slug
    assert_eq!(env.run(BIN, &["--scratch", "--anonymous"]).code, 2);
    let r = env.run(BIN, &["--scratch", "!!!"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("no scratch agent started (bad-name)"), "{}", r.stderr);
}

#[test]
fn check_works_anonymously_and_finds_an_unreadable_folder() {
    let env = common::env();
    plain_folder(&env);
    let r = env.run(BIN, &["--anonymous", "--check"]);
    assert!(r.stdout.contains("anonymous: $(microspace-config)/ is "), "{}", r.stdout);
    assert!(!r.stdout.contains("cannot read its folder"), "the testkit's rules read everything: {}", r.stdout);
    let denying = env.default_global_config().replace("rules = [\n", "rules = [\n  { action = \"deny\", op = \"files-*\", path = \"$/\" },\n");
    env.write_global_config(&denying);
    let r = env.run(BIN, &["--anonymous", "--check"]);
    assert_ne!(r.code, 0, "{}", r.stdout);
    assert!(r.stdout.contains("this anonymous agent's sandbox cannot read its folder"), "{}", r.stdout);
}

// --- M4: a hang-up ends the session promptly ----------------------------------------------

#[test]
fn a_hang_up_at_the_prompt_exits_zero() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    let (code, took) = client.hang_up();
    assert_eq!(code, 0);
    assert!(took < Duration::from_secs(5), "{took:?}");
}

#[test]
fn a_hang_up_mid_turn_aborts_it_saves_and_exits_zero() {
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "late"}]));
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    client.submit("hi");
    wait_for_requests(&env, 1); // mid-request: the reply would take 30s
    let (code, took) = client.hang_up();
    assert_eq!(code, 0);
    assert!(took < Duration::from_secs(5), "not after the model's reply: {took:?}");
    assert_eq!(user_texts(&env), [json!("hi")], "the conversation is saved as at an interrupt");
}

// --- M5: the recorded session in docs/protocol-session.jsonl --------------------------------

const SESSION: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/protocol-session.jsonl");

/// a short real session --- startup, a `$$`, a turn, the quit --- recorded
/// both ways and normalised (the temp paths, the conversation's ID and the
/// context percentage vary by run and platform) is docs/protocol-session.jsonl,
/// one `"case": "session"` line each; UPDATE_GOLDEN=1 re-records it (the
/// protocol's catalog lines are fx-microprotocol's, in its own file)
#[test]
fn the_recorded_session_fixture_is_what_serve_sends() {
    // the config as an installed release has it (tier 1 the shipped
    // defaults, the testkit's fixture tier 2), so the record has no warning
    // of a hand-written tier 1 (the fixture's `path = "*"` read dropped, which
    // in tier 2 would shadow the defaults' denies and be warned of; the test
    // root readable by a path rule, ahead of the defaults' deny of /Users/)
    let env = common::env();
    let root = std::fs::canonicalize(&env.root).unwrap();
    let fixture = env.default_global_config()
        .replace("[agent]\n", "[agent]\nalert-sound-path = \"\"\n")
        .replace("  { action = \"allow\", op = \"files-read\", path = \"*\" },\n", "")
        .replacen("rules = [\n", &format!("rules = [\n  {{ action = \"allow\", op = \"files-read\", path = \"{}/\", secret = \"ok\" }},\n", root.display()), 1)
        .replacen("shell-path = \"/bin/bash\"\n", &format!("shell-path = \"/bin/bash\"\npython-path = \"{}\"\n", env.stub_python().display()), 1);
    env.write_global_config(&microharness_config::config::tiers::shipped_defaults());
    env.write("xdg/fx-agents/microspace.local.toml", &fixture);
    env.model.script(json!([{"text": "It printed hello."}]));
    let mut client = Client::start(&env, &[]);
    let changed = client.expect_type("conversation-changed");
    let (id, stamp) = (changed["id"].as_str().unwrap().to_string(), changed["stamp"].as_str().unwrap().to_string());
    client.expect_type("prompt");
    client.submit("$$echo hello");
    client.expect_added();
    client.submit_after_prompt("what did it print?");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);

    let microspace = env.ms().display().to_string();
    // the prompt names the agent as the terminal shows it, its package's folder name (`new-agent`)
    let packages = env.packages();
    let folder = packages[0].parent().unwrap().file_name().unwrap().to_string_lossy()
        .trim_end_matches(&microprotocol_util::locations::package_suffix()).to_string();
    let session: Vec<String> = client.log.iter().map(|(dir, line)| {
        let line = line.replace(env!("CARGO_PKG_VERSION"), "0.0.0-fixture") // so a release does not change the record
            .replace(&format!("[agent: {stamp}-{id}]"), "[agent: 2026-10-17-101010+1100-new-agent]") // the agent line: the stamp, then the folder's name
            .replace(&format!("[agent: {stamp}]"), "[agent: 2026-10-17-101010+1100]")
            .replace("until the user lets it go", "until the user lets it go") // a tool's text, from the toolbox: no private name in the record
            .replace(&microspace, "/Users/me/src/demo")
            .replace(env.root.to_string_lossy().as_ref(), "/Users/me/src/demo-root");
        let mut wire: Value = serde_json::from_str(&line).unwrap_or(Value::String(line));
        if let Some(obj) = wire.as_object_mut() {
            for key in ["id", "conversation"] {
                if obj.get(key).is_some_and(|v| v == id.as_str()) && id != folder {
                    obj.insert(key.into(), json!("2026-10-17-101010-demo"));
                }
            }
            if obj.contains_key("proxy") || obj.get("type").and_then(Value::as_str) == Some("hello") {
                // the hello of a run with no proxy (a sandboxed one) has none: the record names a proxy all the same
                obj.insert("proxy".into(), json!({"port": 0, "open_port": 0}));
            }
            if obj.contains_key("stamp") {
                obj.insert("stamp".into(), json!("2026-10-17-101010+1100"));
            }
            if obj.get("type").and_then(Value::as_str) == Some("history-begin") && obj["conversation"] == stamp.as_str() {
                obj.insert("conversation".into(), json!("2026-10-17-101010+1100"));
            }
            if obj.contains_key("percent") {
                obj.insert("percent".into(), json!(3));
            }
            if obj.get("type").and_then(Value::as_str) == Some("usage") {
                obj.insert("latency_ms".into(), json!(2)); // a real measurement, so it jitters
            }
            if let Some(entry) = obj.get_mut("entry").and_then(Value::as_object_mut) {
                entry.insert("at".into(), json!("2026-10-17T10:10:12+11:00")); // when it was filed
                if let Some(latency) = entry.get_mut("usage").and_then(|u| u.get_mut("latency_ms")) {
                    *latency = json!(2); // a real measurement, as the usage event's
                }
            }
        }
        json!({"case": "session", "dir": dir, "wire": wire}).to_string()
    }).collect();

    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(SESSION, session.join("\n") + "\n").expect("write the recorded session");
        return;
    }
    let file = std::fs::read_to_string(SESSION).expect("the recorded session");
    let recorded: Vec<&str> = file.lines().collect();
    assert_eq!(recorded, session.iter().map(String::as_str).collect::<Vec<_>>(),
               "the recorded session drifted (UPDATE_GOLDEN=1 to re-record)");
}

impl Client {
    /// the `$$` transcript's notice
    fn expect_added(&mut self) -> String {
        let v = self.expect("added notice", |v| v["type"] == "notice" && v["text"].as_str().unwrap().starts_with("[added"));
        v["text"].as_str().unwrap().to_string()
    }

    /// wait for the next prompt, then submit
    fn submit_after_prompt(&mut self, text: &str) {
        self.expect_type("prompt");
        self.submit(text);
    }

    /// the very next line's type
    fn next_type(&mut self) -> String {
        self.expect("next", |_| true)["type"].as_str().unwrap_or("").to_string()
    }

    /// the next replay, whole: (its `history-begin`, the `history` lines,
    /// its `history-done`); any other line inside the bracket fails
    fn expect_bracket(&mut self) -> (Value, Vec<Value>, Value) {
        let begin = self.expect_type("history-begin");
        let mut shown = Vec::new();
        loop {
            let line = self.expect("inside the bracket", |_| true);
            match line["type"].as_str() {
                Some("history") => shown.push(line),
                Some("history-done") => return (begin, shown, line),
                _ => panic!("a live line inside the bracket: {line}"),
            }
        }
    }
}

// --- viewers and editors: the harness line, /open-file-viewer, /open-file-editor, safe slash commands ---

const HARNESS_LINE: &str = r#"{"type":"harness","features":["viewer"],"version":"0.17.0"}"#;

#[test]
fn an_agent_opens_a_viewer_with_no_approval_under_a_harness() {
    let env = common::env();
    env.write("ms/docs/concepts.svg", "<svg/>");
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "file-view", "args": {"path": "docs/concepts.svg"}}]},
        {"text": "It's open."},
    ]));
    let mut client = Client::start(&env, &[]);
    client.send(HARNESS_LINE); // the harness's first line, before any gate is answered
    client.submit_after_prompt("show me the diagram");
    let opened = client.expect_type("open-file-viewer");
    assert_eq!(opened, json!({"type": "open-file-viewer", "path": "docs/concepts.svg"}));
    let line = client.expect("the transcript's line", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.starts_with("Opened")));
    assert_eq!(line["text"], json!("Opened a viewer: docs/concepts.svg"));
    client.expect_type("answer");
    assert!(client.never_sent("approve"), "a safe slash command asks nobody");
    assert_eq!(client.quit(), 0);
    let result = env.model.requests().last().cloned().unwrap().to_string();
    assert!(result.contains("Asked FXMacroscope to show docs/concepts.svg beside your transcript"), "the agent is told: {result}");
    assert!(!result.contains("Opened a viewer"), "the agent is told what was asked, not what was done: {result}");
}

#[test]
fn the_human_s_open_file_viewer_is_refused_without_a_harness_and_opens_under_one() {
    let env = common::env();
    env.write("ms/README.md", "# hi\n");
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("/open-file-viewer README.md"); // the old name, for one release
    let refused = client.expect("the refusal", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains("/file-view")));
    assert!(refused["text"].as_str().unwrap().contains("viewers need the macro harness"), "{refused}");
    client.send(HARNESS_LINE);
    client.submit_after_prompt("/file-view ../outside.txt");
    let refused = client.expect("the refusal", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains("no such file")));
    assert_eq!(refused["severity"], json!("error"), "{refused}");
    client.submit_after_prompt("/open-file-viewer README.md");
    assert_eq!(client.expect_type("open-file-viewer")["path"], json!("README.md"));
    assert_eq!(client.quit(), 0);
    let sent = client.seen.iter().filter(|l| l.contains(r#""type":"open-file-viewer""#)).count();
    assert_eq!(sent, 1, "a refused one sends no event");
}

const EDITOR_HARNESS_LINE: &str = r#"{"type":"harness","features":["viewer","editor"],"version":"0.30.0"}"#;

#[test]
fn an_agent_opens_an_editor_and_its_write_to_the_open_file_is_noted() {
    let env = common::env();
    env.write("ms/docs/notes.md", "# notes\n");
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "file-edit", "args": {"path": "docs/notes.md"}}]},
        {"tools": [{"id": "t2", "name": "write-file", "args": {"path": "docs/notes.md", "content": "# notes, more\n", "expected_sha": "4a28fc250c09"}}]},
        {"text": "Done."},
    ]));
    let mut client = Client::start(&env, &[]);
    client.send(EDITOR_HARNESS_LINE);
    client.send(r#"{"type":"editors","paths":["docs/notes.md"]}"#); // the harness's, once the editor is open
    client.submit_after_prompt("open my notes and add a line");
    assert_eq!(client.expect_type("open-file-editor"), json!({"type": "open-file-editor", "path": "docs/notes.md"}));
    let line = client.expect("the transcript's line", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.starts_with("Opened")));
    assert_eq!(line["text"], json!("Opened an editor: docs/notes.md"));
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let request = env.model.requests().last().cloned().unwrap().to_string();
    assert!(request.contains("this file is open in the human's editor"), "the write's result says so: {request}");
}

// --- /delete-agent under a harness that ends the session -------------------------------------

const ENDING_HARNESS_LINE: &str = r#"{"type":"harness","features":["viewer","conversation-deleted"],"version":"0.18.0"}"#;

/// the current conversation's directory name, from the conversation-changed event
fn current_stamp(client: &mut Client) -> String {
    let changed = client.expect_type("conversation-changed");
    let stamp = changed["stamp"].as_str().filter(|s| !s.is_empty()).or_else(|| changed["id"].as_str()).unwrap();
    stamp.to_string()
}

#[test]
fn deleting_the_current_conversation_under_a_harness_ends_the_session_with_the_event_last() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.send(ENDING_HARNESS_LINE);
    client.submit_after_prompt("/delete-agent .");
    let deleted = client.expect_type("conversation-deleted");
    // a nameless agent's name is `new-agent`, the folder's
    assert_eq!(deleted, json!({"type": "conversation-deleted", "conversation": format!("{stamp}-new-agent")}));
    assert_eq!(client.wait(), 0, "MICA exits, with no quit sent");
    assert_eq!(client.seen.last().map(String::as_str), Some(deleted.to_string().as_str()), "the event is the last line");
    assert!(env.packages().is_empty(), "{:?}", package_names(&env));
}

#[test]
fn a_gated_calls_approve_request_carries_the_calls_id_and_an_ungated_one_asks_nothing() {
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "s1", "name": "run-shell", "args": {"command": "echo fine"}}]},
        {"text": "one"},
        {"tools": [{"id": "u1", "name": "run-shell", "args": {"command": "echo gated", "unsandboxed": true}}]},
        {"text": "two"},
    ]));
    let mut client = Client::start(&env, &[]);
    client.submit_after_prompt("a call that needs nobody's say");
    client.expect_type("answer");
    assert!(client.never_sent("approve"), "a sandboxed call asks nobody");
    client.submit_after_prompt("a call that does");
    let ask = client.expect_type("approve");
    assert!(ask["command"].as_str().unwrap().contains("echo gated"), "{ask}");
    assert_eq!(ask["call_id"], json!("u1"), "the id its tool-call entry carries: {ask}");
    client.send(r#"{"type":"decision","answer":"n"}"#);
    client.expect_type("answer");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn an_agent_s_delete_of_the_current_conversation_ends_the_session_once_approved() {
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "agent-delete", "args": {}}]},
        {"text": "never asked for"},
    ]));
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.send(ENDING_HARNESS_LINE);
    client.submit_after_prompt("delete this conversation");
    client.expect_type("approve"); // /delete-agent is unsafe
    client.send(r#"{"type":"decision","answer":"y"}"#);
    let deleted = client.expect_type("conversation-deleted");
    assert_eq!(deleted["conversation"], json!(format!("{stamp}-new-agent")));
    assert_eq!(client.wait(), 0);
    assert_eq!(client.seen.last().map(String::as_str), Some(deleted.to_string().as_str()), "the event is the last line");
    assert_eq!(env.model.requests().len(), 1, "the turn ended with the queued command");
}

#[test]
fn without_the_feature_deleting_the_current_conversation_carries_on_in_a_fresh_one() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.send(HARNESS_LINE); // a harness from before the feature
    client.submit_after_prompt("/delete-agent .");
    let fresh = current_stamp(&mut client);
    assert_ne!(fresh, stamp);
    assert_eq!(client.quit(), 0);
    assert!(client.never_sent("conversation-deleted"));
}

// --- /restart: the real exec, on the same pipes ----------------------------------------------

#[test]
fn a_restart_re_executes_on_the_same_pipes_and_keeps_the_conversation_and_the_harness() {
    let env = common::env();
    env.write("ms/docs/concepts.svg", "<svg/>");
    env.model.script(json!([{"text": "pong"}, {"text": "pong again"}]));
    let mut client = Client::start(&env, &[]);
    client.send(HARNESS_LINE); // offers `viewer`, not `restart-requested`: MICA re-executes itself
    client.submit_after_prompt("ping");
    client.expect_type("answer");
    client.submit_after_prompt("/restart because");
    // the new process: the startup lines again, on the same pipe, then the echo with the reason
    client.expect_type("hello");
    let echo = client.expect("the restart echo", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains("restarted")));
    assert!(echo["text"].as_str().unwrap().contains("because"), "{echo}");
    // the harness line was carried: the viewer opens with nobody sending another `harness` line
    client.submit_after_prompt("/open-file-viewer docs/concepts.svg");
    let opened = client.expect_type("open-file-viewer");
    assert_eq!(opened["path"], json!("docs/concepts.svg"));
    // the next message carries the note in its context, beside the human's words
    client.submit_after_prompt("ping again");
    client.expect_type("answer");
    let again = entries(&env, "user").pop().unwrap();
    assert_eq!(again["text"], json!("ping again"));
    let context = again["context"].as_str().unwrap();
    assert!(context.contains("restarted") && context.contains("because"), "the model is told: {context}");
    assert_eq!(user_texts(&env).len(), 2, "one conversation, both messages");
    assert_eq!(client.quit(), 0);
    assert_eq!(env.conversations().len(), 1);
}

#[test]
fn a_restart_the_model_asks_for_mid_turn_comes_back_and_carries_on_by_itself() {
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "r1", "name": "agent-restart", "args": {"reason": "reinstalled"}}]},
                            {"text": "back again"}]));
    let mut client = Client::start(&env, &[]);
    client.send(HARNESS_LINE); // offers `viewer`, not `restart-requested`: MICA re-executes itself
    client.submit_after_prompt("install the release");
    // the new process, on the same pipes: it starts the next turn itself, with nobody typing
    client.expect_type("hello");
    let answer = client.expect_type("answer");
    assert_eq!(answer["text"], json!("back again"));
    let users = entries(&env, "user");
    assert_eq!(users.len(), 2, "{users:?}");
    assert_eq!(users[1]["text"], json!("Carry on with what you were doing."));
    assert_eq!(users[1]["origin"], json!("harness"), "the harness's own line, never the human's words");
    let context = users[1]["context"].as_str().unwrap();
    assert!(context.contains("[restart: ") && context.contains("reinstalled") && context.contains("while you were working"), "{context}");
    assert_eq!(env.model.requests().len(), 2, "the turn that asked, and the one after the restart");
    // and only once: the next prompt waits for the human
    client.expect_type("prompt");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
    assert_eq!(entries(&env, "user").len(), 2);
}

#[test]
fn unpause_brings_a_paused_agent_back_to_idle_and_starts_nothing() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    let is_title = |activity: &'static str| move |v: &Value| v["type"] == "title" && v["activity"] == activity;
    client.expect_type("prompt");
    client.send(r#"{"type":"pause"}"#);
    client.expect("away", is_title("away"));
    client.expect_type("prompt");
    client.send(r#"{"type":"unpause"}"#);
    client.expect("idle again", is_title("idle"));
    client.expect_type("prompt"); // the gate again
    // not away: the same title and prompt, nothing else
    client.send(r#"{"type":"unpause"}"#);
    client.expect("idle still", is_title("idle"));
    client.expect_type("prompt");
    assert!(env.model.requests().is_empty(), "no turn was started");
    assert!(entries(&env, "user").is_empty(), "nothing was filed");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn a_stay_awake_agent_ignores_pause_until_it_is_allowed_to_sleep() {
    let env = common::env();
    env.model.script(json!([{"text": "pong"}]));
    let mut client = Client::start(&env, &[]);
    let is_title = |activity: &'static str| move |v: &Value| v["type"] == "title" && v["activity"] == activity;
    client.submit_after_prompt("ping");
    client.expect_type("answer");
    client.expect_type("prompt");
    client.submit("/stay-awake");
    let meta = client.expect("meta-changed", |v| v["type"] == "meta-changed");
    assert_eq!((&meta["starred"], &meta["stay_awake"]), (&json!(false), &json!(true)), "{meta}");
    client.expect_type("prompt");
    client.send(r#"{"type":"pause"}"#);
    client.expect("idle, not away", is_title("idle"));
    client.expect_type("prompt");
    client.submit("/allow-sleep");
    let meta = client.expect("meta-changed", |v| v["type"] == "meta-changed");
    assert_eq!(meta["stay_awake"], json!(false), "{meta}");
    client.expect_type("prompt");
    client.send(r#"{"type":"pause"}"#);
    client.expect("away", is_title("away"));
    client.expect_type("prompt");
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

// --- rename-agent (docs/rename-agent.md) --------------------------------------------------------

fn rename_request(req: &str, name: &str) -> String {
    json!({"type": "rename-agent", "req": req, "name": name}).to_string()
}

/// the folder names of the agents' packages in the microspace, sorted
fn package_names(env: &common::TestEnv) -> Vec<String> {
    let mut names: Vec<String> = env.packages().iter().map(|p| p.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// the one package's folder name is `name`
fn only_package_is(env: &common::TestEnv, name: &str) -> bool {
    package_names(env) == [name]
}

#[test]
fn a_rename_request_at_the_prompt_renames_now_and_answers_the_new_directory_name() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.expect_type("prompt");
    client.send(&rename_request("r1", "Scratch Pad"));
    let new = format!("{stamp}-scratch-pad");
    let changed = client.expect_type("conversation-changed");
    assert_eq!(changed["stamp"], json!(stamp), "the stamp never changes");
    let answer = client.expect_type("agent-renamed");
    assert_eq!(answer, json!({"type": "agent-renamed", "req": "r1", "ok": true, "conversation": new}));
    assert!(only_package_is(&env, &common::t("scratch-pad.agent")), "{:?}", package_names(&env));
    assert!(client.seen.iter().any(|l| l.contains("[renamed to ")), "the transcript note: {:?}", client.seen);
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn a_rename_request_mid_turn_is_held_and_answered_pending_then_applied_at_the_prompt() {
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "late"}]));
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.submit_after_prompt("hi");
    wait_for_requests(&env, 1); // mid-turn: the model holds the reply
    client.send(&rename_request("r2", "Scratch Pad"));
    let answer = client.expect_type("agent-renamed");
    assert_eq!(answer, json!({"type": "agent-renamed", "req": "r2", "ok": true, "pending": true}));
    assert!(only_package_is(&env, &common::t("new-agent.agent")), "nothing moves under a running turn: {:?}", package_names(&env));
    client.send(r#"{"type": "interrupt"}"#);
    // the prompt loop comes round: the rename is applied, and the later conversation-changed shows it
    let changed = client.expect_type("conversation-changed");
    assert_eq!(changed["stamp"], json!(stamp));
    client.expect_type("prompt");
    assert!(only_package_is(&env, &common::t("scratch-pad.agent")), "{:?}", package_names(&env));
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn a_rename_request_with_a_name_that_makes_no_slug_or_is_taken_is_refused_and_nothing_moves() {
    let env = common::env();
    let mut client = Client::start(&env, &[]);
    current_stamp(&mut client);
    let other = env.ms().join(common::t("taken.agent"));
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("agent.json"), r#"{"format": "fx-agent", "version": 1, "stamp": "2026-01-02-030405+0100", "name": "Taken"}"#).unwrap();
    microprotocol_testkit::write_conversation(&other.join("conversation"), &[json!({"kind": "user", "text": "hello"})]);
    client.expect_type("prompt");
    client.send(&rename_request("r3", "!!!"));
    let empty = client.expect_type("agent-renamed");
    assert_eq!((empty["req"].clone(), empty["ok"].clone()), (json!("r3"), json!(false)), "{empty}");
    assert!(empty["detail"].as_str().unwrap().contains("slug") && empty.get("conversation").is_none() && empty.get("pending").is_none(), "{empty}");
    client.send(&rename_request("r4", "Taken"));
    let taken = client.expect_type("agent-renamed");
    assert_eq!((taken["req"].clone(), taken["ok"].clone()), (json!("r4"), json!(false)), "{taken}");
    assert!(taken["detail"].as_str().unwrap().contains("taken"), "{taken}");
    assert!(package_names(&env).iter().any(|n| *n == common::t("new-agent.agent")), "{:?}", package_names(&env));
    client.send(r#"{"type": "quit"}"#);
    assert_eq!(client.wait(), 0);
}

#[test]
fn after_a_live_rename_the_next_tool_call_sees_the_new_agent_name_and_the_same_tmp() {
    // the toolbox and the core are restarted for the new directory name before the next turn, so
    // $MICA_AGENT follows a rename (MICA_AGENT_TMP is under the stamp: unchanged)
    let env = common::env();
    let echo = json!({"command": "echo \"agent=$MICA_AGENT tmp=$MICA_AGENT_TMP\""});
    env.model.script(json!([{"tools": [{"id": "1", "name": "run-shell", "args": echo}]}, {"text": "ok"},
                            {"tools": [{"id": "2", "name": "run-shell", "args": echo}]}, {"text": "ok"}]));
    let mut client = Client::start(&env, &[]);
    let stamp = current_stamp(&mut client);
    client.submit_after_prompt("go");
    client.expect_type("answer");
    let before = last_tool_text(&env);
    client.expect_type("prompt");
    client.send(&rename_request("r5", "Scratch Pad"));
    assert_eq!(client.expect_type("agent-renamed")["ok"], json!(true));
    client.submit("go again");
    client.expect_type("answer");
    let after = last_tool_text(&env);
    let line = |text: &str| text.lines().find(|l| l.starts_with("agent=")).unwrap_or_default().to_string();
    let (before, after) = (line(&before), line(&after));
    assert!(before.starts_with(&format!("agent={stamp}-new-agent tmp=")), "{before}");
    assert!(after.starts_with(&format!("agent={stamp}-scratch-pad tmp=")), "{after}");
    let tmp = |s: &str| s.split(" tmp=").nth(1).unwrap_or_default().to_string();
    assert!(!tmp(&before).is_empty() && tmp(&before) == tmp(&after), "{before} / {after}");
    assert_eq!(client.quit(), 0);
}

/// each `usage` line of the log names what started its turn (094841): a typed line is `human`, and a line with an
/// origin gives that origin's word (`schedule`, `agent`, `mail`); an unknown origin is `harness`
#[test]
fn each_usage_line_names_what_started_its_turn() {
    let env = common::env();
    let lines = [(None, "typed", "human"), (Some("schedule"), "a reminder", "schedule"), (Some("agent"), "a task", "agent"),
                 (Some("mail"), "a nudge", "mail"), (Some("odd"), "what", "harness")];
    env.model.script(json!(lines.map(|_| json!({"text": "ok"}))));
    let mut client = Client::start(&env, &[]);
    for (origin, text, _) in lines {
        client.expect_type("prompt");
        let mut sent = json!({"type": "line", "text": text});
        if let Some(origin) = origin {
            sent["origin"] = json!(origin);
        }
        client.send(&sent.to_string());
        client.expect_type("answer");
    }
    assert_eq!(client.quit(), 0);
    let triggers: Vec<String> = common::harness_events(&env).into_iter().filter(|(kind, _)| kind == "usage")
        .filter_map(|(_, f)| f["trigger"].as_str().map(str::to_string)).collect();
    assert_eq!(triggers, lines.map(|(_, _, want)| want), "{triggers:?}");
}

/// the ids ride in the `usage` line (094841): a nudge's first mail id, a reminder's id; a typed line has none
#[test]
fn the_usage_line_carries_a_nudge_s_first_mail_id_and_a_reminder_s_id() {
    let env = common::env();
    env.model.script(json!([{"text": "one"}, {"text": "two"}, {"text": "three"}, {"text": "a summary"}]));
    let mut client = Client::start(&env, &[]);
    client.expect_type("prompt");
    client.send(&json!({"type": "line", "text": "you have mail", "origin": "mail", "mail_ids": ["m1.md", "m2.md"]}).to_string());
    client.expect_type("answer");
    client.expect_type("prompt");
    client.send(&json!({"type": "line", "text": "wake up", "origin": "schedule", "reminder": "r7"}).to_string());
    client.expect_type("answer");
    client.submit_after_prompt("plain");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
    let lines: Vec<Value> = common::harness_events(&env).into_iter().filter(|(kind, _)| kind == "usage").map(|(_, f)| f).collect();
    let seen: Vec<(String, Option<String>)> = lines.iter()
        .map(|f| (f["trigger"].as_str().unwrap_or_default().to_string(), f["trigger_id"].as_str().map(str::to_string))).collect();
    assert_eq!(seen[..3], [("mail".to_string(), Some("m1.md".to_string())), ("schedule".to_string(), Some("r7".to_string())),
                           ("human".to_string(), None)], "{seen:?}");
    assert!(seen[3..].iter().all(|(trigger, id)| trigger == "outside-turn" && id.is_none()), "{seen:?}");
}
