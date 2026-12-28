//! The command line through the real binaries: argument parsing, the startup
//! flow, the REPL's input handling, the failure/refusal reports, -c, the
//! shell escapes, `--init` and the entry points. stdin is a pipe (or a
//! pseudo-terminal where the test needs one) and the model is a scripted SSE
//! server --- the testkit's `FakeModel`, or the raw-event `Scripted` server
//! below for replies it cannot shape (refusals, error events, cut-off tool
//! calls, malformed arguments).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod common;

use microprotocol_testkit::{strip_sgr, unix_url, Acceptor, Env, Pty, Robot, Run};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

// ---------------------------------------------------------------------------
// a raw-event SSE server

enum Reply {
    /// a 200 text/event-stream body, sent as is, then the connection closes
    Sse(String),
}

/// serves on a Unix socket under `$TMPDIR` (the sandbox allows no TCP bind), as the testkit's `FakeModel` does
/// for `Env::new_unix`; the micro core reaches it through the harness's `unix-endpoint` test feature
struct Scripted {
    socket: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
    _accept: Acceptor,
}

impl Scripted {
    fn start(replies: Vec<Reply>) -> Scripted {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let socket = std::env::temp_dir().join(format!("sc-{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket); // a crashed run's leftover
        let listener = UnixListener::bind(&socket).unwrap_or_else(|e| panic!("bind the scripted server on {}: {e}", socket.display()));
        let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (r, q) = (Arc::clone(&replies), Arc::clone(&requests));
        let accept = Acceptor::spawn_unix(listener, socket.clone(), move |stream| {
            let (r, q) = (Arc::clone(&r), Arc::clone(&q));
            std::thread::spawn(move || {
                let _ = serve(stream, &r, &q);
            });
        });
        Scripted { socket, requests, _accept: accept }
    }

    fn url(&self, protocol: &str) -> String {
        unix_url(&self.socket, &format!("/{protocol}"))
    }

    /// the request bodies, in order
    fn bodies(&self) -> Vec<Value> {
        self.requests.lock().unwrap().iter().map(|r| r["body"].clone()).collect()
    }

    /// point the env's providers at this server
    fn wire(&self, env: &Env) {
        let config = env.default_global_config()
            .replace(&env.model.url("openai"), &self.url("openai"))
            .replace(&env.model.url("anthropic"), &self.url("anthropic"));
        env.write_global_config(&config);
    }
}

fn serve(stream: UnixStream, replies: &Mutex<VecDeque<Reply>>, requests: &Mutex<Vec<Value>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut out = stream;
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let mut length = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h.trim_end().is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    requests.lock().unwrap().push(json!({"path": path, "body": body}));
    let reply = replies.lock().unwrap().pop_front().unwrap_or_else(|| oa_text("(no more replies)"));
    let Reply::Sse(text) = reply;
    write!(out, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
           text.len())?;
    out.flush()
}

/// openai chat-completions chunks, with or without the closing [DONE]
fn oa(chunks: &[Value], done: bool) -> Reply {
    let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    if done {
        s.push_str("data: [DONE]\n\n");
    }
    Reply::Sse(s)
}

fn oa_text(text: &str) -> Reply {
    oa(&[json!({"choices": [{"delta": {"content": text}}]}),
         json!({"choices": [{"delta": {}, "finish_reason": "stop"}]})], true)
}

/// tool calls as (id, name, raw argument text); `finish` None leaves the stream unfinished
fn oa_calls(calls: &[(&str, &str, &str)], finish: Option<&str>) -> Reply {
    let mut chunks: Vec<Value> = calls.iter().enumerate().map(|(i, (id, name, args))| {
        json!({"choices": [{"delta": {"tool_calls": [{"index": i, "id": id, "function": {"name": name, "arguments": args}}]}}]})
    }).collect();
    if let Some(reason) = finish {
        chunks.push(json!({"choices": [{"delta": {}, "finish_reason": reason}]}));
    }
    oa(&chunks, finish.is_some())
}

fn oa_read_x() -> Reply {
    oa_calls(&[("t1", "read-file", r#"{"path": "x.txt"}"#)], Some("tool_calls"))
}

/// anthropic messages events
fn an(events: &[(&str, Value)]) -> Reply {
    Reply::Sse(events.iter().map(|(name, data)| format!("event: {name}\ndata: {data}\n\n")).collect())
}

fn an_stop(reason: &str, details: Option<Value>) -> (&'static str, Value) {
    let mut delta = json!({"stop_reason": reason});
    if let Some(d) = details {
        delta["stop_details"] = d;
    }
    ("message_delta", json!({"type": "message_delta", "delta": delta, "usage": {"output_tokens": 1}}))
}

fn an_text(text: &str) -> Reply {
    an(&[an_start(),
         ("content_block_delta", json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})),
         an_stop("end_turn", None), ("message_stop", json!({"type": "message_stop"}))])
}

fn an_start() -> (&'static str, Value) {
    ("message_start", json!({"type": "message_start", "message": {"usage": {"input_tokens": 10}}}))
}

// ---------------------------------------------------------------------------
// running the binary

/// run the binary's JSONL mode with `input` as the typed lines at the gates
/// (one per newline, as the tests always typed them), the robot front end
/// drawing the events the terminal drew. This is the piped REPL the process
/// split removed --- now its own program's job (fx-microscope)
/// run the core's JSONL mode with `input` as the typed lines at the gates
/// (one per newline, as the tests always typed them); the drawn events are
/// the stdout, normalised. Approvals decline outright (the no-terminal
/// one-shot behaviour), so the input reaches prompt and ask-human gates
fn run_input(env: &Env, args: &[&str], input: &str) -> Run {
    let mut robot = Robot::spawn_one_shot(env, args);
    robot.send(input);
    let (code, drawn, err) = robot.finish();
    Run { code, stdout: env.norm(&strip_sgr(&drawn)), stderr: env.norm(&strip_sgr(&err)) }
}

/// the same, through a caller-built command (extra env, a different binary)
fn run_input_with(env: &Env, cmd: &mut Command, input: &str) -> Run {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stderr).read_to_string(&mut text);
        text
    });
    let mut robot = Robot::over_child(child, stdin, lines, err_reader);
    robot.send(input);
    let (code, drawn, err) = robot.finish();
    Run { code, stdout: env.norm(&strip_sgr(&drawn)), stderr: env.norm(&strip_sgr(&err)) }
}

/// a running wire session: lines typed ahead, output watched as it comes
struct Live {
    robot: Robot,
}

impl Live {
    fn spawn(env: &Env, args: &[&str]) -> Live {
        Live { robot: Robot::spawn(env, args) }
    }

    fn send(&mut self, text: &str) {
        self.robot.send(text);
    }

    /// wait for `pattern` past what earlier waits consumed; the text through the match
    fn wait_for(&mut self, pattern: &str) -> String {
        self.robot.wait_for(pattern)
    }

    /// drive the wire (answering the queued gates) until `f` holds — the way
    /// to wait for a request to be in flight: the typed prompt answer only
    /// crosses when the wire is driven
    fn drive_until(&mut self, what: &str, f: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(Instant::now() < deadline, "timeout waiting for {what}");
            assert!(self.robot.drive(Duration::from_millis(50)), "the core hung up waiting for {what}");
        }
    }

    fn interrupt(&mut self) {
        self.robot.interrupt();
    }

    fn finish(self) -> (i32, String) {
        let (code, drawn, _err) = self.robot.finish();
        (code, strip_sgr(&drawn))
    }
}

/// a human message as the record holds it in `text`: the human's words alone
/// (the harness's lines go in the entry's `context`)
fn turn(text: &str) -> String {
    text.to_string()
}

use common::human_text;

/// the turn-context blocks of a message `content`, when the core sent any (one block, or the grouped layout's blocks joined)
fn context_block(content: &Value) -> Option<String> {
    // the first block starts with no newline; every later block starts with exactly one (mitp 5.17.0), so a blank line
    // separates it from the block before: a later block without that newline is not found, so the test pins the blank line
    let blocks: Vec<&str> = content.as_array()?.iter().filter_map(|b| b["text"].as_str())
        .enumerate().filter_map(|(i, t)| if i == 0 && t.starts_with("<turn-context>") { Some(t) } else { t.strip_prefix('\n') })
        .filter(|t| t.starts_with("<turn-context>")).collect();
    if blocks.is_empty() { None } else { Some(blocks.join("\n")) }
}

/// a JSON content as the human's words alone (a string)
fn unsessioned(value: &Value) -> Value {
    human_text(value).map(|t| json!(t)).unwrap_or_else(|| value.clone())
}

/// the user-role contents of one request body, the human's words of each
fn user_contents(body: &Value) -> Vec<String> {
    body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user")
        .map(|m| human_text(&m["content"]).unwrap_or_default()).collect()
}

fn roles(body: &Value) -> Vec<String> {
    body["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap().to_string()).collect()
}

fn last_message(body: &Value) -> Value {
    body["messages"].as_array().unwrap().last().unwrap().clone()
}

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100";

/// a conversation seeded with these entries (`{"kind": ...}` objects)
fn convo(env: &Env, stamp: &str, entries: Value) -> PathBuf {
    common::seed_package(env, stamp, entries.as_array().unwrap())
}

/// the one conversation the session worked on: the one with a last-active in its meta.json
fn pointer(env: &Env) -> String {
    let touched = common::touched(env, |_| true);
    assert_eq!(touched.len(), 1, "{touched:?}");
    touched[0].clone()
}

/// the saved entries of one kind
fn of_kind<'a>(entries: &'a Value, kind: &str) -> Vec<&'a Value> {
    entries.as_array().unwrap().iter().filter(|e| e["kind"] == kind).collect()
}

fn sibling(name: &str) -> PathBuf {
    PathBuf::from(BIN).with_file_name(name)
}

fn have_siblings() -> bool {
    sibling("fx-microtoolbox").is_file() && sibling("fx-microproxy").is_file()
}


fn python_and_siblings() -> bool {
    have_siblings() && microprotocol_testkit::have("python3")
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// the global config with its rules block replaced
fn with_rules(config: &str, rows: &str) -> String {
    regex::Regex::new(r"(?s)rules = \[.*?\n\]").unwrap().replace(config, format!("rules = [{rows}]").as_str()).into_owned()
}

/// the config as an installed release has it: tier 1 the shipped defaults
/// (header and all), `config` the user's own tier 2 --- the testkit's fixture
/// is a hand-written tier 1, which the startup check warns of (the defaults'
/// alert sound silenced, as the fixture has none; a `path = "*"` read
/// dropped, which in tier 2 would shadow the defaults' denies and be warned
/// of; and the test root readable by a path rule, ahead of the defaults' deny
/// of /Users/); that root allow holds the test home's secrets, so it says
/// `secret = "ok"`
fn split_config(env: &Env, config: &str) {
    let root = std::fs::canonicalize(&env.root).unwrap();
    let config = config.replace("[agent]\n", "[agent]\nalert-sound-path = \"\"\n")
        .replace("  { action = \"allow\", op = \"files-read\", path = \"*\" },\n", "")
        .replacen("rules = [", &format!("rules = [\n  {{ action = \"allow\", op = \"files-read\", path = \"{}/\", secret = \"ok\" }},", root.display()), 1)
        .replacen("shell-path = \"/bin/bash\"\n", &format!("shell-path = \"/bin/bash\"\npython-path = \"{}\"\n", env.stub_python().display()), 1);
    env.write_global_config(&microharness_config::config::tiers::shipped_defaults());
    env.write("xdg/fx-agents/microspace.local.toml", &config);
}

const READ_ONLY_RULES: &str = r#"
  { action = "allow", op = "files-read", path = "*" },
  { action = "allow", op = "network", host = "*", port = "*" },
  { action = "allow", op = "network", host = "127.0.0.1", port = "*" },
"#;

fn bodies(env: &Env) -> Vec<Value> {
    env.model.requests().into_iter().map(|r| r["body"].clone()).collect()
}

// ===========================================================================
// test_cli.py --- startup refusals and the launch flags

#[test]
fn main_refuses_a_dir_without_a_dotdir() {
    let env = common::env();
    let bare = env.root.join("bare");
    std::fs::create_dir(&bare).unwrap();
    let out = env.command(BIN).current_dir(&bare).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a microspace (no .microspace/ directory)"));
    assert!(!bare.join(".microspace").exists()); // refused, and nothing created
}

#[test]
fn main_accepts_the_microspace_dotdir() {
    // a microspace whose dotdir is `.microspace/` gets past the dotdir guard
    // --- exit 1 with a non-microspace error would mean it was not seen
    let env = common::env();
    let aliased = env.root.join("aliased");
    std::fs::create_dir_all(aliased.join(".microspace")).unwrap();
    env.write(
        "aliased/.microspace/config.toml",
        "[inference]\nallowed-providers = \"all\"\n",
    );
    let out = env.command(BIN).current_dir(&aliased).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("is not a microspace"), "the dotdir was refused: {stderr}");
}

#[test]
fn main_renames_the_old_tier_names_in_the_config_once_at_launch() {
    let env = common::env();
    let space = env.root.join("renamed");
    std::fs::create_dir_all(space.join(".microspace")).unwrap();
    // the fake provider maps both names, so the config reads before and after
    env.write_global_config(&env.default_global_config().replacen(
        "model    = \"fake-model\"\n",
        "default-model = \"fake-model\"\ntiers = { medium = \"fake-model\", small = \"fake-model\" }\n[inference.providers.fake.models.fake-model]\nid = \"fake-model\"\n", 1));
    let file = space.join(".microspace/config.toml");
    let before = "format = \"fx-microspace-config\"\nversion = 2\n[inference]\nallowed-providers = \"all\"\ntier = \"small\"\n";
    std::fs::write(&file, before).unwrap();
    let out = env.command(BIN).current_dir(&space).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("tier = \"medium\"") && !text.contains("\"small\""), "{text}\n{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tiers: small is now medium") && stdout.contains("config.toml"), "{stdout}\n{stderr}");
    // the next launch reads `small` as Haiku, and leaves it
    std::fs::write(&file, before).unwrap();
    let out = env.command(BIN).current_dir(&space).output().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before, "{}", String::from_utf8_lossy(&out.stderr));
    // an old name that nothing maps now is renamed before the data check can refuse the start: a second microspace, whose
    // config was never looked at
    let space = env.root.join("renamed-tiny");
    std::fs::create_dir_all(space.join(".microspace")).unwrap();
    let file = space.join(".microspace/config.toml");
    std::fs::write(&file, before.replace("small", "tiny")).unwrap();
    let out = env.command(BIN).current_dir(&space).output().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("tier = \"small\"") && !text.contains("\"tiny\""), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn main_init_fallthrough_leaves_the_cli_alone() {
    // no --init: the cli proper runs (and here refuses the non-microspace)
    let env = common::env();
    let out = env.command(BIN).current_dir(&env.root).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is not a microspace"));
}

#[test]
fn main_refuses_the_home_dir_even_with_a_dotdir() {
    let env = common::env();
    let out = env.command(BIN).env("HOME", env.ms()).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to run in the home directory"));
}

#[test]
fn main_prompt_then_response_then_quit() {
    let env = common::env();
    env.model.script(json!([{"text": "hello!"}]));
    let r = run_input(&env, &[], "hi there\n/quit\n");
    assert_eq!(r.code, 0, "{}", r.stderr);
    let b = bodies(&env);
    assert_eq!(b.len(), 1);
    assert_eq!(unsessioned(&last_message(&b[0])["content"]), json!(turn("hi there")));
}

#[test]
fn main_bare_quit_words_end_the_session() {
    for word in ["quit", "exit"] {
        let env = common::env();
        env.model.script(json!([{"text": "hello!"}]));
        let r = run_input(&env, &[], &format!("{word}\nnever sent\n"));
        assert_eq!(r.code, 0);
        assert!(r.stdout.contains("Bye"));
        assert!(env.model.requests().is_empty(), "{word}"); // ended before any request went out
    }
}

#[test]
fn main_bare_quit_lookalikes_stay_prompts() {
    let env = common::env();
    env.model.script(json!([{"text": "a"}, {"text": "b"}]));
    run_input(&env, &[], "exit code 130 meaning?\nExit\n/quit\n");
    let sent: Vec<Value> = bodies(&env).iter().map(|b| last_message(b)["content"].clone()).collect();
    assert_eq!(sent.iter().map(unsessioned).collect::<Vec<_>>(), vec![json!(turn("exit code 130 meaning?")),
                                                                     json!(turn("Exit"))]); // case-sensitive
    // the session's first message says what runs it, in its context; the next one needs not
    let saved = env.conversations();
    let users = of_kind(&saved[0], "user");
    let first = users[0]["context"].as_str().unwrap();
    assert_eq!(users[0]["text"], json!("exit code 130 meaning?"));
    assert!(first.starts_with(&format!("[session: fx-microharness v{} (", env!("CARGO_PKG_VERSION")))
            && first.contains(", provider fake (fake-model)]\n[agent: 20") && first.ends_with("]\n[cwd: $/ (home)]"), "{first}");
    assert_eq!(users[1]["text"], json!("Exit"));
    assert!(!users[1]["context"].as_str().unwrap().contains("[session: "), "{}", users[1]["context"]);
}

#[test]
fn main_the_model_gets_the_context_in_a_block_after_the_text() {
    let env = common::env();
    env.model.script(json!([{"text": "a"}, {"text": "b"}]));
    run_input(&env, &[], "hello\nagain\n/quit\n");
    let b = bodies(&env);
    let first = context_block(&last_message(&b[0])["content"]).expect("a turn-context block");
    // 113149: the user's SYSTEM-PROMPT.md is a piece now, so its block is in the first turn's context
    assert!(first.starts_with("<turn-context>\n") && first.contains("[session: ") && first.contains("id=\"user:SYSTEM-PROMPT.md\"") && first.contains("]\n[agent: 20") && first.ends_with("[cwd: $/ (home)]\n</turn-context>"), "{first}");
    let second = context_block(&last_message(&b[1])["content"]).expect("a turn-context block");
    assert_eq!(second, "<turn-context>\n[cwd: $/ (home)]\n</turn-context>");
    assert_eq!(unsessioned(&last_message(&b[1])["content"]), json!("again"));
}

#[test]
fn main_bare_quit_surrounding_whitespace_is_trimmed() {
    let env = common::env();
    run_input(&env, &[], "  quit  \nnever sent\n");
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_export_env_prints_exports_and_exits() {
    // returns before any model/provider setup: no api key needed, no repl
    let env = common::env();
    env.write("xdg/fx-agents/secrets/credentials.toml", "");
    let r = env.run(BIN, &["--export-env"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.starts_with("export ") && r.stdout.contains('\n'), "{}", r.stdout);
    assert!(r.stdout.contains("export TMPDIR=<ROOT>/ms/tmp"), "{}", r.stdout);
    assert!(!r.stdout.contains("WARNING"));
    assert!(env.model.requests().is_empty());
}

/// write-file and edit-file stage in TMPDIR: a config without the row refuses to start
#[test]
fn main_refuses_to_start_without_tmpdir() {
    let env = common::env();
    let config = env.default_global_config().replace("[toolbox.env]\nTMPDIR = { path = \"$/tmp/\", override = \"ok\" }\n", "");
    env.write_global_config(&config);
    let r = env.run(BIN, &["--export-env"]);
    assert_ne!(r.code, 0);
    assert_eq!(r.stdout, "");
    assert!(r.stderr.contains("[toolbox.env] must set TMPDIR"), "{}", r.stderr);
}

#[test]
fn main_startup_layout() {
    // no banners: app/version/provider live in the prompt
    let env = common::env();
    let r = run_input(&env, &[], "/quit\n");
    assert!(!r.stdout.contains("fx-microharness v"));
    assert!(!r.stdout.contains("Type '/quit' to exit"));
    assert!(!r.stdout.contains("[fake"));
}

#[test]
fn main_help_and_version_need_no_microspace() {
    let env = common::env();
    for flag in ["-h", "--help"] {
        let out = env.command(BIN).arg(flag).current_dir(&env.root).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0));
        assert!(text.starts_with("usage: fx-microharness [-h]") && text.contains("fast exits"), "{text}");
    }
    for flag in ["-V", "-v", "--version"] {
        let out = env.command(BIN).arg(flag).current_dir(&env.root).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("fx-microharness {VERSION} [R]\n"));
    }
}

#[test]
fn main_bad_arguments_are_usage_errors() {
    let env = common::env();
    for args in [&["--bogus"][..], &["a", "b"], &["-p"], &["--command"], &["-c", "--check"]] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.starts_with("usage: fx-microharness"), "{args:?}: {}", r.stderr);
        assert!(r.stderr.contains("fx-microharness: error: "), "{}", r.stderr);
    }
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_set_title_fast_exit() {
    let env = common::env();
    let out = env.command(BIN).arg("--set-title").current_dir(&env.root).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "usage: fx-microharness --set-title TEXT\n");
    // piped: no escape codes at all
    let out = env.command(BIN).args(["--set-title", "a", "b"]).current_dir(&env.root).output().unwrap();
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
    // a terminal gets the OSC 2 title
    let mut cmd = env.command(BIN);
    cmd.args(["--set-title", "hello", "world"]).current_dir(&env.root);
    let mut t = Pty::spawn(cmd);
    t.expect("\x1b\\]2;hello world\x07");
    assert_eq!(t.wait(), 0);
}

// ---------------------------------------------------------------------------
// --provider

#[test]
fn main_provider_flag_overrides_banner_and_api() {
    for flag in ["--provider", "-p"] {
        let env = common::env();
        env.model.script(json!([{"text": "from claude"}]));
        let r = run_input(&env, &[flag, "fake-anthropic"], "hi\n/quit\n");
        assert_eq!(r.code, 0, "{}", r.stderr);
        let reqs = env.model.requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0]["path"], "/anthropic", "{flag}");
        assert_eq!(reqs[0]["body"]["model"], "claude-fake");
    }
}

#[test]
fn main_provider_flag_resolves_a_substring() {
    let env = common::env();
    env.model.script(json!([{"text": "x"}]));
    let r = run_input(&env, &["--provider", "anth"], "hi\n/provider\n/quit\n");
    assert_eq!(env.model.requests()[0]["path"], "/anthropic");
    assert!(r.stdout.contains("fake-anthropic"), "{}", r.stdout);
}

#[test]
fn main_provider_flag_unknown_fragment_fails_fast() {
    // ambiguous ('ak' is in both names): refused before any key check, with bad-provider's exit code
    let env = common::env();
    env.write("xdg/fx-agents/secrets/credentials.toml", "");
    let r = microprotocol_testkit::run_one_shot(&env, &["--provider", "ak"], "x");
    assert_eq!(r.code, 79);
    assert!(r.stderr.contains("no provider matches 'ak' (unknown or ambiguous)"), "{}", r.stderr);
    assert!(!r.stderr.contains("api"), "{}", r.stderr);
    assert!(env.model.requests().is_empty());
    assert!(!env.ms().join(".microspace/agents").exists()); // nothing half-applied
}

#[test]
fn main_provider_flag_defaults_to_config() {
    let env = common::env();
    env.model.script(json!([{"text": "x"}]));
    run_input(&env, &[], "hi\n/quit\n");
    let reqs = env.model.requests();
    assert_eq!(reqs[0]["path"], "/openai");
    assert_eq!(reqs[0]["body"]["model"], "fake-model");
}

#[test]
fn main_says_nothing_about_a_working_network_proxy() {
    // the session proxy starts with the session; only a failed start warns
    // (tools::netproxy's unit tests cover the warning itself)
    if !have_siblings() {
        return;
    }
    let env = common::env_tcp();
    let r = run_input(&env, &[], "/quit\n");
    assert!(!r.stdout.contains("network"), "{}", r.stdout);
}

// ---------------------------------------------------------------------------
// NAME: the conversation to open

#[test]
fn main_convo_flag_resolves_and_repoints_the_pointer() {
    let env = common::env();
    env.model.script(json!([{"text": "ok"}]));
    let a = convo(&env, STAMP_A, json!([]));
    convo(&env, STAMP_B, json!([])); // the newest
    let r = run_input(&env, &[STAMP_A], "hi\n/quit\n");
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(pointer(&env), STAMP_A);
    let saved = Value::Array(microprotocol_testkit::segment_entries(&microprotocol_testkit::current_segment(&a).unwrap()));
    assert_eq!(unsessioned(&of_kind(&saved, "user")[0]["text"]), turn("hi"));
}

#[test]
fn main_convo_flag_dash_starts_fresh() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    run_input(&env, &["-"], "/quit\n");
    let pointer = pointer(&env);
    assert_ne!(pointer, STAMP_A);
    assert!(microprotocol_testkit::current_segment(&common::conversation_of(&env, &pointer)).is_some());
}

#[test]
fn main_resumed_line_relative() {
    let env = common::env();
    // an answered turn: a user line with no reply is a cut-off turn and gets a notice
    convo(&env, STAMP_A, json!([{"kind": "user", "text": "hi"}, {"kind": "assistant", "text": "hello"}]));
    let r = run_input(&env, &[], "/quit\n");
    // (the normaliser shows the stamp as <STAMP>, the segment as <SEGMENT>)
    assert!(r.stdout.contains(&common::t("Resumed 2 entries from '<STAMP>.agent/conversation/segments/<SEGMENT>.jsonl'\n")), "{}", r.stdout);
    assert!(STAMP_A.len() == 22);
}

// ---------------------------------------------------------------------------
// the required templates and the startup warnings

#[test]
fn main_refuses_to_start_without_a_prompt_template() {
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^prompt = .*\n").unwrap().replace(&env.default_global_config(), "").into_owned();
    env.write_global_config(&config);
    let r = run_input(&env, &[], "hi\n");
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("no [agent] prompt in any config file"), "{}", r.stderr);
    assert!(!r.stdout.contains("WARNING"), "{}", r.stdout); // refused before any banner
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_refuses_to_start_without_a_tab_title_template() {
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^\[agent\.tab-title\]\ntemplate = .*\n").unwrap()
        .replace(&env.default_global_config(), "").into_owned();
    env.write_global_config(&config);
    let r = run_input(&env, &[], "hi\n");
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("no [agent.tab-title] template"), "{}", r.stderr);
    assert!(!r.stdout.contains("WARNING"), "{}", r.stdout);
}

/// the micro core runs in its seatbelt, its only way out the session proxy's
/// core listener, which allows the provider's api-url host by itself: no
/// [toolbox] rule is needed for it (a local model needs none either)
#[test]
fn main_a_provider_host_needs_no_toolbox_rule() {
    let env = common::env_tcp();
    env.write_global_config(&env.default_global_config().replace("  { action = \"allow\", op = \"network\", host = \"127.0.0.1\", port = \"*\" },\n", ""));
    env.model.script(json!([{"text": "reached"}]));
    let r = run_input(&env, &[], "hi\n/quit\n");
    assert!(r.stdout.contains("reached"), "{}", r.stdout);
    assert!(!env.model.requests().is_empty(), "the request left the cage through the core listener");
}

/// a provider on a Unix socket is reached only by a build with the `unix-endpoint` feature, which the tests'
/// builds have and no shipped build does: without it the core's start is refused, naming why, and the model is
/// never asked. The refusing half runs only in a plain `cargo nextest run -p microharness --test cli_a`, with no
/// feature (docs/testing.md)
#[test]
fn main_a_provider_on_a_socket_is_reached_only_with_the_unix_endpoint_feature() {
    let env = common::env();
    env.model.script(json!([{"text": "reached"}]));
    let r = run_input(&env, &[], "hi\n/quit\n");
    if microharness_core::UNIX_ENDPOINT {
        assert!(r.stdout.contains("reached"), "{}{}", r.stdout, r.stderr);
        assert!(!env.model.requests().is_empty());
    } else {
        assert!(r.stdout.contains("names a Unix socket, which this build does not use"), "{}{}", r.stdout, r.stderr);
        assert!(env.model.requests().is_empty(), "the model was never asked");
    }
}

/// a `[harness] rules` deny shadows the derived allow: the core's request is
/// refused there, and the turn fails naming the list
#[test]
fn main_a_harness_rule_denies_the_provider_host() {
    let env = common::env_tcp();
    env.write("ms/.microspace/config.toml",
              "format = \"fx-microspace-config\"\nversion = 2\n[inference]\nallowed-providers = \"all\"\n\
               [harness]\nrules = [{ action = \"deny\", op = \"network\", host = \"127.0.0.1\", port = \"*\" }]\n");
    env.model.script(json!([{"text": "never"}]));
    let r = run_input(&env, &[], "hi\n/quit\n");
    assert!(r.stdout.contains("[harness] rules"), "{}", r.stdout);
    assert!(env.model.requests().is_empty(), "the request never left the cage");
}

#[test]
fn main_no_rules_warning() {
    let env = common::env();
    env.write_global_config(&with_rules(&env.default_global_config(), ""));
    let r = run_input(&env, &[], "/quit\n");
    assert!(r.stdout.contains("[WARNING: no [toolbox] rules configured in any config file"), "{}", r.stdout);
}

fn rule_env() -> common::TestEnv {
    let env = common::env();
    std::os::unix::fs::symlink(env.ms().join("tmp"), env.ms().join("link")).unwrap();
    std::fs::create_dir(env.ms().join("sub")).unwrap();
    env
}

fn global_rule_warning(rule: &str) -> String {
    let env = rule_env();
    env.write_global_config(&with_rules(&env.default_global_config(), &format!("{READ_ONLY_RULES}{rule},\n")));
    run_input(&env, &[], "/quit\n").stdout
}

fn microspace_rule_warning(rule: &str) -> String {
    let env = rule_env();
    env.write("ms/.microspace/config.toml", &format!("{}[inference]\nallowed-providers = \"all\"\n[toolbox]\nrules = [{rule}]\n", microprotocol_testkit::CONFIG_HEADER));
    run_input(&env, &[], "/quit\n").stdout
}

#[test]
fn main_symlink_warning() {
    let out = global_rule_warning(r#"{ action = "allow", op = "files-read", path = "$/link/" }"#);
    // a read allow at a link is left out unless its target is declared (S6)
    assert!(out.contains("rule for <ROOT>/ms/link/ is left out: it is a symlink"), "{out}");
}

#[test]
fn main_symlink_warning_microspace_source() {
    let out = microspace_rule_warning(r#"{ action = "allow", op = "files-read", path = "$/link/" }"#);
    assert!(out.contains("microspace read rule for <ROOT>/ms/link/ is left out: it is a symlink"), "{out}");
}

/// a declared read allow for the home folder holds `~/.ssh/`, which the shipped file denies: the start is refused, until it says `secret = "ok"`
#[test]
fn main_a_declared_folder_over_a_shipped_secret_refuses_the_start_until_flagged() {
    let said = |flag: &str| {
        let env = common::env();
        // (split_config adds a read allow for the test root, which holds all of it: that declaration says so too)
        std::fs::create_dir_all(env.home().join(".ssh")).unwrap();
        let rules = format!("{READ_ONLY_RULES}  {{ action = \"allow\", op = \"files-read\", path = \"~/\"{flag} }},\n");
        split_config(&env, &with_rules(&env.default_global_config(), &rules));
        let run = run_input(&env, &[], "/quit\n");
        format!("{}{}", run.stdout, run.stderr)
    };
    let out = said("");
    assert!(out.contains("reaches") && out.contains(".ssh") && out.contains("secret = \"ok\""), "{out}");
    let out = said(", secret = \"ok\"");
    assert!(!out.contains("reaches"), "{out}");
}

#[test]
fn main_dead_path_warning() {
    let out = global_rule_warning(r#"{ action = "allow", op = "files-read", path = "$/gone/" }"#);
    assert!(out.contains("[WARNING: path in toolbox rules does not exist: '<ROOT>/ms/gone/'"), "{out}");
}

#[test]
fn main_dead_path_warning_microspace_source() {
    let out = microspace_rule_warning(r#"{ action = "allow", op = "files-read", path = "$/gone/" }"#);
    assert!(out.contains("[WARNING: path in (microspace toolbox rule) toolbox rules does not exist"), "{out}");
}

#[test]
fn main_bare_dir_warning() {
    let out = global_rule_warning(r#"{ action = "allow", op = "files-write", path = "$/sub" }"#);
    assert!(out.contains("[WARNING: path in toolbox rules names a directory but has no trailing '/'"), "{out}");
    assert!(out.contains("'<ROOT>/ms/sub'"), "{out}");
}

#[test]
fn main_root_node_warning() {
    let out = global_rule_warning(r#"{ action = "allow", op = "files-read", path = "/" }"#);
    assert!(out.contains("[WARNING: path in toolbox rules is the root '/' --- it covers only the root directory node"), "{out}");
    assert!(out.contains("did you mean '*'? '/'"), "{out}");
}

#[test]
fn main_bare_dir_warning_microspace_source() {
    let out = microspace_rule_warning(r#"{ action = "allow", op = "files-write", path = "$/sub" }"#);
    assert!(out.contains("[WARNING: path in (microspace toolbox rule) toolbox rules names a directory"), "{out}");
}

#[test]
fn main_unknown_prompt_token_warning() {
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^prompt = .*$").unwrap()
        .replace(&env.default_global_config(), r#"prompt = "{TYPO} {ALSO-BAD} > ""#).into_owned();
    env.write_global_config(&config);
    let r = run_input(&env, &[], "/quit\n");
    assert!(r.stdout.contains("[WARNING: unknown token(s) in [agent] prompt"), "{}", r.stdout);
    assert!(r.stdout.contains("they will appear in the prompt verbatim: ALSO-BAD, TYPO]"), "{}", r.stdout); // sorted
}

#[test]
fn warn_unknown_tab_title_tokens_prints_the_verbatim_list() {
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^template = .*$").unwrap()
        .replace(&env.default_global_config(), r#"template = "{NOPE} {PROVIDER}""#).into_owned();
    env.write_global_config(&config);
    let r = run_input(&env, &[], "/quit\n");
    assert!(r.stdout.contains("unknown token(s) in [agent.tab-title] template, they will appear in the title verbatim: NOPE"),
            "{}", r.stdout);
    // the clean default is silent
    let clean = common::env();
    assert!(!run_input(&clean, &[], "/quit\n").stdout.contains("unknown token"));
}

/// a global config whose rules make the global safe-scripts/ (and the
/// microspace's dirs) writable, with a [toolbox.env] row clobbering MICA_TEST_K
fn noisy_config(env: &Env) {
    let global_safe = env.xdg_config().join("fx-agents/safe-scripts");
    std::fs::create_dir_all(&global_safe).unwrap();
    let rules = format!("{READ_ONLY_RULES}  {{ action = \"allow\", op = \"files-write\", path = \"{}/\" }},\n  \
                         {{ action = \"allow\", op = \"files-write\", path = \"$/\" }},\n",
                        global_safe.display());
    let config = with_rules(&env.default_global_config(), &rules).replace("[toolbox.env]\n", "[toolbox.env]\nMICA_TEST_K = \"x\"\n");
    env.write_global_config(&config);
}

#[test]
fn print_startup_warnings_emits_each_kind() {
    let env = common::env();
    noisy_config(&env);
    for subdir in ["safe-scripts", "unsafe-scripts"] {
        env.write(&format!("ms/.microspace/{subdir}/broken.py"), "not front matter");
    }
    let r = run_input_with(&env, env.command(BIN).env("MICA_TEST_K", "host"), "/quit\n");
    let out = &r.stdout;
    assert!(out.contains("[WARNING: config overrides environment variable: MICA_TEST_K='host']"), "{out}");
    assert!(out.contains("global curated-script directory"), "{out}");
    assert!(out.contains("sandbox escape")); // the safe/ wording
    assert!(out.contains("tampered unsafe-scripts/") && out.contains("still runs sandboxed")); // the unsafe/ wording
    assert!(out.contains("[WARNING: script tool skipped --- "), "{out}");
    assert!(out.contains("broken.py (microspace)"));
}

#[test]
fn main_microspace_override_warning_names_the_microspace() {
    let env = common::env();
    env.write("ms/.microspace/config.toml", &format!("{}[inference]\nallowed-providers = \"all\"\n[toolbox.env]\nMICA_TEST_K = \"x\"\n", microprotocol_testkit::CONFIG_HEADER));
    let r = run_input_with(&env, env.command(BIN).env("MICA_TEST_K", "host"), "/quit\n");
    assert!(r.stdout.contains("[WARNING: microspace config overrides environment variable: MICA_TEST_K='host']"), "{}", r.stdout);
}

#[test]
fn startup_warnings_stay_silent_when_clean() {
    if !python_and_siblings() {
        common::skipped("skipped: needs python3 and the sibling binaries");
        return;
    }
    let env = common::env_tcp(); // the proxy's own failed start is a warning, so this runs with it
    split_config(&env, &with_rules(&env.default_global_config(), READ_ONLY_RULES));
    let r = run_input_with(&env, &mut env.command(BIN), "/quit\n");
    assert!(!r.stdout.contains("WARNING"), "{}", r.stdout);
    assert_eq!(r.stdout.trim(), "Bye");
}

/// an install dir holding this agent and the real session proxy (both
/// hard-linked, the proxy when built) and a stand-in toolbox
fn install_dir(env: &Env, toolbox: Option<&str>) -> PathBuf {
    let dir = env.root.join("install");
    std::fs::create_dir_all(&dir).unwrap();
    let agent = dir.join("fx-microharness");
    if std::fs::hard_link(BIN, &agent).is_err() {
        std::fs::copy(BIN, &agent).unwrap();
    }
    let proxy = sibling("fx-microproxy");
    if proxy.is_file() && std::fs::hard_link(&proxy, dir.join("fx-microproxy")).is_err() {
        std::fs::copy(&proxy, dir.join("fx-microproxy")).unwrap();
    }
    if let Some(script) = toolbox {
        let path = dir.join("fx-microtoolbox");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    agent
}

#[test]
fn main_checks_only_that_the_toolbox_is_present() {
    // the toolbox ships from its own repository, on its own versions: a
    // different one, or none readable, is no warning
    for script in ["echo fx-microtoolbox 99.0.0", "exit 3"] {
        let env = common::env();
        split_config(&env, &env.default_global_config());
        let agent = install_dir(&env, Some(script));
        let r = run_input_with(&env, &mut env.command(&agent), "/quit\n");
        assert!(!r.stdout.contains("reinstall") && !r.stdout.contains("fx-microtoolbox is not installed"), "{}", r.stdout);
    }
}

#[test]
fn installed_siblings_raise_no_warning() {
    // the real siblings, built beside the binary: no missing-sibling warning
    if !have_siblings() {
        return;
    }
    let env = common::env();
    split_config(&env, &env.default_global_config());
    let r = run_input(&env, &[], "/quit\n");
    assert!(!r.stdout.contains("reinstall") && !r.stdout.contains("not installed"), "{}", r.stdout);
}

#[test]
fn main_refuses_a_start_when_the_toolbox_is_missing() {
    let env = common::env();
    let agent = install_dir(&env, None);
    // the shipped pattern rules need the toolbox, so the start fails closed (the model never asked: tools.rs)
    let r = run_input_with(&env, &mut env.command(&agent), "/quit\n");
    assert_ne!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(r.stderr.contains("fx-microtoolbox is not installed --- broken install"), "{}{}", r.stdout, r.stderr);
    // and --check calls it fatal (--check prints its report directly: it
    // exits before any front end pins, so it must not go through the robot)
    let r = env.run(&agent, &["--check"]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.contains("[FATAL: fx-microtoolbox is not installed beside fx-microharness]"), "{}", r.stdout);
}

#[test]
fn main_warns_of_an_unknown_key_and_check_lists_it() {
    let env = common::env();
    env.write("ms/.microspace/config.local.toml", &format!("{}[agent.context]\ncompact-at-token = 5\n", microprotocol_testkit::CONFIG_HEADER));
    let r = run_input(&env, &[], "/quit\n");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr); // a warning, never a refusal
    assert!(r.stdout.contains("[WARNING: unknown key in ") && r.stdout.contains("[agent.context] compact-at-token (did you mean `compact-at-tokens`?)"),
            "{}", r.stdout);
    let r = env.run(BIN, &["--check"]);
    assert!(r.stdout.contains("[agent.context] compact-at-token (did you mean `compact-at-tokens`?) --- nothing reads it"),
            "{}{}", r.stdout, r.stderr);
}

#[test]
fn main_starts_without_python_and_warns_once_only_when_a_py_script_exists() {
    // python-path has no search of PATH: the testkit's own Env sets none
    let env = Env::new_unix();
    common::isolate(&env);
    // no curated .py script to be hurt: nothing to say
    std::fs::remove_file(env.ms().join(".microspace/safe-scripts/greet.py")).unwrap();
    let r = run_input(&env, &[], "/quit\n");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(!format!("{}{}", r.stdout, r.stderr).contains("python-path"), "{}{}", r.stdout, r.stderr);
    // with one, a single notice names the key, the files and the uv command
    env.write("xdg/fx-agents/safe-scripts/greet.py", microprotocol_testkit::GREET_SCRIPT);
    let r = run_input(&env, &[], "/quit\n");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    let out = format!("{}{}", r.stdout, r.stderr);
    assert_eq!(out.matches("curated .py scripts will fail").count(), 1, "{out}");
    assert!(out.contains("python-path is not set") && out.contains("uv python find --managed-python")
            && out.contains("microspace.local.toml") && out.contains("config.local.toml"), "{out}");
    // --check lists it as a non-fatal finding; --safe-mode says the same
    let r = env.run(BIN, &["--check"]);
    assert!(format!("{}{}", r.stdout, r.stderr).contains("python-path is not set"), "{}{}", r.stdout, r.stderr);
    let r = run_input(&env, &["--safe-mode"], "/quit\n");
    assert!(format!("{}{}", r.stdout, r.stderr).contains("curated .py scripts will fail"), "{}{}", r.stdout, r.stderr);
}

#[test]
fn main_startup_refuses_a_script_name_collision() {
    // the per-tier collision is fatal at startup, as it is for --check
    let env = common::env();
    env.write("xdg/fx-agents/unsafe-scripts/read-file.py", microprotocol_testkit::GREET_SCRIPT);
    let r = run_input(&env, &[], "hi\n");
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("script name collision across tiers: 'read-file'"), "{}", r.stderr);
    assert!(env.model.requests().is_empty());
}

#[test]
fn sweep_empties_the_transfer_dir() {
    let env = common::env();
    let transfer = env.ms().join(".microspace/transfer");
    std::fs::create_dir_all(transfer.join("junk")).unwrap();
    std::fs::write(transfer.join("orphan.png"), b"png").unwrap();
    std::fs::write(transfer.join("junk/deep.bin"), b"bin").unwrap();
    std::fs::write(transfer.join(".gitignore"), "*\n!.gitignore\n").unwrap();
    std::os::unix::fs::symlink("/nowhere", transfer.join("dangling")).unwrap();
    run_input(&env, &[], "/quit\n");
    let left: Vec<String> = std::fs::read_dir(&transfer).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, vec![".gitignore"]);
}

#[test]
fn sweep_is_skipped_by_export_env() {
    // --export-env is not a real start: an unpromoted copy stays
    let env = common::env();
    env.write("ms/.microspace/transfer/orphan.png", "png");
    env.run(BIN, &["--export-env"]);
    assert!(env.ms().join(".microspace/transfer/orphan.png").exists());
}

// ---------------------------------------------------------------------------
// --check

#[test]
fn check_clean_setup_exits_zero() {
    if !python_and_siblings() {
        common::skipped("skipped: needs python3 and the sibling binaries");
        return;
    }
    let env = common::env();
    split_config(&env, &with_rules(&env.default_global_config(), READ_ONLY_RULES));
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    // between the model and the levels, only the installer's links (041502), the variables not passed (the test runner's own) and a blank line
    let head = r.stdout.split("Levels:\n").next().unwrap();
    assert!(head.starts_with("provider: fake\nmodel: fake-model\n"), "{}", r.stdout);
    assert!(head.lines().skip(2).all(|l| l.is_empty() || l.starts_with("env not passed to sandboxed children (") || l.starts_with("installer links: ")
                                         || l.starts_with("linked: ") || l.starts_with("not linked: ")), "{}", r.stdout);
    assert!(r.stdout.contains("\nPrompt:\n") && r.stdout.ends_with("\n--check: all clear\n"), "{}", r.stdout);
}

#[test]
fn check_reports_fatal_and_exits_one() {
    // the missing template and the missing key are reported, not raised; the
    // key is a degradation: the session starts without it
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^prompt = .*\n").unwrap().replace(&env.default_global_config(), "").into_owned();
    env.write_global_config(&config);
    env.write("xdg/fx-agents/secrets/credentials.toml", "");
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 1, "{}{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("[FATAL: no [agent] prompt"), "{}", r.stdout);
    assert!(r.stdout.contains("[WARNING: api key for provider 'fake': "), "{}", r.stdout);
}

#[test]
fn check_reports_the_tab_title_fatal() {
    let env = common::env();
    let config = regex::Regex::new(r"(?m)^\[agent\.tab-title\]\ntemplate = .*\n").unwrap()
        .replace(&env.default_global_config(), "").into_owned();
    env.write_global_config(&config);
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.contains("[FATAL: no [agent.tab-title] template"), "{}", r.stdout);
}

#[test]
fn check_reports_provider_resolution_failure() {
    // a broken [inference] provider is caught while the config loads (Rust
    // resolves it there): one error naming the cause, not a crash, with bad-config's code
    let env = common::env();
    env.write_global_config(&env.default_global_config().replace("provider = \"fake\"", "provider = \"p\""));
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 78, "{}{}", r.stdout, r.stderr);
    assert!(r.stderr.starts_with("error: ") && r.stderr.contains("'p'"), "{}", r.stderr);
    assert!(!r.stderr.contains("panicked"));
}

#[test]
fn check_reports_the_rules_path_and_override_warnings() {
    let env = rule_env();
    let rows = format!("{READ_ONLY_RULES}  {{ action = \"allow\", op = \"files-read\", path = \"$/link/\" }},\n  \
                        {{ action = \"allow\", op = \"files-read\", path = \"$/gone/\" }},\n  \
                        {{ action = \"allow\", op = \"files-read\", path = \"$/sub\" }},\n  \
                        {{ action = \"allow\", op = \"files-read\", path = \"/\" }},\n");
    let config = with_rules(&env.default_global_config(), &rows).replace("[toolbox.env]\n", "[toolbox.env]\nMICA_TEST_K = \"x\"\n");
    env.write_global_config(&config);
    let r = env.sh(BIN, "MICA_TEST_K=host $IMPL --check");
    // a read allow at a link (the shipped one here: no tier of the user's declares its target) is left out, with a warning
    for needle in ["the shipped read rule for <ROOT>/ms/link/ is left out", "missing path: '<ROOT>/ms/gone/'", "bare dir: '<ROOT>/ms/sub'",
                   "root node only (did you mean '*'?): '/'",
                   "overrides environment variable: MICA_TEST_K='host'"] {
        assert!(r.stdout.contains(needle), "{needle}: {}", r.stdout);
    }
    assert_eq!(r.code, if have_siblings() { 2 } else { 1 });
}

#[test]
fn check_reports_writable_script_dirs() {
    let env = common::env();
    noisy_config(&env);
    let r = env.run(BIN, &["--check"]);
    let global = env.norm(&env.xdg_config().join("fx-agents/safe-scripts").display().to_string());
    assert!(r.stdout.contains(&format!("global curated-script directory {global} is writable under the sandbox rules (a safe-scripts escape)")),
            "{}", r.stdout);
    assert!(r.stdout.contains("microspace curated-script directory <ROOT>/ms/.microspace/unsafe-scripts is writable \
                               under the sandbox rules (a tool-spoof risk)"), "{}", r.stdout);
}

#[test]
fn check_degradations_exit_two() {
    if !python_and_siblings() {
        common::skipped("skipped: needs python3 and the sibling binaries");
        return;
    }
    let env = common::env();
    env.write_global_config(&with_rules(&env.default_global_config(), ""));
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 2, "{}", r.stdout);
    // (and the testkit's hand-written tier 1 is the others: it isn't the shipped defaults, and sets no env-default)
    assert!(r.stdout.contains("no [toolbox] rules configured") && r.stdout.contains("0 fatal, 3 degradation"), "{}", r.stdout);
    assert!(r.stdout.contains("[toolbox] env-default is empty or missing"), "{}", r.stdout);
    assert!(r.stdout.contains("microspace.toml differs from the shipped defaults: move your changes into "), "{}", r.stdout);
}

#[test]
fn check_reports_skipped_scripts() {
    let env = common::env();
    env.write("ms/.microspace/unsafe-scripts/web-lookup.py", "# ---\n# description: [unclosed\n# ---\n");
    let r = env.run(BIN, &["--check"]);
    assert!(r.stdout.contains("web-lookup.py (microspace): "), "{}", r.stdout);
    assert_eq!(r.code, if have_siblings() { 2 } else { 1 });
}

#[test]
fn check_without_scripts_is_fatal() {
    // the shipped built-ins always load in the Rust port, so an empty unsafe
    // tier cannot happen; the other way the tier fails --- a collision --- is
    // the fatal here
    let env = common::env();
    env.write("xdg/fx-agents/unsafe-scripts/read-file.py", microprotocol_testkit::GREET_SCRIPT);
    let r = env.run(BIN, &["--check"]);
    assert_eq!(r.code, 1);
    assert!(r.stdout.contains("[FATAL: error: script name collision across tiers: 'read-file'"), "{}", r.stdout);
}

// ---------------------------------------------------------------------------
// the prompt loop: input handling

#[test]
fn main_shows_the_answers_message_untouched() {
    let env = common::env();
    env.model.script(json!([{"text": "hello!"}]));
    let r = run_input(&env, &[], "go\n/quit\n");
    assert_eq!(r.stdout.matches("hello!").count(), 1, "{}", r.stdout); // streamed once, never reprinted
}

#[test]
fn main_multi_line_input_ends_at_eof_line() {
    let env = common::env();
    run_input(&env, &[], ">> line one\nline two\nEOF\n/quit\n");
    assert_eq!(unsessioned(&last_message(&bodies(&env)[0])["content"]), json!(turn("line one\nline two")));
}

#[test]
fn main_multi_line_ctrl_d_submits_the_block() {
    // end of input inside a block ends the block; what it holds is sent
    let env = common::env();
    let r = run_input(&env, &[], ">> line one\nline two\n");
    assert_eq!(r.code, 0);
    assert_eq!(unsessioned(&last_message(&bodies(&env)[0])["content"]), json!(turn("line one\nline two")));
    assert!(r.stdout.contains("Bye"));
}

#[test]
fn main_multi_line_prefix_survives_stripping_and_empty_lines() {
    let env = common::env();
    run_input(&env, &[], "   >>  \nwith space\n\n   EOF   \n/quit\n");
    assert_eq!(unsessioned(&last_message(&bodies(&env)[0])["content"]), json!(turn("\nwith space\n")));
}

#[test]
fn main_bare_multi_line_marker_opens_empty_block() {
    for marker in [">>", "  >>  ", "> >"] {
        let env = common::env();
        run_input(&env, &[], &format!("{marker}\nbody\nEOF\n/quit\n"));
        assert_eq!(unsessioned(&last_message(&bodies(&env)[0])["content"]), json!(turn("\nbody")), "{marker}");
    }
}

#[test]
fn main_multi_line_slash_command_body() {
    // a slash command assembled from a block works: '>>/quit' + EOF quits
    let env = common::env();
    let r = run_input(&env, &[], "   >>/quit\nEOF\nnever sent\n");
    assert_eq!(r.code, 0);
    assert!(r.stdout.contains("Bye"));
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_empty_input_is_ignored() {
    let env = common::env();
    run_input(&env, &[], "\n   \n/quit\n");
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_unknown_slash_command_errors_and_continues() {
    let env = common::env();
    env.model.script(json!([{"text": "ok"}]));
    let r = run_input(&env, &[], "/frobnicate\nstill here\n/quit\n");
    assert!(r.stdout.contains("unknown command '/frobnicate'"), "{}", r.stdout);
    assert_eq!(env.model.requests().len(), 1); // the loop went on
}

#[test]
fn main_slash_command_never_sent() {
    let env = common::env();
    env.model.script(json!([{"text": "ok"}]));
    run_input(&env, &[], "/frobnicate\nreal prompt\n/quit\n");
    let sent = user_contents(&bodies(&env)[0]);
    assert!(!sent.contains(&"/frobnicate".to_string()) && sent.contains(&"real prompt".to_string()));
}

// ---------------------------------------------------------------------------
// the prompt loop: tool calls (the terminal-only reads live in fx-microscope's
// tests/terminal.rs now)

// ---------------------------------------------------------------------------
// the prompt loop: tool calls

#[test]
fn main_tool_call_round_trip() {
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "t1", "name": "read-file", "args": {"path": "x.txt"}}]}, {"text": "hello!"}]));
    run_input(&env, &[], "read it\n/exit\n");
    let b = bodies(&env);
    assert_eq!(b.len(), 2);
    let result = last_message(&b[1]);
    assert_eq!((result["role"].as_str(), result["tool_call_id"].as_str()), (Some("tool"), Some("t1")));
    assert!(result["content"].as_str().is_some_and(|c| !c.is_empty()));
    assert!(env.log_events().contains(&"tool-call".to_string()));
}

#[test]
fn main_dispatches_all_tools() {
    // every tool name reaches its dispatcher and comes back as one result per
    // call, in order; under -c without a terminal each approval is declined
    // (so nothing runs unsandboxed here), and ask-human reads its reply
    let env = common::env();
    let calls = json!([
        {"id": "1", "name": "write-file", "args": {"path": "a", "content": "b"}},
        {"id": "2", "name": "edit-file", "args": {"path": "a", "old_string": "o", "new_string": "n"}},
        {"id": "3", "name": "run-shell", "args": {"command": "ls"}},
        {"id": "4", "name": "run-shell", "args": {"command": "ls", "unsandboxed": true}},
        {"id": "5", "name": "ask-human", "args": {"request": "why"}},
        {"id": "6", "name": "web-search", "args": {"query": "q", "num": 7}},
        {"id": "7", "name": "read-file", "args": {"path": "/etc/hosts", "unsandboxed": true}},
        {"id": "8", "name": "write-file", "args": {"path": "/etc/motd", "content": "x", "unsandboxed": true}},
        {"id": "9", "name": "edit-file", "args": {"path": "/c", "old_string": "o", "new_string": "n", "unsandboxed": true}},
        {"id": "10", "name": "fetch-url", "args": {"url": "https://x.test/", "unsandboxed": true}},
        {"id": "11", "name": "web-search", "args": {"query": "q", "unsandboxed": true}},
        {"id": "12", "name": "run-safe-script", "args": {"name": "check-code"}},
        {"id": "13", "name": "run-unsafe-script", "args": {"name": "test-sandboxed"}},
        {"id": "14", "name": "run-unsafe-script", "args": {"name": "greet", "stdin": "|a|b|"}},
        {"id": "15", "name": "run-unsafe-script", "args": {"name": "test-unsandboxed", "unsandboxed": true}},
        {"id": "16", "name": "run-safe-script", "args": {"name": "commit-tag-push", "version": "1.17.1", "message": "m"}},
        {"id": "17", "name": "run-unsafe-script", "args": {"name": "greet", "version": "2", "unsandboxed": true}},
    ]);
    env.model.script(json!([{"tools": calls}, {"text": "ok"}]));
    let r = run_input(&env, &[], "go\nbecause\nEOF\n");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    let b = bodies(&env);
    assert_eq!(b.len(), 2, "{}{}", r.stdout, r.stderr);
    let results: Vec<Value> = b[1]["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").cloned().collect();
    let ids: Vec<&str> = results.iter().map(|m| m["tool_call_id"].as_str().unwrap()).collect();
    assert_eq!(ids, (1..=17).map(|i| i.to_string()).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(results[4]["content"], "because"); // ask-human
    assert!(r.stdout.matches("[approval declined --- no terminal to ask on").count() >= 5, "{}", r.stdout);
}

#[test]
fn main_tools_get_the_conversation_and_a_switch_moves_them() {
    // MICA_AGENT is the agent's directory name, and MICA_CONVERSATION (the old name) the same; with no container
    // a /switch-agent re-executes onto b (the typed lines carry over), so the next turn's tools name it
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    // an agent seeded under its stamp is named `<stamp>-<folder>`, the folder being the stamp with the `+` as a `-`
    let named = |stamp: &str| format!("{stamp}-{}", stamp.replace('+', "-"));
    let b = STAMP_B.to_string();
    convo(&env, &b, json!([]));
    let echo = json!({"command": "echo \"conversation=$MICA_CONVERSATION agent=$MICA_AGENT tmp=$MICA_AGENT_TMP old-tmp=$MICA_CONVERSATION_TMP\""});
    env.model.script(json!([{"tools": [{"id": "1", "name": "run-shell", "args": echo}]}, {"text": "ok"},
                            {"tools": [{"id": "2", "name": "run-shell", "args": echo}]}, {"text": "ok"}]));
    let r = run_input(&env, &[STAMP_A], &format!("go\n/switch-agent {b}\ngo again\n/quit\n"));
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    let sent = bodies(&env);
    assert_eq!(sent.len(), 4, "{}", r.stdout);
    let result = |body: &Value| body["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
    // a whole line: the result trims stdout's end, and stderr may follow it
    let names = |body: &Value, name: &str| result(body).lines().any(|line| {
        let tmp = line.split(" tmp=").nth(1).unwrap_or("");
        let (new_tmp, old_tmp) = tmp.split_once(" old-tmp=").unwrap_or(("", "x"));
        line.starts_with(&format!("conversation={name} agent={name} tmp=")) && !new_tmp.is_empty() && new_tmp == old_tmp
    });
    assert!(names(&sent[1], &named(STAMP_A)), "{:?}", result(&sent[1]));
    assert!(names(&sent[3], &named(&b)), "{:?}", result(&sent[3]));
}

#[test]
fn main_dispatches_fetch_url() {
    // format/offset/limit reach the fetch; the unsandboxed call (approved
    // here) runs on Linux, where the seatbelt sandbox does not
    let lines: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    let site = microprotocol_testkit::StaticServer::start(vec![("/page", "text/plain", lines)]);
    let env = common::env();
    let url = format!("{}/page", site.base());
    env.model.script(json!([{"tools": [{"id": "1", "name": "fetch-url",
                                        "args": {"url": url, "format": "raw", "offset": 5, "limit": 10, "unsandboxed": true}}]},
                            {"text": "ok"}]));
    let mut robot = Robot::spawn_with(&env, microprotocol_testkit::core_bin().as_path(), &[], &["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]);
    // the approval is a human's answer over the wire now: the robot types it
    robot.send("go\ny\n");
    robot.wait_for(&url);
    let (code, drawn, _err) = robot.finish();
    assert_eq!(code, 0, "{drawn}");
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.contains("line 5\n") && content.contains("line 14\n"), "{content}");
    assert!(!content.contains("line 4\n") && !content.contains("line 15\n"), "{content}");
    assert_eq!(site.hits.lock().unwrap().as_slice(), ["/page"]);
}

#[test]
fn main_unknown_tool_name() {
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "1", "name": "mind-meld", "args": {}}]}, {"text": "ok"}]));
    run_input(&env, &[], "go\n/q\n");
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.starts_with("error: no script tool named 'mind-meld'"), "{content}");
}

#[test]
fn main_malformed_tool_arguments_become_tool_error() {
    // a finished stream whose arguments are not a JSON object: the reply is born
    // wire-valid (arguments "{}"), the call runs as
    // a no-argument call and its result is data --- never a session-killing
    // crash, and never a 400 on the next request.
    for bad in ["{not json", "null", "[]", "42"] {
        let env = common::env();
        let srv = Scripted::start(vec![oa_calls(&[("t9", "read-file", bad)], Some("tool_calls")), oa_text("ok")]);
        srv.wire(&env);
        let r = run_input(&env, &[], "go\n/q\n");
        assert_eq!(r.code, 0, "{bad}: {}", r.stderr);
        let b = srv.bodies();
        assert_eq!(b.len(), 2, "{bad}");
        assert_eq!(b[1]["messages"][2]["tool_calls"][0]["function"]["arguments"], "{}", "{bad}");
        let result = last_message(&b[1]);
        assert_eq!((result["role"].as_str(), result["tool_call_id"].as_str()), (Some("tool"), Some("t9")), "{bad}");
        assert!(r.stdout.contains("Bye"));
    }
}

#[test]
fn main_junk_numeric_arguments_become_tool_error() {
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "t10", "name": "read-file", "args": {"path": "x.txt", "offset": "abc"}}]}, {"text": "ok"}]));
    run_input(&env, &[], "go\n/q\n");
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.starts_with("error: bad argument"), "{content}");
}

#[test]
fn main_tool_keyboard_interrupt() {
    // ^C during a tool run becomes that tool's result; the loop continues
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "s1", "name": "run-shell", "args": {"command": "sleep 30", "unsandboxed": true}}]},
                            {"text": "carried on"}]));
    let mut live = Live::spawn(&env, &[]);
    live.send("go\ny\n");
    live.drive_until("the request", || env.model.requests().len() == 1);
    live.wait_for("sleep 30");
    std::thread::sleep(Duration::from_millis(700));
    live.interrupt();
    live.wait_for("carried on");
    let (code, out) = live.finish();
    assert_eq!(code, 0, "{out}");
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.contains("130") || content.contains("CTRL-C") || content.contains("interrupt"), "{content}");
}

#[test]
fn run_script_tool_main_loop_end_to_end() {
    if !microprotocol_testkit::have("python3") {
        common::skipped("skipped: no python3");
        return;
    }
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "1", "name": "greet", "args": {"who": "alice"}}]}, {"text": "done"}]));
    run_input(&env, &[], "go\n/q\n");
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.contains("hello, alice"), "{content}");
}

#[test]
fn repl_registers_the_runner_and_bye_clears_it() {
    // the slash tools' hook is live inside the REPL; its approval is a
    // human's answer over the wire now: the robot types it
    let env = common::env();
    env.model.script(json!([{"tools": [{"id": "1", "name": "version", "args": {}}]}, {"text": "ok"}]));
    let mut live = Live::spawn(&env, &[]);
    live.send("go\ny\n");
    // the version text goes to the model as the tool result, not to the
    // screen (the slash_cmd golden pins that); the turn's end is the signal
    live.wait_for("Bye");
    let (code, out) = live.finish();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Bye"));
    let content = last_message(&bodies(&env)[1])["content"].as_str().unwrap().to_string();
    assert!(content.contains(&format!("fx-microharness v{VERSION}")), "{content}");
}

// ---------------------------------------------------------------------------
// the prompt loop: failed requests

#[test]
fn main_api_error_recovers() {
    let env = common::env();
    env.model.script(json!([{"status": 500}]));
    let r = run_input(&env, &[], "explode\n/q\n");
    assert_eq!(r.code, 0);
    assert!(r.stdout.contains("[api error: 500"), "{}", r.stdout);
    assert!(r.stdout.contains("Bye"));
}

#[test]
fn main_bare_enter_retries_after_an_api_error() {
    let env = common::env();
    env.model.script(json!([{"status": 500}, {"text": "hello!"}]));
    let r = run_input(&env, &[], "hello\n\n/q\n");
    assert!(r.stdout.contains("press Enter to retry"), "{}", r.stdout);
    let sent: Vec<Vec<String>> = bodies(&env).iter().map(user_contents).collect();
    assert_eq!(sent, vec![vec!["hello".to_string()], vec!["hello".to_string()]]); // no second user message
}

#[test]
fn main_api_error_mid_run_keeps_the_run_and_enter_continues() {
    let env = common::env();
    let read = json!({"tools": [{"id": "t1", "name": "read-file", "args": {"path": "x.txt"}}]});
    env.model.script(json!([read, read, {"status": 500}, {"text": "hello!"}]));
    let r = run_input(&env, &[], "go\n\n/quit\n");
    assert!(r.stdout.contains("the run so far is kept; press Enter to continue it"), "{}", r.stdout);
    let b = bodies(&env);
    assert_eq!(b.len(), 4);
    assert_eq!(b[3]["messages"], b[2]["messages"]); // the resend is the whole run, as it stood
    assert_eq!(roles(&b[3]), ["system", "user", "assistant", "tool", "assistant", "tool"]);
}

#[test]
fn main_keyboard_interrupt_on_send() {
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "too late"}]));
    let mut live = Live::spawn(&env, &[]);
    live.send("hi\n");
    live.drive_until("the request", || env.model.requests().len() == 1);
    std::thread::sleep(Duration::from_millis(200));
    live.interrupt();
    live.wait_for(r"\[interrupted\]");
    live.send("/q\n");
    let (code, out) = live.finish();
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Bye"));
}

#[test]
fn main_no_content_response() {
    let env = common::env();
    let srv = Scripted::start(vec![oa(&[], true)]);
    srv.wire(&env);
    let r = run_input(&env, &[], "say something\n/quit\n");
    assert!(r.stdout.contains("[the model produced no content: no content]"), "{}", r.stdout);
}

fn oa_refusal() -> Reply {
    oa(&[json!({"choices": [{"delta": {}, "finish_reason": "refusal"}]})], true)
}

#[test]
fn main_refusal_not_saved() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_refusal(), oa_text("hello!"), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "go on\nand again\n/quit\n");
    assert!(r.stdout.contains("[the model produced no content: refusal]"), "{}", r.stdout);
    let b = srv.bodies();
    assert_eq!(b.len(), 2); // refusal + retry
    assert_eq!(roles(&b[1]), ["system", "user"]); // the un-saved user turn is gone
    // the session line went with the retracted message, so this one carries it
    let again = last_message(&b[1])["content"].clone();
    assert_eq!(unsessioned(&again), turn("and again"));
    let saved = env.conversations();
    let users = of_kind(&saved[0], "user");
    let last = users.iter().rfind(|e| e["text"] == "and again").expect("the second message");
    assert!(last["context"].as_str().unwrap().contains("[session: fx-microharness v"), "{last}");
}

#[test]
fn main_refusal_mid_tool_loop_keeps_the_run() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_read_x(), oa_refusal(), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "go on\nand again\n/quit\n");
    assert!(r.stdout.contains("[the model produced no content: refusal --- the run so far is kept; press Enter to continue it]"),
            "{}", r.stdout);
    let retry = &srv.bodies()[2];
    assert_eq!(roles(retry), ["system", "user", "assistant", "tool", "user"]);
    assert_eq!(unsessioned(&retry["messages"][1]["content"]), turn("go on"));
    assert_eq!(unsessioned(&last_message(retry)["content"]), turn("and again"));
}

#[test]
fn main_truncated_tool_call_mid_run_keeps_the_run() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_read_x(), oa_calls(&[("t2", "run-shell", r#"{"command": "ls -"#)], Some("length")), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "go on\n\n/quit\n");
    assert!(r.stdout.contains("cut off mid-tool-call (length) --- not saved --- the run so far is kept; press Enter to continue it"),
            "{}", r.stdout);
    assert_eq!(roles(&srv.bodies()[2]), ["system", "user", "assistant", "tool"]);
}

fn an_tool_call(id: &str, name: &str, partial: &str) -> [(&'static str, Value); 2] {
    [("content_block_start", json!({"type": "content_block_start", "index": 0,
                                    "content_block": {"type": "tool_use", "id": id, "name": name}})),
     ("content_block_delta", json!({"type": "content_block_delta", "index": 0,
                                    "delta": {"type": "input_json_delta", "partial_json": partial}}))]
}

#[test]
fn main_truncated_tool_call_turn_is_not_saved() {
    for stop_reason in ["max_tokens", "length"] {
        let env = common::env();
        let truncated = if stop_reason == "max_tokens" {
            let [a, b] = an_tool_call("t1", "run-shell", r#"{"command": "ls -"}"#);
            an(&[an_start(), a, b, an_stop("max_tokens", None)])
        } else {
            oa_calls(&[("t1", "run-shell", r#"{"command": "ls -"}"#)], Some("length"))
        };
        let srv = Scripted::start(vec![truncated, oa_text("hello!"), oa_text("hello!")]);
        srv.wire(&env);
        let args: &[&str] = if stop_reason == "max_tokens" { &["-p", "fake-anthropic"] } else { &[] };
        let r = run_input(&env, args, "go on\nand again\n/quit\n");
        assert!(r.stdout.contains(&format!("cut off mid-tool-call ({stop_reason})")), "{}", r.stdout);
        let b = srv.bodies();
        assert_eq!(b.len(), 2, "{stop_reason}"); // the truncated turn was not sent back
        assert_eq!(user_contents(&b[1]), ["and again"]); // rolled back to the fresh user turn
    }
}

#[test]
fn main_truncated_arguments_stream_is_dropped_before_tools_run() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_calls(&[("t1", "run-shell", r#"{"command": "ls", "timeout": "#)], None), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "go on\n/quit\n");
    assert!(r.stdout.contains("cut off mid-tool-call (stream-truncated)"), "{}", r.stdout);
    assert!(!env.log_events().contains(&"tool-call".to_string())); // the malformed call never ran
    assert_eq!(srv.bodies().len(), 1); // nothing malformed was sent back
}

#[test]
fn main_saved_malformed_arguments_are_repaired_before_the_next_turn() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_calls(&[("t1", "run-shell", r#"{"command": "ls", "timeout": "#)], Some("tool_calls")),
                                   oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "go\n/quit\n");
    let b = srv.bodies();
    // the resent call carries {} (never the raw truncated JSON), still paired with its result
    assert_eq!(b[1]["messages"][2]["tool_calls"][0]["function"]["arguments"], "{}");
    assert_eq!(b[1]["messages"][3]["tool_call_id"], "t1");
    let saved = env.conversations();
    assert_eq!(of_kind(&saved[0], "tool_call")[0]["arguments"], json!({})); // and on disk
    assert!(!r.stdout.contains("malformed tool-call arguments"), "{}", r.stdout); // repair is silent
}

#[test]
fn main_stream_truncated_keeps_the_user_turn() {
    let env = common::env();
    let srv = Scripted::start(vec![oa(&[], false), oa_text("hello!"), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "look at the transcript\ncontinue\n/quit\n");
    assert!(r.stdout.contains("cut off mid-stream"), "{}", r.stdout);
    assert!(!r.stdout.contains("produced no content"));
    let b = srv.bodies();
    assert_eq!(b.len(), 2);
    assert_eq!(user_contents(&b[1]), ["look at the transcript", "continue"]); // the kept prompt rides along
}

#[test]
fn main_stream_truncation_is_persisted() {
    let env = common::env();
    let srv = Scripted::start(vec![oa(&[], false)]);
    srv.wire(&env);
    run_input(&env, &[], "look at the transcript\n/quit\n");
    let saved = env.conversations();
    let last = saved[0].as_array().unwrap().iter().rfind(|e| e["kind"] != "notice").unwrap();
    assert_eq!((&last["kind"], &unsessioned(&last["text"])), (&json!("user"), &json!(turn("look at the transcript"))));
}

#[test]
fn main_bare_enter_retries_a_kept_message() {
    let env = common::env();
    let srv = Scripted::start(vec![oa(&[], false), oa_text("hello!")]);
    srv.wire(&env);
    let r = run_input(&env, &[], "look at the transcript\n\n\n/quit\n");
    assert!(r.stdout.contains("press Enter to retry"), "{}", r.stdout);
    let b = srv.bodies();
    assert_eq!(b.len(), 2); // the retry; the second Enter (nothing pending) sends nothing
    assert_eq!(user_contents(&b[1]), ["look at the transcript"]);
}

fn an_error(kind: &str) -> (&'static str, Value) {
    ("error", json!({"type": "error", "error": {"type": kind, "message": "Overloaded"}}))
}

#[test]
fn main_api_error_event_keeps_the_message() {
    let env = common::env();
    let srv = Scripted::start(vec![an(&[an_start(), an_error("overloaded_error")]), an_text("recovered")]);
    srv.wire(&env);
    let r = run_input(&env, &["-p", "fake-anthropic"], "go\n\n/quit\n");
    assert!(r.stdout.contains("interrupted by an API error (overloaded_error)"), "{}", r.stdout);
    assert!(!r.stdout.contains("produced no content"));
    assert_eq!(user_contents(&srv.bodies()[1]), ["go"]);
}

#[test]
fn main_partial_answer_cut_by_an_error_is_not_saved() {
    let env = common::env();
    let partial = an(&[an_start(),
                       ("content_block_delta", json!({"type": "content_block_delta", "index": 0,
                                                      "delta": {"type": "text_delta", "text": "half an ans"}})),
                       an_error("overloaded_error")]);
    let srv = Scripted::start(vec![partial, an_text("recovered")]);
    srv.wire(&env);
    let r = run_input(&env, &["-p", "fake-anthropic"], "go\n\n/quit\n");
    assert!(r.stdout.contains("half an ans"));
    assert!(srv.bodies()[1]["messages"].as_array().unwrap().iter().all(|m| m["role"] != "assistant"));
}

#[test]
fn main_refusal_prints_its_details() {
    let env = common::env();
    let details = json!({"type": "refusal", "category": "cyber", "explanation": "flagged"});
    let srv = Scripted::start(vec![an(&[an_start(), an_stop("refusal", Some(details))])]);
    srv.wire(&env);
    let r = run_input(&env, &["-p", "fake-anthropic"], "go\n/quit\n");
    assert!(r.stdout.contains("[the model produced no content: refusal (category: cyber; explanation: flagged)]"), "{}", r.stdout);
    assert!(env.log_events().contains(&"refusal".to_string()));
}

#[test]
fn main_refusal_rollback_is_persisted() {
    let env = common::env();
    let srv = Scripted::start(vec![oa_refusal(), oa_text("hello!"), oa_text("hello!")]);
    srv.wire(&env);
    run_input(&env, &[], "go on\nand again\n/quit\n");
    let saved = env.conversations();
    // the refused message is retracted on disk: kept in the file, marked as taken back
    let users = of_kind(&saved[0], "user");
    let go_on = users.iter().find(|e| unsessioned(&e["text"]) == turn("go on")).expect("the refused message");
    assert!(of_kind(&saved[0], "retract").iter().any(|r| r["of"] == go_on["seq"]), "{saved:?}");
    assert!(users.iter().any(|e| unsessioned(&e["text"]) == turn("and again")));
}

// ---------------------------------------------------------------------------
// $ / $$ shell escapes and -c one-shot runs

#[test]
fn main_dollar_runs_the_shell_and_never_reaches_the_model() {
    let env = common::env();
    let r = run_input(&env, &[], "$echo ran ls /\n$exit 7\n$\n/quit\n");
    assert!(r.stdout.contains("ran ls /") && r.stdout.contains("[exit code 7]") && r.stdout.contains("[usage: $command"),
            "{}", r.stdout);
    assert!(env.model.requests().is_empty());
    assert!(env.log_events().contains(&"shell-escape".to_string()));
}

#[test]
fn main_double_dollar_adds_a_transcript_that_rides_with_the_next_message() {
    let env = common::env();
    env.model.script(json!([{"text": "a listing"}]));
    let r = run_input(&env, &[], "$$ echo file.txt\nwhat is this?\n/quit\n");
    assert!(r.stdout.contains("[added to the agent's conversation --- it goes with your next message; press Enter to send it alone]"),
            "{}", r.stdout);
    let b = bodies(&env);
    let contents: Vec<Value> = b[0]["messages"].as_array().unwrap()[1..].iter().map(|m| m["content"].clone()).collect();
    assert_eq!(contents.iter().map(unsessioned).collect::<Vec<_>>(), [json!("$ echo file.txt\nfile.txt"), json!(turn("what is this?"))]);
}

#[test]
fn main_double_dollar_then_bare_enter_sends_it_alone() {
    let env = common::env();
    env.model.script(json!([{"text": "seen"}]));
    run_input(&env, &[], "$$echo file.txt\n\n/quit\n");
    assert_eq!(last_message(&bodies(&env)[0]), json!({"role": "user", "content": "$ echo file.txt\nfile.txt"}));
}

#[test]
fn main_double_dollar_failure_names_the_exit_code() {
    let env = common::env();
    let r = run_input(&env, &[], "$$exit 2\n$$\n/quit\n");
    assert!(r.stdout.contains("[added to the agent's conversation (exit code 2)") && r.stdout.contains("[usage: $command"), "{}", r.stdout);
}

#[test]
fn main_bare_double_dollar_shows_the_usage_and_files_nothing() {
    let env = common::env();
    let r = run_input(&env, &[], "$$\n/quit\n");
    assert!(r.stdout.contains("[usage: $command") && !r.stdout.contains("[added to the agent's conversation"), "{}", r.stdout);
    let filed = env.conversations().into_iter().flat_map(|c| c.as_array().cloned().unwrap_or_default())
        .any(|e| e["kind"] == "user" || e["kind"] == "shell");
    assert!(!filed, "a bare $$ adds no transcript");
}

#[test]
fn main_command_flag_runs_one_turn_and_exits() {
    // the client's -c: one whole turn on the wire, then the session ends. The
    // approval gate is answered EOF by the one-shot client and declines
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "read-file", "args": {"path": "x.txt"}},
                   {"id": "t2", "name": "run-shell", "args": {"command": "echo hi", "unsandboxed": true}}]},
        {"text": "fine"},
    ]));
    let r = microprotocol_testkit::run_one_shot(&env, &[], "hello, how are you");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    let b = bodies(&env);
    assert_eq!(unsessioned(&last_message(&b[0])["content"]), json!(turn("hello, how are you")));
    assert_eq!(b.len(), 2); // the whole run, tool calls included
    assert!(r.stdout.contains("fine"), "{}", r.stdout);
    assert!(r.stdout.contains("[approval declined"), "{}", r.stdout);
    assert!(env.log_events().iter().any(|e| e == "human-input"));
}

/// the gate says where an unsandboxed call's network goes: through the session proxy, which a sandboxed run
/// has not
#[test]
fn main_the_gate_says_where_an_unsandboxed_calls_network_goes() {
    let env = common::env_tcp();
    env.model.script(json!([
        {"tools": [{"id": "t2", "name": "run-shell", "args": {"command": "echo hi", "unsandboxed": true}}]},
        {"text": "fine"},
    ]));
    let r = microprotocol_testkit::run_one_shot(&env, &[], "hello, how are you");
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(r.stdout.contains("[network: through the session proxy --- visible in its reports, not restricted]"), "{}", r.stdout);
}

#[test]
fn main_command_flag_exit_code_reflects_the_turn() {
    // an error event ends the turn failed: the client maps it to exit 1
    let env = common::env();
    let srv = Scripted::start(vec![an(&[an_start(), an_error("overloaded_error")])]);
    srv.wire(&env);
    assert_eq!(microprotocol_testkit::run_one_shot(&env, &[], "go").code, 1);
    // an interrupt cuts the request; the core prints [interrupted] and lives
    // on (the client maps the interrupted turn to exit 130, microscope-side)
    let env = common::env();
    env.model.script(json!([{"sleep": 30, "text": "too late"}, {"text": "pong"}]));
    let mut live = Live::spawn(&env, &[]);
    live.send("go");
    live.drive_until("the request", || env.model.requests().len() == 1);
    std::thread::sleep(Duration::from_millis(200));
    live.interrupt();
    assert!(live.wait_for(r"\[interrupted\]").contains("[interrupted]"));
    live.send("again");
    assert!(live.wait_for("pong").contains("pong"));
    let (code, _) = live.finish();
    assert_eq!(code, 0);
}

#[test]
fn main_command_flag_takes_slash_and_shell_lines() {
    // the client's -c over the wire: /version's text is a Notice event, the
    // `$` escape crosses the shell gate and the client runs it
    let env = common::env();
    let r = microprotocol_testkit::run_one_shot(&env, &[], "/version");
    assert!(r.stdout.contains(&format!("fx-microharness v{VERSION}")), "{}", r.stdout);
    assert_eq!(r.code, 0);
    let r = microprotocol_testkit::run_one_shot(&env, &[], "$exit 7");
    assert_eq!(r.code, 0, "the shell escape is not a turn: no exit-code mapping");
    let r = microprotocol_testkit::run_one_shot(&env, &[], "/quit");
    assert_eq!(r.code, 0);
    assert!(env.model.requests().is_empty());
}

#[test]
fn main_command_flag_double_dollar_waits_for_a_resume() {
    // the $$ notice rides the wire (the core's own wording: it goes with the
    // next message; the client's -c ends the session instead)
    let env = common::env();
    let r = microprotocol_testkit::run_one_shot(&env, &[], "$$echo hi");
    assert!(r.stdout.contains("it goes with your next message; press Enter to send it alone]"), "{}", r.stdout);
    assert!(r.stdout.contains("hi"), "{}", r.stdout);
    assert!(env.model.requests().is_empty());
}

// ===========================================================================
// test_init.py

fn init_env() -> (common::TestEnv, PathBuf) {
    let env = common::env();
    let home = env.root.join("fresh");
    std::fs::create_dir(&home).unwrap();
    (env, home)
}

/// `--init ARGS` with HOME=home, run from `cwd` (no XDG override, no config)
fn init(env: &Env, home: &Path, cwd: &Path, args: &[&str]) -> Run {
    let out = Command::new(BIN).arg("--init").args(args).current_dir(cwd).env("HOME", home)
        .env_remove("XDG_CONFIG_HOME").env_remove("XDG_STATE_HOME").env_remove("XDG_CACHE_HOME").stdin(Stdio::null()).output().unwrap();
    Run { code: out.status.code().unwrap_or(-1), stdout: env.norm(&String::from_utf8_lossy(&out.stdout)),
          stderr: env.norm(&String::from_utf8_lossy(&out.stderr)) }
}

#[test]
fn init_user_creates_the_global_dotdir() {
    let (env, home) = init_env();
    let r = init(&env, &home, &env.root, &["user"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let dotdir = home.join(".config/fx-agents");
    assert!(std::fs::read_to_string(dotdir.join("AGENTS.md")).unwrap().starts_with("# User-level instructions"));
    // tier 1 is the shipped defaults, with their header; tier 2 the user's, commented out but for its header
    let defaults = std::fs::read_to_string(dotdir.join("microspace.toml")).unwrap();
    assert!(defaults.starts_with("# fx-microharness ") && defaults.contains(" shipped defaults, sha256 "), "{defaults}");
    assert!(defaults.contains("provider = ") && defaults.contains("\nversion = 2\n"));
    let local = std::fs::read_to_string(dotdir.join("microspace.local.toml")).unwrap();
    assert!(local.lines().all(|l| l.is_empty() || l.starts_with('#') || l.starts_with("format ") || l.starts_with("version ")),
            "{local}");
    assert!(local.contains("format  = \"fx-microspace-config\"\nversion = 2\n"), "{local}");
    // the system prompt, with its own header
    let prompt = std::fs::read_to_string(dotdir.join("SYSTEM-PROMPT.md")).unwrap();
    assert!(prompt.starts_with("<!-- fx-microharness ") && prompt.contains(" shipped system prompt, sha256 "), "{prompt}");
    for subdir in ["transfer", "agents", "safe-scripts", "unsafe-scripts", "secrets", "rules", "skills"] {
        assert!(dotdir.join(subdir).is_dir(), "{subdir}");
    }
    assert_eq!(std::fs::read_to_string(dotdir.join("transfer/.gitignore")).unwrap(), "*\n!.gitignore\n");
    // a microspace's repo ignores are a microspace's: the user level gets none
    assert!(!dotdir.join(".gitignore").exists() && !dotdir.join("agents/.gitignore").exists());
    assert!(r.stdout.contains("created user config: <ROOT>/fresh/.config/fx-agents"), "{}", r.stdout);
    assert!(r.stdout.contains("api-key")); // the fresh-user hint names the next step
}

// 222751: --init --force wrote through a linked AGENTS.md and wiped the file it led to (fx-microskills' shipped one)
#[test]
fn init_force_never_writes_through_a_link() {
    let (env, home) = init_env();
    let dotdir = home.join(".config/fx-agents");
    std::fs::create_dir_all(&dotdir).unwrap();
    let shipped = env.root.join("shipped-agents.md");
    std::fs::write(&shipped, "the shipped file\n").unwrap();
    std::os::unix::fs::symlink(&shipped, dotdir.join("AGENTS.md")).unwrap();
    // a dangling link counts as a link too
    std::os::unix::fs::symlink(env.root.join("nowhere.toml"), dotdir.join("microspace.toml")).unwrap();
    let r = init(&env, &home, &env.root, &["user", "--force"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(std::fs::read_to_string(&shipped).unwrap(), "the shipped file\n", "the link's target was written");
    assert!(!env.root.join("nowhere.toml").exists(), "a dangling link's target was created");
    assert!(r.stdout.contains("skipped AGENTS.md") && r.stdout.contains("shipped-agents.md"), "{}", r.stdout);
    assert!(r.stdout.contains("skipped microspace.toml"), "{}", r.stdout);
    // the files that are not links are still refreshed
    assert!(dotdir.join("SYSTEM-PROMPT.md").is_file() && dotdir.join("microspace.local.toml").is_file());
    // a config directory that is itself a link is refused
    let (env2, home2) = init_env();
    let real = env2.root.join("real-config");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(home2.join(".config")).unwrap();
    std::os::unix::fs::symlink(&real, home2.join(".config/fx-agents")).unwrap();
    let r = init(&env2, &home2, &env2.root, &["user", "--force"]);
    assert_ne!(r.code, 0, "{}", r.stdout);
    assert!(r.stderr.contains("is a link"), "{}", r.stderr);
    assert!(std::fs::read_dir(&real).unwrap().next().is_none(), "something was written through the link");
}

#[test]
fn init_microspace_creates_the_project_dotdir() {
    let (env, home) = init_env();
    let project = env.root.join("project");
    std::fs::create_dir(&project).unwrap();
    let r = init(&env, &home, &project, &["microspace"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("the folder is read-only to the sandbox beyond its common files") && r.stdout.contains("add the rules for the rest to config.toml"), "{}", r.stdout);
    let dotdir = project.join(".microspace");
    assert!(std::fs::read_to_string(dotdir.join("AGENTS.md")).unwrap().starts_with("# Instructions for AI agents"));
    // tier 3 starts empty but for its comments (no restriction on the providers, no rule, no TMPDIR: the shipped defaults
    // have them)
    let config = std::fs::read_to_string(dotdir.join("config.toml")).unwrap();
    assert!(!config.lines().any(|l| l.starts_with("allowed-providers")) && config.contains("\n[toolbox]\nrules = [\n"), "{config}");
    assert!(!config.contains("[toolbox.env]") && !config.lines().any(|l| l.trim_start().starts_with("{ ")), "{config}");
    assert!(config.contains("format  = \"fx-microspace-config\"\nversion = 2\n"), "{config}");
    assert!(!dotdir.join("config.local.toml").exists());
    assert!(!r.stdout.contains("api-key")); // keys live at the user level, not here
    // the machine's own files stay out of the repo
    assert_eq!(std::fs::read_to_string(dotdir.join(".gitignore")).unwrap(), "/config.local.toml\n/AGENTS.local.md\n/MEMORY.local.md\n/SYSTEM-PROMPT.local.md\n/secrets/\n/claude/\n/rules.local/\n/skills.local/\n/safe-scripts.local/\n/unsafe-scripts.local/\n/reported-scripts.local/\n/agents/\n");
    for subdir in ["agents", "transfer"] {
        assert_eq!(std::fs::read_to_string(dotdir.join(subdir).join(".gitignore")).unwrap(), "*\n!.gitignore\n", "{subdir}");
    }
    // secrets live at the user level: an empty secrets/ here would invite them into the repo
    assert!(!dotdir.join("secrets").exists());
    for subdir in ["transfer", "agents", "safe-scripts", "unsafe-scripts", "rules", "skills"] {
        assert!(dotdir.join(subdir).is_dir(), "{subdir}");
    }
}

#[test]
fn init_microspace_at_a_rust_project_ends_its_rules_with_the_commented_cargo_block() {
    let (env, home) = init_env();
    let project = env.root.join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("Cargo.toml"), "[workspace]\n").unwrap();
    let r = init(&env, &home, &project, &["microspace"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.contains("a Cargo.toml is here"), "{}", r.stdout);
    let config = std::fs::read_to_string(project.join(".microspace/config.toml")).unwrap();
    assert!(config.contains("# { action = \"allow\", op = \"files-*\",    path = \"~/.cargo/registry/\""), "{config}");
    assert!(config.contains("host = \"index.crates.io\"") && config.contains("host = \"static.crates.io\""), "{config}");
    assert!(!config.contains("path = \"~/.cargo/\""), "never all of ~/.cargo/: {config}");
    // none of it is live
    assert!(config.lines().filter(|l| l.contains("cargo") || l.contains("crates.io")).all(|l| l.trim_start().starts_with('#')), "{config}");
    // a project with no Cargo.toml gets none of it
    let plain = env.root.join("plain");
    std::fs::create_dir(&plain).unwrap();
    let r = init(&env, &home, &plain, &["microspace"]);
    assert!(!r.stdout.contains("Cargo.toml"), "{}", r.stdout);
    assert!(!std::fs::read_to_string(plain.join(".microspace/config.toml")).unwrap().contains("cargo"));
}

#[test]
fn init_force_refreshes_a_microspace_s_gitignores() {
    let (env, home) = init_env();
    let project = env.root.join("project");
    std::fs::create_dir(&project).unwrap();
    assert_eq!(init(&env, &home, &project, &["microspace"]).code, 0);
    let dotdir = project.join(".microspace");
    std::fs::write(dotdir.join(".gitignore"), "/config.local.toml\n").unwrap();
    std::fs::remove_file(dotdir.join("agents/.gitignore")).unwrap();
    let r = init(&env, &home, &project, &["--force", "microspace"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(std::fs::read_to_string(dotdir.join(".gitignore")).unwrap().contains("/claude/"));
    assert!(dotdir.join("agents/.gitignore").is_file());
}

#[test]
fn init_all_does_both_levels() {
    let (env, home) = init_env();
    let project = env.root.join("project");
    std::fs::create_dir(&project).unwrap();
    assert_eq!(init(&env, &home, &project, &["all"]).code, 0);
    assert!(home.join(".config/fx-agents/microspace.toml").is_file());
    assert!(project.join(".microspace/config.toml").is_file());
    assert!(project.join(".microspace/.gitignore").is_file() && project.join(".microspace/agents/.gitignore").is_file());
}

#[test]
fn init_refuses_an_existing_directory() {
    let (env, home) = init_env();
    assert_eq!(init(&env, &home, &env.root, &["user"]).code, 0);
    let r = init(&env, &home, &env.root, &["user"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("already exists --- use --force to refresh the template files"), "{}", r.stderr);
}

#[test]
fn init_force_refreshes_templates_and_keeps_other_files() {
    let (env, home) = init_env();
    init(&env, &home, &env.root, &["user"]);
    let dotdir = home.join(".config/fx-agents");
    std::fs::write(dotdir.join("secrets/credentials.toml"), "[inference.providers.p]\napi-key = \"k\"").unwrap();
    std::fs::write(dotdir.join("AGENTS.md"), "local edits").unwrap();
    std::fs::write(dotdir.join("microspace.local.toml"), "# mine\n").unwrap();
    let r = init(&env, &home, &env.root, &["--force", "user"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!std::fs::read_to_string(dotdir.join("AGENTS.md")).unwrap().starts_with("local edits")); // template back
    assert!(std::fs::read_to_string(dotdir.join("secrets/credentials.toml")).unwrap().ends_with("\"k\"")); // untouched
    assert_eq!(std::fs::read_to_string(dotdir.join("microspace.local.toml")).unwrap(), "# mine\n"); // the user's own
    assert!(r.stdout.starts_with("refreshed user config: ") && !r.stdout.contains("api-key"), "{}", r.stdout);
}

#[test]
fn init_creates_missing_parents() {
    let env = common::env();
    let home = env.root.join("deeply/nested/home");
    assert_eq!(init(&env, &home, &env.root, &["user"]).code, 0);
    assert!(home.join(".config/fx-agents/microspace.toml").is_file());
}

#[test]
fn init_rejects_an_unknown_level() {
    let (env, home) = init_env();
    let r = init(&env, &home, &env.root, &["everything"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("invalid choice: 'everything'"), "{}", r.stderr);
}

#[test]
fn init_usage_errors_and_help() {
    let (env, home) = init_env();
    let r = init(&env, &home, &env.root, &[]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("the following arguments are required: USER|MICROSPACE|ALL"), "{}", r.stderr);
    let r = init(&env, &home, &env.root, &["user", "microspace"]);
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("unrecognized arguments: microspace"), "{}", r.stderr);
    let r = init(&env, &home, &env.root, &["--help"]);
    assert_eq!(r.code, 0);
    assert!(r.stdout.starts_with("usage: fx-microharness --init") && r.stdout.contains("--force"), "{}", r.stdout);
    assert!(!home.join(".config").exists());
}

#[test]
fn init_fails_cleanly_when_the_dotdir_cannot_be_made() {
    let (env, home) = init_env();
    std::fs::write(home.join(".config"), "a file in the way").unwrap();
    let r = init(&env, &home, &env.root, &["user"]);
    assert_eq!(r.code, 1);
    assert!(r.stderr.starts_with("error: "), "{}", r.stderr);
}

#[test]
fn main_intercepts_a_leading_init() {
    // --init runs before any config loads: no microspace, no global config
    let (env, home) = init_env();
    let r = init(&env, &home, &home, &["user"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(home.join(".config/fx-agents/AGENTS.md").is_file());
}

#[test]
fn dotdir_pin_follows_a_re_freeze() {
    let _g = microprotocol_testkit::serial();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    // the pin is what a child is given (`microspace_env_pairs`): the process's own environment is left alone (052737)
    let pin = || microprotocol_util::microspace_env_pairs().into_iter().find(|(k, _)| *k == "MICA_MICROSPACE_DOTDIR").map(|(_, v)| v).unwrap();
    let before: Vec<(&str, Option<String>)> = ["MICA_MICROSPACE_ROOT", "MICA_MICROSPACE_DOTDIR"].iter().map(|k| (*k, std::env::var(k).ok())).collect();
    // a microspace pins its .microspace/; a plain folder, its anonymous state dir
    let plain = root.join("plain");
    std::fs::create_dir_all(root.join("ms/.microspace")).unwrap();
    std::fs::create_dir(&plain).unwrap();
    microprotocol_util::freeze_microspace(Some(&root.join("ms").to_string_lossy()));
    let pinned = pin();
    microprotocol_util::freeze_microspace(Some(&plain.to_string_lossy()));
    let pinned_plain = pin();
    let after: Vec<(&str, Option<String>)> = ["MICA_MICROSPACE_ROOT", "MICA_MICROSPACE_DOTDIR"].iter().map(|k| (*k, std::env::var(k).ok())).collect();
    assert_eq!(before, after, "a freeze sets no variable of this process");
    assert_eq!(pinned, root.join("ms/.microspace").to_string_lossy());
    assert_eq!(pinned_plain, microprotocol_util::anonymous_state_dir(&plain.to_string_lossy()).to_string_lossy());
}

// ===========================================================================
// test_entry_points.py

#[test]
fn dash_m_entry_points_run_main() {
    // every executable's main() is the entry: each answers --version
    let env = common::env(); // never the real home: a launch moves the user folders
    let bins = [(BIN, "fx-microharness"), (env!("CARGO_BIN_EXE_mica"), "fx-microharness"),
                (env!("CARGO_BIN_EXE_fx-microagent"), "fx-microharness"), (env!("CARGO_BIN_EXE_microagent"), "fx-microharness")];
    for (bin, name) in bins {
        let out = env.command(bin).arg("--version").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{name} {VERSION} [R]\n"), "{bin}");
    }
    let path = sibling("fx-microtoolbox");
    if path.is_file() {
        // built from ../fx-microtoolbox, on that repository's own versions
        let out = Command::new(&path).arg("--version").output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("fx-microtoolbox "), "{out:?}");
    }
    let path = sibling("fx-microproxy");
    if path.is_file() {
        // built from ../fx-microproxy, on that repository's own versions
        let out = Command::new(&path).arg("--version").output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("fx-microproxy "));
    }
}

#[test]
fn short_entry_points_run_a_session() {
    // the other names are the full harness, not just its version
    for bin in ALIASES {
        let env = common::env();
        env.model.script(json!([{"text": "short and sweet"}]));
        let r = run_input_with(&env, &mut env.command(bin), "hi\n");
        assert_eq!(r.code, 0, "{bin}: {}", r.stderr);
        assert!(r.stdout.contains("short and sweet") && r.stdout.contains("Bye"), "{bin}: {}", r.stdout);
        assert_eq!(env.model.requests().len(), 1, "{bin}");
    }
}

/// the names fx-microharness also answers to
const ALIASES: [&str; 3] = [env!("CARGO_BIN_EXE_mica"), env!("CARGO_BIN_EXE_fx-microagent"), env!("CARGO_BIN_EXE_microagent")];

#[test]
fn aliases_export_the_env() {
    // direnv .envrc files call `fx-microagent --export-env`: every name takes the fast exit
    for bin in ALIASES {
        let env = common::env();
        env.write("xdg/fx-agents/secrets/credentials.toml", "");
        let r = env.run(bin, &["--export-env"]);
        assert_eq!(r.code, 0, "{bin}: {}", r.stderr);
        assert!(r.stdout.contains("export TMPDIR=<ROOT>/ms/tmp"), "{bin}: {}", r.stdout);
        assert!(env.model.requests().is_empty(), "{bin}");
    }
}

// --- launch paths that end before a session ----------------------------------

#[test]
fn print_system_prompt_prints_the_shipped_prompt_and_exits() {
    let env = common::env();
    let r = env.run(BIN, &["--print-system-prompt"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stdout.trim().is_empty());
}

#[test]
fn a_cwd_that_is_not_there_is_a_usage_error() {
    let env = common::env();
    let r = env.run(BIN, &["--cwd", "/no/such/dir/anywhere"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
}

#[test]
fn a_file_outside_the_microspace_is_a_usage_error() {
    let env = common::env();
    let r = env.run(BIN, &["--file", "/etc/hosts", "--view", "viewer"]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("--file"), "{}", r.stderr);
}

#[test]
fn a_file_inside_the_microspace_starts_file_mode() {
    let env = common::env();
    env.write("ms/notes.txt", "hello\n");
    let r = env.run(BIN, &["--file", "notes.txt", "--view", "viewer"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
}

// ---------------------------------------------------------------------------
// --save-emergency

/// the harness copied beside fake siblings, as an install directory
fn emergency_install(dir: &Path, siblings: &[&str]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::copy(BIN, dir.join("fx-microharness")).unwrap();
    for name in siblings {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir.join("fx-microharness")
}

#[test]
fn test_save_emergency_copies_the_install_and_writes_the_launcher() {
    let env = common::env();
    let dir = tempfile::tempdir().unwrap();
    let bin = emergency_install(dir.path(), &["fx-microtoolbox", "fx-microproxy", "fx-microscope"]);
    let secrets = env.xdg_config().join("fx-agents/secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::write(secrets.join("credentials.toml"), "[inference.providers.anthropic-opus]\napi-key = \"sk-fake\"\n").unwrap();
    let r = env.run(&bin, &["--save-emergency"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("saved ") && r.stdout.contains("mics-emergency") && !r.stdout.contains("sk-fake"), "{r:?}");
    let copy = env.xdg_state().join("fx-agents/emergency");
    assert!(copy.join("bin/fx-microscope").is_file() && copy.join("bin/fx-microharness").is_file());
    let defaults = std::fs::read_to_string(copy.join("config/fx-agents/microspace.toml")).unwrap();
    assert!(defaults.contains("anthropic-opus      = {"), "the shipped defaults");
    assert!(std::fs::read_to_string(copy.join("config/fx-agents/SYSTEM-PROMPT.md")).unwrap().contains("fx-microharness"));
    assert!(env.home().join(".local/bin/mics-emergency").is_file());
}

#[test]
fn test_save_emergency_refuses_without_the_siblings_and_takes_no_arguments() {
    let env = common::env();
    let dir = tempfile::tempdir().unwrap();
    let bin = emergency_install(dir.path(), &["fx-microtoolbox"]);
    let r = env.run(&bin, &["--save-emergency"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stderr.contains("nothing saved"), "{r:?}");
    let r = env.run(&bin, &["--save-emergency", "now"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.stderr.contains("usage: fx-microharness --save-emergency"), "{r:?}");
    assert!(!env.xdg_state().join("fx-agents/emergency").exists());
}
