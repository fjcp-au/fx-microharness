//! The harness scenarios as self-contained tests: each runs the real
//! `fx-microharness` binary in a throwaway microspace against the scripted fake
//! model, and compares everything observable --- exit code, stdout, stderr,
//! the conversation file, the requests the model saw, the usage log and the
//! session log's events --- with a golden file.
//! `UPDATE_GOLDEN=1 cargo test` rewrites them after an intended change.

use std::path::PathBuf;

mod common;

use microprotocol_testkit::{golden, Env};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.txt"))
}

/// MICA's own version, shown as `<VERSION>` in the goldens, so a release that bumps it leaves them passing; only
/// where no digit sits on either side, so `3.5.1` leaves `13.5.10` alone
fn mask_version(doc: &str) -> String {
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    let digit_at = |i: Option<&u8>| i.is_some_and(u8::is_ascii_digit);
    let (mut out, mut from) = (String::with_capacity(doc.len()), 0);
    for (at, _) in doc.match_indices(VERSION) {
        let end = at + VERSION.len();
        if at >= from && !digit_at(at.checked_sub(1).and_then(|i| doc.as_bytes().get(i))) && !digit_at(doc.as_bytes().get(end)) {
            out.push_str(&doc[from..at]);
            out.push_str("<VERSION>");
            from = end;
        }
    }
    out.push_str(&doc[from..]);
    out
}

/// no golden names MICA's version: each shows it masked, as the scenarios write it
#[test]
fn the_goldens_name_no_version() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let named: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| std::fs::read_to_string(p).unwrap().contains(env!("CARGO_PKG_VERSION")))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert!(named.is_empty(), "goldens naming version {}: {named:?}", env!("CARGO_PKG_VERSION"));
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(mask_version(&format!("v{v} and 1.2.3, not 1{v}0")), format!("v<VERSION> and 1.2.3, not 1{v}0"));
}

/// the toolbox and the session proxy, built beside the harness from their
/// own repositories
fn toolbox_built() {
    for (name, repo) in [("fx-microtoolbox", "../fx-microtoolbox"), ("fx-microproxy", "../fx-microproxy")] {
        let path = PathBuf::from(BIN).with_file_name(name);
        assert!(path.exists(), "{} missing: build {repo} into tmp/target (release-gate and regen-goldens do)", path.display());
    }
}

/// the usage rows with volatile values reduced to their type names
fn usage_keys(rows: &[Value]) -> Value {
    const KEEP: [&str; 9] = [
        "model", "provider", "service_tier", "prompt_tokens", "cached_prompt_tokens",
        "completion_tokens", "total_tokens", "reasoning_tokens", "error",
    ];
    Value::Array(
        rows.iter()
            .map(|row| {
                let obj = row.as_object().cloned().unwrap_or_default();
                Value::Object(
                    obj.into_iter()
                        .map(|(k, v)| {
                            let v = if KEEP.contains(&k.as_str()) {
                                v
                            } else {
                                json!(match v {
                                    Value::Null => "NoneType",
                                    Value::Bool(_) => "bool",
                                    Value::Number(n) if n.is_f64() => "float",
                                    Value::Number(_) => "int",
                                    Value::String(_) => "str",
                                    Value::Array(_) => "list",
                                    Value::Object(_) => "dict",
                                })
                            };
                            (k, v)
                        })
                        .collect(),
                )
            })
            .collect(),
    )
}

/// a request's measured times, which differ run to run, set to 0 wherever an entry carries `usage`
fn steady_times(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::Object(usage)) = map.get_mut("usage") {
                for key in ["latency_ms", "ttft_ms"] {
                    if let Some(time) = usage.get_mut(key) {
                        *time = json!(0);
                    }
                }
            }
            map.values_mut().for_each(steady_times);
        }
        Value::Array(items) => items.iter_mut().for_each(steady_times),
        _ => {}
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap()
}

/// the testkit's tiered Env (the shipped defaults as tier 1, the fixture the
/// user's tier 2), the fixture adjusted for the harness: the defaults' alert
/// sound silenced, as the fixture has none, and its `path = "*"` read dropped,
/// which in tier 2 would shadow the defaults' denies and be warned of; the fixture's read allow for the
/// test root holds the test home's secrets, so that declaration says `secret = "ok"`
fn split_env() -> common::TestEnv {
    let env = Env::new_tiered_unix(Some(&microharness_config::config::tiers::shipped_defaults()));
    common::equip(&env);
    let root = std::fs::canonicalize(&env.root).unwrap();
    let fixture = env.tiered_fixture().replacen(&format!("path = \"{}/\" }}", root.display()), &format!("path = \"{}/\", secret = \"ok\" }}", root.display()), 1);
    let fixture = fixture
        .replace("[conversation]\n", "[conversation]\nalert-sound-path = \"\"\n")
        .replace("  { action = \"allow\", op = \"files-read\", path = \"*\" },\n", "");
    // the session log's events are debug lines
    env.write_global_local_config(&format!("{fixture}\n{}", common::DEBUG_LOG));
    common::TestEnv::wrap(env)
}

/// run one scenario and compare it with its golden file; `pinned`, when not empty, are the only log events it keeps
/// (the ones the scenario is about), so a start-up event of the core's or the toolbox's doesn't move its golden
fn scenario(name: &str, replies: Value, args: &[&str], pre: &str, pinned: &[&str]) {
    toolbox_built();
    let env = split_env();
    let mut doc = String::new();
    if !pre.is_empty() {
        // the pre-steps' own replies come first in the script
        env.model.script(replies.clone());
        let pre_run = env.sh(BIN, pre);
        doc.push_str(&format!("=== pre-output (exit {})\n{}{}\n", pre_run.code, common::mask_proxy_ports(&pre_run.stdout), drop_log_lines(&pre_run.stderr)));
    } else {
        env.model.script(replies.clone());
    }
    // the scenarios' `-c TEXT` shape: the client submits one line and ends the
    // session after the turn. A startup failure still exits through the
    // client's path (the core's code, negative is impossible here)
    let text_arg = args.iter().position(|a| *a == "-c").map(|i| args[i + 1]);
    let run = match text_arg {
        Some(text) => {
            let args: Vec<&str> = args.iter().filter(|a| **a != "-c" && **a != text).copied().collect();
            microprotocol_testkit::run_one_shot(&env, &args, text)
        }
        None => env.run(BIN, args),
    };
    let requests: Vec<Value> = env.requests_stripped().into_iter().map(mask_system_blocks).collect();
    doc.push_str(&format!("=== args\n{}\n", args.iter().filter(|a| **a != "-c").copied().collect::<Vec<_>>().join(" ")));
    doc.push_str(&format!("=== exit\n{}\n", run.code));
    doc.push_str(&format!("=== stdout\n{}\n", mask_dropped_names(&common::mask_proxy_ports(&run.stdout))));
    doc.push_str(&format!("=== stderr\n{}\n", drop_log_lines(&run.stderr)));
    let mut convos = env.conversations();
    convos.iter_mut().for_each(steady_times);
    doc.push_str(&format!("=== conversations\n{}\n", env.norm(&pretty(&Value::Array(convos)))));
    doc.push_str(&format!("=== requests\n{}\n", env.norm(&pretty(&Value::Array(requests)))));
    let tool_names: Vec<Value> = env
        .model
        .requests()
        .iter()
        .map(|r| {
            json!(r["body"]["tools"]
                .as_array()
                .map(|ts| ts.iter().map(|t| t["function"]["name"].as_str().or(t["name"].as_str()).unwrap_or("?").to_string()).collect::<Vec<_>>()))
        })
        .collect();
    doc.push_str(&format!("=== tools-sent (names)\n{}\n", serde_json::to_string(&tool_names).unwrap()));
    doc.push_str(&format!("=== usage\n{}\n", env.norm(&pretty(&usage_keys(&env.usage())))));
    // the harness's own events (the core's are in its own log, fx-microloop's to test); the core's stderr is its log
    // lines, with timing of their own
    let events: Vec<String> = common::harness_events(&env).into_iter().map(|(kind, _)| kind)
        .filter(|e| e != "core-stderr" && (pinned.is_empty() || pinned.contains(&e.as_str()))).collect();
    doc.push_str(&format!("=== log-events\n{}\n", events.join("\n")));
    // the goldens show the real package names: a debug build's test suffix (`.agent-test`) reads as `.agent`
    golden(golden_path(name), &mask_version(&doc.replace(&microprotocol_util::locations::package_suffix(), ".agent")));
}

/// stderr without the children's log lines (`<time> <level> pid <pid> ...`, the time already masked): each names a
/// pid and a temp path, and they are the children's to test, not the harness's
fn drop_log_lines(stderr: &str) -> String {
    stderr.split_inclusive('\n').filter(|line| !is_log_line(line)).collect()
}

fn is_log_line(line: &str) -> bool {
    let mut words = line.split(' ');
    let (Some("<TS>"), Some(level), Some("pid")) = (words.next(), words.next(), words.next()) else { return false };
    ["trace", "debug", "info", "warning", "error", "critical"].contains(&level)
}

/// the system prompt as an array of blocks (the core's cache breakpoint, 114649): the testkit masks only a string, so the
/// blocks' text is masked here, as the old `<SYSTEM>` placeholder did, and the golden holds no prompt text (052816)
fn mask_system_blocks(mut request: Value) -> Value {
    if let Some(blocks) = request.get_mut("system").and_then(Value::as_array_mut) {
        for block in blocks {
            if block.get("text").is_some() {
                block["text"] = json!("<SYSTEM>");
            }
        }
    }
    request
}

/// `--check`'s lines of variables not passed, with the names masked: they are the test runner's environment, not the
/// harness's output
fn mask_dropped_names(text: &str) -> String {
    const LEAD: &str = "env not passed to sandboxed children (";
    let mask = |line: &str| match line.strip_prefix(LEAD).and_then(|rest| rest.split_once("): ")) {
        Some((why, _)) => format!("{LEAD}{why}): <names>"),
        None => line.to_string(),
    };
    let mut out: Vec<String> = text.lines().map(mask).collect();
    if text.ends_with('\n') {
        out.push(String::new());
    }
    out.join("\n")
}

macro_rules! or_empty {
    () => { "" };
    ($e:expr) => { $e };
}

macro_rules! or_none {
    () => { &[] };
    ($e:expr) => { $e };
}

macro_rules! scenarios {
    ($( $(#[$m:meta])* $name:ident: $replies:expr, [$($arg:expr),*] $(, pre = $pre:expr)? $(, events = $events:expr)? ;)*) => {$(
        #[test]
        $(#[$m])*
        fn $name() {
            let pre: &str = or_empty!($($pre)?);
            let pinned: &[&str] = or_none!($($events)?);
            scenario(stringify!($name), serde_json::from_str($replies).unwrap(), &[$($arg),*], pre, pinned);
        }
    )*};
}

scenarios! {
    answer: r#"[{"thinking": "let me think\nabout it\n", "text": "| a | b |\n|-|-|\n| long cell | x |"}]"#, ["-c", "hello there"];
    anthropic: r#"[{"thinking": "hmm", "text": "Hello from claude"}]"#, ["-p", "fake-anth", "-c", "hi"];
    declined: r#"[{"tools": [{"id": "c1", "name": "run-shell", "args": {"command": "echo hi", "unsandboxed": true}}]}, {"text": "ok"}]"#, ["-c", "run it"];
    truncated: r#"[{"text": "partial answer", "truncate": true}]"#, ["-c", "x"];
    http500: r#"[{"status": 500}]"#, ["-c", "x"];
    // tool search: the model finds a deferred tool by name with find-tools, then calls it. Once on the branch where the
    // tools array grows by what was found (the default provider), once on the API's own deferral (an anthropic-messages provider)
    find_tools: r#"[{"tools": [{"id": "c1", "name": "find-tools", "args": {"query": "version"}}]}, {"tools": [{"id": "c2", "name": "version", "args": {}}]}, {"text": "ok"}]"#, ["-c", "go"];
    find_tools_anthropic: r#"[{"tools": [{"id": "c1", "name": "find-tools", "args": {"query": "version"}}]}, {"tools": [{"id": "c2", "name": "version", "args": {}}]}, {"text": "ok"}]"#, ["-p", "fake-anth", "-c", "go"];
    unknown_tool: r#"[{"tools": [{"id": "c1", "name": "teleport", "args": {}}]}, {"text": "ok"}]"#, ["-c", "x"];
    // a slash tool runs; the old run-slash-command and a human-only command are refused
    slash_cmd: r#"[{"tools": [{"id": "c1", "name": "version", "args": {}}, {"id": "c2", "name": "quit", "args": {}}, {"id": "c3", "name": "run-slash-command", "args": {"command": "/version"}}]}, {"text": "ok"}]"#, ["-c", "x"];
    empty_reply: r#"[{}]"#, ["-c", "x"];
    provider_flag: r#"[{"text": "x"}]"#, ["-p", "nope", "-c", "x"];
    slash_version: "[]", ["-c", "/version"];
    slash_provider: "[]", ["-c", "/provider"];
    slash_bare: "[]", ["-c", "/"];
    slash_bogus: "[]", ["-c", "/bogus"];
    slash_switch_convo: "[]", ["-c", "/switch-convo"];
    export_env: "[]", ["--export-env"];
    check: "[]", ["--check"];
    bogus_flag: "[]", ["--bogus"];
    bare_dollar: "[]", ["-c", "$"];
    slash_delete_convo: "[]", ["-c", "/delete-convo"];
    slash_rename_convo: "[]", ["-c", "/rename-convo"];
    shell1: "[]", ["-c", "$ echo hi; exit 3"];
    shell2: "[]", ["-c", "$$ printf \"a\\nb\\n\"; echo err >&2"];
    resume: r#"[{"text":"one"},{"text":"two"},{"text":"three"}]"#, ["-c", "third"],
        pre = "printf '%s\\n' '{\"type\":\"line\",\"text\":\"first\"}' | $IMPL; sleep 1.1; printf '%s\\n' '{\"type\":\"line\",\"text\":\"second\"}' | $IMPL -";
    named: r#"[{"text":"one"},{"text":"two"},{"text":"three"}]"#, ["my-topic", "-c", "again"],
        pre = "printf '%s\\n' '{\"type\":\"line\",\"text\":\"first\"}' | $IMPL; printf '%s\\n' '{\"type\":\"line\",\"text\":\"/rename-convo . my topic\"}' | $IMPL; sleep 1.1; printf '%s\\n' '{\"type\":\"line\",\"text\":\"other\"}' | $IMPL -";
    pin: r#"[{"text":"from claude"}]"#, ["-c", "hi"],
        pre = "printf '%s\\n' '{\"type\":\"line\",\"text\":\"/provider fake-anth\"}' | $IMPL; printf '%s\\n' '{\"type\":\"line\",\"text\":\"/provider\"}' | $IMPL";
    delete: r#"[{"text":"one"}]"#, ["-c", "/delete-convo ."],
        pre = "printf '%s\\n' '{\"type\":\"line\",\"text\":\"first\"}' | $IMPL; printf '%s\\n' '{\"type\":\"line\",\"text\":\"/new-convo\"}' | $IMPL";
    // a scoped rule comes with the first file-tool result on a path it applies
    // to, and not with the second: it is in context by then. An outside test, so its log events are pinned to the
    // turn's own: the start-up ones follow the core's and the toolbox's versions (173332)
    rule_on_demand: r#"[{"tools": [{"id": "c1", "name": "read-file", "args": {"path": "notes.md"}}]}, {"tools": [{"id": "c2", "name": "write-file", "args": {"path": "more.md", "content": "more\n"}}]}, {"text": "ok"}]"#, ["-c", "read it"],
        pre = "mkdir -p .microspace/rules; printf -- '---\\npaths: [\"**/*.md\"]\\n---\\nmd rule body\\n' > .microspace/rules/md.md; printf 'hello\\n' > notes.md",
        events = &["human-input", "instructions-dump", "tool-call", "rule-attached", "tool-result", "cold-check"];
}

/// the full tool schemas the model is offered (the first request of a plain answer)
#[test]
fn tools_sent() {
    let env = split_env();
    env.model.script(json!([{"text": "x"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "x");
    assert_eq!(run.code, 0, "{}", run.stderr);
    let tools = env.model.requests()[0]["body"]["tools"].clone();
    golden(golden_path("tools_sent"), &mask_version(&pretty(&tools)));
}
