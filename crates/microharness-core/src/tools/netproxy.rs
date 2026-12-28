//! The harness side of the session proxy: spawn, handshake, reports, stop.
//!
//! The proxy is its own process, the sibling `fx-microproxy`, one per session,
//! started before the first prompt. It is the toolbox's sibling, not its
//! child: a toolbox crash must not cut off a core's model traffic. It speaks
//! `microprotocol_sandbox::proxy_wire`: the session's network rules go to it as its
//! stdin's first line (never its argv, which `ps` shows), with the cores' own
//! rules beside them (`core_rules`: `[harness] rules` and each provider's
//! host), and the ready line names its ports (the toolbox gets `port` and
//! `open_port` as spawn parameters; the cores get `core_port`, as
//! `--proxy-port` or in their cage, or `port` from a proxy that has no core
//! listener), then each enforcement report, which
//! this module shows on the console. Closing its stdin is the shutdown; a
//! harness that dies, even by SIGKILL, closes the pipe and the proxy dies too.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use microprotocol as tp;
use microprotocol_sandbox::proxy_wire::{report_from_line, rules_line_full, Ready, PROXY_FEATURE_REPORT_UNLISTED, REPORT_EVENT_REPORTED};
use microprotocol::ui_events::{NetReport, ProxyPorts};
use microprotocol_sandbox::policy::SandboxRule;
use serde_json::{json, Value};

use microharness_config::config::toolbox::WebReads;
use microharness_config::exe;
use microharness_events::events::{self, Event, Severity, Voice};

struct Proxy {
    child: Child,
    stdin: ChildStdin,
    ready: Ready,
}

static PROXY: Mutex<Option<Proxy>> = Mutex::new(None);

/// the enforcing listener's port, for sandboxed children and the cores; None
/// means every network allow compiles to nothing (fail closed)
pub fn port() -> Option<u16> {
    PROXY.lock().expect("proxy lock").as_ref().and_then(|p| p.ready.port)
}

/// the core listener's port: where the cores' traffic goes, judged by the
/// `core_rules` alone (the providers' hosts and `[harness] rules`), not by the
/// tools' `[toolbox]` rules. None from a proxy that has no core listener (an
/// older one) or no proxy at all
pub fn core_port() -> Option<u16> {
    PROXY.lock().expect("proxy lock").as_ref().and_then(|p| p.ready.core_port)
}

/// the port a core's traffic goes to: the core listener's, else (an older
/// proxy) the tools' enforcing one, as before the cores had a listener of their own
pub fn cores_port() -> Option<u16> {
    PROXY.lock().expect("proxy lock").as_ref().and_then(|p| p.ready.core_port.or(p.ready.port))
}

/// the rules the cores' listener enforces: `[harness] rules` first (a deny
/// there shadows a derived allow), then an allow for each configured provider's
/// api-url host and port, and the claude core's own API host. A provider whose
/// api-url has no host is left out: it fails on its own use, with its own message
pub fn core_rules() -> Vec<SandboxRule> {
    let cfg = microharness_config::config::cfg();
    let mut urls = microharness_config::config::inference::provider_api_urls();
    urls.push(CLAUDE_API_URL.to_string());
    let mut rules = cfg.toolbox.harness_rules.clone();
    for rule in urls.iter().filter_map(|u| microprotocol_sandbox::policy::provider_host_rule(u).ok()) {
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    rules
}

/// the claude core's one API endpoint: always reachable through the core listener
pub const CLAUDE_API_URL: &str = "https://api.anthropic.com/";

/// the open listener's port, for unsandboxed children; None means they go direct
pub fn open_port() -> Option<u16> {
    PROXY.lock().expect("proxy lock").as_ref().and_then(|p| p.ready.open_port)
}

/// the session proxy's ports, for MICA's `hello` (the harness hands them to
/// its shells); None when no proxy runs
pub fn ports() -> Option<ProxyPorts> {
    PROXY.lock().expect("proxy lock").as_ref().map(|p| ProxyPorts { port: p.ready.port, open_port: p.ready.open_port })
}

/// what a quiet `launch` found, for `start` to say: Err the reason it failed
static LAUNCHED: Mutex<Option<Result<(), String>>> = Mutex::new(None);

/// start the session proxy before the protocol's `hello`, which names its
/// ports, saying nothing yet: `start` says what it found, once the session
/// speaks the protocol
pub fn launch(rules: &[SandboxRule], core_rules: &[SandboxRule]) {
    if skipped_for_tests() {
        return;
    }
    let mut proxy = PROXY.lock().expect("proxy lock");
    if proxy.is_some() {
        return;
    }
    let found = spawn(rules, core_rules).map(|(started, stdout)| {
        let pid = started.child.id();
        *proxy = Some(started);
        std::thread::Builder::new().name("fx-netproxy-reports".into())
            .spawn(move || relay_reports(stdout, pid)).ok();
    });
    *LAUNCHED.lock().expect("launched lock") = Some(found);
}

/// start the session proxy, once; a no-op while it runs (but for saying what
/// an earlier `launch` found). A proxy that cannot start leaves both ports
/// None, says why, and warns when the chain needed it. true when it runs
pub fn start(rules: &[SandboxRule], core_rules: &[SandboxRule]) -> bool {
    if skipped_for_tests() {
        return false;
    }
    let launched = LAUNCHED.lock().expect("launched lock").take();
    say_web_reads_notice();
    if let Some(Err(reason)) = launched {
        relay(&json!({"event": "fatal", "reason": reason}));
        announce(None, rules);
        return false;
    }
    let mut proxy = PROXY.lock().expect("proxy lock");
    if let Some(running) = proxy.as_ref() {
        let port = running.ready.port;
        drop(proxy);
        if launched.is_some() {
            announce(port, rules);
        }
        return true;
    }
    if launched.is_some() {
        // launched, then gone before the session spoke: say so as an exit
        drop(proxy);
        tracing::error!(target: "proxy", "{} exited unexpectedly before the session started", tp::PROXY_BIN);
        relay(&json!({"event": "fatal", "reason": format!("{} exited --- network access is denied from here on", tp::PROXY_BIN)}));
        announce(None, rules);
        return false;
    }
    let spawned = spawn(rules, core_rules);
    say_web_reads_notice(); // decided by the spawn
    match spawned {
        Ok((started, stdout)) => {
            let (pid, port) = (started.child.id(), started.ready.port);
            *proxy = Some(started);
            drop(proxy);
            std::thread::Builder::new().name("fx-netproxy-reports".into())
                .spawn(move || relay_reports(stdout, pid)).ok();
            announce(port, rules);
            true
        }
        Err(reason) => {
            drop(proxy);
            relay(&json!({"event": "fatal", "reason": reason}));
            announce(None, rules);
            false
        }
    }
}

/// a test build's seam (the feature `unix-endpoint`, off in every shipped build): with this variable set, no
/// session proxy is started or reported on, as a sandboxed test run cannot bind its port and would say so on
/// every run. The tests that look at the proxy leave it unset, and run on the host
#[cfg(feature = "unix-endpoint")]
fn skipped_for_tests() -> bool {
    std::env::var_os("MICA_TEST_NO_PROXY").is_some()
}

#[cfg(not(feature = "unix-endpoint"))]
fn skipped_for_tests() -> bool {
    false
}

/// tests stand a script in for the proxy binary: (program, leading args)
#[cfg(test)]
pub(crate) static TEST_COMMAND: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// the proxy binary beside this one, or None when it is not installed
fn proxy_command() -> Option<Command> {
    #[cfg(test)]
    if let Some(argv) = TEST_COMMAND.lock().expect("test command lock").clone() {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        return Some(cmd);
    }
    exe::sibling(tp::PROXY_BIN).map(Command::new)
}

/// the spawn and the handshake; why it failed otherwise
fn spawn(rules: &[SandboxRule], core_rules: &[SandboxRule]) -> Result<(Proxy, BufReader<ChildStdout>), String> {
    let mut cmd = proxy_command().ok_or(format!("{} is not installed beside {}", tp::PROXY_BIN, tp::AGENT_BIN))?;
    // its log's level, and the agent once the session has one (the proxy starts before the agent is opened)
    crate::logging::apply(&mut cmd);
    let mut child = exe::own_process_group(&mut cmd)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("could not start {}: {e}", tp::PROXY_BIN))?;
    // not the harness's own stderr: a copy of the pipe a supervisor reads would
    // outlive a harness that was killed
    if let Some(stderr) = child.stderr.take() {
        exe::relay_stderr(stderr, "proxy");
    }
    let mut stdin = child.stdin.take().expect("piped");
    // a proxy that died first fails the handshake below: the write's error adds nothing
    let _ = writeln!(stdin, "{}", rules_line(rules, core_rules, web_reads())).and_then(|()| stdin.flush());
    let mut stdout = BufReader::new(child.stdout.take().expect("piped"));
    let mut line = Vec::new();
    let ready = stdout.read_until(b'\n', &mut line).ok()
        .and_then(|_| Ready::from_line(&String::from_utf8_lossy(&line)));
    let proxy = Proxy { child, stdin, ready: ready.unwrap_or(Ready::new(None, None)) };
    match ready {
        Some(_) => {
            tracing::info!(target: "proxy", "{} started, pid {}", tp::PROXY_BIN, proxy.child.id());
            Ok((proxy, stdout))
        }
        None => {
            tracing::error!(target: "proxy", "{} died before the handshake", tp::PROXY_BIN);
            shut_down(proxy);
            Err(format!("{} died before the handshake", tp::PROXY_BIN))
        }
    }
}

/// relay the proxy's reports to the console until it exits; an exit the
/// harness did not ask for drops its ports (fail closed) and says so
fn relay_reports(stdout: impl BufRead, pid: u32) {
    for line in stdout.lines().map_while(Result::ok) {
        if let Some(report) = report_from_line(&line) {
            relay(&report);
        }
    }
    let gone = {
        let mut proxy = PROXY.lock().expect("proxy lock");
        if proxy.as_ref().is_some_and(|p| p.child.id() == pid) { proxy.take() } else { None }
    };
    if let Some(gone) = gone {
        tracing::error!(target: "proxy", "{} exited unexpectedly, pid {pid}: network access is denied from here on", tp::PROXY_BIN);
        shut_down(gone);
        relay(&json!({"event": "fatal", "reason": format!("{} exited --- network access is denied from here on", tp::PROXY_BIN)}));
    }
}

/// end the session proxy (and tell a held run of repeated reports)
pub fn stop() {
    if let Some(child) = begin_stop() {
        for ended in exe::reap_together(vec![child], Duration::from_secs(2)) {
            crate::cores::link::log_stopped(tp::PROXY_BIN, &ended, true);
        }
    }
}

/// the first half of `stop`: the proxy told to end (its stdin closed), not yet
/// waited for, so a caller can stop several together (`cores::stop`)
pub fn begin_stop() -> Option<Child> {
    events::flush_repeats();
    LAUNCHED.lock().expect("launched lock").take();
    let proxy = PROXY.lock().expect("proxy lock").take()?;
    tracing::info!(target: "proxy", "{} stopping, pid {}", tp::PROXY_BIN, proxy.child.id());
    drop(proxy.stdin);
    Some(proxy.child)
}

/// closing its stdin is the shutdown; a wedged one is killed with its group.
/// never under the lock: the reader thread takes it when the proxy's stdout
/// closes
fn shut_down(proxy: Proxy) {
    drop(proxy.stdin);
    // not planned: a proxy that failed its handshake, or went
    for ended in exe::reap_together(vec![proxy.child], Duration::from_secs(2)) {
        crate::cores::link::log_stopped(tp::PROXY_BIN, &ended, false);
    }
}

// --- `[toolbox] web-reads` ----------------------------------------------------------------

/// the first fx-microproxy release that reports `report-unlisted` in `--features` (mipy's 1.68.0)
const REPORT_UNLISTED_PROXY_VERSION: &str = "1.68.0";

/// the mode the session runs in, once decided (`web_reads`): the config's, or `block` from a proxy that cannot report
static WEB_READS: Mutex<Option<WebReads>> = Mutex::new(None);

/// the gate's notice, said by `start` once the session speaks the protocol
static WEB_READS_NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// the gate on `[toolbox] web-reads` (as `startup::pattern_gate`): unless the mode is `block`, the proxy must report
/// `report-unlisted`, else the session runs as `block` (a proxy that does not read the flag refuses unlisted hosts
/// anyway), with a notice naming the proxy release needed. `features` is asked only when the mode is not `block`
pub(crate) fn web_reads_gate(mode: WebReads, features: impl FnOnce() -> Result<Vec<String>, String>) -> (WebReads, Option<String>) {
    if mode == WebReads::Block {
        return (mode, None);
    }
    let feature = PROXY_FEATURE_REPORT_UNLISTED;
    let why = match features() {
        Ok(listed) if listed.iter().any(|f| f == feature) => return (mode, None),
        Ok(listed) => format!("it reports {}", if listed.is_empty() { "no features".to_string() } else { listed.join(", ") }),
        Err(e) => e,
    };
    (WebReads::Block, Some(format!("[WARNING: [toolbox] web-reads is \"{}\", but this {} does not report `{feature}` ({why}); \
                                     this session blocks reads of hosts no rule names --- install {} {REPORT_UNLISTED_PROXY_VERSION} or later]",
                                    mode.as_str(), tp::PROXY_BIN, tp::PROXY_BIN)))
}

/// a short-lived run (`reminder-run`) allows no unlisted reads whatever the config says: decided before the proxy's
/// spawn, with no question to the proxy
pub fn force_block() {
    *WEB_READS.lock().expect("web-reads lock") = Some(WebReads::Block);
}

/// the session's `web-reads` mode: decided on first use (the proxy's spawn), asking the proxy's `--features` unless the
/// config's mode is `block`
pub fn web_reads() -> WebReads {
    let mut decided = WEB_READS.lock().expect("web-reads lock");
    if let Some(mode) = *decided {
        return mode;
    }
    let configured = if microharness_config::config::is_loaded() { microharness_config::config::cfg().toolbox.web_reads } else { WebReads::Block };
    let (mode, notice) = web_reads_gate(configured, proxy_features);
    *WEB_READS_NOTICE.lock().expect("web-reads notice lock") = notice;
    *decided = Some(mode);
    mode
}

/// the sibling proxy's `--features` (a test's stand-in proxy has none to report)
fn proxy_features() -> Result<Vec<String>, String> {
    #[cfg(test)]
    if TEST_COMMAND.lock().expect("test command lock").is_some() {
        return Err("a test's stand-in proxy".into());
    }
    crate::tools::proxy_features()
}

/// say the gate's notice, once
fn say_web_reads_notice() {
    if let Some(text) = WEB_READS_NOTICE.lock().expect("web-reads notice lock").take() {
        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning });
    }
}

/// the proxy's first line: the network rules, the cores' rules, and `report_unlisted` unless the mode is `block`
pub(crate) fn rules_line(rules: &[SandboxRule], core_rules: &[SandboxRule], mode: WebReads) -> String {
    rules_line_full(rules, core_rules, mode != WebReads::Block)
}

/// a `denied` report's reason when one of the proxy's caps on unlisted reads refused it: the audit entry's `detail`
fn cap_detail(reason: Option<&str>) -> Option<&'static str> {
    use microprotocol_util::audit::{DETAIL_READ_CAP, DETAIL_READ_CAP_AGAIN, DETAIL_SEND_CAP};
    [DETAIL_READ_CAP, DETAIL_READ_CAP_AGAIN, DETAIL_SEND_CAP].into_iter().find(|d| reason == Some(*d))
}

// --- the console --------------------------------------------------------------------------

/// endpoints whose `allowed` reports stay quiet: a core's own API traffic,
/// one report per request, would drown out the tools' network activity.
/// (host, port), None for any port
static QUIET_HOSTS: Mutex<Vec<(String, Option<u16>)>> = Mutex::new(Vec::new());

pub fn quiet_host(host: &str, port: Option<u16>) {
    let mut quiet = QUIET_HOSTS.lock().expect("quiet lock");
    let endpoint = (host.to_string(), port);
    if !quiet.contains(&endpoint) {
        quiet.push(endpoint);
    }
}

fn quiet(report: &Value) -> bool {
    let (Some(host), port) = (report.get("host").and_then(Value::as_str), report.get("port").and_then(Value::as_u64)) else {
        return false;
    };
    QUIET_HOSTS.lock().expect("quiet lock").iter().any(|(h, p)| h == host && p.is_none_or(|p| port == Some(u64::from(p))))
}

/// warn when the chain could allow network traffic but no enforcing proxy
/// runs (every network allow then compiles to nothing --- fail closed). true
/// when it warned.
pub fn announce(proxy_port: Option<u16>, rules: &[SandboxRule]) -> bool {
    let missing = proxy_port.is_none() && microprotocol_sandbox::policy::could_allow_network(rules);
    if missing {
        events::emit(Event::Notice {
            text: "[WARNING: the network proxy could not start --- sandboxed network access will be denied]".into(),
            voice: Voice::Harness,
            blank_after: true, separate: true, severity: Severity::Warning,
        });
    }
    missing
}

/// one warning for each `[toolbox]` allow rule that names a provider's host
/// (the one the cores' rules derive from its api-url): the cores no longer
/// ride on `[toolbox]` rules, so the rule now lets the tools reach the host
/// too, which is rarely meant. Nothing is edited: the rule is the user's to
/// drop or keep. A local provider's host (a `private` rule: loopback, LAN) is
/// left out: the tools have their own uses for those, and the rule was how a
/// local model server was reached before. Empty when no rule does
pub fn provider_host_warnings(rules: &[SandboxRule], core_rules: &[SandboxRule]) -> Vec<String> {
    let provider_hosts: Vec<&str> = core_rules.iter().filter(|r| !r.private)
        .filter(|r| r.source == microprotocol_sandbox::policy::PROVIDER_SOURCE).filter_map(|r| r.host.as_deref()).collect();
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for rule in rules.iter().filter(|r| r.action == "allow" && (r.op == "network" || r.op == "*")) {
        let Some(host) = rule.host.as_deref().filter(|h| provider_hosts.contains(h) && !seen.contains(h)) else { continue };
        seen.push(host);
        out.push(format!("[WARNING: a [toolbox] rule in the {} config allows {host}, a provider's host --- the cores reach a \
                          provider's host by its api-url now, so that rule only lets the tools reach it too; drop it unless \
                          the tools need {host}]", rule.source));
    }
    out
}

/// say each of `provider_host_warnings` as a notice, once per session
pub fn warn_toolbox_provider_hosts(rules: &[SandboxRule], core_rules: &[SandboxRule]) {
    for text in provider_host_warnings(rules, core_rules) {
        events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning });
    }
}

/// one report to the console; unknown events still show their reason. an
/// unsandboxed child's report (the open listener's) says so, and is never quiet.
/// A report the same as the one just shown for the same call, with nothing
/// shown in between, is counted rather than shown again
/// (`events::emit_repeatable`); the session log keeps every report the
/// console would show. Each line carries the report as `net` (`net_fields`)
pub fn relay(report: &Value) {
    let unsandboxed = report.get("unsandboxed").and_then(Value::as_bool) == Some(true);
    if report.get("event").and_then(Value::as_str) == Some("allowed") && !unsandboxed && quiet(report) {
        return;
    }
    let mark = if unsandboxed { " (unsandboxed)" } else { "" };
    let field = |k: &str| report.get(k).map(microprotocol_util::pyfmt::py_str).unwrap_or_else(|| "None".into());
    let severity = match report.get("event").and_then(Value::as_str) {
        Some("denied" | tp::ui_events::NET_WARNING) => Severity::Warning,
        Some(REPORT_EVENT_REPORTED) => Severity::Info,
        Some("fatal") => Severity::Error,
        _ => Severity::Info,
    };
    let line = match report.get("event").and_then(Value::as_str) {
        Some("denied") => format!("net: DENIED{mark} {}:{} --- {}", field("host"), field("port"),
                                  report.get("reason").map(microprotocol_util::pyfmt::py_str).unwrap_or_default()),
        Some("allowed") => format!("net: allowed{mark} {}:{}", field("host"), field("port")),
        // a host no rule names, let through by `[toolbox] web-reads`: never quiet
        Some(REPORT_EVENT_REPORTED) => format!("net: reported read{mark} {}:{}", field("host"), field("port")),
        // a non-fatal failure mid-session: the reason, and the endpoint when known
        Some(tp::ui_events::NET_WARNING) => {
            let reason = report.get("reason").map(microprotocol_util::pyfmt::py_str).unwrap_or_default();
            match (report.get("host"), report.get("port")) {
                (Some(_), Some(_)) => format!("net: WARNING{mark} {}:{} --- {reason}", field("host"), field("port")),
                (Some(_), None) => format!("net: WARNING{mark} {} --- {reason}", field("host")),
                _ => format!("net: WARNING{mark} {reason}"),
            }
        }
        _ => format!("net: proxy: {}",
                     report.get("reason").map(microprotocol_util::pyfmt::py_str).unwrap_or_else(|| microprotocol_util::pyfmt::dumps(report))),
    };
    let net = net_fields(report, &events::report_call());
    // the proxy starts before the agent is opened, so its own log can't say who asked: the harness's line does
    if let Some(line) = denial_log_line(report, &net.call) {
        tracing::warn!(target: "proxy", "{line}");
    }
    // the audit log's `sandbox` entry: a cap's refusal carries the cap as its `detail`
    if net.verdict == "denied" {
        microharness_events::audit::capped_network(&net.call, net.host.as_deref(), net.port, net.unsandboxed, cap_detail(net.reason.as_deref()));
    } else if net.verdict == REPORT_EVENT_REPORTED {
        let notify = *WEB_READS.lock().expect("web-reads lock") == Some(WebReads::Notify);
        microharness_events::audit::reported_network(&net.call, net.host.as_deref(), net.port, net.unsandboxed, notify);
    }
    // nested: its own `event` must not replace the kind
    microprotocol_util::sessionlog::log_at(report_level(report), "net-report", json!({"report": report, "call": net.call}));
    events::emit_repeatable(line, severity, net);
}

/// the level of a proxy report's `net-report` line: the proxy reports every connection it lets through, so an
/// allowed one is debug; a denial (already warned once by `denial_log_line`) and a reported web read are info; the
/// proxy's own warnings and fatal reports are warnings
pub(crate) fn report_level(report: &Value) -> microprotocol_util::sessionlog::Level {
    use microprotocol_util::sessionlog::Level;
    match report.get("event").and_then(Value::as_str) {
        Some("allowed") => Level::Debug,
        Some("warning" | "fatal") => Level::Warning,
        _ => Level::Info,
    }
}

/// the harness's log line for a proxy denial, which the line's `agent` names the asker of: the endpoint, the
/// listener, and the tool call it came in (when known); None for any other report. The reason and the rule to add
/// are in the proxy's own line
pub(crate) fn denial_log_line(report: &Value, call: &str) -> Option<String> {
    if report.get("event").and_then(Value::as_str) != Some("denied") {
        return None;
    }
    let host = report.get("host").and_then(Value::as_str).unwrap_or("?");
    let port = report.get("port").and_then(Value::as_u64).map(|p| format!(":{p}")).unwrap_or_default();
    let listener = match (report.get("listener").and_then(Value::as_str), report.get("unsandboxed").and_then(Value::as_bool)) {
        (Some(l), _) => l,
        (None, Some(true)) => "open",
        _ => "tools",
    };
    let during = if call.is_empty() { String::new() } else { format!(", in call {call}") };
    Some(format!("{} denied {host}{port} on the {listener} listener{during}", tp::PROXY_BIN))
}

/// a report as the `net` field its lines carry: `call` (the tool call that
/// made it; omitted outside any), `verdict` (the proxy's `event`), `host` and
/// `port` (omitted when the report has none), `unsandboxed` (omitted when
/// false), `rule` (on a denial no allow matched, the rule to add, as the
/// proxy's reason gives it) and `reason` (omitted when empty)
pub fn net_fields(report: &Value, call: &str) -> NetReport {
    let reason = report.get("reason").and_then(Value::as_str).unwrap_or("");
    NetReport {
        call: call.to_string(),
        verdict: report.get("event").and_then(Value::as_str).unwrap_or("unknown").to_string(),
        host: report.get("host").and_then(Value::as_str).map(str::to_string),
        port: report.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()),
        unsandboxed: report.get("unsandboxed").and_then(Value::as_bool) == Some(true),
        rule: rule_to_add(reason),
        reason: Some(reason.to_string()).filter(|r| !r.is_empty()),
        count: None,
    }
}

/// the rule a denial's reason suggests adding: the inline table after its
/// `add ` (`{ action = "allow", op = "network", host = "h", port = 443 }`);
/// None for a reason that suggests none
fn rule_to_add(reason: &str) -> Option<String> {
    let start = reason.find("--- add { ")? + "--- add ".len();
    let len = reason[start..].find(" }")? + " }".len();
    Some(reason[start..start + len].to_string())
}

#[cfg(test)]
mod tests;
