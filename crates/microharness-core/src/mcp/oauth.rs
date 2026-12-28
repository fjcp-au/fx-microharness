//! OAuth sign-in for HTTP MCP servers marked `auth = "oauth"` (fx-agents-arch's `2026-12-03-mcp-client-oauth-design.md`;
//! fx-microprotocol's `docs/mcp-client.md`, "OAuth"). FXMacroscope does all of OAuth; MICA only relays the access token:
//!
//! - **At the start:** `connect` sends an OAuth server only to a toolbox that speaks `TOOLBOX_MCP_AUTH_PROTOCOL`
//!   (`usable`), and asks the macro harness for each one's token (`mcp-token-wanted`, `startup`)
//! - **The token:** each `mcp-token` (`token`) goes on to the toolbox as `mcp_auth`, null included; it is held in no
//!   state here, and logged by its size only
//! - **At call time:** the toolbox's `unauthorized` asks again (`unauthorized`); its `insufficient_scope` asks with the
//!   challenged scope and says the server needs more permissions
//! - **Outside FXMacroscope** (the launch carried no `harness` line, and none has come by the time the servers settle):
//!   each OAuth server is said to need it
//! - **the user's own commands:** `/mcp-login NAME` and `/mcp-logout NAME` (`slash`) are human-only: no agent can start a
//!   sign-in; FXMacroscope asks the user to confirm one on the Mac
//!
//! No message, banner or log line here ever holds a token: a `Secret`'s `Debug` shows its size alone, and nothing
//! here serialises one but the `mcp_auth` line itself.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use microprotocol::mcp::{self, McpDown, McpServerSpec, Secret};
use microprotocol::ui_events::{Event as WireEvent, McpOauthWire, McpTokenReason, McpTokenState};
use microprotocol_sandbox::mcp_config::{McpOauth, McpServer, McpTransport};
use microprotocol_util::sessionlog;
use serde_json::{json, Value};

use microharness_config::config;
use microharness_events::events::Severity;

/// the OAuth servers sent to this toolbox, by name: what `mcp-token-wanted` names, and the token state last heard
struct Server {
    url:   String,
    oauth: McpOauthWire,
    state: Option<McpTokenState>,
}

static SERVERS: Mutex<BTreeMap<String, Server>> = Mutex::new(BTreeMap::new());

fn servers() -> MutexGuard<'static, BTreeMap<String, Server>> {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// the toolbox is starting afresh: no OAuth server is sent
pub(super) fn reset() {
    servers().clear();
}

/// `server` is an OAuth server sent to this toolbox: its token's state has its own banners (`token_banner`)
pub(super) fn is_sent(server: &str) -> bool {
    servers().contains_key(server)
}

/// the spec's `auth`: `oauth` for a server signed in through OAuth
pub(super) fn auth_of(server: &McpServer) -> Option<String> {
    server.oauth.as_ref().map(|_| mcp::AUTH_OAUTH.to_string())
}

fn wire(oauth: &McpOauth) -> McpOauthWire {
    McpOauthWire { client_id: oauth.client_id.clone(), scopes: oauth.scopes.clone(), callback_port: oauth.callback_port,
                   metadata_url: oauth.metadata_url.clone() }
}

/// the specs a toolbox speaking `protocol` can take: an OAuth server needs `TOOLBOX_MCP_AUTH_PROTOCOL` (an older
/// toolbox would connect it with no header), so with an older one it is left out and said; the others all run
pub(super) fn usable(specs: Vec<McpServerSpec>, protocol: u64) -> (Vec<McpServerSpec>, Vec<String>) {
    let needed = mcp::TOOLBOX_MCP_AUTH_PROTOCOL as u64;
    let (oauth, plain): (Vec<_>, Vec<_>) = specs.into_iter().partition(|s| s.auth.as_deref() == Some(mcp::AUTH_OAUTH));
    if protocol >= needed || oauth.is_empty() {
        let mut all = plain;
        all.extend(oauth);
        all.sort_by(|a, b| a.name.cmp(&b.name));
        return (all, Vec::new());
    }
    let said = oauth.iter()
        .map(|s| format!("MCP server {} signs in with OAuth, which needs {bin} control protocol {needed} or later (it speaks {protocol}): \
                          it is left out this session --- reinstall {bin} from its repo", s.name, bin = microprotocol::TOOLBOX_BIN))
        .collect();
    (plain, said)
}

/// the OAuth servers among `sent` are with the toolbox now: ask the macro harness for each one's token
pub(super) fn sent(sent: &[McpServerSpec]) {
    let cfg = config::cfg();
    let mut asked = Vec::new();
    {
        let mut servers = servers();
        for spec in sent.iter().filter(|s| s.auth.as_deref() == Some(mcp::AUTH_OAUTH)) {
            let Some(server) = cfg.mcp.servers.get(&spec.name) else { continue };
            let (McpTransport::Http { url, .. }, Some(oauth)) = (&server.transport, &server.oauth) else { continue };
            servers.insert(spec.name.clone(), Server { url: url.clone(), oauth: wire(oauth), state: None });
            asked.push(spec.name.clone());
        }
    }
    for name in asked {
        want(&name, McpTokenReason::Startup, None);
    }
}

/// `mcp-token-wanted` for `server`, when it is an OAuth server sent to the toolbox
fn want(server: &str, reason: McpTokenReason, scope: Option<String>) {
    let line = {
        let servers = servers();
        let Some(s) = servers.get(server) else { return };
        WireEvent::McpTokenWanted { server: server.to_string(), url: s.url.clone(), oauth: s.oauth.clone(), reason, scope }
    };
    sessionlog::log("mcp-token-wanted", json!({"server": server, "reason": format!("{reason:?}")}));
    crate::tools::shells::send(line);
}

/// the servers have settled and this MICA runs alone (its launch carried no `harness` line, and none has come): no
/// token will come, so each OAuth server is said to need FXMacroscope
pub(super) fn settled_without_harness() -> Vec<String> {
    if crate::ui::viewer::under_fxmacroscope() {
        return Vec::new();
    }
    let mut servers = servers();
    servers.iter_mut()
        .filter(|(_, s)| s.state.is_none())
        .map(|(name, s)| {
            s.state = Some(McpTokenState::NeedsFxmacroscope);
            needs_fxmacroscope(name)
        })
        .collect()
}

fn needs_fxmacroscope(name: &str) -> String {
    format!("MCP server {name} signs in with OAuth through FXMacroscope, so it doesn't run outside it: open this microspace \
             in an FXMacroscope window to use it")
}

/// the macro harness's `mcp-token` (the JSONL reader's thread): the header goes on to the toolbox as `mcp_auth`,
/// `null` included; a change of state earns a banner. Logged by size only
pub fn token(server: String, authorization: Option<Secret>, state: McpTokenState) {
    sessionlog::log("mcp-token", json!({"server": server, "state": format!("{state:?}"),
                                        "bytes": authorization.as_ref().map_or(0, |a| a.expose().len())}));
    let changed = {
        let mut servers = servers();
        let Some(s) = servers.get_mut(&server) else { return }; // not one this toolbox has: nothing to pass on
        let changed = s.state != Some(state);
        s.state = Some(state);
        changed
    };
    let line = serde_json::to_value(McpDown::McpAuth { server: server.clone(), authorization }).unwrap_or(Value::Null);
    if !super::transmit(&line) {
        return;
    }
    if let Some((text, severity)) = changed.then(|| token_banner(&server, state)).flatten() {
        super::say(text, severity);
    }
}

/// what a new token state says, if anything
fn token_banner(server: &str, state: McpTokenState) -> Option<(String, Severity)> {
    match state {
        McpTokenState::NeedsSignIn => Some((format!("MCP server {server} needs the user to sign in (FXMacroscope, MCP Servers, \
                                                     or /mcp-login {server}): its tools join the list when he does"), Severity::Warning)),
        McpTokenState::NeedsFxmacroscope => Some((needs_fxmacroscope(server), Severity::Warning)),
        McpTokenState::Ok | McpTokenState::Refreshing | McpTokenState::Unknown => None,
    }
}

/// the toolbox's `needs_sign_in`, `unauthorized` and `insufficient_scope`: ask for a token where one may help, and the
/// banner the state earns
pub(super) fn status(server: &str, state: mcp::McpState, scope: Option<String>) -> Option<(String, Severity)> {
    match state {
        // the header was refused: a refresh may already be under way, so ask, and say nothing yet
        mcp::McpState::Unauthorized => {
            want(server, McpTokenReason::Unauthorized, None);
            None
        }
        mcp::McpState::InsufficientScope => {
            want(server, McpTokenReason::InsufficientScope, scope);
            Some((format!("MCP server {server} needs more permissions; the user must sign in again"), Severity::Warning))
        }
        // waiting for a header: said by the token's own state (`token`), not twice
        _ => None,
    }
}

// --- the user's commands -------------------------------------------------------------------------

/// `/mcp-login NAME` and `/mcp-logout NAME`, typed by the human (human-only: never an agent's tool). FXMacroscope
/// asks the user to confirm a sign-in on the Mac; a sign-out runs at once
pub fn slash(login: bool, args: &str) -> String {
    let command = if login { "mcp-login" } else { "mcp-logout" };
    let cfg = config::cfg();
    let names: Vec<&str> = cfg.mcp.enabled().filter(|s| s.oauth.is_some()).map(|s| s.name.as_str()).collect();
    let name = args.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return format!("[usage: /{command} NAME --- {} an OAuth MCP server; these sign in with OAuth: {}]",
                       if login { "sign in to" } else { "sign out of" },
                       if names.is_empty() { "none".to_string() } else { names.join(", ") });
    }
    if !names.contains(&name) {
        return format!("[ERROR: {name} is no MCP server that signs in with OAuth (auth = \"oauth\"); these do: {}]",
                       if names.is_empty() { "none".to_string() } else { names.join(", ") });
    }
    if !crate::ui::viewer::harness_attached() {
        return format!("[ERROR: /{command} needs FXMacroscope, which holds the sign-ins: open this microspace in an \
                        FXMacroscope window]");
    }
    sessionlog::log(command, json!({"server": name}));
    crate::tools::shells::send(match login {
        true => WireEvent::McpLogin { server: name.to_string() },
        false => WireEvent::McpLogout { server: name.to_string() },
    });
    match login {
        true => format!("[asked FXMacroscope to sign in to {name}: confirm it on the Mac]"),
        false => format!("[asked FXMacroscope to sign out of {name}]"),
    }
}

#[cfg(test)]
mod tests;
