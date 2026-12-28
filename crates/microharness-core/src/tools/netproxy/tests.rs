//! The harness side of the proxy: the controller (spawn, handshake, reports,
//! stop), with a small shell script standing in for the proxy binary
//! (`TEST_COMMAND`), and the console, read off a captured activity feed.

use super::*;

use std::path::PathBuf;
use std::time::Instant;

/// the global lock, a scratch dir for scripts; activity events are recorded
/// while the fixture is up; everything back to rest on drop
struct Fixture {
    _lock: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        stop();
        *TEST_COMMAND.lock().unwrap() = None;
        QUIET_HOSTS.lock().unwrap().clear();
        set_web_reads(WebReads::Block);
        events::test_record_off();
    }
}

/// the session's `web-reads` mode as if the gate had decided it (no config, no `--features`), and no notice pending
fn set_web_reads(mode: WebReads) {
    *WEB_READS.lock().unwrap() = Some(mode);
    *WEB_READS_NOTICE.lock().unwrap() = None;
}

fn fixture() -> Fixture {
    let lock = microprotocol_testkit::serial();
    stop();
    QUIET_HOSTS.lock().unwrap().clear();
    set_web_reads(WebReads::Block);
    events::test_record_on();
    Fixture { _lock: lock, dir: tempfile::tempdir().unwrap() }
}

impl Fixture {
    /// the proxy binary replaced by `sh <script>` (run through sh: never an
    /// exec of a just-written file)
    fn proxy_script(&self, body: &str) -> PathBuf {
        let path = self.dir.path().join(format!("proxy-{}.sh", uuid::Uuid::new_v4()));
        std::fs::write(&path, body).unwrap();
        *TEST_COMMAND.lock().unwrap() = Some(vec!["/bin/sh".into(), path.display().to_string()]);
        path
    }
}

fn allow_api() -> Vec<SandboxRule> {
    vec![SandboxRule::new("allow", "network").with_host("api.example.com", None)]
}

/// the rules line taken, then the handshake
const READY: &str = "read -r rules\necho '{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778}'\n";
/// READY, then serving until stdin closes (stdout held open, as the real one does)
const SERVING: &str = "read -r rules\necho '{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778}'\nexec cat\n";

/// wait (briefly) for a recorded activity event containing `needle`
fn feed_has(needle: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if events::test_recorded().iter().any(|l| l.contains(needle)) {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn running() -> bool {
    PROXY.lock().unwrap().is_some()
}

// --- the controller -----------------------------------------------------------------------

#[test]
fn start_hands_the_network_rules_over_on_stdin_and_takes_both_ports() {
    let f = fixture();
    let (argv, first) = (f.dir.path().join("argv"), f.dir.path().join("first"));
    f.proxy_script(&format!("echo $# > {argv}\nread -r rules\nprintf '%s\\n' \"$rules\" > {first}\n\
                             echo '{{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778}}'\nexec cat\n",
                            argv = argv.display(), first = first.display()));
    let chain = [vec![SandboxRule::new("deny", "files-read").with_path("/private/")], allow_api()].concat();
    assert!(start(&chain, &[]));
    assert_eq!((port(), open_port()), (Some(7777), Some(7778)));
    assert_eq!(std::fs::read_to_string(&argv).unwrap(), "0\n", "nothing on the command line");
    let sent = std::fs::read_to_string(&first).unwrap();
    assert_eq!(microprotocol_sandbox::proxy_wire::rules_from_line(&sent).unwrap(), allow_api(), "the network rules only: {sent}");
}

#[test]
fn the_rules_line_reports_unlisted_hosts_unless_the_mode_is_block() {
    use microprotocol_sandbox::proxy_wire::report_unlisted_from_line;
    for (mode, flag) in [(WebReads::Block, false), (WebReads::Report, true), (WebReads::Notify, true)] {
        let line = rules_line(&allow_api(), &[], mode);
        assert_eq!(report_unlisted_from_line(&line), Ok(flag), "{mode:?}: {line}");
        assert_eq!(microprotocol_sandbox::proxy_wire::rules_from_line(&line).unwrap(), allow_api(), "{mode:?}: the rules as before");
    }
}

#[test]
fn the_session_s_mode_reaches_the_proxy_on_its_first_line() {
    let f = fixture();
    let first = f.dir.path().join("first");
    f.proxy_script(&format!("read -r rules\nprintf '%s\\n' \"$rules\" > {first}\n{}", &SERVING["read -r rules\n".len()..],
                            first = first.display()));
    set_web_reads(WebReads::Notify);
    assert!(start(&allow_api(), &[]));
    let sent = std::fs::read_to_string(&first).unwrap();
    assert_eq!(microprotocol_sandbox::proxy_wire::report_unlisted_from_line(&sent), Ok(true), "{sent}");
}

#[test]
fn the_web_reads_gate_runs_a_proxy_that_cannot_report_as_block_and_says_so() {
    let feature = PROXY_FEATURE_REPORT_UNLISTED;
    assert_eq!(web_reads_gate(WebReads::Block, || panic!("asked in block mode")), (WebReads::Block, None));
    for mode in [WebReads::Report, WebReads::Notify] {
        assert_eq!(web_reads_gate(mode, || Ok(vec!["x".into(), feature.into()])), (mode, None));
        for answer in [Ok(vec!["rule-pattern".to_string()]), Ok(Vec::new()), Err("no fx-microproxy beside this program".to_string())] {
            let (ran, notice) = web_reads_gate(mode, || answer.clone());
            let notice = notice.expect("a notice");
            assert_eq!(ran, WebReads::Block, "{notice}");
            assert!(notice.contains(mode.as_str()) && notice.contains(feature) && notice.contains("fx-microproxy 1.68.0 or later"), "{notice}");
        }
    }
}

#[test]
fn the_gate_s_notice_is_said_at_the_start_once() {
    let f = fixture();
    f.proxy_script(SERVING);
    *WEB_READS_NOTICE.lock().unwrap() = Some("[WARNING: web-reads runs as block]".into());
    assert!(start(&allow_api(), &[]));
    // (the test feed keeps no notices: taken is said, and once)
    assert!(WEB_READS_NOTICE.lock().unwrap().is_none(), "said once");
}

#[test]
fn start_is_once_per_session() {
    // already running: true without spawning again (a second spawn would orphan the first)
    let f = fixture();
    f.proxy_script(SERVING);
    assert!(start(&allow_api(), &[]));
    let pid = PROXY.lock().unwrap().as_ref().unwrap().child.id();
    *TEST_COMMAND.lock().unwrap() = Some(vec![f.dir.path().join("vanished").display().to_string()]);
    assert!(start(&allow_api(), &[]));
    assert_eq!(PROXY.lock().unwrap().as_ref().unwrap().child.id(), pid);
}

#[test]
fn a_launch_before_the_hello_is_quiet_and_its_ports_go_on_the_hello() {
    let f = fixture();
    assert_eq!(ports(), None, "no proxy: no ports for the hello");
    f.proxy_script(SERVING);
    launch(&allow_api(), &[]);
    assert_eq!(ports(), Some(ProxyPorts { port: Some(7777), open_port: Some(7778) }));
    assert!(events::test_recorded().is_empty(), "nothing said before the session speaks");
    // the session's start finds it running, spawning nothing more
    let pid = PROXY.lock().unwrap().as_ref().unwrap().child.id();
    *TEST_COMMAND.lock().unwrap() = Some(vec![f.dir.path().join("vanished").display().to_string()]);
    assert!(start(&allow_api(), &[]));
    assert_eq!(PROXY.lock().unwrap().as_ref().unwrap().child.id(), pid);
    assert!(events::test_recorded().is_empty(), "a running proxy is no news");
}

#[test]
fn a_failed_launch_says_so_at_the_start() {
    let f = fixture();
    *TEST_COMMAND.lock().unwrap() = Some(vec![f.dir.path().join("vanished").display().to_string()]);
    launch(&allow_api(), &[]);
    assert_eq!(ports(), None);
    assert!(events::test_recorded().is_empty(), "nothing said before the session speaks");
    f.proxy_script(SERVING); // the start reports the launch's failure; it doesn't try again
    assert!(!start(&allow_api(), &[]));
    assert!(!running());
    assert!(feed_has("net: proxy: could not start fx-microproxy: "));
}

#[test]
fn a_denial_gets_a_harness_log_line_naming_the_endpoint_listener_and_call() {
    // the harness's log line names the agent (its `agent` field); this is the text after it
    let denied = json!({"event": "denied", "host": "github.com", "port": 443, "reason": "no rule"});
    assert_eq!(denial_log_line(&denied, "toolu_1").as_deref(),
               Some("fx-microproxy denied github.com:443 on the tools listener, in call toolu_1"));
    let core = json!({"event": "denied", "host": "api.anthropic.com", "port": 443, "listener": "core"});
    assert_eq!(denial_log_line(&core, "").as_deref(), Some("fx-microproxy denied api.anthropic.com:443 on the core listener"));
    let open = json!({"event": "denied", "host": "10.0.0.1", "port": 22, "unsandboxed": true});
    assert_eq!(denial_log_line(&open, "").as_deref(), Some("fx-microproxy denied 10.0.0.1:22 on the open listener"));
    assert_eq!(denial_log_line(&json!({"event": "allowed", "host": "a", "port": 1}), "c"), None);
}

#[test]
fn an_all_deny_chain_still_gets_the_open_listener() {
    // the proxy decides on its listeners; it runs whatever the chain says
    let f = fixture();
    f.proxy_script("read -r rules\necho '{\"type\": \"ready\", \"protocol\": 2, \"open_port\": 7778}'\nexec cat\n");
    assert!(start(&[], &[]));
    assert_eq!((port(), open_port()), (None, Some(7778)));
}

#[test]
fn start_fails_closed_without_the_executable() {
    // no proxy binary beside this one (a unit-test binary has none): no spawn,
    // a fatal report, and no ports --- every network allow compiles to nothing
    let _f = fixture();
    assert!(!start(&allow_api(), &[]));
    assert_eq!((port(), open_port()), (None, None));
    assert!(!running());
    assert!(feed_has("net: proxy: fx-microproxy is not installed beside fx-microharness"));
}

#[test]
fn start_fails_closed_when_the_spawn_raises() {
    let f = fixture();
    *TEST_COMMAND.lock().unwrap() = Some(vec![f.dir.path().join("vanished").display().to_string()]);
    assert!(!start(&allow_api(), &[]));
    assert!(port().is_none() && !running());
    assert!(feed_has("net: proxy: could not start fx-microproxy: "));
}

#[test]
fn a_bad_handshake_fails_the_start_and_kills_the_child() {
    // a child that dies first, or whose first line is not this protocol's
    // ready (a library banner, another version, a port out of range, bytes
    // that are not UTF-8): a failed start, never a crash, never a wait
    let f = fixture();
    for body in ["exit 3\n", "echo 'a library banner'\nexec cat\n",
                 "echo '{\"type\": \"ready\", \"protocol\": 1, \"port\": 1}'\nexec cat\n",
                 "echo '{\"type\": \"ready\", \"protocol\": 2, \"port\": 70000}'\n", "printf '\\377\\n'\n"] {
        f.proxy_script(body);
        let started = Instant::now();
        assert!(!start(&allow_api(), &[]), "{body}");
        assert!(started.elapsed() < Duration::from_secs(10), "killed, not waited out: {body}");
        assert!(port().is_none() && !running(), "{body}");
    }
    assert!(feed_has("net: proxy: fx-microproxy died before the handshake"));
}

#[test]
fn reports_reach_the_console_and_foreign_lines_do_not() {
    let f = fixture();
    f.proxy_script(&format!("{READY}echo 'a library warning'\n\
                    echo '{{\"type\": \"report\", \"report\": {{\"event\": \"allowed\", \"host\": \"api.example.com\", \"port\": 443}}}}'\n\
                    exec cat\n"));
    assert!(start(&allow_api(), &[]));
    assert!(feed_has("net: allowed api.example.com:443"));
    assert!(!events::test_recorded().iter().any(|l| l.contains("library")));
}

#[test]
fn a_proxy_that_exits_on_its_own_takes_its_ports_with_it() {
    // fail closed from then on, and said once
    let f = fixture();
    f.proxy_script(READY);
    assert!(start(&allow_api(), &[]));
    assert!(feed_has("net: proxy: fx-microproxy exited --- network access is denied from here on"));
    assert_eq!((port(), open_port()), (None, None));
    assert!(!running());
}

#[test]
fn stop_closes_stdin_and_says_nothing() {
    // the polite path: stdin closes (the shutdown) and the child exits by itself
    let f = fixture();
    f.proxy_script(SERVING);
    assert!(start(&allow_api(), &[]));
    let started = Instant::now();
    stop();
    assert!(started.elapsed() < Duration::from_secs(2), "no kill needed");
    assert!(!running() && port().is_none());
    std::thread::sleep(Duration::from_millis(100)); // the reader sees its EOF
    assert!(!events::test_recorded().iter().any(|l| l.contains("exited")), "{:?}", events::test_recorded());
}

/// can this process signal its children? (a seatbelt sandbox may deny it)
fn signals_land() -> bool {
    let mut child = Command::new("/bin/sleep").arg("5").spawn().unwrap();
    let landed = child.kill().is_ok();
    if !landed {
        let _ = child.wait();
    }
    landed && child.wait().is_ok_and(|s| !s.success())
}

#[test]
fn stop_kills_a_wedged_child() {
    // a child that ignores stdin-EOF past the wait is killed and reaped
    let f = fixture();
    if !signals_land() {
        eprintln!("skipped: this process cannot signal its children");
        return;
    }
    f.proxy_script(&format!("{READY}exec sleep 30\n"));
    assert!(start(&allow_api(), &[]));
    let started = Instant::now();
    stop();
    assert!(started.elapsed() >= Duration::from_secs(2) && started.elapsed() < Duration::from_secs(10),
            "elapsed: {:?}", started.elapsed());
    assert!(!running() && port().is_none());
}

#[test]
fn stop_kills_the_wedged_child_s_group_not_only_its_pid() {
    // a grandchild the proxy started goes with it
    let f = fixture();
    if !signals_land() {
        eprintln!("skipped: this process cannot signal its children");
        return;
    }
    let pidfile = f.dir.path().join("grandchild.pid");
    f.proxy_script(&format!("{READY}sleep 30 &\necho $! > {}\nwait\n", pidfile.display()));
    assert!(start(&allow_api(), &[]));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !std::fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n')) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let grandchild: libc::pid_t = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    // SAFETY: signal 0 only checks the process exists
    let alive = || unsafe { libc::kill(grandchild, 0) == 0 };
    assert!(alive());
    stop();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(), "the grandchild in the proxy's group is gone");
}

#[test]
fn a_proxy_s_stderr_is_read_by_the_harness_to_its_end() {
    // the proxy writes more to stderr than a pipe holds, before it says ready: with nobody
    // reading, it would block in the write and the handshake would fail (the relay's content
    // and its end are tested in microharness-config's exe)
    let f = fixture();
    f.proxy_script("read -r rules\nhead -c 70000 /dev/zero | tr '\\0' x | fold -w 100 >&2\n\
                    echo '{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778}'\nexec cat\n");
    assert!(start(&allow_api(), &[]), "the proxy was read to its end, and got to say ready");
    stop();
    assert!(!running());
}

#[test]
fn stop_without_a_proxy_is_a_noop() {
    let _f = fixture();
    stop();
    stop();
    assert!(port().is_none());
}

// --- the console --------------------------------------------------------------------------

#[test]
fn relay_shows_decisions_and_unknown_events_by_their_reason() {
    let _f = fixture();
    relay(&json!({"event": "denied", "host": "h", "port": 1, "reason": "r"}));
    relay(&json!({"event": "allowed", "host": "h", "port": 2}));
    relay(&json!({"event": "fatal", "reason": "the network proxy could not start"}));
    relay(&json!({"event": "weird"}));
    relay(&json!({"event": "denied", "host": "h"}));
    assert_eq!(events::test_recorded(), ["net: DENIED h:1 --- r", "net: allowed h:2",
                                         "net: proxy: the network proxy could not start",
                                         "net: proxy: {\"event\": \"weird\"}", "net: DENIED h:None --- "]);
}

#[test]
fn a_reported_read_shows_as_such_and_is_never_quiet() {
    let _f = fixture();
    quiet_host("example.org", None);
    relay(&json!({"event": "reported", "host": "example.org", "port": 443}));
    relay(&json!({"event": "denied", "host": "example.org", "port": 443, "reason": "read-cap"}));
    assert_eq!(events::test_recorded(), ["net: reported read example.org:443", "net: DENIED example.org:443 --- read-cap"]);
    assert_eq!((cap_detail(Some("read-cap")), cap_detail(Some("read-cap-again")), cap_detail(Some("send-cap"))),
               (Some("read-cap"), Some("read-cap-again"), Some("send-cap")));
    assert_eq!((cap_detail(Some("denied by the sandbox network rules")), cap_detail(None)), (None, None));
}

#[test]
fn a_burst_of_one_report_shows_once_then_its_count() {
    let _f = fixture();
    let allowed = json!({"event": "allowed", "host": "github.com", "port": 443});
    let denied = json!({"event": "denied", "host": "h", "port": 1, "reason": "r"});
    for _ in 0..3 {
        relay(&allowed);
    }
    assert_eq!(events::test_recorded(), ["net: allowed github.com:443"], "the repeats are held, not shown");
    relay(&denied); // a different line ends the run: its count first, then the new line
    relay(&denied);
    relay(&allowed); // ... and starts afresh
    assert_eq!(events::test_recorded(), ["net: allowed github.com:443", "net: allowed github.com:443 \u{d7} 3",
                                         "net: DENIED h:1 --- r", "net: DENIED h:1 --- r \u{d7} 2",
                                         "net: allowed github.com:443"]);
    // a run of one has no count line
    stop();
    assert_eq!(events::test_recorded().len(), 5);
}

#[test]
fn each_report_carries_its_call_and_a_run_is_one_call_s() {
    let _f = fixture();
    events::forget_ended_call();
    let allowed = json!({"event": "allowed", "host": "api.github.com", "port": 443});
    relay(&allowed); // no call: a core's own traffic, or a `$` run
    events::flush_repeats();
    let args = serde_json::Map::new();
    events::with_call("toolu_A", "publish-release", &args, false, || {
        relay(&allowed);
        relay(&allowed);
    });
    relay(&allowed); // read just after its call ended: still its
    events::with_call("toolu_B", "fetch-url", &args, true, || relay(&allowed)); // the same line, another call: a new run
    events::flush_repeats();
    assert_eq!(events::test_recorded(), ["net: allowed api.github.com:443", "net: allowed api.github.com:443",
                                         "net: allowed api.github.com:443 \u{d7} 3", "net: allowed api.github.com:443"]);
    let report = |call: Option<&str>, count: Option<u32>| {
        let mut net = json!({"verdict": "allowed", "host": "api.github.com", "port": 443});
        if let Some(call) = call {
            net.as_object_mut().unwrap().shift_insert(0, "call".into(), call.into());
        }
        if let Some(count) = count {
            net.as_object_mut().unwrap().insert("count".into(), count.into());
        }
        net
    };
    assert_eq!(events::test_nets().iter().map(|n| serde_json::to_value(n).unwrap()).collect::<Vec<_>>(), [report(None, None), report(Some("toolu_A"), None),
                                     report(Some("toolu_A"), Some(3)), report(Some("toolu_B"), None)]);
    events::forget_ended_call();
}

#[test]
fn a_denial_s_report_names_the_rule_to_add() {
    let reason = "denied by the sandbox network rules: no allow matches 'uploads.github.com' port 443 --- add { action = \"allow\", \
                  op = \"network\", host = \"uploads.github.com\", port = 443 } (or the subdomain wildcard \"*.github.com\" if \
                  appropriate) to a config.toml ([toolbox] rules)";
    let denied = json!({"event": "denied", "host": "uploads.github.com", "port": 443, "reason": reason, "unsandboxed": true});
    assert_eq!(serde_json::to_value(net_fields(&denied, "toolu_1")).unwrap(),
               json!({"call": "toolu_1", "verdict": "denied", "host": "uploads.github.com", "port": 443, "unsandboxed": true,
                      "rule": "{ action = \"allow\", op = \"network\", host = \"uploads.github.com\", port = 443 }",
                      "reason": reason}));
    // a denial that suggests no rule (the proxy itself, a private address) has none
    let itself = json!({"event": "denied", "host": "127.0.0.1", "port": 9, "reason": "refusing a request to the session proxy itself ('127.0.0.1':9)"});
    assert_eq!(net_fields(&itself, "").rule, None);
    assert_eq!(serde_json::to_value(net_fields(&json!({"event": "fatal", "reason": "gone"}), "")).unwrap(), json!({"verdict": "fatal", "reason": "gone"}));
    assert_eq!(serde_json::to_value(net_fields(&json!({"event": "allowed", "host": "h", "port": 1, "unsandboxed": false}), "")).unwrap(),
               json!({"verdict": "allowed", "host": "h", "port": 1}));
}

#[test]
fn the_session_log_keeps_every_report() {
    let _f = fixture();
    let ((), text) = crate::test_log::logged(|| {
        for _ in 0..3 {
            relay(&json!({"event": "allowed", "host": "github.com", "port": 443}));
        }
    });
    assert_eq!(text.matches("event: net-report").count(), 3, "{text}");
    assert_eq!(text.matches(r#""host":"github.com""#).count(), 3, "{text}");
    assert!(!text.contains(" warning pid "), "an allowed connection is no warning: {text}");
}

#[test]
fn a_reports_level_follows_its_event() {
    use microprotocol_util::sessionlog::Level;
    let level = |event: &str| report_level(&json!({"event": event}));
    assert_eq!([level("allowed"), level("reported"), level("denied"), level("warning"), level("fatal")],
               [Level::Debug, Level::Info, Level::Info, Level::Warning, Level::Warning]);
    assert_eq!(report_level(&json!({})), Level::Info);
}

#[test]
fn anything_shown_in_between_ends_the_run() {
    let _f = fixture();
    let allowed = json!({"event": "allowed", "host": "github.com", "port": 443});
    relay(&allowed);
    relay(&allowed);
    events::emit(Event::ActivityEvent { text: "a tool's line".into() });
    relay(&allowed);
    relay(&allowed);
    relay(&allowed);
    stop(); // the session's end tells a held run
    assert_eq!(events::test_recorded(), ["net: allowed github.com:443", "net: allowed github.com:443 \u{d7} 2",
                                         "a tool's line", "net: allowed github.com:443",
                                         "net: allowed github.com:443 \u{d7} 3"]);
    // marks are part of the line: unsandboxed is another line
    events::test_record_on();
    relay(&allowed);
    relay(&json!({"event": "allowed", "host": "github.com", "port": 443, "unsandboxed": true}));
    events::flush_repeats();
    assert_eq!(events::test_recorded(), ["net: allowed github.com:443", "net: allowed (unsandboxed) github.com:443"]);
}

#[test]
fn quiet_hosts_hide_only_their_allowed_reports() {
    let _f = fixture();
    quiet_host("api.anthropic.com", None);
    quiet_host("api.anthropic.com", None); // once is enough
    quiet_host("127.0.0.1", Some(8080)); // a provider on one port: the host's others still report
    assert_eq!(QUIET_HOSTS.lock().unwrap().len(), 2);
    relay(&json!({"event": "allowed", "host": "api.anthropic.com", "port": 443}));
    relay(&json!({"event": "denied", "host": "api.anthropic.com", "port": 80, "reason": "r"}));
    relay(&json!({"event": "allowed", "host": "127.0.0.1", "port": 8080}));
    relay(&json!({"event": "allowed", "host": "127.0.0.1", "port": 9090}));
    relay(&json!({"event": "allowed", "host": "127.0.0.1"}));
    assert_eq!(events::test_recorded(), ["net: DENIED api.anthropic.com:80 --- r", "net: allowed 127.0.0.1:9090",
                                         "net: allowed 127.0.0.1:None"]);
}

#[test]
fn unsandboxed_reports_are_marked_and_never_quiet() {
    // the open listener's reports: a core's endpoint stays quiet only for the
    // core itself --- an unsandboxed tool reaching it still shows
    let _f = fixture();
    quiet_host("api.anthropic.com", None);
    relay(&json!({"event": "allowed", "host": "api.anthropic.com", "port": 443, "unsandboxed": true}));
    relay(&json!({"event": "allowed", "host": "github.com", "port": 443, "unsandboxed": true}));
    relay(&json!({"event": "denied", "host": "localhost", "port": 7, "reason": "r", "unsandboxed": true}));
    relay(&json!({"event": "allowed", "host": "api.anthropic.com", "port": 443, "unsandboxed": false}));
    assert_eq!(events::test_recorded(), ["net: allowed (unsandboxed) api.anthropic.com:443",
                                         "net: allowed (unsandboxed) github.com:443",
                                         "net: DENIED (unsandboxed) localhost:7 --- r"]);
}

#[test]
fn announce_warns_only_when_a_network_chain_has_no_proxy() {
    let _f = fixture();
    assert!(announce(None, &allow_api()));
    assert!(!announce(Some(7777), &allow_api()));
    assert!(!announce(None, &[SandboxRule::new("deny", "files-read").with_path("~/")]));
}

#[test]
fn a_warning_report_is_a_net_report_with_the_warning_verdict() {
    let report = microprotocol_sandbox::proxy_wire::warning_report("connection reset", Some("crates.io"), Some(443));
    let net = net_fields(&report, "toolu_1");
    assert_eq!(net.verdict, tp::ui_events::NET_WARNING);
    assert_eq!((net.host.as_deref(), net.port), (Some("crates.io"), Some(443)));
    assert_eq!(net.reason.as_deref(), Some("connection reset"));
    let bare = net_fields(&microprotocol_sandbox::proxy_wire::warning_report("odd", None, None), "");
    assert_eq!((bare.host, bare.port), (None, None));
}

// --- the cores' rules and port -----------------------------------------------------------

fn provider_rules() -> Vec<SandboxRule> {
    ["https://api.example.com/v1", "http://localhost:8080/v1"].iter()
        .map(|u| microprotocol_sandbox::policy::provider_host_rule(u).unwrap()).collect()
}

#[test]
fn the_rules_line_carries_the_core_rules_beside_the_tools_rules() {
    let f = fixture();
    let first = f.dir.path().join("first");
    f.proxy_script(&format!("read -r rules\nprintf '%s\\n' \"$rules\" > {first}\n\
                             echo '{{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778, \"core_port\": 7779}}'\nexec cat\n",
                            first = first.display()));
    let core = provider_rules();
    assert!(start(&allow_api(), &core));
    let sent = std::fs::read_to_string(&first).unwrap();
    let (rules, core_rules) = microprotocol_sandbox::proxy_wire::rules_and_core_from_line(&sent).unwrap();
    assert_eq!(rules, allow_api(), "{sent}");
    assert_eq!(core_rules, core, "{sent}");
    assert!(core_rules[1].private, "a local provider's rule is private: {sent}");
}

#[test]
fn the_cores_get_the_core_port() {
    let f = fixture();
    f.proxy_script("read -r rules\necho '{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778, \"core_port\": 7779}'\nexec cat\n");
    assert!(start(&allow_api(), &provider_rules()));
    assert_eq!((port(), core_port(), cores_port()), (Some(7777), Some(7779), Some(7779)));
    assert_eq!(ports(), Some(ProxyPorts { port: Some(7777), open_port: Some(7778) }), "the hello keeps the tools' ports");
}

#[test]
fn the_cores_fall_back_to_the_tools_port_without_a_core_port() {
    // an older proxy's ready has no core_port
    let f = fixture();
    f.proxy_script(SERVING);
    assert!(start(&allow_api(), &[]));
    assert_eq!((port(), core_port(), cores_port()), (Some(7777), None, Some(7777)));
}

#[test]
fn no_proxy_means_no_port_for_the_cores() {
    let _f = fixture();
    assert_eq!((core_port(), cores_port()), (None, None));
}

#[test]
fn a_toolbox_rule_naming_a_provider_host_is_warned_about_once_per_host() {
    let rules = vec![
        SandboxRule::new("allow", "network").with_host("api.example.com", Some(443)),
        SandboxRule::new("allow", "network").with_host("api.example.com", Some(443)),
        SandboxRule::new("allow", "network").with_host("github.com", None),
        SandboxRule::new("allow", "network").with_host("localhost", Some(8080)), // a local provider: the tools may want it
        SandboxRule::new("allow", "files-read").with_path("~/"),
    ];
    let warnings = provider_host_warnings(&rules, &provider_rules());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].starts_with("[WARNING: a [toolbox] rule in the "), "{warnings:?}");
    assert!(warnings[0].contains("allows api.example.com, a provider's host"), "{warnings:?}");
    assert!(provider_host_warnings(&rules, &[]).is_empty(), "no provider hosts, no warning");
    assert!(provider_host_warnings(&[], &provider_rules()).is_empty());
}
