//! OAuth sign-in: the spec's `auth`, the protocol gate, the token requests and the relay of `mcp-token`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use microprotocol::mcp::{McpState, Secret, TOOLBOX_MCP_AUTH_PROTOCOL};
use microprotocol::ui_events::{Event as WireEvent, McpTokenReason, McpTokenState, Request};
use serde_json::{json, Value};

use super::*;
use crate::mcp::tests::{sent, session, tools_line, CREDS, SERVERS};
use crate::tools::shells::test_harness;

const AUTH: u64 = TOOLBOX_MCP_AUTH_PROTOCOL as u64;

const NOTION: &str = r#"
[mcp.servers.notion]
url  = "https://mcp.notion.example/mcp"
auth = "oauth"

[mcp.servers.notion.oauth]
scopes        = ["read", "write"]
callback-port = 8765
"#;

fn servers_toml() -> String {
    format!("{SERVERS}{NOTION}")
}

/// the lines MICA sends the harness, caught; cleared with the guard
struct Caught {
    lines: Arc<Mutex<Vec<WireEvent>>>,
}

impl Caught {
    fn new() -> Caught {
        crate::ui::viewer::reset();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let into = lines.clone();
        test_harness::set(move |line| {
            into.lock().unwrap().push(line.clone());
            Vec::new()
        });
        Caught { lines }
    }

    fn wanted(&self) -> Vec<(String, McpTokenReason, Option<String>)> {
        self.lines.lock().unwrap().iter()
            .filter_map(|l| match l {
                WireEvent::McpTokenWanted { server, reason, scope, .. } => Some((server.clone(), *reason, scope.clone())),
                _ => None,
            })
            .collect()
    }

    fn all(&self) -> Vec<WireEvent> {
        self.lines.lock().unwrap().clone()
    }
}

impl Drop for Caught {
    fn drop(&mut self) {
        test_harness::clear();
        crate::ui::viewer::reset();
    }
}

fn attach_harness() {
    crate::ui::viewer::heard(Request::Harness { features: Vec::new(), version: "test".into(), fenced_links: Vec::new() });
}

fn sent_names(line: &Value) -> Vec<String> {
    line["servers"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect()
}

fn token_state(server: &str) -> Option<McpTokenState> {
    servers().get(server).and_then(|s| s.state)
}

#[test]
fn an_oauth_server_s_spec_says_so_and_a_headers_one_s_does_not() {
    let _s = session(&servers_toml(), CREDS);
    let (specs, _) = crate::mcp::specs(&config::cfg().mcp, &config::credential);
    let auth = |name: &str| specs.iter().find(|s| s.name == name).unwrap().auth.clone();
    assert_eq!(auth("notion").as_deref(), Some("oauth"));
    assert_eq!(auth("docs"), None);
}

#[test]
fn an_older_toolbox_is_sent_the_other_servers_but_no_oauth_one() {
    let _s = session(&servers_toml(), CREDS);
    let caught = Caught::new();
    crate::mcp::connect(AUTH - 1, Duration::from_millis(50));
    let lines = sent();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(sent_names(&lines[0]), ["docs", "github", "local"]);
    assert!(caught.wanted().is_empty(), "no token is asked for a server the toolbox doesn't have");
}

#[test]
fn startup_asks_the_harness_for_each_oauth_server_s_token() {
    let _s = session(&servers_toml(), CREDS);
    let caught = Caught::new();
    attach_harness();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    assert_eq!(sent_names(&sent()[0]), ["docs", "github", "local", "notion"]);
    assert_eq!(caught.wanted(), [("notion".to_string(), McpTokenReason::Startup, None)]);
    let WireEvent::McpTokenWanted { url, oauth, .. } = caught.all().into_iter().find(|l| matches!(l, WireEvent::McpTokenWanted { .. })).unwrap()
    else { unreachable!() };
    assert_eq!(url, "https://mcp.notion.example/mcp");
    assert_eq!(oauth.scopes, ["read", "write"]);
    assert_eq!(oauth.callback_port, Some(8765));
    assert_eq!(token_state("notion"), None, "under a harness the token is awaited, not given up on");
}

#[test]
fn with_no_harness_an_oauth_server_needs_fxmacroscope() {
    let _s = session(&servers_toml(), CREDS);
    let _caught = Caught::new();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    assert_eq!(token_state("notion"), Some(McpTokenState::NeedsFxmacroscope));
}

#[test]
fn a_launch_that_carried_a_harness_line_awaits_the_token_though_no_line_has_come_yet() {
    let _s = session(&servers_toml(), CREDS);
    let _caught = Caught::new();
    // FXMacroscope's launch hands over its `harness` line; the stdin one may still be on its way when the servers settle
    let carried = json!({"harness": {"type": "harness", "features": [], "version": "test"}, "editors": []}).to_string();
    crate::restart::take_handoff(&[format!("--restart-from={}", json!({"harness": carried}))]).unwrap();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    let state = token_state("notion");
    crate::restart::take_handoff(&[]).unwrap();
    assert_eq!(state, None, "not NeedsFxmacroscope: FXMacroscope launched it");
}

#[test]
fn a_sign_out_says_so_once() {
    let _s = session(&servers_toml(), CREDS);
    let _caught = Caught::new();
    attach_harness();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    crate::mcp::handle(&tools_line("notion", &["search"]));
    // the token's new state earns its banner (the recorder skips notices, so the banner is checked at its source)
    token("notion".into(), None, McpTokenState::NeedsSignIn);
    assert_eq!(token_state("notion"), Some(McpTokenState::NeedsSignIn));
    let banner = token_banner("notion", McpTokenState::NeedsSignIn);
    assert!(banner.as_ref().is_some_and(|(t, _)| t.contains("MCP server notion")), "{banner:?}");
    // the toolbox's status for an OAuth server says nothing more: one banner, not two
    let banners = crate::mcp::absorb(&json!({"type": "mcp_status", "server": "notion", "state": "needs_sign_in"})).unwrap();
    assert!(banners.iter().all(|(t, _)| !t.contains("MCP server notion")), "{banners:?}");
}

#[test]
fn a_token_goes_on_to_the_toolbox_and_is_logged_by_its_size_only() {
    let _s = session(&servers_toml(), CREDS);
    let _caught = Caught::new();
    attach_harness();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    let ((), log) = crate::test_log::logged(|| {
        token("notion".into(), Some(Secret::new("Bearer T-SECRET-1")), McpTokenState::Ok);
        token("notion".into(), None, McpTokenState::NeedsSignIn);
    });
    let lines = sent();
    assert_eq!(lines[1], json!({"type": "mcp_auth", "server": "notion", "authorization": "Bearer T-SECRET-1"}));
    assert_eq!(lines[2], json!({"type": "mcp_auth", "server": "notion", "authorization": null}));
    assert_eq!(token_state("notion"), Some(McpTokenState::NeedsSignIn));
    assert!(log.contains("event: mcp-token"), "the token is logged: {log}");
    assert!(!log.contains("T-SECRET"), "the token never reaches the log");
}

#[test]
fn a_token_for_a_server_the_toolbox_lacks_goes_nowhere() {
    let _s = session(&servers_toml(), CREDS);
    let _caught = Caught::new();
    crate::mcp::connect(AUTH - 1, Duration::from_millis(50));
    token("notion".into(), Some(Secret::new("Bearer T-SECRET-2")), McpTokenState::Ok);
    assert_eq!(sent().len(), 1, "only the mcp_servers line");
}

#[test]
fn a_server_waiting_for_a_sign_in_counts_as_settled() {
    let _s = session(NOTION, "");
    let _caught = Caught::new();
    attach_harness();
    let answerer = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(100));
        crate::mcp::handle(&json!({"type": "mcp_status", "server": "notion", "state": "needs_sign_in"}));
    });
    let started = Instant::now();
    crate::mcp::connect(AUTH, Duration::from_secs(30));
    answerer.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10), "it waits for the answer, not the cap");
}

#[test]
fn a_signed_out_server_s_tools_leave_the_list() {
    let _s = session(NOTION, "");
    let _caught = Caught::new();
    attach_harness();
    crate::mcp::handle(&tools_line("notion", &["search"]));
    crate::mcp::handle(&json!({"type": "mcp_status", "server": "notion", "state": "needs_sign_in"}));
    assert!(!crate::mcp::state().latest.contains_key("notion"));
    assert!(crate::mcp::state().settled("notion"));
}

#[test]
fn a_refused_header_asks_for_a_token_and_a_missing_scope_names_it() {
    let _s = session(&servers_toml(), CREDS);
    let caught = Caught::new();
    attach_harness();
    crate::mcp::connect(AUTH, Duration::from_millis(50));
    crate::mcp::handle(&json!({"type": "mcp_status", "server": "notion", "state": "unauthorized"}));
    crate::mcp::handle(&json!({"type": "mcp_status", "server": "notion", "state": "insufficient_scope", "scope": "admin"}));
    assert_eq!(caught.wanted(), [("notion".to_string(), McpTokenReason::Startup, None),
                                 ("notion".to_string(), McpTokenReason::Unauthorized, None),
                                 ("notion".to_string(), McpTokenReason::InsufficientScope, Some("admin".to_string()))]);
    let said = status("notion", McpState::InsufficientScope, None);
    assert!(said.unwrap().0.contains("needs more permissions"));
}

#[test]
fn mcp_login_needs_an_oauth_server_and_fxmacroscope() {
    let _s = session(&servers_toml(), CREDS);
    let caught = Caught::new();
    assert!(slash(true, "").starts_with("[usage: /mcp-login NAME"));
    assert!(slash(true, "docs").contains("is no MCP server that signs in with OAuth"));
    assert!(slash(true, "notion").contains("needs FXMacroscope"));
    assert!(caught.all().is_empty());
    attach_harness();
    assert_eq!(slash(true, "notion"), "[asked FXMacroscope to sign in to notion: confirm it on the Mac]");
    assert_eq!(slash(false, "notion"), "[asked FXMacroscope to sign out of notion]");
    assert_eq!(caught.all(), [WireEvent::McpLogin { server: "notion".into() }, WireEvent::McpLogout { server: "notion".into() }]);
}
