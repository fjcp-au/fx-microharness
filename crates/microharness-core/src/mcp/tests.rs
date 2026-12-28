//! The MCP client's harness side: the specs the config makes, the toolbox's
//! lines, the folded tool list, and a call's round trip. The toolbox is a
//! capture of the lines sent (`hooks::SENT`) and `handle` fed by hand.

use std::time::Duration;

use microprotocol::mcp::McpContent;
use serde_json::{json, Value};

use super::*;
use crate::tools::tests::{ctx, Ctx};

pub(crate) const SERVERS: &str = r#"
[mcp.servers.github]
command  = "/bin/github-mcp"
args     = ["--read"]
env      = { LOG_LEVEL = "debug" }
env-from = { GITHUB_TOKEN = "credentials/github" }
tools    = ["get_*", "list_*"]

[mcp.servers.github.toolbox]
rules = [{ action = "allow", op = "network", host = "api.github.com", port = "https" }]

[mcp.servers.docs]
url          = "https://docs.example.com/mcp"
headers-from = { Authorization = "credentials/docs" }

[mcp.servers.local]
command = "/bin/local-mcp"
trust   = "host"
"#;

pub(crate) const CREDS: &str = "[github]\napi-key = \"GH-SECRET\"\n[docs]\napi-key = \"DOCS-SECRET\"\n";

/// a test's session: the environment entered, `[mcp]` written to the user's
/// tier, the config reloaded, the toolbox's lines captured
pub(crate) struct Session {
    _c: Ctx,
}

impl Drop for Session {
    fn drop(&mut self) {
        *hooks::SENT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        reset();
    }
}

pub(crate) fn session(mcp: &str, credentials: &str) -> Session {
    let c = ctx();
    let local = c.env.xdg_config().join(microprotocol_util::APP_DIR).join("microspace.local.toml");
    let mut text = std::fs::read_to_string(&local).unwrap();
    text.push('\n');
    text.push_str(mcp);
    std::fs::write(&local, text).unwrap();
    if !credentials.is_empty() {
        c.env.write("xdg/fx-agents/secrets/credentials.toml", credentials);
    }
    crate::reload_config().expect("config");
    reset();
    *hooks::SENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
    Session { _c: c }
}

pub(crate) fn sent() -> Vec<Value> {
    hooks::SENT.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

pub(crate) fn tools_line(server: &str, names: &[&str]) -> Value {
    let tools: Vec<Value> = names.iter()
        .map(|n| json!({"name": n, "description": format!("does {n}"), "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
                        "annotations": {"readOnlyHint": true}}))
        .collect();
    json!({"type": "mcp_tools", "server": server, "tools": tools, "offered": names.len()})
}

fn builtin(name: &str) -> Value {
    json!({"type": "function", "function": {"name": name, "description": "d", "parameters": {"type": "object"}}})
}

fn names(list: &[Value]) -> Vec<String> {
    list.iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect()
}

// --- the specs --------------------------------------------------------------------------------

#[test]
fn the_specs_carry_the_credentials_the_config_names() {
    let _s = session(SERVERS, CREDS);
    let (specs, left_out) = specs(&config::cfg().mcp, &config::credential);
    assert!(left_out.is_empty(), "{left_out:?}");
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["docs", "github", "local"]);
    let github = specs.iter().find(|s| s.name == "github").unwrap();
    let McpTransportSpec::Stdio { env, args, .. } = &github.transport else { panic!("{:?}", github.transport) };
    assert_eq!(env["GITHUB_TOKEN"], "GH-SECRET");
    assert_eq!(env["LOG_LEVEL"], "debug");
    assert_eq!(args, &["--read".to_string()]);
    assert_eq!(github.rules.len(), 1, "a sandboxed server's rules are resolved and sent");
    assert_eq!(github.tools.as_deref().map(<[String]>::len), Some(2));
    let docs = specs.iter().find(|s| s.name == "docs").unwrap();
    let McpTransportSpec::Http { headers, .. } = &docs.transport else { panic!("{:?}", docs.transport) };
    assert_eq!(headers["Authorization"], "DOCS-SECRET");
    assert!(docs.rules.is_empty(), "an HTTP server has no process to bound");
    assert_eq!(docs.approval, Approval::PerCall);
    let local = specs.iter().find(|s| s.name == "local").unwrap();
    assert_eq!(local.trust, Trust::Host);
    assert!(local.rules.is_empty(), "a host-run server has no sandbox to add rules to");
}

#[test]
fn a_server_whose_credential_is_missing_is_left_out_and_said() {
    let _s = session(SERVERS, "[docs]\napi-key = \"D\"\n");
    let (specs, left_out) = specs(&config::cfg().mcp, &config::credential);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["docs", "local"]);
    assert_eq!(left_out.len(), 1);
    assert!(left_out[0].contains("github") && left_out[0].contains("[github]"), "{left_out:?}");
}

#[test]
fn a_spec_never_prints_a_secret() {
    let _s = session(SERVERS, CREDS);
    let (specs, _) = specs(&config::cfg().mcp, &config::credential);
    let shown = format!("{specs:?}");
    assert!(!shown.contains("GH-SECRET") && !shown.contains("DOCS-SECRET"), "{shown}");
}

// --- connecting -------------------------------------------------------------------------------

#[test]
fn no_servers_send_nothing() {
    let _s = session("", "");
    connect(MCP_PROTOCOL, Duration::from_millis(50));
    assert!(sent().is_empty());
}

#[test]
fn a_toolbox_on_an_older_protocol_is_sent_no_mcp_line() {
    let _s = session(SERVERS, CREDS);
    connect(MCP_PROTOCOL - 1, Duration::from_millis(50));
    assert!(sent().is_empty());
    assert_eq!(fold(vec![builtin("read-file")]).len(), 1);
}

#[test]
fn connect_sends_the_servers_once_and_waits_for_each_to_answer() {
    let _s = session(SERVERS, CREDS);
    let answerer = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(100));
        handle(&tools_line("github", &["get_issue", "list_issues"]));
        handle(&tools_line("docs", &["search"]));
        handle(&json!({"type": "mcp_status", "server": "local", "state": "failed", "detail": "no such file"}));
    });
    let started = Instant::now();
    connect(MCP_PROTOCOL, Duration::from_secs(30));
    answerer.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10), "it waits for the answers, not the cap");
    let lines = sent();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["type"], "mcp_servers");
    assert_eq!(lines[0]["servers"].as_array().unwrap().len(), 3);
    assert_eq!(lines[0]["servers"][1]["transport"]["env"]["GITHUB_TOKEN"], "GH-SECRET");
    // applied by connect: the first list has them
    let list = names(&fold(vec![builtin("read-file")]));
    assert_eq!(list, ["read-file", "docs__search", "github__get_issue", "github__list_issues"]);
}

#[test]
fn connect_gives_up_on_a_server_that_never_answers() {
    let _s = session(SERVERS, CREDS);
    let started = Instant::now();
    connect(MCP_PROTOCOL, Duration::from_millis(150));
    assert!(started.elapsed() >= Duration::from_millis(150));
    assert_eq!(sent().len(), 1);
}

#[test]
fn ctrl_c_ends_the_wait_and_is_left_for_the_turn() {
    let _s = session(SERVERS, CREDS);
    microprotocol_util::request_abort();
    let started = Instant::now();
    connect(MCP_PROTOCOL, Duration::from_secs(30));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(microprotocol_util::take_abort(), "the abort is still pending for the turn");
}

// --- the toolbox's lines ----------------------------------------------------------------------

#[test]
fn a_line_that_is_not_mcp_is_not_handled() {
    let _s = session("", "");
    assert!(!handle(&json!({"type": "call", "id": 1})));
    assert!(handle(&json!({"type": "mcp_status"})), "an MCP line that does not parse is swallowed");
}

#[test]
fn a_server_with_no_tools_list_says_how_many_it_offered() {
    let _s = session(SERVERS, CREDS);
    state().sent = [("docs".to_string(), false), ("github".to_string(), true)].into();
    let mut docs = tools_line("docs", &["a", "b"]);
    docs["offered"] = json!(40);
    let banners = absorb(&docs).unwrap();
    assert_eq!(banners.len(), 1);
    assert!(banners[0].0.contains("docs") && banners[0].0.contains("40 tools"), "{banners:?}");
    assert!(absorb(&docs).unwrap().is_empty(), "said once");
    assert!(absorb(&tools_line("github", &["get_x"])).unwrap().is_empty(), "a `tools` list is the user's own word");
}

#[test]
fn a_changed_hash_is_warned_once() {
    let _s = session(SERVERS, CREDS);
    let mut line = tools_line("docs", &["a"]);
    line["hash"] = json!("new");
    line["previous_hash"] = json!("old");
    let banners = absorb(&line).unwrap();
    assert!(banners.iter().any(|(t, sev)| t.contains("changed") && *sev == Severity::Warning), "{banners:?}");
    assert!(absorb(&line).unwrap().iter().all(|(t, _)| !t.contains("changed")));
    let mut same = tools_line("github", &["a"]);
    same["hash"] = json!("x");
    same["previous_hash"] = json!("x");
    assert!(absorb(&same).unwrap().iter().all(|(t, _)| !t.contains("changed")));
}

#[test]
fn a_failed_server_is_said_with_its_stderr_and_counts_as_settled() {
    let _s = session(SERVERS, CREDS);
    let banners = absorb(&json!({"type": "mcp_status", "server": "local", "state": "failed", "detail": "exit 1", "stderr": "boom\n"})).unwrap();
    assert_eq!(banners.len(), 1);
    assert!(banners[0].0.contains("local") && banners[0].0.contains("exit 1") && banners[0].0.contains("boom"), "{banners:?}");
    assert_eq!(banners[0].1, Severity::Warning);
    assert!(state().settled("local"));
    let down = absorb(&json!({"type": "mcp_status", "server": "docs", "state": "down"})).unwrap();
    assert!(down[0].0.contains("down"), "{down:?}");
    let back = absorb(&json!({"type": "mcp_status", "server": "docs", "state": "restarted"})).unwrap();
    assert_eq!(back[0].1, Severity::Info);
    assert!(!state().failed.contains_key("docs"), "a restarted server is no longer failed");
    assert!(absorb(&json!({"type": "mcp_status", "server": "docs", "state": "started"})).unwrap().is_empty());
}

// --- the tool list ----------------------------------------------------------------------------

#[test]
fn a_new_list_joins_the_model_s_at_the_next_turn_start_only() {
    let _s = session(SERVERS, CREDS);
    let base = vec![builtin("read-file")];
    handle(&tools_line("docs", &["search"]));
    assert_eq!(names(&fold(base.clone())), ["read-file"], "within a turn the list holds still");
    assert!(apply_pending());
    assert_eq!(names(&fold(base.clone())), ["read-file", "docs__search"]);
    assert!(!apply_pending(), "nothing new to apply");
    handle(&tools_line("docs", &["search", "fetch"]));
    assert_eq!(names(&fold(base.clone())), ["read-file", "docs__search"]);
    assert!(apply_pending());
    assert_eq!(names(&fold(base)), ["read-file", "docs__fetch", "docs__search"]);
}

#[test]
fn the_cold_check_hashes_the_list_the_turn_will_send() {
    // the review of 101952: the hash came before the turn's push applied a pending list, so the record kept the old
    // list and the next turn read cold
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search"]));
    let hash = crate::cores::link::preamble_hash(crate::cores::Core::Micro);
    assert!(!apply_pending(), "the hash applied the pending list first");
    assert_eq!(hash, crate::cores::link::preamble_hash(crate::cores::Core::Micro), "the list the push sends");
}

#[test]
fn the_folded_list_is_byte_stable() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("github", &["list_issues", "get_issue"]));
    handle(&tools_line("docs", &["search"]));
    apply_pending();
    let a = serde_json::to_string(&fold(vec![builtin("read-file")])).unwrap();
    let b = serde_json::to_string(&fold(vec![builtin("read-file")])).unwrap();
    assert_eq!(a, b);
}

#[test]
fn a_tool_is_shown_in_the_harness_shape_with_its_source() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search"]));
    apply_pending();
    let list = fold(vec![builtin("read-file")]);
    let tool = &list[1];
    assert_eq!(tool["type"], "function");
    assert_eq!(tool["function"]["name"], "docs__search");
    assert_eq!(tool["function"]["description"], "does search");
    assert_eq!(tool["function"]["parameters"]["properties"]["q"]["type"], "string");
    assert_eq!(ToolSource::of_tool(tool), Some(ToolSource::Mcp { server: "docs".into() }));
    // to the cores it is a tool of the toolbox's: no readOnlyHint of the harness's
    let listed = toolhost::mcp_tool(tool);
    assert_eq!(listed["name"], "docs__search");
    assert!(listed.get("annotations").is_none(), "the server's hints are display only");
}

#[test]
fn a_tool_with_no_description_falls_back_to_its_title_then_to_nothing() {
    let _s = session(SERVERS, CREDS);
    handle(&json!({"type": "mcp_tools", "server": "docs", "tools": [{"name": "a", "title": "The A"}, {"name": "b"}], "offered": 2}));
    apply_pending();
    let list = fold(Vec::new());
    assert_eq!(list[0]["function"]["description"], "The A");
    assert_eq!(list[1]["function"]["description"], "");
    let properties = list[1]["function"]["parameters"]["properties"].as_object().unwrap();
    assert_eq!(properties.keys().collect::<Vec<_>>(), ["save_to"], "no schema: only the harness's save_to");
}

// --- save_to ----------------------------------------------------------------------------------

/// a tools line whose one tool, `fetch`, has a `save_to` of its own
fn own_save_to_line(server: &str) -> Value {
    json!({"type": "mcp_tools", "server": server, "offered": 1, "tools": [{"name": "fetch", "inputSchema": {"type": "object",
           "properties": {"save_to": {"type": "boolean", "description": "the server's own"}}}}]})
}

#[test]
fn every_mcp_tool_gets_a_save_to_beside_its_own_arguments() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search"]));
    apply_pending();
    let list = fold(Vec::new());
    let properties = &list[0]["function"]["parameters"]["properties"];
    assert_eq!(properties["q"]["type"], "string", "the server's own stay");
    assert_eq!(properties[SAVE_TO]["type"], "string");
    assert!(properties[SAVE_TO]["description"].as_str().unwrap().contains("$(tmp)/"), "{properties}");
    assert!(list[0]["function"]["parameters"]["required"].is_null(), "optional");
}

#[test]
fn a_server_s_own_save_to_is_kept_and_said_once() {
    let _s = session(SERVERS, CREDS);
    handle(&own_save_to_line("docs"));
    apply_pending();
    let (list, banners) = fold_with_banners(Vec::new());
    assert_eq!(list[0]["function"]["parameters"]["properties"][SAVE_TO]["type"], "boolean", "its own meaning");
    assert_eq!(banners.len(), 1, "{banners:?}");
    assert!(banners[0].contains("docs") && banners[0].contains("fetch") && banners[0].contains("save_to"), "{banners:?}");
    let (_, again) = fold_with_banners(Vec::new());
    assert!(again.is_empty(), "said once");
}

#[test]
fn save_to_is_taken_out_of_the_arguments() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search"]));
    apply_pending();
    let args = json!({"q": "rust", "save_to": "$(tmp)/x/"});
    let (rest, save_to) = split_save_to("docs", "search", args.as_object().unwrap()).unwrap();
    assert_eq!(Value::Object(rest), json!({"q": "rust"}));
    assert_eq!(save_to.as_deref(), Some("$(tmp)/x/"));
    let (rest, save_to) = split_save_to("docs", "search", json!({"q": "a", "save_to": null}).as_object().unwrap()).unwrap();
    assert_eq!((Value::Object(rest), save_to), (json!({"q": "a"}), None));
}

/// the toolbox's directory is not the agent's: a relative `save_to` goes to
/// it absolute, under the working directory, as a built-in's would land
#[test]
fn a_relative_save_to_lands_under_the_working_directory() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search"]));
    apply_pending();
    let conversation = crate::conversation::agents_dir().join("2026-12-02-090000+1100");
    std::fs::create_dir_all(&conversation).unwrap();
    crate::conversation::set_current_path(conversation);
    crate::workdir::store("docs");
    assert_eq!(crate::workdir::current(), "docs");
    let root = microprotocol_util::locations::microspace_root();
    let under = |path: &str| split_save_to("docs", "search", json!({"save_to": path}).as_object().unwrap()).unwrap().1.unwrap();
    assert_eq!(under("out/"), format!("{}/docs/out/", root.trim_end_matches('/')), "a folder keeps its `/`");
    assert_eq!(under("out/r.md"), format!("{}/docs/out/r.md", root.trim_end_matches('/')));
    for given in ["/abs/r.md", "~/r.md", "$/r.md", "$(tmp)/"] {
        assert_eq!(under(given), given, "the toolbox expands a root");
    }
}

#[test]
fn a_save_to_that_is_not_a_path_is_refused() {
    let _s = session(SERVERS, CREDS);
    for bad in [json!(""), json!("  "), json!(true), json!(7), json!(["a"])] {
        let args = json!({"save_to": bad});
        let err = split_save_to("docs", "search", args.as_object().unwrap()).unwrap_err();
        assert!(err.contains("save_to"), "{err}");
    }
}

#[test]
fn a_server_s_own_save_to_goes_to_the_server_untouched() {
    let _s = session(SERVERS, CREDS);
    handle(&own_save_to_line("docs"));
    apply_pending();
    let args = json!({"save_to": true});
    let (rest, save_to) = split_save_to("docs", "fetch", args.as_object().unwrap()).unwrap();
    assert_eq!((Value::Object(rest), save_to), (args, None));
}

#[test]
fn save_to_goes_beside_the_arguments_and_saved_comes_back() {
    let _s = session(SERVERS, CREDS);
    let toolbox = answer_with(json!({"content": [{"type": "text", "text": "saved to tmp/a.json"}],
                                     "saved": {"path": "tmp/a.json", "bytes": 2048, "lines": 40}}));
    let up = call("docs", "search", json!({"q": "rust"}).as_object().unwrap(), Some("tmp/".into()));
    let line = toolbox.join().unwrap();
    assert_eq!(line["save_to"], "tmp/");
    assert_eq!(line["arguments"], json!({"q": "rust"}));
    let McpUp::McpResult { saved: Some(saved), .. } = up else { panic!("{up:?}") };
    assert_eq!((saved.path.as_str(), saved.bytes, saved.lines), ("tmp/a.json", 2048, 40));
}

#[test]
fn a_call_with_no_save_to_sends_none() {
    let _s = session(SERVERS, CREDS);
    let toolbox = answer_with(json!({"content": []}));
    call("docs", "search", &Map::new(), None);
    assert!(toolbox.join().unwrap().get("save_to").is_none(), "skipped when unset");
}

#[test]
fn the_saved_note_names_the_path_the_size_and_the_files() {
    let mut saved = McpSaved { path: "tmp/a.json".into(), bytes: 10, lines: 2, files: Vec::new() };
    assert_eq!(saved_note(&saved), "saved to tmp/a.json: 10 bytes, 2 lines");
    saved.files = vec!["tmp/a-1.png".into()];
    assert!(saved_note(&saved).ends_with("; files: tmp/a-1.png"));
}

#[test]
fn a_name_a_builtin_has_is_left_out_and_said_once() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("docs", &["search", "x".repeat(80).as_str()]));
    apply_pending();
    let (list, banners) = fold_with_banners(vec![builtin("docs__search")]);
    assert_eq!(names(&list), ["docs__search"], "the builtin keeps the name; the long one has none");
    assert_eq!(banners.len(), 2, "{banners:?}");
    assert!(lookup("docs__search").is_none());
    let (_, again) = fold_with_banners(vec![builtin("docs__search")]);
    assert!(again.is_empty(), "said once");
}

#[test]
fn a_listed_name_finds_its_server_and_tool_again() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("github", &["get_issue"]));
    apply_pending();
    assert_eq!(lookup("github__get_issue"), None, "nothing is known before the list is folded");
    fold(Vec::new());
    assert_eq!(lookup("github__get_issue"), Some(("github".into(), "get_issue".into())));
    assert_eq!(lookup("read-file"), None);
    assert_eq!(annotations("github", "get_issue"), Some(json!({"readOnlyHint": true})));
    assert_eq!(annotations("github", "nope"), None);
}

#[test]
fn a_reset_forgets_the_last_toolbox() {
    let _s = session(SERVERS, CREDS);
    handle(&tools_line("github", &["get_issue"]));
    apply_pending();
    fold(Vec::new());
    reset();
    assert!(lookup("github__get_issue").is_none());
    assert_eq!(fold(vec![builtin("read-file")]).len(), 1);
}

#[test]
fn the_approval_follows_the_config() {
    let _s = session(&format!("{SERVERS}\n[mcp.servers.quiet]\ncommand = \"/bin/q\"\ntrust = \"host\"\napproval = \"none\"\n"), CREDS);
    assert_eq!(approval("github"), Approval::Never, "a stdio server in the sandbox asks nothing");
    assert_eq!(approval("docs"), Approval::PerCall);
    assert_eq!(approval("local"), Approval::PerCall);
    assert_eq!(approval("quiet"), Approval::Never);
    assert_eq!(approval("unknown"), Approval::PerCall, "a server the config has not asks");
}

#[test]
fn the_hints_are_shown_and_only_the_known_ones() {
    assert_eq!(hints_text(None), "");
    assert_eq!(hints_text(Some(&json!({"title": "x"}))), "");
    let shown = hints_text(Some(&json!({"readOnlyHint": true, "destructiveHint": false, "other": true})));
    assert!(shown.contains("readOnlyHint=true") && shown.contains("destructiveHint=false") && !shown.contains("other"), "{shown}");
    assert!(shown.contains("unverified"));
}

// --- a call -----------------------------------------------------------------------------------

/// a toolbox that answers the next `mcp_call` with `result`
pub(crate) fn answer_with(result: Value) -> std::thread::JoinHandle<Value> {
    std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            if let Some(call) = sent().into_iter().find(|l| l["type"] == "mcp_call") {
                let mut line = result;
                line["type"] = json!("mcp_result");
                line["id"] = call["id"].clone();
                handle(&line);
                return call;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no mcp_call was sent");
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

#[test]
fn a_call_goes_to_the_toolbox_and_its_result_comes_back() {
    let _s = session(SERVERS, CREDS);
    let toolbox = answer_with(json!({"content": [{"type": "text", "text": "ok"}]}));
    let args = json!({"q": "rust"});
    let up = call("docs", "search", args.as_object().unwrap(), None);
    let line = toolbox.join().unwrap();
    assert_eq!(line["server"], "docs");
    assert_eq!(line["tool"], "search", "the server's own name for it, not the listed one");
    assert_eq!(line["arguments"], args);
    assert!(matches!(up, McpUp::McpResult { is_error: false, .. }), "{up:?}");
    assert!(state().pending.is_empty());
}

#[test]
fn calls_get_their_own_serials() {
    let _s = session(SERVERS, CREDS);
    let a = answer_with(json!({"content": []}));
    call("docs", "a", &Map::new(), None);
    let first = a.join().unwrap();
    *hooks::SENT.lock().unwrap() = Some(Vec::new());
    let b = answer_with(json!({"content": []}));
    call("docs", "b", &Map::new(), None);
    let second = b.join().unwrap();
    assert_ne!(first["id"], second["id"]);
}

#[test]
fn a_call_with_the_toolbox_gone_is_a_server_down_result() {
    let _s = session(SERVERS, CREDS);
    let waiter = std::thread::spawn(|| call("docs", "search", &Map::new(), None));
    std::thread::sleep(Duration::from_millis(100));
    toolbox_gone();
    let up = waiter.join().unwrap();
    let McpUp::McpResult { content, is_error, .. } = up else { panic!("{up:?}") };
    assert!(is_error);
    assert!(McpContent::text_of(&content).contains("docs is down"), "{content:?}");
}

#[test]
fn ctrl_c_cancels_the_call_and_waits_for_the_aborted_result() {
    let _s = session(SERVERS, CREDS);
    let toolbox = std::thread::spawn(|| {
        let started = Instant::now();
        loop {
            let lines = sent();
            if let Some(cancel) = lines.iter().find(|l| l["type"] == "mcp_cancel") {
                handle(&json!({"type": "mcp_result", "id": cancel["id"], "content": [], "aborted": true}));
                return lines;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no mcp_cancel was sent");
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let caller = std::thread::spawn(|| call("docs", "slow", &Map::new(), None));
    std::thread::sleep(Duration::from_millis(100));
    microprotocol_util::request_abort();
    let up = caller.join().unwrap();
    let lines = toolbox.join().unwrap();
    assert!(matches!(up, McpUp::McpResult { aborted: true, .. }), "{up:?}");
    assert_eq!(lines.iter().filter(|l| l["type"] == "mcp_cancel").count(), 1);
    let call_id = &lines.iter().find(|l| l["type"] == "mcp_call").unwrap()["id"];
    assert_eq!(call_id, &lines.iter().find(|l| l["type"] == "mcp_cancel").unwrap()["id"]);
    microprotocol_util::take_abort();
}
