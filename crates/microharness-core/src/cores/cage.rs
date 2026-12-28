//! fx-microloop's seatbelt: the core runs under `sandbox-exec` with the
//! shared cage (`microprotocol_util::cage`), as fx-microclaude runs Claude Code.
//! Its only network is the session proxy, which judges the provider's host
//! by the `[toolbox]` rules (a refusal names the rule to add, and the core
//! reports it as an api error); it reads only its own executable, its state
//! dir and the conversation's `attachments/`, writes only its state dir
//! (its own log's folder named too), and runs nothing (fx-microloop's technical design,
//! "Seatbelt needs").

use std::path::Path;
use std::process::Command;

use microprotocol_util::cage::{self, Cage, Filter};
use microprotocol::ApiProvider;

/// the proxy variables the core's HTTP client reads (lowercase first)
const PROXY_VARS: [&str; 4] = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"];
/// the variables that would send a request round the proxy, into the cage's
/// bare `Operation not permitted`
const BYPASS_VARS: [&str; 4] = ["no_proxy", "NO_PROXY", "all_proxy", "ALL_PROXY"];

/// a debug build's test seam: the scripted fake core is a Python script,
/// which the cage (no exec but the core's own) would refuse. A release build
/// (every install) ignores it
const UNCAGED_FOR_TESTS: &str = "MICA_TEST_UNCAGED_CORE";

/// the scheme of an `api-url` that names a Unix socket: `http+unix://<percent-encoded socket path>/<request path>`.
/// A test facility, off in every shipped build (the cargo feature `unix-endpoint`): the tests serve their
/// fake model on a socket, which a sandboxed run can bind where it cannot bind a TCP port
const UNIX_SCHEME: &str = "http+unix://";

/// the provider's `api-url` names a Unix socket
pub fn is_unix_endpoint(provider: &ApiProvider) -> bool {
    provider.api_url.trim().get(..UNIX_SCHEME.len()).is_some_and(|head| head.eq_ignore_ascii_case(UNIX_SCHEME))
}

/// the command for the micro core of a provider on a Unix socket. A build with the feature `unix-endpoint`
/// (the tests') runs the core uncaged and with no proxy, as the cage allows no socket but the toolbox's and
/// a sandboxed test run cannot start one; every other build refuses it, naming why
pub fn unix_endpoint_command(exe: &Path, provider: &ApiProvider) -> Result<Command, String> {
    unix_command(exe, provider, cfg!(feature = "unix-endpoint"))
}

fn unix_command(exe: &Path, provider: &ApiProvider, enabled: bool) -> Result<Command, String> {
    if !enabled {
        return Err(format!("the {} provider's api-url names a Unix socket, which this build does not use: that is a test facility, \
                            built in with the `unix-endpoint` feature and off in releases: {}", provider.name, provider.api_url));
    }
    let mut cmd = Command::new(exe);
    for var in PROXY_VARS.iter().chain(&BYPASS_VARS) {
        cmd.env_remove(var);
    }
    Ok(cmd)
}

/// where the provider's requests go, (host, port). The harness judges no
/// rule: the proxy does, request by request
pub fn provider_endpoint(provider: &ApiProvider) -> Result<(String, u16), String> {
    microprotocol_util::net::url_parts(&provider.api_url).filter(|(_, h, _)| !h.is_empty()).map(|(_, host, port)| (host, port))
        .ok_or(format!("the {} provider's api-url has no host: {}", provider.name, provider.api_url))
}

/// the seatbelt profile for the core at `exe` (real), serving `conversation`
pub fn profile(exe: &Path, socket: &Path, conversation: &Path, proxy_port: u16) -> Result<String, String> {
    let made = |dir: &Path| -> Result<String, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        cage::real(dir)
    };
    let mut own = vec![made(&microprotocol_util::state_dir())?];
    // its own log's folder, made here first; named in the writes too, though the state dir covers it today, so it stays
    // writable if that write is ever narrowed
    let own_log = made(&microprotocol_log::log_dir(microprotocol::MICRO_CORE_BIN).map_err(|e| e.to_string())?)?;
    if !own.contains(&own_log) {
        own.push(own_log);
    }
    let writes: Vec<Filter> = own.into_iter().map(Filter::Subpath).collect();
    let mut reads = vec![Filter::Literal(cage::real(exe)?), Filter::Subpath(format!("{}/attachments", cage::real(conversation)?))];
    reads.extend(writes.iter().cloned());
    Cage { proxy_port: Some(proxy_port), socket: socket.to_path_buf(), reads, writes, exec_only: Some(exe.to_path_buf()) }.profile()
}

/// the command that runs the core at `exe` in its cage, its requests through
/// the session proxy
pub fn command(exe: &Path, profile: &str, proxy_port: u16) -> Command {
    let mut cmd = if cfg!(debug_assertions) && std::env::var_os(UNCAGED_FOR_TESTS).is_some() {
        Command::new(exe)
    } else {
        let mut caged = Command::new(cage::SANDBOX_EXEC);
        caged.args(["-p", profile]).arg(exe);
        caged
    };
    let proxy = format!("http://127.0.0.1:{proxy_port}");
    for var in PROXY_VARS {
        cmd.env(var, &proxy);
    }
    for var in BYPASS_VARS {
        cmd.env_remove(var);
    }
    cmd
}

#[cfg(test)]
mod tests;
