//! MCP servers end to end, through the micro core: the harness, the installed
//! toolbox (the MCP host) and mitp's `mcp-fixture-server`, the model a scripted
//! one. The claude core's side of the link (a core that relays `tools/list` and
//! `tools/call` over the toolbox's MCP socket) is in cores.rs.
//!
//! These need binaries that are not built beside the tests: the fixture (build
//! it from mitp's public tag (the one `Cargo.toml` pins) with `cargo install --locked --git ... --tag TAG
//! microprotocol-testkit --bin mcp-fixture-server --root tmp/mcp-fixture`, or set
//! `MICA_MCP_FIXTURE`) and an
//! installed toolbox that hosts MCP. Without them each test says so and passes; under CI (`CI` set) it fails.
//! The fixture is loose against the newer spec, so they test behaviour.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use microprotocol as tp;
mod common;

use common::McpRig;
use microprotocol_testkit::Env;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// slower than the other tests' wait: a server is spawned under a seatbelt
const PATIENCE: Duration = Duration::from_secs(40);

fn sibling(name: &str) -> PathBuf {
    PathBuf::from(BIN).with_file_name(name)
}

/// a private install dir: the harness, the micro core and the proxy as built
/// beside the tests, and the rig's toolbox
fn install(env: &Env, rig: &McpRig) -> PathBuf {
    let dir = env.root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    for name in [tp::AGENT_BIN, tp::MICRO_CORE_BIN, tp::PROXY_BIN] {
        if std::fs::hard_link(sibling(name), dir.join(name)).is_err() {
            std::fs::copy(sibling(name), dir.join(name)).unwrap();
        }
    }
    common::use_mcp_toolbox(&dir, rig);
    dir.join(tp::AGENT_BIN)
}

/// the front end of a JSONL session: every line read is kept
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    seen: Vec<Value>,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Client {
    fn start(env: &Env, bin: &std::path::Path) -> Client {
        let mut child = env.command(bin).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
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
        Client { child, stdin, lines, seen: Vec::new(), stderr }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    fn expect(&mut self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|_| {
                let seen: Vec<String> = self.seen.iter().map(Value::to_string).collect();
                panic!("no {what} line; saw:\n{}\nstderr:\n{}", seen.join("\n"), self.stderr.lock().unwrap())
            });
            let value: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line:?}"));
            self.seen.push(value.clone());
            if pred(&value) {
                return value;
            }
        }
    }

    fn expect_type(&mut self, kind: &str) -> Value {
        self.expect(kind, |v| v["type"] == kind)
    }

    /// a notice (any voice) whose text holds `part`
    fn expect_notice(&mut self, part: &str) -> Value {
        self.expect(part, |v| v["type"] == "notice" && v["text"].as_str().is_some_and(|t| t.contains(part)))
    }

    fn submit_after_prompt(&mut self, text: &str) {
        self.expect_type("prompt");
        self.send(&json!({"type": "line", "text": text}).to_string());
    }

    /// every line seen so far of `kind`
    fn all(&self, kind: &str) -> Vec<Value> {
        self.seen.iter().filter(|v| v["type"] == kind).cloned().collect()
    }

    fn quit(&mut self) -> i32 {
        self.expect_type("prompt");
        self.send(r#"{"type": "quit"}"#);
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code().unwrap_or(-1);
            }
            assert!(Instant::now() < deadline, "the session did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// the tool messages the model was sent, by call id, as text
fn tool_results(env: &Env) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for request in env.model.requests() {
        for message in request["body"]["messages"].as_array().cloned().unwrap_or_default() {
            if message["role"] == "tool" {
                let id = message["tool_call_id"].as_str().unwrap_or("").to_string();
                if !out.iter().any(|(i, _)| *i == id) {
                    out.push((id, message["content"].to_string()));
                }
            }
        }
    }
    out
}

fn result_of(env: &Env, id: &str) -> String {
    tool_results(env).into_iter().find(|(i, _)| i == id).unwrap_or_else(|| panic!("no result for {id}: {:?}", tool_results(env))).1
}

fn mcp_source() -> Value {
    json!({"kind": "mcp", "server": "fixture"})
}

// --- the tools, a text result, an image result ------------------------------------------------

#[test]
fn a_servers_tools_reach_the_model_and_its_text_and_image_results_come_back() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "always = true\n");
    let bin = install(&env, &rig);
    env.model.script(json!([
        {"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "hello mcp"}},
                   {"id": "i1", "name": "fixture__image", "args": {}},
                   {"id": "a1", "name": "fixture__add", "args": {"a": 2, "b": 3}}]},
        {"text": "done"},
    ]));
    let mut client = Client::start(&env, &bin);
    client.submit_after_prompt("go");
    client.expect_type("answer");
    // the model's list: the fixture's tools, last, under `<server>__<tool>`
    let sent = env.model.requests();
    let names: Vec<String> = sent[0]["body"]["tools"].as_array().unwrap().iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect();
    for tool in ["fixture__echo", "fixture__image", "fixture__add", "fixture__slow"] {
        assert!(names.contains(&tool.to_string()), "{tool} in {names:?}");
    }
    // the harness's `source` mark is its own: the provider's request carries none (the micro core
    // is on mitp v4.5.0, which drops it on decode; this guards its move to v5.x)
    for tool in sent[0]["body"]["tools"].as_array().unwrap() {
        assert!(tool.get("source").is_none() && tool["function"].get("source").is_none(), "a tool with a source: {tool}");
    }
    let first = names.iter().position(|n| n.starts_with("fixture__")).unwrap();
    // (the loop's own `find-tools` may follow them: it is added to the list after the harness's)
    assert!(names[first..].iter().all(|n| n.starts_with("fixture__") || n == "find-tools"), "the MCP tools go last: {names:?}");
    // the banners name the server as their source, and a sandboxed stdio server asks nobody
    let banners = client.all("tool-banner");
    assert_eq!(banners.len(), 3, "{banners:?}");
    for banner in &banners {
        assert_eq!(banner["source"], mcp_source(), "{banner}");
        assert_eq!(banner["attention"], "plain", "{banner}");
    }
    assert_eq!(banners[0]["tool"], "fixture__echo");
    assert!(client.all("approve").is_empty(), "a sandboxed server asks nothing");
    assert!(client.all("tool-result").iter().all(|r| r["ok"] == true), "{:?}", client.all("tool-result"));
    assert!(result_of(&env, "e1").contains("hello mcp"), "{}", result_of(&env, "e1"));
    assert!(result_of(&env, "a1").contains('5'), "{}", result_of(&env, "a1"));
    // the image went to the model as an attachment, whatever the wire shape
    let image = env.model.requests().iter().any(|r| r["body"].to_string().contains("image"));
    assert!(image, "the image reached the model");
    // the conversation is a package (`agents/<name>.agent/`) or in the old store (`.microspace/agents/`), by where the
    // agent's home is: look through the whole microspace, not in one place
    let on_disk = walk(&env.ms());
    // a png counts only inside a conversation store, never in the transfer folder where a refused move leaves it
    // (the tests' package suffix may be `.agent-test`)
    let in_store = |p: &PathBuf| {
        let parts: Vec<String> = p.strip_prefix(env.ms()).unwrap_or(p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        parts.windows(2).any(|w| w[0] == ".microspace" && w[1] == "agents")
            || parts.iter().any(|c| c.ends_with(".agent") || c.ends_with(".agent-test"))
    };
    let attached = on_disk.iter().any(|p| p.extension().is_some_and(|e| e == "png") && in_store(p));
    // what is on disk and what the harness said, so a failure on another machine shows why
    assert!(attached, "the image is kept with the conversation; files: {on_disk:?}; notices: {:?}; tool results: {:?}", client.all("notice"), client.all("tool-result"));
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_server_without_always_has_its_tools_deferred_so_the_model_is_not_sent_them() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "");
    let bin = install(&env, &rig);
    env.model.script(json!([{"text": "done"}]));
    let mut client = Client::start(&env, &bin);
    client.submit_after_prompt("go");
    client.expect_type("answer");
    let names: Vec<String> = env.model.requests()[0]["body"]["tools"].as_array().unwrap().iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect();
    assert!(names.iter().all(|n| !n.starts_with("fixture__")), "deferred, so not sent: {names:?}");
    assert!(names.contains(&"find-tools".to_string()), "the model can search for them: {names:?}");
    assert_eq!(client.quit(), 0);
}

fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

// --- the gate ----------------------------------------------------------------------------------

#[test]
fn a_per_call_server_asks_before_each_call() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "approval = \"call\"\n");
    let bin = install(&env, &rig);
    env.model.script(json!([
        {"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "first"}}]},
        {"tools": [{"id": "e2", "name": "fixture__echo", "args": {"text": "second"}}]},
        {"text": "done"},
    ]));
    let mut client = Client::start(&env, &bin);
    client.submit_after_prompt("go");
    let ask = client.expect_type("approve");
    assert!(ask["command"].as_str().unwrap().contains("MCP server fixture: echo"), "{ask}");
    assert!(ask["detail"].as_str().unwrap().contains("first"), "the arguments are shown: {ask}");
    client.send(r#"{"type":"decision","answer":"n: not that"}"#);
    let ask = client.expect_type("approve");
    assert!(ask["detail"].as_str().unwrap().contains("second"), "{ask}");
    client.send(r#"{"type":"decision","answer":"y"}"#);
    client.expect_type("answer");
    let banners = client.all("tool-banner");
    assert!(banners.iter().all(|b| b["attention"] == "stop" && b["source"] == mcp_source()), "{banners:?}");
    let results = client.all("tool-result");
    assert_eq!((results[0]["ok"].clone(), results[1]["ok"].clone()), (json!(false), json!(true)), "{results:?}");
    assert!(result_of(&env, "e1").contains("not that"), "the decline's comment goes to the model: {}", result_of(&env, "e1"));
    assert!(result_of(&env, "e2").contains("second"), "{}", result_of(&env, "e2"));
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_host_run_server_is_flagged_and_asks_per_call_unless_told_not_to() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "trust = \"host\"\napproval = \"none\"\n");
    let bin = install(&env, &rig);
    env.model.script(json!([{"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "from the host"}}]}, {"text": "done"}]));
    let mut client = Client::start(&env, &bin);
    // a server outside the sandbox is a thing to see
    client.expect_notice("fixture");
    client.submit_after_prompt("go");
    client.expect_type("answer");
    assert!(client.all("approve").is_empty());
    assert!(result_of(&env, "e1").contains("from the host"));
    assert_eq!(client.quit(), 0);
}

// --- ^C, a server that dies, a server that will not start -----------------------------------

#[test]
fn an_interrupt_cancels_a_slow_call_and_the_server_serves_the_next() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "");
    let bin = install(&env, &rig);
    env.model.script(json!([{"tools": [{"id": "s1", "name": "fixture__slow", "args": {"ms": 60000}}]}, {"text": "after"}]));
    let mut client = Client::start(&env, &bin);
    client.submit_after_prompt("go");
    client.expect_type("tool-banner");
    std::thread::sleep(Duration::from_millis(1500)); // the call is in the server's hands
    let sent = Instant::now();
    client.send(r#"{"type": "interrupt"}"#);
    // ^C during a tool is that tool's result (the model may still answer it): the call ends
    // promptly, not at the server's own 60 s
    let result = client.expect_type("tool-result");
    assert!(sent.elapsed() < Duration::from_secs(20), "the cancel took {:?}", sent.elapsed());
    assert_eq!((result["ok"].clone(), result["call"].clone()), (json!(false), json!("s1")), "{result}");
    client.expect_type("prompt");
    env.model.script(json!([{"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "still here"}}]}, {"text": "done"}]));
    client.send(&json!({"type": "line", "text": "again"}).to_string());
    client.expect_type("answer");
    assert!(result_of(&env, "e1").contains("still here"), "{}", result_of(&env, "e1"));
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_server_that_fails_to_start_is_a_banner_with_its_stderr_and_the_session_goes_on() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, Some("/bin/sh"), "args = [\"-c\", \"echo boom-from-the-server >&2; exit 1\"]\n");
    let bin = install(&env, &rig);
    env.model.script(json!([{"text": "fine"}]));
    let mut client = Client::start(&env, &bin);
    let banner = client.expect_notice("did not start");
    let text = banner["text"].as_str().unwrap();
    assert!(text.contains("fixture") && text.contains("boom-from-the-server"), "{banner}");
    client.submit_after_prompt("hi");
    client.expect_type("answer");
    let names = env.model.requests()[0]["body"]["tools"].to_string();
    assert!(!names.contains("fixture__"), "a server that is not up lists no tools");
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_command_that_does_not_exist_is_reported_as_not_started() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, Some("/nonexistent/mcp-server"), "");
    let bin = install(&env, &rig);
    env.model.script(json!([{"text": "fine"}]));
    let mut client = Client::start(&env, &bin);
    client.expect_notice("did not start");
    client.submit_after_prompt("hi");
    client.expect_type("answer");
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_server_that_dies_mid_call_fails_that_call_and_the_next_call_restarts_it() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    common::write_mcp_config(&env, &rig, None, "");
    let bin = install(&env, &rig);
    env.model.script(json!([
        {"tools": [{"id": "x1", "name": "fixture__crash", "args": {}}]},
        {"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "anyone"}}]},
        {"text": "done"},
    ]));
    let mut client = Client::start(&env, &bin);
    client.submit_after_prompt("go");
    client.expect_type("answer");
    let results = client.all("tool-result");
    assert_eq!(results[0]["ok"], json!(false), "{results:?}");
    assert!(results[0]["summary"].as_str().unwrap().contains("exited during the call"), "{results:?}");
    assert_eq!(results[1]["ok"], json!(true), "the next call restarts the server: {results:?}");
    assert!(result_of(&env, "e1").contains("anyone"), "{}", result_of(&env, "e1"));
    assert_eq!(client.quit(), 0);
}

#[test]
fn a_server_that_cannot_restart_is_down_its_calls_fail_and_the_session_goes_on() {
    let Some(rig) = common::mcp_rig() else { return };
    let env = common::env();
    // a copy of the fixture, removed once it is running: its crash is then final
    let copy_dir = env.root.join("fixture-copy");
    std::fs::create_dir_all(&copy_dir).unwrap();
    let copy = copy_dir.join("mcp-fixture-server");
    std::fs::copy(&rig.fixture, &copy).unwrap();
    let copied = McpRig { fixture: std::fs::canonicalize(&copy).unwrap(), toolbox: rig.toolbox.clone() };
    common::write_mcp_config(&env, &copied, None, "");
    let bin = install(&env, &copied);
    env.model.script(json!([
        {"tools": [{"id": "x1", "name": "fixture__crash", "args": {}}]},
        // each call after the crash is a restart that fails; the toolbox gives up on the third
        {"tools": [{"id": "e1", "name": "fixture__echo", "args": {"text": "anyone"}}]},
        {"tools": [{"id": "e2", "name": "fixture__echo", "args": {"text": "anyone"}}]},
        {"tools": [{"id": "e3", "name": "fixture__echo", "args": {"text": "anyone"}}]},
        {"tools": [{"id": "e4", "name": "fixture__echo", "args": {"text": "anyone"}}]},
        {"text": "done"},
    ]));
    let mut client = Client::start(&env, &bin);
    // the prompt comes once the servers have connected: the server is running, so its file can go
    client.expect_type("prompt");
    std::fs::remove_file(&copy).unwrap();
    client.send(&json!({"type": "line", "text": "go"}).to_string());
    let down = client.expect_notice("is down");
    assert!(down["text"].as_str().unwrap().contains("fixture"), "{down}");
    client.expect_type("answer");
    let results = client.all("tool-result");
    assert_eq!(results.len(), 5, "{results:?}");
    assert!(results.iter().all(|r| r["ok"] == json!(false)), "{results:?}");
    assert!(result_of(&env, "e4").contains("down"), "{}", result_of(&env, "e4"));
    assert_eq!(client.quit(), 0);
}
