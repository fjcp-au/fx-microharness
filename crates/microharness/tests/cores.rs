//! The core link: microharness driving a core over the core protocol. A scripted
//! fake core stands in for fx-microloop or fx-microclaude in an install dir
//! of our own (the harness, toolbox and proxy hard-linked beside it). It
//! records what it was given and follows `plan.json` beside it: per process
//! start, then per turn. The real micro core runs the paths a model reaches.
//! The fake is a Python script, which the micro core's seatbelt (no exec but
//! the core's own) would refuse: these runs ask a debug build to spawn it
//! uncaged, through the proxy all the same.

use std::path::{Path, PathBuf};
use std::time::Duration;

use microprotocol as tp;
mod common;

use microprotocol_testkit::{Env, Robot};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

fn sibling(name: &str) -> PathBuf {
    Path::new(BIN).parent().unwrap().join(name)
}

/// the fake core: answers configure with `ready` (or the plan's startup
/// failure; a startup step's `protocol` replaces the version its `ready`
/// announces, null for none), then runs one plan turn per submit/resend. Every line in, its
/// argv and the MCP replies go to record.jsonl beside it
const FAKE_CORE: &str = r#"#!/usr/bin/env python3
import json, os, socket, sys, time

here = os.path.dirname(os.path.abspath(sys.argv[0]))
plan = json.load(open(os.path.join(here, "plan.json")))
starts_file = os.path.join(here, "starts")
start = int(open(starts_file).read()) if os.path.exists(starts_file) else 0
open(starts_file, "w").write(str(start + 1))
started = time.monotonic()

def record(entry):
    entry["t"] = time.monotonic() - started
    with open(os.path.join(here, "record.jsonl"), "a") as f:
        f.write(json.dumps(entry) + "\n")

def out(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

STATUS = plan.get("status", {"percent": 7, "resendable": False})
record({"argv": sys.argv[1:], "start": start, "model_env": os.environ.get("MICA_CLAUDE_MODEL"),
        "token": bool(os.environ.get("MICA_TOOLBOX_TOKEN")),
        "proxy": {k: os.environ.get(k) for k in ("https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY",
                                                 "no_proxy", "NO_PROXY", "all_proxy", "ALL_PROXY")}})
mcp = None

def connect():
    global mcp
    if mcp is None:
        s = socket.socket(socket.AF_UNIX)
        s.connect(sys.argv[sys.argv.index("--socket") + 1])
        mcp = s.makefile("rw")
        mcp.write(json.dumps({"token": os.environ["MICA_TOOLBOX_TOKEN"]}) + "\n")
        mcp.flush()
    return mcp

def act(step):
    kind = next(iter(step))
    value = step[kind]
    if kind == "ui":
        out({"type": "ui", "event": value})
    elif kind == "entry":
        out({"type": "entry", "entry": value})
    elif kind == "tool_use":
        out({"type": "tool_use", "id": value, "name": "read-file"})
        record({"announced": value})
    elif kind == "call":
        meta = {value.get("meta", "mica/callId"): value["call_id"]} if value["call_id"] else {}
        conn = connect()
        conn.write(json.dumps({"jsonrpc": "2.0", "id": value["mcp_id"], "method": "tools/call",
                               "params": {"name": value["name"], "arguments": value.get("args", {}), "_meta": meta}}) + "\n")
        conn.flush()
        record({"called": value["mcp_id"]})
    elif kind == "list":
        conn = connect()
        conn.write(json.dumps({"jsonrpc": "2.0", "id": value, "method": "tools/list"}) + "\n")
        conn.flush()
        record({"listed": value})
    elif kind == "cancel":
        conn = connect()
        conn.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/cancelled",
                               "params": {"requestId": value}}) + "\n")
        conn.flush()
    elif kind == "await":
        reply = json.loads(connect().readline())
        record({"mcp": reply})
    elif kind == "sleep":
        time.sleep(value)
    elif kind == "status":
        out({"type": "status", "status": {**STATUS, "percent": value}})
    elif kind == "turn_end":
        out({"type": "turn_end", "outcome": value, "status": STATUS})
    elif kind == "limit":
        out({"type": "turn_end", "outcome": "failed", "status": STATUS, "limit": value})
    elif kind == "fatal":
        out({"type": "fatal", "error": value})
    elif kind == "exit":
        sys.exit(value)

turns = plan.get("turns", [])
turn = int(open(os.path.join(here, "turn")).read()) if os.path.exists(os.path.join(here, "turn")) else 0
for line in sys.stdin:
    message = json.loads(line)
    record({"in": message})
    kind = message["type"]
    if kind == "configure" and "configured" not in globals():
        configured = True
        for step in plan.get("startup", [{"ready": 0}]):
            if "ready" in step:
                ready = {"type": "ready", "messages": step["ready"], "status": STATUS, "protocol": step.get("protocol", 3), "features": step.get("features", ["instructions", "deferred-tools"])}
                out({k: v for k, v in ready.items() if v is not None})
            else:
                act(step)
    elif kind in ("configure", "append", "compact"):
        out({"type": "status", "status": STATUS})
    elif kind in ("submit", "resend"):
        steps = turns[turn] if turn < len(turns) else [{"turn_end": "answered"}]
        turn += 1
        open(os.path.join(here, "turn"), "w").write(str(turn))
        for step in steps:
            act(step)
"#;

/// a private install dir: the real harness, toolbox and session proxy (the
/// toolbox and the proxy built from ../fx-microtoolbox and ../fx-microproxy
/// into tmp/target, as release-gate and regen-goldens do), the fake core as `core` (and a stand-in relay for the
/// claude core)
fn install(env: &Env, core: &str, plan: Value) -> PathBuf {
    let dir = env.root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    for name in [tp::AGENT_BIN, tp::TOOLBOX_BIN, tp::PROXY_BIN] {
        if std::fs::hard_link(sibling(name), dir.join(name)).is_err() {
            std::fs::copy(sibling(name), dir.join(name)).unwrap();
        }
    }
    put_executable(&dir.join(core), FAKE_CORE);
    if core == tp::CLAUDE_CORE_BIN {
        put_executable(&dir.join(tp::NANOMCP_BIN), "#!/bin/sh\nexit 0\n");
    }
    std::fs::write(dir.join("plan.json"), plan.to_string()).unwrap();
    claude_tables(env);
    dir
}

/// the two claude-code provider tables the shipped template carries, in the microspace's config
fn claude_tables(env: &Env) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(env.ms().join(".microspace/config.toml")).unwrap();
    file.write_all(b"\n[inference.providers.claude-code-opus]\nprotocol = \"claude-code\"\nmodel = \"claude-opus-5-5\"\neffort = \"medium\"\n\n\
                    [inference.providers.claude-code-sonnet]\nprotocol = \"claude-code\"\nmodel = \"claude-sonnet-5-5\"\neffort = \"medium\"\n").unwrap();
}

fn put_executable(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// what the fake core recorded, every start
fn record(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("record.jsonl")).unwrap_or_default().lines()
        .map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn flag<'a>(argv: &'a Value, name: &str) -> Option<&'a str> {
    let argv = argv.as_array()?;
    let at = argv.iter().position(|a| a == name)?;
    argv.get(at + 1)?.as_str()
}

/// the agent from `dir`, the typed lines in, quit at the end: what it drew
fn run(env: &Env, dir: &Path, args: &[&str], extra: &[(&str, &str)], input: &str) -> String {
    run_after_idling(env, dir, args, extra, Duration::ZERO, input)
}

/// as `run`, but the session first sits at its prompt for `idle`, no turn running
fn run_after_idling(env: &Env, dir: &Path, args: &[&str], extra: &[(&str, &str)], idle: Duration, input: &str) -> String {
    let mut robot = spawn(env, dir, args, extra);
    // a plain sleep, not `drive`: the prompt gate stays unanswered (an empty
    // typed queue would answer it with a quit), so the session sits idle
    std::thread::sleep(idle);
    robot.send(input);
    finish(env, robot)
}

/// as `run`, but once `first` is answered (`answered` drawn) the session sits
/// at its next prompt for `idle`, no turn running, before it quits
fn run_then_idle(env: &Env, dir: &Path, args: &[&str], extra: &[(&str, &str)], first: &str, answered: &str, idle: Duration)
                 -> String {
    let mut robot = spawn(env, dir, args, extra);
    robot.send(first);
    robot.wait_for(answered);
    std::thread::sleep(idle); // the wire unread: the next prompt goes unanswered
    finish(env, robot)
}

/// the agent from `dir` on the wire, a robot for its front end; every wire
/// line is also kept in `dir`'s `wire.jsonl` (`titles` reads it)
fn spawn(env: &Env, dir: &Path, args: &[&str], extra: &[(&str, &str)]) -> Robot {
    let mut cmd = env.command(dir.join(tp::AGENT_BIN));
    cmd.env("MICA_TEST_UNCAGED_CORE", "1").envs(extra.iter().copied());
    let mut child = cmd.args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, lines) = std::sync::mpsc::channel();
    let wire = dir.join("wire.jsonl");
    std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        let mut kept = std::fs::OpenOptions::new().create(true).append(true).open(wire).unwrap();
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = writeln!(kept, "{line}");
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let err = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = std::io::BufReader::new(stderr).read_to_string(&mut text);
        text
    });
    Robot::over_child(child, stdin, lines, err)
}

/// quit, and what was drawn
fn finish(env: &Env, robot: Robot) -> String {
    let (code, drawn, err) = robot.finish();
    assert_eq!(code, 0, "drawn:\n{drawn}\nstderr:\n{err}");
    env.norm(&drawn)
}

fn conversation_dirs(env: &Env) -> Vec<PathBuf> {
    common::conversation_dirs(&env.ms())
}

// --- the micro core's spawn ------------------------------------------------------------------

#[test]
fn the_micro_core_reaches_its_provider_through_the_session_proxy() {
    let env = common::env_tcp();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({}));
    // a bypass in the harness's environment must not reach the core
    run(&env, &dir, &[], &[("NO_PROXY", "*"), ("all_proxy", "socks5://elsewhere")], "hello\n");
    let proxy = &record(&dir)[0]["proxy"];
    let url = proxy["HTTPS_PROXY"].as_str().unwrap();
    assert!(url.strip_prefix("http://127.0.0.1:").is_some_and(|p| p.parse::<u16>().is_ok()), "{proxy}");
    for var in ["https_proxy", "http_proxy", "HTTP_PROXY"] {
        assert_eq!(proxy[var], url, "{proxy}");
    }
    for var in ["no_proxy", "NO_PROXY", "all_proxy", "ALL_PROXY"] {
        assert!(proxy[var].is_null(), "{var} cleared: {proxy}");
    }
}

#[test]
fn the_micro_core_needs_the_session_proxy() {
    let env = common::env_tcp(); // a provider on a TCP port: only a socket one runs with no proxy
    // no proxy binary: the proxy never starts, and the core would have no way out
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({}));
    std::fs::remove_file(dir.join(tp::PROXY_BIN)).unwrap();
    let drawn = run(&env, &dir, &[], &[], "hello\n");
    assert!(drawn.contains("[core: no session proxy is running --- the micro core's only network is the session proxy, \
                            which reaches 127.0.0.1]"), "{drawn}");
    assert!(record(&dir).is_empty()); // never spawned
}

// --- the claude core's spawn -----------------------------------------------------------------

#[test]
fn the_claude_core_gets_the_relay_the_proxy_and_its_own_cwd() {
    let env = common::env_tcp();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({"turns": [[
        {"ui": {"type": "answer", "text": "hi from claude"}},
        {"turn_end": "answered"},
    ]]}));
    let drawn = run(&env, &dir, &["--provider", "claude-code-opus"], &[], "hello\n");
    assert!(drawn.contains("hi from claude"), "{drawn}");
    let rec = record(&dir);
    let argv = &rec[0]["argv"];
    assert_eq!(flag(argv, "--relay"), Some(dir.join(tp::NANOMCP_BIN).to_str().unwrap()));
    assert!(flag(argv, "--proxy-port").is_some_and(|p| p.parse::<u16>().is_ok()), "{argv}");
    let cwd = flag(argv, "--cwd").unwrap();
    assert!(cwd.ends_with(".microspace/claude/work") && Path::new(cwd).is_dir(), "{cwd}");
    assert_eq!(flag(argv, "--model"), Some("claude-opus-5-5"));
    assert!(flag(argv, "--socket").is_some() && flag(argv, "--conversation").is_some(), "{argv}");
    // the session log is lines of the plain logs: no core is told a file for it
    assert!(!argv.as_array().unwrap().iter().any(|a| a == "--session-log"), "{argv}");
    assert_eq!(rec[0]["token"], true);
    // no provider: Claude Code has its own; the prompt names the MCP tools
    // a new conversation: the load holds only this session's entry
    assert_eq!(rec[1]["in"]["type"], "load");
    let loaded = rec[1]["in"]["entries"].as_array().unwrap();
    assert!(loaded.len() == 1 && loaded[0]["kind"] == "session" && loaded[0]["core"] == "claude", "{loaded:?}");
    let config = &rec[2]["in"]["config"];
    assert_eq!(rec[2]["in"]["type"], "configure");
    assert!(config["provider"].is_null(), "{config}");
    let system = config["system_prompt"].as_str().unwrap();
    assert!(system.contains("`mcp__mica__read-file`"), "{config}");
    assert!(!system.contains("claude-code") && !system.contains("fake-model"), "the prompt names no provider: {system}");
    // the session line names Claude, on the first message
    assert_eq!(rec[3]["in"]["type"], "submit");
    assert_eq!(rec[3]["in"]["text"], "hello");
    let context = rec[3]["in"]["context"].as_str().unwrap();
    assert_eq!(without_agent(context), format!("{}\n[cwd: $/ (home)]", session_line("claude-opus-5-5")));
    // and the agent's own name follows it, under the claude core too
    let agent = context.lines().nth(1).unwrap();
    assert!(agent.starts_with("[agent: 20") && agent.ends_with(']'), "{context}");
    // the conversation is pinned to its core
}

#[test]
fn the_claude_core_starts_in_the_launch_s_cwd() {
    let env = common::env_tcp();
    std::fs::create_dir_all(env.ms().join("c4/sub")).unwrap();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({}));
    let drawn = run(&env, &dir, &["--provider", "claude-code-opus", "--cwd", "c4/sub"], &[], "hello\n");
    let rec = record(&dir);
    assert_eq!(rec[3]["in"]["text"], "hello");
    assert_eq!(without_agent(rec[3]["in"]["context"].as_str().unwrap()), format!("{}\n[cwd: $/c4/sub/ (home $/)]", session_line("claude-opus-5-5")),
               "{drawn}");
}

#[test]
fn the_claude_core_defaults_to_opus_5_5() {
    let env = common::env_tcp();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({}));
    run(&env, &dir, &["--provider", "claude-code-opus"], &[], "hello\n");
    let rec = record(&dir);
    assert_eq!(flag(&rec[0]["argv"], "--model"), Some("claude-opus-5-5"));
    let submit = rec.iter().find(|r| r["in"]["type"] == "submit").unwrap();
    assert!(submit["in"]["context"].as_str().unwrap().contains(&session_line("claude-opus-5-5")), "{submit}");
}

#[test]
fn the_claude_core_needs_the_session_proxy() {
    let env = common::env_tcp();
    // no proxy binary: the proxy never starts, and Claude would have no way out
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({}));
    std::fs::remove_file(dir.join(tp::PROXY_BIN)).unwrap();
    let drawn = run(&env, &dir, &["--provider", "claude-code-opus"], &[], "hello\n");
    assert!(drawn.contains("[core: no session proxy is running --- the claude core's only network is the session proxy, \
                            which reaches api.anthropic.com]"), "{drawn}");
    assert!(record(&dir).is_empty()); // never spawned
}

#[test]
fn the_claude_core_needs_its_relay() {
    let env = common::env_tcp();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({}));
    std::fs::remove_file(dir.join(tp::NANOMCP_BIN)).unwrap();
    let drawn = run(&env, &dir, &["--provider", "claude-code-opus"], &[], "hello\n");
    assert!(drawn.contains("[core: fx-nanomcp is not installed --- install the claude core]"), "{drawn}");
}

// --- idle compaction -------------------------------------------------------------------------

/// the claude core's turn: one API request (its `usage`), then the answer;
/// its context at `percent` of the compaction threshold
fn one_request(percent: i64) -> Value {
    json!({"status": {"percent": percent, "resendable": false}, "turns": [[
        {"ui": {"type": "usage", "input": 150000, "cache_read": 140000}},
        {"ui": {"type": "answer", "text": "hi from claude"}},
        {"turn_end": "answered"},
    ]]})
}

fn compactions(dir: &Path) -> usize {
    record(dir).iter().filter(|r| r["in"]["type"] == "compact").count()
}

/// a two-second cache: due a second after the last request
const SHORT_CACHE: (&str, &str) = ("MICA_TEST_CACHE_TTL_MS", "2000");

/// the cold-resume gate would ask before the first line of a big context with no record of a request, and these tests
/// have no terminal: the gate's minimum is raised out of reach, and `extra` is more of `[agent.context]`
fn without_the_cold_gate(env: &Env, extra: &str) {
    env.write_global_config(&env.default_global_config()
        .replace("[agent.tab-title]\n", &format!("[agent.context]\ncold-resume-min-tokens = 2000000000\n{extra}[agent.tab-title]\n")));
}

#[test]
fn a_big_conversation_left_idle_is_compacted_once_before_its_cache_expires() {
    let env = common::env_tcp();
    without_the_cold_gate(&env, "");
    // 200% of the default 80,000 threshold: past the 100,000 minimum
    let dir = install(&env, tp::CLAUDE_CORE_BIN, one_request(200));
    let drawn = run_then_idle(&env, &dir, &["--provider", "claude-code-opus"], &[SHORT_CACHE], "hello\n", "hi from claude",
                              Duration::from_secs(4));
    assert!(drawn.contains("[compacting while idle, before the prompt cache expires]"), "{drawn}");
    // once: the compacted context is not cached until the next request
    assert_eq!(compactions(&dir), 1, "{drawn}");
    let log = env.log_events();
    assert!(log.iter().any(|e| e == "idle-compact"), "{log:?}");
}

#[test]
fn a_small_conversation_left_idle_is_not_compacted() {
    let env = common::env_tcp();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, one_request(7));
    let drawn = run_then_idle(&env, &dir, &["--provider", "claude-code-opus"], &[SHORT_CACHE], "hello\n", "hi from claude",
                              Duration::from_secs(3));
    assert!(!drawn.contains("compacting while idle"), "{drawn}");
    assert_eq!(compactions(&dir), 0);
    // 114648: `start-cache` was a debug line, so an install's log had none; a core's first request logs it at info
    let log = env.log_events();
    assert!(log.iter().any(|e| e == "start-cache"), "{log:?}");
}

#[test]
fn idle_compaction_switched_off_never_runs() {
    let env = common::env_tcp();
    without_the_cold_gate(&env, "idle-compact = false\n");
    let dir = install(&env, tp::CLAUDE_CORE_BIN, one_request(200));
    run_then_idle(&env, &dir, &["--provider", "claude-code-opus"], &[SHORT_CACHE], "hello\n", "hi from claude", Duration::from_secs(3));
    assert_eq!(compactions(&dir), 0);
}

// --- the title's compacting step -----------------------------------------------------------

/// the `title` lines MICA sent, as `activity` or `activity+step`, a repeat of the one before dropped
fn titles(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in std::fs::read_to_string(dir.join("wire.jsonl")).unwrap_or_default().lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["type"] != "title" {
            continue;
        }
        let title = match v["step"].as_str() {
            Some(step) => format!("{}+{step}", v["activity"].as_str().unwrap()),
            None => v["activity"].as_str().unwrap().to_string(),
        };
        if out.last() != Some(&title) {
            out.push(title);
        }
    }
    out
}

#[test]
fn every_compaction_carries_the_compacting_step_until_it_ends() {
    // a compaction in a turn that closes, one whose close never comes (the request's end ends it),
    // and /context-compact (link::compact)
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [
        [{"ui": {"type": "progress", "text": "Compacting... "}}, {"ui": {"type": "progress-done", "text": "done.", "blank_after": false}},
         {"ui": {"type": "answer", "text": "one"}}, {"turn_end": "answered"}],
        [{"ui": {"type": "progress", "text": "Compacting... "}}, {"turn_end": "answered"}],
    ]}));
    let drawn = run(&env, &dir, &[], &[], "first\nsecond\n/context-compact\n");
    // each compaction: the step, then plain working when it ends (its close, the request's end, link::compact's end)
    let one = ["working+compacting", "working", "idle"];
    let expected: Vec<&str> = std::iter::once("idle").chain(one).chain(one).chain(one).collect();
    assert_eq!(titles(&dir), expected, "{drawn}");
}

// --- claude-code, a provider: /provider moves a conversation between cores -------------------

/// both fake cores in one install dir: the micro core's plan and record are the claude core's too
fn install_both(env: &Env) -> PathBuf {
    let dir = install(env, tp::MICRO_CORE_BIN, json!({}));
    put_executable(&dir.join(tp::CLAUDE_CORE_BIN), FAKE_CORE);
    put_executable(&dir.join(tp::NANOMCP_BIN), "#!/bin/sh\nexit 0\n");
    dir
}

/// per core start, in order: whether it was the claude core (it alone gets --relay)
fn starts(dir: &Path) -> Vec<bool> {
    record(dir).iter().filter(|r| r.get("argv").is_some()).map(|r| flag(&r["argv"], "--relay").is_some()).collect()
}

/// the contexts (the harness's lines) the cores were given with each submit, in order
fn submitted(dir: &Path) -> Vec<String> {
    record(dir).iter().filter(|r| r["in"]["type"] == "submit").map(|r| r["in"]["context"].as_str().unwrap().to_string()).collect()
}

/// the conversation's `session` entries' cores, and the `user` texts' first lines, in record order
fn record_trail(convo: &Path) -> Vec<String> {
    let segment = microprotocol_testkit::current_segment(convo).unwrap();
    microprotocol_testkit::segment_entries(&segment).iter().filter_map(|e| match e["kind"].as_str() {
        Some("session") => Some(format!("session {} {}", e["core"].as_str().unwrap(), e["provider"].as_str().unwrap())),
        Some("user") => Some(format!("user {}", e["text"].as_str().unwrap().lines().next().unwrap())),
        _ => None,
    }).collect()
}

#[test]
fn provider_moves_a_conversation_between_cores_both_ways() {
    let env = common::env_tcp();
    let dir = install_both(&env);
    run(&env, &dir, &[], &[],
        "hello\n/provider claude-code-opus\nthere\n/provider fake-anthropic\nagain\n");
    // one core at a time: micro, then a fresh claude core, then a fresh micro one
    assert_eq!(starts(&dir), [false, true, false]);
    let texts = submitted(&dir);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[1].contains(&session_line("claude-opus-5-5")), "{}", texts[1]); // the session line says so
    assert!(texts[2].contains("provider fake-anthropic (claude-fake)]"), "{}", texts[2]);
    // each move's `session` entry comes before the new core's first message
    let convo = conversation_dirs(&env).pop().unwrap();
    assert_eq!(record_trail(&convo), ["session micro fake", "user hello", "session claude claude-code-opus", "user there",
                                      "session micro fake-anthropic", "user again"]);
}

#[test]
fn a_resumed_conversation_keeps_the_core_provider_put_it_on() {
    let env = common::env_tcp();
    let dir = install_both(&env);
    run(&env, &dir, &[], &[], "hello\n/provider claude-code-opus\n");
    // resumed: on the claude core, same conversation
    run(&env, &dir, &[], &[], "there\n");
    assert_eq!(conversation_dirs(&env).len(), 1);
    assert_eq!(starts(&dir).last(), Some(&true));
    // moved back, then resumed: on the micro core, with the provider it picked
    run(&env, &dir, &[], &[], "/provider fake-anthropic\n");
    run(&env, &dir, &[], &[], "again\n");
    assert_eq!(starts(&dir).last(), Some(&false));
    assert!(submitted(&dir).last().unwrap().contains("provider fake-anthropic (claude-fake)]"));
}

/// a turn's context without its `[agent: ...]` line, whose name is the conversation's own stamp
fn without_agent(context: &str) -> String {
    context.lines().filter(|l| !l.starts_with("[agent: ")).collect::<Vec<_>>().join("\n")
}

/// the line naming the build and Claude's model, on a session's first message
fn session_line(model: &str) -> String {
    format!("[session: fx-microharness v{} ({}/{}), provider claude-code-opus ({model})]", env!("CARGO_PKG_VERSION"),
            std::env::consts::OS, std::env::consts::ARCH)
}

#[test]
fn a_session_without_a_key_starts_says_so_and_switches_to_claude_code() {
    // a machine with only the Claude subscription: no key for the default
    // provider. The session starts anyway, a prompt fails with the notice,
    // and /provider claude-code-opus moves it onto the claude core, which answers
    let env = common::env_tcp();
    env.write("xdg/fx-agents/secrets/credentials.toml", "");
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[{"ui": {"type": "answer", "text": "from micro"}},
                                                                    {"turn_end": "answered"}]]}));
    std::fs::create_dir_all(dir.join("claude")).unwrap();
    std::fs::write(dir.join("claude/plan.json"), json!({"turns": [[{"ui": {"type": "answer", "text": "from claude"}},
                                                                    {"turn_end": "answered"}]]}).to_string()).unwrap();
    put_executable(&dir.join(tp::CLAUDE_CORE_BIN), &format!("#!/bin/sh\nexec {} \"$@\"\n", dir.join("claude/fake").display()));
    put_executable(&dir.join("claude/fake"), FAKE_CORE);
    put_executable(&dir.join(tp::NANOMCP_BIN), "#!/bin/sh\nexit 0\n");
    let drawn = run(&env, &dir, &[], &[], "one\n/provider claude-code-opus\ntwo\n");
    let notice = "[no API key for provider 'fake': add it to ";
    assert_eq!(drawn.matches(notice).count(), 2, "once at the start, once for the prompt: {drawn}");
    assert!(drawn.contains("/provider claude-code-opus runs on the Claude subscription"), "{drawn}");
    assert!(!drawn.contains("from micro") && drawn.contains("from claude"), "{drawn}");
    assert!(record(&dir).iter().all(|r| r.get("in").is_none_or(|m| m["type"] != "submit")), "the micro core got no turn");
    let claude = record(&dir.join("claude"));
    let submitted: Vec<&Value> = claude.iter().filter_map(|r| r.get("in")).filter(|m| m["type"] == "submit").collect();
    assert!(submitted.len() == 1 && submitted[0]["text"] == "two" && submitted[0]["context"].is_string(), "{submitted:?}");
}

/// the session started just past a second boundary, so its conversation and
/// the fresh one after a quick delete share a stamp
fn just_past_a_second() {
    let into = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_millis();
    std::thread::sleep(Duration::from_millis(u64::from(1010 - into)));
}

#[test]
fn deleting_the_conversation_starts_a_fresh_core_under_a_name_of_its_own() {
    // the delete lands in the conversation's own second, but its session log
    // outlives it: the fresh conversation steps past the stamp, so it never
    // appends to the deleted one's log
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[{"ui": {"type": "answer", "text": "one"}},
                                                                    {"turn_end": "answered"}]]}));
    just_past_a_second();
    let drawn = run(&env, &dir, &[], &[], "first\n/delete-agent .\nsecond\n");
    let rec = record(&dir);
    let deleted = PathBuf::from(flag(&rec[0]["argv"], "--conversation").unwrap());
    let dirs = conversation_dirs(&env);
    // the folder is the name, so the fresh package takes the deleted one's folder name (`new-agent`) once it is gone;
    // what is its own is the stamp, and the fresh conversation holds none of the deleted one's entries (below)
    assert!(dirs.len() == 1 && dirs[0] == deleted, "the fresh one is `new-agent` again: {dirs:?} (deleted {deleted:?})");
    let starts: Vec<&Value> = rec.iter().filter(|r| r.get("argv").is_some()).collect();
    assert_eq!(starts.len(), 2, "the fresh conversation gets its own core:\n{drawn}\n{rec:?}");
    let loads: Vec<&Value> = rec.iter().filter(|r| r.get("in").is_some_and(|m| m["type"] == "load")).collect();
    let fresh = loads[1]["in"]["entries"].as_array().unwrap();
    assert!(!fresh.iter().any(|e| e["kind"] == "user" || e["kind"] == "assistant"),
            "the deleted conversation's messages are gone: {fresh:?}");
}

/// the `start-phase` entries of the session logs in the state dir, oldest file first: each one's fields, as written
fn start_phases(env: &Env) -> Vec<Value> {
    common::harness_events(env).into_iter().filter(|(kind, _)| kind == "start-phase").map(|(_, fields)| fields).collect()
}

/// a start logs each of its phases in the agent's session log, in order, with how long it took and the time since the
/// process began (115859: the numbers for a slow start)
#[test]
fn a_start_logs_each_phase_with_its_duration() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[{"ui": {"type": "answer", "text": "one"}},
                                                                    {"turn_end": "answered"}]]}));
    run(&env, &dir, &[], &[], "first\n");
    let entries = start_phases(&env);
    let phases: Vec<&str> = entries.iter().map(|e| e["phase"].as_str().unwrap_or("?")).collect();
    assert_eq!(phases, ["data-check", "config", "proxy-launch", "toolbox-features", "gitignore", "warnings", "proxy",
                        "conversation", "system-prompt", "replay", "core-spawn", "first-prompt"]);
    let mut last_total = 0;
    for entry in &entries {
        let ms = entry["ms"].as_u64().unwrap_or_else(|| panic!("a duration in ms: {entry:?}"));
        let total = entry["total-ms"].as_u64().unwrap_or_else(|| panic!("the time since the start: {entry:?}"));
        assert!(total >= last_total && total >= ms, "the totals only grow: {entries:?}");
        last_total = total;
    }
}

// --- a usage limit -------------------------------------------------------------------------

#[test]
fn a_bare_enter_resubmits_a_turn_a_limit_cut_when_the_core_cannot_resend_it() {
    // the core reports nothing to resend (the claude core after a restart, or one before micl 1.101.2): the empty line
    // is not dropped, the cut turn goes again as a real submit, and its answer lifts the limit
    let env = common::env();
    let limit = json!({"kind": "window", "source": "claude-subscription", "window": "five_hour", "resets_at": 4_000_000_000_i64});
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[{"limit": limit}],
                                                                    [{"ui": {"type": "answer", "text": "done"}}, {"turn_end": "answered"}]]}));
    let drawn = run(&env, &dir, &[], &[], "do the thing\n\n");
    let rec = record(&dir);
    let sent: Vec<&str> = rec.iter().filter(|r| r["in"]["type"] == "submit").map(|r| r["in"]["text"].as_str().unwrap()).collect();
    assert_eq!(sent, ["do the thing", "do the thing"], "{drawn}");
    assert!(!rec.iter().any(|r| r["in"]["type"] == "resend"), "nothing asked of a core with nothing to resend");
    assert!(drawn.contains("stopped by a usage limit") && drawn.contains("[the usage limit has lifted]"), "{drawn}");
    assert!(conversation_dirs(&env).iter().all(|d| !d.join("limited.json").exists()), "the state is gone");
}

/// the submits' texts and contexts the core was given, in order
fn submits(dir: &Path) -> Vec<String> {
    record(dir).iter().filter(|r| r["in"]["type"] == "submit")
        .map(|r| format!("{} {}", r["in"]["text"].as_str().unwrap_or(""), r["in"]["context"].as_str().unwrap_or(""))).collect()
}

#[test]
fn a_sent_provider_move_lifts_the_limit_and_releases_no_held_line_until_a_prompted_one() {
    // a stopped, away or asleep agent gets another's /provider: the limit lifts, but its held line waits for a line
    // from the prompt, so the move starts no turn
    let env = common::env();
    let limit = json!({"kind": "window", "window": "five_hour", "resets_at": 4_000_000_000_i64, "provider": "fake"});
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[{"limit": limit}]]}));
    let mut wire = Wire::spawn(&env, &dir);
    wire.prompt();
    wire.send(json!({"type": "line", "text": "do the thing"}));
    wire.prompt();
    wire.send(json!({"type": "line", "text": "held work", "origin": "agent"}));
    wire.prompt();
    wire.send(json!({"type": "line", "text": "/provider fake-anthropic", "origin": "harness", "by": "zz/2026-12-06-000000+1100"}));
    wire.expect("the lift", |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.starts_with("[moved to fake-anthropic")));
    wire.prompt();
    let before = submits(&dir);
    assert_eq!(before.len(), 1, "the lift released nothing: {before:?}");
    wire.send(json!({"type": "line", "text": "carry on"}));
    wire.expect("the held line's turn", |_| submits(&dir).iter().any(|s| s.contains("held work")));
    wire.quit();
}

/// the agent from `dir` on the wire, driven with raw JSONL lines: a line's origin and sender, which `Robot` can't send
struct Wire {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    seen:  Vec<String>,
}

impl Wire {
    fn spawn(env: &Env, dir: &Path) -> Wire {
        use std::io::BufRead;
        use std::process::Stdio;
        let mut cmd = env.command(dir.join(tp::AGENT_BIN));
        cmd.env("MICA_TEST_UNCAGED_CORE", "1");
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Wire { child, stdin, lines, seen: Vec::new() }
    }

    fn send(&mut self, value: Value) {
        use std::io::Write;
        writeln!(self.stdin, "{value}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// the next wire line that is JSON and matches `pred` (checked on each line, so a test of a file waits too)
    fn expect(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|_| panic!("no {what}; seen:\n{}", self.seen.join("\n")));
            self.seen.push(line.clone());
            match serde_json::from_str::<Value>(&line) {
                Ok(value) if pred(&value) => return value,
                _ => {}
            }
        }
    }

    fn prompt(&mut self) {
        self.expect("a prompt", |v| v["type"] == "prompt");
    }

    fn quit(mut self) {
        self.send(json!({"type": "quit"}));
        assert!(self.child.wait().unwrap().success(), "seen:\n{}", self.seen.join("\n"));
    }
}

// --- the core failing ------------------------------------------------------------------------

#[test]
fn a_core_that_dies_at_startup_is_reported() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"startup": [{"exit": 3}]}));
    let drawn = run(&env, &dir, &[], &[], "hello\n");
    assert!(drawn.contains("[core: fx-microloop exited]"), "{drawn}");
}

#[test]
fn a_core_on_another_protocol_is_refused() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"startup": [{"ready": 0, "protocol": 2}]}));
    let drawn = run(&env, &dir, &[], &[], "hello\n");
    assert!(drawn.contains(&format!("[core: fx-microloop speaks core protocol 2, and this harness speaks {}",
                                    microprotocol::core_wire::CORE_PROTOCOL)), "{drawn}");
}

/// a core whose `ready` claims no `instructions` has read its first configure's stable prompt: it is sent the whole one
#[test]
fn a_core_that_does_not_claim_the_instructions_is_sent_the_folded_prompt() {
    let env = common::env();
    std::fs::write(env.ms().join("AGENTS.md"), "SOME WORDS\n").unwrap();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"startup": [{"ready": 0, "features": []}]}));
    run(&env, &dir, &[], &[], "hello\n");
    let rec = record(&dir);
    assert_eq!(rec[2]["in"]["type"], "configure");
    assert_eq!(rec[3]["in"]["type"], "configure", "{rec:?}");
    let folded = rec[3]["in"]["config"]["system_prompt"].as_str().unwrap();
    assert!(folded.contains("This core reads no `<instructions>` blocks"), "{folded}");
    assert!(!rec[2]["in"]["config"]["system_prompt"].as_str().unwrap().contains("This core reads no `<instructions>` blocks"));
    assert_eq!(rec[4]["in"]["type"], "submit");
    assert!(rec[4]["in"].get("instructions").is_none(), "{rec:?}");
}

/// the other side: a core that claims `instructions` is sent the files as blocks, and the stable prompt alone
#[test]
fn a_core_that_claims_the_instructions_is_sent_the_files_in_the_submit() {
    let env = common::env();
    std::fs::write(env.ms().join("AGENTS.md"), "SOME WORDS\n").unwrap();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({}));
    run(&env, &dir, &[], &[], "hello\n");
    let rec = record(&dir);
    assert_eq!(rec[2]["in"]["type"], "configure");
    assert_eq!(rec[3]["in"]["type"], "submit", "no second configure: {rec:?}");
    let blocks = rec[3]["in"]["instructions"].as_array().unwrap_or_else(|| panic!("no instructions: {rec:?}"));
    assert!(blocks.iter().any(|b| b["text"].as_str().is_some_and(|t| t.contains("SOME WORDS"))), "{blocks:?}");
    assert!(!rec[2]["in"]["config"]["system_prompt"].as_str().unwrap().contains("SOME WORDS"), "the stable prompt holds no file text");
}

#[test]
fn a_core_that_names_no_protocol_is_refused() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"startup": [{"ready": 0, "protocol": null}]}));
    let drawn = run(&env, &dir, &[], &[], "hello\n");
    assert!(drawn.contains("[core: fx-microloop speaks no core protocol this harness can read"), "{drawn}");
}

#[test]
fn a_fatal_at_startup_is_the_core_s_own_words() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"startup": [{"fatal": "no provider key"}]}));
    let drawn = run(&env, &dir, &[], &[], "hello\n");
    assert!(drawn.contains("[core: no provider key]"), "{drawn}");
}

#[test]
fn a_core_that_dies_mid_turn_is_restarted_at_the_next_prompt() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [
        [{"ui": {"type": "answer", "text": "partial"}}, {"exit": 1}],
        [{"fatal": "the provider is down"}],
        [{"ui": {"type": "answer", "text": "back again"}}, {"turn_end": "answered"}],
    ]}));
    let drawn = run(&env, &dir, &[], &[], "one\ntwo\nthree\n");
    assert!(drawn.contains("partial") && drawn.contains("[core: fx-microloop exited]"), "{drawn}");
    assert!(drawn.contains("[core: the provider is down]"), "{drawn}");
    assert!(drawn.contains("back again"), "{drawn}");
    let starts = record(&dir).iter().filter(|r| r.get("start").is_some()).count();
    assert_eq!(starts, 3, "one start per failure, then the one that answered");
}

// --- the toolbox calls a core makes ----------------------------------------------------------

/// the moment (in the fake core's clock) of a recorded entry
fn at(rec: &[Value], key: &str, value: &Value) -> f64 {
    let entry = rec.iter().find(|r| r.get(key) == Some(value)).unwrap_or_else(|| panic!("no {key}={value} in {rec:?}"));
    entry["t"].as_f64().unwrap()
}

fn replied(rec: &[Value], mcp_id: i64) -> f64 {
    rec.iter().find(|r| r["mcp"]["id"] == mcp_id).map(|r| r["t"].as_f64().unwrap())
        .unwrap_or_else(|| panic!("no reply to {mcp_id} in {rec:?}"))
}

#[test]
fn a_call_waits_for_its_tool_use() {
    let env = common::env();
    env.write("ms/x.txt", "the file\n");
    let x = env.ms().join("x.txt").display().to_string();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"call": {"mcp_id": 1, "call_id": "c1", "name": "read-file", "args": {"path": x}}},
        {"sleep": 0.3},
        {"tool_use": "c1"},
        {"await": 1},
        // Claude's id key; never announced: served once the grace runs out
        {"call": {"mcp_id": 2, "call_id": "c2", "meta": "claudecode/toolUseId", "name": "read-file", "args": {"path": x}}},
        {"await": 2},
        // no id at all: nothing to wait for
        {"call": {"mcp_id": 3, "call_id": "", "name": "read-file", "args": {"path": x}}},
        {"await": 3},
        {"turn_end": "answered"},
    ]]}));
    run(&env, &dir, &[], &[], "read it\n");
    let rec = record(&dir);
    assert!(replied(&rec, 1) >= at(&rec, "announced", &json!("c1")), "served before its tool_use: {rec:?}");
    assert!(replied(&rec, 2) - at(&rec, "called", &json!(2)) >= 0.45, "served inside the grace: {rec:?}");
    let reply = rec.iter().find(|r| r["mcp"]["id"] == 2).unwrap();
    assert!(reply["mcp"]["result"]["content"][0]["text"].as_str().is_some_and(|t| !t.is_empty()), "{reply}");
    assert_eq!(env.log_events().iter().filter(|e| *e == "tool-call").count(), 3);
}

#[test]
fn a_call_the_core_cancels_before_it_runs_is_dropped() {
    let env = common::env();
    env.write("ms/x.txt", "the file\n");
    let x = env.ms().join("x.txt").display().to_string();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"call": {"mcp_id": 1, "call_id": "gone", "name": "read-file", "args": {"path": x}}},
        {"cancel": 1},
        {"sleep": 1.0},
        {"call": {"mcp_id": 2, "call_id": "", "name": "read-file", "args": {"path": x}}},
        {"await": 2},
        {"turn_end": "answered"},
    ]]}));
    run(&env, &dir, &[], &[], "go\n");
    let rec = record(&dir);
    assert!(rec.iter().all(|r| r["mcp"]["id"] != 1), "the cancelled call was answered: {rec:?}");
    assert_eq!(env.log_events().iter().filter(|e| *e == "tool-call").count(), 1, "only the call that stayed ran");
}

/// 101208: a cold Clear stopped the core and dropped the toolbox's receiver, so the new core's calls went
/// nowhere and its turn hung. A cold, large context (no request on record, 200% of the threshold) asks at the
/// gate, which the typed `clear` answers; the first turn then runs on the new core, and its call is served
#[test]
fn a_tool_call_after_a_cold_clear_is_served() {
    let env = common::env();
    env.write("ms/x.txt", "the file\n");
    let x = env.ms().join("x.txt").display().to_string();
    // a provider that states a cache lifetime, so the gate knows its cache can be cold
    env.write_global_config(&env.default_global_config()
        .replace("model    = \"fake-model\"\n", "model    = \"fake-model\"\nprompt-cache-ttl = \"5m\"\n"));
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"status": {"percent": 200, "resendable": false}, "turns": [[
        {"call": {"mcp_id": 1, "call_id": "", "name": "read-file", "args": {"path": x}}},
        {"await": 1},
        {"turn_end": "answered"},
    ]]}));
    let drawn = run(&env, &dir, &[], &[], "read it\nclear\n");
    assert!(drawn.contains("[context cleared before a cold resume"), "{drawn}");
    assert_eq!(starts(&dir).len(), 2, "the core was not restarted: {drawn}");
    let rec = record(&dir);
    let reply = rec.iter().find(|r| r["mcp"]["id"] == 1).unwrap_or_else(|| panic!("the call was never answered: {rec:?}"));
    // the tool itself may fail here (the nested sandbox is not there inside the sandbox): the call must have been
    // run, not refused for want of a channel
    assert!(reply["mcp"]["result"]["content"][0]["text"].as_str()
                .is_some_and(|t| !t.is_empty() && !t.contains("tool channel is closed")), "{reply}");
    let events = env.log_events();
    assert!(events.iter().any(|e| e == "cold-clear") && events.iter().filter(|e| *e == "tool-call").count() == 1, "{events:?}");
}

#[test]
fn the_tool_list_is_answered_while_the_session_is_idle() {
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({
        // the core lists its tools after it is ready, while the session waits for the human
        "startup": [{"ready": 0}, {"sleep": 0.5}, {"list": 1}, {"await": 1}],
        "turns": [[{"list": 2}, {"await": 2}, {"turn_end": "answered"}]],
    }));
    run_after_idling(&env, &dir, &[], &[], Duration::from_secs(3), "hi\n");
    let rec = record(&dir);
    assert!(replied(&rec, 1) - at(&rec, "listed", &json!(1)) < 1.0, "the idle list waited for a turn: {rec:?}");
    let tools = |mcp_id: i64| rec.iter().find(|r| r["mcp"]["id"] == mcp_id)
        .unwrap_or_else(|| panic!("no reply to {mcp_id}: {rec:?}"))["mcp"]["result"]["tools"].clone();
    assert!(tools(1).as_array().is_some_and(|t| t.iter().any(|t| t["name"] == "read-file")), "{}", tools(1));
    assert_eq!(tools(1), tools(2), "the idle list and the mid-turn list differ");
}

// --- the real micro core: what the user and the model ask of the link -------------------------

#[test]
fn a_provider_switch_from_the_model_reaches_the_core_after_the_turn() {
    let env = common::env();
    env.model.script(json!([
        {"tools": [{"id": "t1", "name": "provider", "args": {"name": "fake-anthropic"}}]},
        {"text": "switched"},
        {"text": "from anthropic"},
    ]));
    let mut robot = Robot::spawn(&env, &[]);
    robot.send("switch it\ny\nand now?\n"); // the provider tool's gate takes the y
    let (code, drawn, _) = robot.finish();
    assert_eq!(code, 0, "{drawn}");
    let paths: Vec<String> = env.model.requests().iter().map(|r| r["path"].as_str().unwrap_or("").to_string()).collect();
    assert_eq!(paths.len(), 3, "{paths:?}\n{drawn}");
    assert!(paths[0].starts_with("/openai") && paths[1].starts_with("/openai"), "the turn finishes where it began: {paths:?}");
    assert!(paths[2].starts_with("/anthropic"), "the next turn is the new provider's: {paths:?}");
}

#[test]
fn compact_convo_typed_compacts_through_the_core() {
    let env = common::env();
    env.write_global_config(&format!("{}[agent.context]\nkeep-recent-messages = 1\n", env.default_global_config()));
    env.model.script(json!([{"text": "answer one"}, {"text": "answer two"}, {"text": "the summary"}]));
    let mut robot = Robot::spawn(&env, &[]);
    robot.send("one\ntwo\n/compact-agent\n");
    let (code, drawn, _) = robot.finish();
    assert_eq!(code, 0, "{drawn}");
    assert!(drawn.contains("Compacting"), "{drawn}");
    assert_eq!(env.model.requests().len(), 3);
    // compacted: a new segment that opens with the summary
    let convo = env.conversations().pop().unwrap();
    assert_eq!(convo[0]["kind"], "compaction", "{convo}");
    assert_eq!(convo[0]["summary"], "the summary", "{convo}");
}

#[test]
fn a_claude_code_table_s_effort_reaches_the_claude_core() {
    use std::io::Write;
    let env = common::env_tcp();
    let dir = install(&env, tp::CLAUDE_CORE_BIN, json!({"turns": [[{"ui": {"type": "answer", "text": "ok"}}, {"turn_end": "answered"}]]}));
    let mut file = std::fs::OpenOptions::new().append(true).open(env.ms().join(".microspace/config.toml")).unwrap();
    file.write_all(b"\n[inference.providers.claude-code-hard]\nprotocol = \"claude-code\"\nmodel = \"claude-opus-5-5\"\neffort = \"high\"\n").unwrap();
    let drawn = run(&env, &dir, &["--provider", "claude-code-hard"], &[], "hello\n");
    assert!(drawn.contains("ok"), "{drawn}");
    assert_eq!(flag(&record(&dir)[0]["argv"], "--effort"), Some("high"));
}

/// a mid-turn core `status` reaches the front end as one `context-status`;
/// the turn's end sends none of its own (the `prompt` frame carries both)
#[test]
fn a_mid_turn_core_status_is_forwarded_as_one_context_status() {
    use std::io::{BufRead, Write};
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"status": 41}, {"ui": {"type": "answer", "text": "ok"}}, {"status": 55}, {"turn_end": "answered"}]]}));
    let mut cmd = env.command(dir.join(tp::AGENT_BIN));
    cmd.env("MICA_TEST_UNCAGED_CORE", "1");
    let mut child = cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut frames: Vec<Value> = Vec::new();
    let mut prompts = 0;
    let mut line = String::new();
    while prompts < 2 {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed early: {frames:?}");
        let frame: Value = serde_json::from_str(&line).unwrap();
        if frame["type"] == "prompt" {
            prompts += 1;
            if prompts == 1 {
                writeln!(stdin, "{}", json!({"type": "line", "text": "hello"})).unwrap();
            }
        }
        frames.push(frame);
    }
    drop(stdin);
    let _ = child.wait();
    let reports: Vec<&Value> = frames.iter().filter(|f| f["type"] == "context-status").collect();
    let percents: Vec<i64> = reports.iter().map(|f| f["percent"].as_i64().unwrap()).collect();
    assert_eq!(percents, [41, 55], "{frames:?}");
    // no cache has been written in this session: the field is absent, not null
    assert!(reports.iter().all(|f| f.get("cache_expires_at").is_none()), "{reports:?}");
}

/// a core's `usage` gives the front end the request's size and the recommended maximum: one `context-status`
/// right after it, and the next `prompt`; the first prompt (no usage yet) carries the maximum and no size (075216)
#[test]
fn a_usage_gives_the_front_end_the_context_size_and_the_recommended_maximum() {
    use std::io::{BufRead, Write};
    let env = common::env();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"ui": {"type": "usage", "input": 134000, "output": 5}}, {"ui": {"type": "answer", "text": "ok"}}, {"turn_end": "answered"}]]}));
    let mut cmd = env.command(dir.join(tp::AGENT_BIN));
    cmd.env("MICA_TEST_UNCAGED_CORE", "1");
    let mut child = cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut frames: Vec<Value> = Vec::new();
    let mut prompts = 0;
    let mut line = String::new();
    while prompts < 2 {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed early: {frames:?}");
        let frame: Value = serde_json::from_str(&line).unwrap();
        if frame["type"] == "prompt" {
            prompts += 1;
            if prompts == 1 {
                writeln!(stdin, "{}", json!({"type": "line", "text": "hello"})).unwrap();
            }
        }
        frames.push(frame);
    }
    drop(stdin);
    let _ = child.wait();
    let prompts: Vec<&Value> = frames.iter().filter(|f| f["type"] == "prompt").collect();
    assert!(prompts[0].get("tokens").is_none(), "no usage yet: no size {:?}", prompts[0]);
    assert_eq!(prompts[0]["max_tokens"], json!(100000), "the default maximum rides on every prompt");
    assert_eq!(prompts[1]["tokens"], json!(134000), "{frames:?}");
    let sized: Vec<&Value> = frames.iter().filter(|f| f["type"] == "context-status" && f.get("tokens").is_some()).collect();
    assert_eq!(sized.len(), 1, "one context-status after the usage: {frames:?}");
    assert_eq!((sized[0]["tokens"].clone(), sized[0]["max_tokens"].clone()), (json!(134000), json!(100000)));
}

/// a reply is filed with the usage of the request that made it (the `usage` event comes just before the reply
/// entry), so a replay carries it: the live turn's figures survive a reload. A reply with no usage before it
/// (the claude core sends none) carries none, and one usage serves one reply
#[test]
fn an_assistant_entry_carries_the_usage_the_core_reported_just_before_it() {
    let env = common::env();
    let reply = |text: &str| json!({"entry": {"kind": "assistant", "at": "2026-11-26T08:00:00+08:00", "text": text}});
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"ui": {"type": "usage", "input": 100, "cache_read": 30, "output": 5, "latency_ms": 900, "ttft_ms": 250}},
        reply("one"), reply("two"),
        {"ui": {"type": "usage"}}, reply("three"),
        {"turn_end": "answered"}]]}));
    run(&env, &dir, &[], &[], "hello\n");
    let convo = conversation_dirs(&env).pop().unwrap();
    let segment = microprotocol_testkit::current_segment(&convo).unwrap();
    let replies: Vec<Value> = microprotocol_testkit::segment_entries(&segment).into_iter().filter(|e| e["kind"] == "assistant").collect();
    let texts: Vec<&str> = replies.iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["one", "two", "three"]);
    assert_eq!(replies[0]["usage"], json!({"input": 100, "cache_read": 30, "output": 5, "latency_ms": 900, "ttft_ms": 250}));
    assert!(replies[1].get("usage").is_none(), "one usage serves one reply: {}", replies[1]);
    assert!(replies[2].get("usage").is_none(), "a usage that reported nothing leaves none: {}", replies[2]);
}

/// each `tool_call` entry the core sends is filed with where its call runs (`sandboxed`), as its banner says:
/// a call `unsandboxed: true` ran on the host, a plain one in the sandbox, and one the harness refuses nowhere
#[test]
fn a_tool_call_entry_is_filed_with_where_its_call_runs() {
    let env = common::env();
    let call = |id: &str, arguments: Value| json!({"entry": {"kind": "tool_call", "at": "2026-12-01T16:00:00+11:00",
                                                             "call_id": id, "tool": "run-shell", "arguments": arguments}});
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        call("c1", json!({"command": "ls"})),
        call("c2", json!({"command": "ls", "unsandboxed": true})),
        call("c3", json!({"command": "ls", "unsandboxed": "yes"})),
        {"turn_end": "answered"}]]}));
    run(&env, &dir, &[], &[], "hello\n");
    let convo = conversation_dirs(&env).pop().unwrap();
    let segment = microprotocol_testkit::current_segment(&convo).unwrap();
    let marks: Vec<(String, Value)> = microprotocol_testkit::segment_entries(&segment).into_iter().filter(|e| e["kind"] == "tool_call")
        .map(|e| (e["call_id"].as_str().unwrap().to_string(), e["sandboxed"].clone())).collect();
    assert_eq!(marks, [("c1".to_string(), json!(true)), ("c2".to_string(), json!(false)), ("c3".to_string(), json!(true))]);
}

/// a model call's live `tool-banner` says where the call runs: a sandboxed tool in the sandbox, a call
/// `unsandboxed: true` on the host, even when the human declines it at the y/N; a call refused (a bad
/// `unsandboxed`) draws no banner, its mark is on its `tool_call` entry alone
#[test]
fn a_model_call_s_banner_says_where_it_runs() {
    let env = common::env();
    env.write("ms/x.txt", "the file\n");
    let x = env.ms().join("x.txt").display().to_string();
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"call": {"mcp_id": 1, "call_id": "", "name": "read-file", "args": {"path": x}}}, {"await": 1},
        {"call": {"mcp_id": 2, "call_id": "", "name": "run-shell", "args": {"command": "ls", "unsandboxed": "yes"}}}, {"await": 2},
        {"call": {"mcp_id": 3, "call_id": "", "name": "run-shell", "args": {"command": "ls", "unsandboxed": true}}}, {"await": 3},
        {"turn_end": "answered"},
    ]]}));
    run(&env, &dir, &[], &[], "go\nn\n"); // the typed queue declines the host call's gate
    let banners: Vec<(String, Value)> = std::fs::read_to_string(dir.join("wire.jsonl")).unwrap().lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["type"] == "tool-banner" && v["tool"].as_str().is_some_and(|t| !t.is_empty()))
        .map(|v| (v["tool"].as_str().unwrap().to_string(), v["sandboxed"].clone())).collect();
    assert_eq!(banners, [("read-file".to_string(), json!(true)), ("run-shell".to_string(), json!(false))], "{banners:?}");
}

/// every file under `dir` (but `skip`) that holds `needle`
fn files_holding(dir: &Path, skip: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return found };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == skip || path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            found.extend(files_holding(&path, skip, needle));
        } else if std::fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle)) {
            found.push(path);
        }
    }
    found
}

/// a core's `thinking-delta` is passed to the client as it came, and is live only: its text is in no
/// conversation segment and no log
#[test]
fn a_core_s_thinking_delta_reaches_the_client_and_is_never_kept() {
    let env = common::env();
    let marker = "zq-thinking-marker-7431";
    let dir = install(&env, tp::MICRO_CORE_BIN, json!({"turns": [[
        {"ui": {"type": "thinking-delta", "text": marker}},
        {"ui": {"type": "answer", "text": "done thinking"}},
        {"entry": {"kind": "assistant", "at": "2026-12-23T08:00:00+11:00", "text": "kept reply"}},
        {"turn_end": "answered"},
    ]]}));
    run(&env, &dir, &[], &[], "go\n");
    let wire = std::fs::read_to_string(dir.join("wire.jsonl")).unwrap();
    let sent: Vec<Value> = wire.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| v["type"] == "thinking-delta").collect();
    assert_eq!(sent, [json!({"type": "thinking-delta", "text": marker})], "{wire}");
    // the search does reach the conversation: the assistant entry is kept in its segment
    assert!(!files_holding(&env.root, &dir, "kept reply").is_empty(), "the search finds the kept entry");
    let kept = files_holding(&env.root, &dir, marker);
    assert!(kept.is_empty(), "the thinking text must be kept nowhere: {kept:?}");
}

// --- MCP servers through the claude core's toolbox socket ---------------------------------------
//
// The claude core reaches the harness's tools over the toolbox socket (nanomcp relays it): the
// fake core stands in for it, speaking the same `tools/list` and `tools/call`. These need mitp's
// `mcp-fixture-server` and an installed toolbox that hosts MCP; see `common::mcp_rig`.

/// the fake claude core set up for the MCP fixture as server `fixture`
fn mcp_claude(env: &Env, rig: &common::McpRig, extra: &str, turn: Value) -> PathBuf {
    common::write_mcp_config(env, rig, None, extra);
    let dir = install(env, tp::CLAUDE_CORE_BIN, json!({"turns": [turn]}));
    common::use_mcp_toolbox(&dir, rig);
    dir
}

fn reply_to(rec: &[Value], mcp_id: i64) -> Value {
    rec.iter().find(|r| r["mcp"]["id"] == mcp_id).unwrap_or_else(|| panic!("no reply to {mcp_id}: {rec:?}"))["mcp"]["result"].clone()
}

#[test]
fn the_claude_core_lists_and_calls_an_mcp_servers_tools() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env_tcp(); // the claude core needs the session proxy
    let dir = mcp_claude(&env, &rig, "", json!([
        {"list": 1}, {"await": 1},
        {"call": {"mcp_id": 2, "call_id": "", "name": "fixture__echo", "args": {"text": "hello fixture"}}}, {"await": 2},
        {"call": {"mcp_id": 3, "call_id": "", "name": "fixture__image", "args": {}}}, {"await": 3},
        {"turn_end": "answered"},
    ]));
    run(&env, &dir, &["--provider", "claude-code-opus"], &[], "go\n");
    let rec = record(&dir);
    let tools = reply_to(&rec, 1)["tools"].clone();
    let names: Vec<&str> = tools.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"fixture__echo") && names.contains(&"fixture__image"), "{names:?}");
    assert!(names.contains(&"read-file"), "the harness's own tools stay listed: {names:?}");
    let echo = reply_to(&rec, 2);
    assert!(echo["content"][0]["text"].as_str().is_some_and(|t| t.contains("hello fixture")), "{echo}");
    assert!(echo["isError"] != json!(true), "{echo}");
    let image = reply_to(&rec, 3);
    assert!(image["content"].as_array().unwrap().iter().any(|c| c["type"] == "image"), "{image}");
}

#[test]
fn the_claude_core_s_call_to_a_per_call_server_waits_for_the_human() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env_tcp(); // the claude core needs the session proxy
    let dir = mcp_claude(&env, &rig, "approval = \"call\"\n", json!([
        {"call": {"mcp_id": 1, "call_id": "", "name": "fixture__echo", "args": {"text": "first"}}}, {"await": 1},
        {"call": {"mcp_id": 2, "call_id": "", "name": "fixture__echo", "args": {"text": "second"}}}, {"await": 2},
        {"turn_end": "answered"},
    ]));
    // the typed queue answers each gate in turn: the first declined, the second allowed
    let drawn = run(&env, &dir, &["--provider", "claude-code-opus"], &[], "go\nn\ny\n");
    let rec = record(&dir);
    assert_eq!(drawn.matches("fixture echo").count(), 2, "{drawn}");
    // the same to the model as a declined built-in tool: an error, with the text
    assert!(reply_to(&rec, 1)["content"][0]["text"].as_str().is_some_and(|t| t.contains("declined")), "{}", reply_to(&rec, 1));
    assert_eq!(reply_to(&rec, 1)["isError"], json!(true), "{}", reply_to(&rec, 1));
    let second = reply_to(&rec, 2);
    assert!(second["content"][0]["text"].as_str().is_some_and(|t| t.contains("second")), "{second}");
}

#[test]
fn the_claude_core_cancelling_a_slow_mcp_call_frees_the_server() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env_tcp(); // the claude core needs the session proxy
    let dir = mcp_claude(&env, &rig, "", json!([
        {"call": {"mcp_id": 1, "call_id": "", "name": "fixture__slow", "args": {"ms": 60000}}},
        {"sleep": 1.5},
        {"cancel": 1},
        {"call": {"mcp_id": 2, "call_id": "", "name": "fixture__echo", "args": {"text": "after the cancel"}}}, {"await": 2},
        {"turn_end": "answered"},
    ]));
    let started = std::time::Instant::now();
    run(&env, &dir, &["--provider", "claude-code-opus"], &[], "go\n");
    assert!(started.elapsed() < Duration::from_secs(30), "the slow call held the server: {:?}", started.elapsed());
    let rec = record(&dir);
    let after = reply_to(&rec, 2);
    assert!(after["content"][0]["text"].as_str().is_some_and(|t| t.contains("after the cancel")), "{after}");
}
