//! The harness-side tool surfaces --- banners, approval gates, dispatch to the
//! executor, run_script's validation.
//!
//! A fake toolbox (a bash script recording its argv and request) stands in
//! for the sibling binary, and a recording gate stands in for the human
//! (`tools::hooks`). Curated scripts are real files in a throwaway microspace.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use microprotocol_testkit::{Entered, Env};
use serde_json::{json, Map, Value};

use super::*;
use crate::cores::Session;

use microharness_config::config;
use microharness_events::gates;
use crate::tools::dispatch;

/// one in-process test: a fresh environment entered (serial lock held), the
/// config rebuilt from it, every hook cleared again on drop
pub(crate) struct Ctx {
    pub env: Env,
    pub prompts: Arc<Mutex<Vec<(String, String)>>>,
    /// for each `chrome-…` prompt, the read pass host it offered (none: no `r`; empty: `r` with no host)
    pub offered: Arc<Mutex<Vec<Option<String>>>>,
    _entered: Entered,
}

impl Drop for Ctx {
    fn drop(&mut self) {
        // a toolbox a test started and left running: stopped, so its run dir under tmp/ goes with it
        crate::cores::toolhost::stop();
        hooks::clear();
        gates::reset();
        microprotocol_util::take_abort();
    }
}

pub(crate) fn ctx() -> Ctx {
    ctx_with(|_| {})
}

/// `ctx`, with `prep` run on the fresh environment before it is entered and the config first loaded
fn ctx_with(prep: impl FnOnce(&Env)) -> Ctx {
    let env = microharness_config::config::tests::test_env();
    prep(&env);
    let entered = env.enter();
    crate::reload_config().expect("config");
    dispatch::forget_script_snapshot();
    hooks::clear();
    Ctx { env, prompts: Arc::new(Mutex::new(Vec::new())), offered: Arc::new(Mutex::new(Vec::new())), _entered: entered }
}

impl Ctx {
    fn fake_dir(&self) -> PathBuf {
        self.env.root.join("fake-toolbox")
    }

    /// stand a fake toolbox in for the sibling binary: it records its argv and
    /// its request, answers `stdout`/`stderr` and exits `code`
    pub fn toolbox(&self, stdout: &str, stderr: &str, code: i32) {
        let dir = self.fake_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("out"), stdout).unwrap();
        std::fs::write(dir.join("err"), stderr).unwrap();
        let script = format!(
            "#!/bin/bash\nd='{}'\nprintf '%s\\0' \"$@\" > \"$d/argv\"\nIFS= read -r -d '' input\nprintf '%s' \"$input\" > \"$d/stdin\"\n\
             [ -f \"$d/sleep\" ] && sleep \"$(<\"$d/sleep\")\"\nprintf '%s' \"$(<\"$d/out\")\"\nprintf '%s' \"$(<\"$d/err\")\" >&2\nexit {code}\n",
            dir.display()
        );
        let path = dir.join("fx-microtoolbox");
        std::fs::write(&path, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        *hooks::TOOLBOX.lock().unwrap() = Some(path);
    }

    /// a fake toolbox answering `{"ok": true, "result": result}`
    pub fn toolbox_ok(&self, result: &str) {
        self.toolbox(&json!({"ok": true, "result": result}).to_string(), "", 0);
    }

    pub fn spawned(&self) -> bool {
        self.fake_dir().join("stdin").exists()
    }

    /// the request the toolbox read on stdin
    pub fn request(&self) -> Value {
        let text = std::fs::read_to_string(self.fake_dir().join("stdin")).expect("the toolbox was never spawned");
        serde_json::from_str(&text).unwrap()
    }

    pub fn argv(&self) -> Vec<String> {
        let raw = std::fs::read_to_string(self.fake_dir().join("argv")).unwrap();
        raw.split('\0').filter(|s| !s.is_empty()).map(String::from).collect()
    }

    /// the human answers every gate `approved`; the prompts are recorded
    pub fn gate(&self, approved: bool) {
        let prompts = Arc::clone(&self.prompts);
        *hooks::GATE.lock().unwrap() = Some(Box::new(move |command: &str, detail: &str| {
            prompts.lock().unwrap().push((command.to_string(), detail.to_string()));
            Ok((approved, String::new()))
        }));
    }

    /// the human answers each `chrome-…` prompt with the next of `answers`, as typed (`y`, `5`, `r`, `n`, ...);
    /// the prompts are recorded, and whether each offered the read pass
    pub fn chrome_answers(&self, answers: &[&str]) {
        let (prompts, offered) = (Arc::clone(&self.prompts), Arc::clone(&self.offered));
        let mut answers: std::collections::VecDeque<String> = answers.iter().map(|a| a.to_string()).collect();
        *hooks::CHROME_GATE.lock().unwrap() = Some(Box::new(move |command: &str, detail: &str, read_pass_host: Option<&str>| {
            prompts.lock().unwrap().push((command.to_string(), detail.to_string()));
            offered.lock().unwrap().push(read_pass_host.map(str::to_string));
            Ok(answers.pop_front().expect("asked for more approvals than answers were given"))
        }));
    }

    /// a gate that must never be reached
    pub fn no_gate(&self) {
        *hooks::GATE.lock().unwrap() = Some(Box::new(|command: &str, _: &str| panic!("asked for approval: {command}")));
    }

    pub fn prompt_subjects(&self) -> Vec<String> {
        self.prompts.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }

    /// write a curated script `<name>.py` into the microspace's `subdir`
    pub fn curate(&self, subdir: &str, name: &str, front: &str) {
        self.env.write(&format!("ms/.microspace/{subdir}/{name}.py"), &format!("# ---\n# description: greets\n{front}# ---\nprint('hi')\n"));
    }

    /// one script `greet`, found by both runners
    pub fn trusted(&self, front: &str) {
        for subdir in ["safe-scripts", "unsafe-scripts"] {
            self.curate(subdir, "greet", front);
        }
    }

    /// record activity events while the recorder is up (`log_event` otherwise
    /// goes nowhere)
    pub fn feed(&self) -> Feed {
        events::test_record_on();
        Feed {}
    }
}

pub(crate) struct Feed {}

impl Feed {
    /// every activity event recorded so far
    pub fn lines(&self) -> Vec<String> {
        events::test_recorded()
    }
}

/// the `tool-banner` event's wire line for a named banner, from a fresh run
/// of `f` (the drawing is the front end's; tests read the event)
pub(crate) fn run_banner(name: &str, f: impl FnOnce() -> ToolResult) -> String {
    events::test_record_on();
    let _ = f();
    let lines = events::test_recorded();
    events::test_record_off();
    lines.iter().find(|l| l.contains("tool-banner") && l.contains(&format!(r#""name":"{name}""#)))
        .cloned().unwrap_or_else(|| format!("(no {name} banner in {lines:?})"))
}

fn map(v: Value) -> Map<String, Value> {
    json_map(v)
}

fn read_file_call(sandboxed: bool) -> String {
    spawn_executor("read-file", &map(json!({"path": "x"})), sandboxed, None, 600).unwrap().text()
}

// --- executor dispatch (one spawn, one request, one response) -----------------------

#[test]
fn test_dispatch_ok_result() {
    let c = ctx();
    c.toolbox(r#"{"ok": true, "result": "R"}"#, "", 0);
    assert_eq!(read_file_call(true), "R");
}

#[test]
fn test_dispatch_tool_error_is_data() {
    let c = ctx();
    c.toolbox(r#"{"ok": true, "result": "error: file not found: 'x'"}"#, "", 0);
    assert!(read_file_call(true).starts_with("error: file not found"));
}

#[test]
fn test_dispatch_ok_false_uses_error_field() {
    let c = ctx();
    c.toolbox(r#"{"ok": false, "error": "runner: boom"}"#, "", 0);
    assert_eq!(spawn_executor("read-file", &Map::new(), true, None, 600).unwrap().text(), "runner: boom");
}

#[test]
fn test_dispatch_ok_false_without_error() {
    let c = ctx();
    c.toolbox(r#"{"ok": false}"#, "", 0);
    assert_eq!(read_file_call(true), "error: tool runner returned no error message");
}

#[test]
fn test_dispatch_nonzero_exit_shows_stderr_tail() {
    let c = ctx();
    c.toolbox("", "line one\nline two", 1);
    assert_eq!(read_file_call(true), "error: tool runner failed (exit 1): line two");
}

#[test]
fn test_dispatch_nonzero_exit_without_stderr() {
    let c = ctx();
    c.toolbox("", "", 1);
    let out = read_file_call(true);
    assert!(out.contains("tool runner failed (exit 1)"), "{out}");
    assert!(out.ends_with("(no stderr)"), "{out}");
}

#[test]
fn test_dispatch_nonzero_exit_prefers_the_runner_error() {
    let c = ctx();
    c.toolbox(r#"{"ok": false, "error": "runner: unknown tool 'x'"}"#, "noise", 1);
    assert_eq!(read_file_call(true), "error: tool runner failed (exit 1): runner: unknown tool 'x'");
}

#[test]
fn test_dispatch_unparseable_output() {
    let c = ctx();
    c.toolbox("not json", "", 0);
    let out = read_file_call(true);
    assert_eq!(out, "error: unparseable tool runner output: 'not json'");
}

#[test]
fn test_dispatch_timeout() {
    let c = ctx();
    c.toolbox("", "", 0);
    std::fs::write(c.fake_dir().join("sleep"), "10").unwrap();
    *hooks::RUNNER_TIMEOUT.lock().unwrap() = Some(1);
    let out = read_file_call(true);
    assert_eq!(out, "error: tool runner timed out after 1s");
}

#[test]
fn test_dispatch_spawn_failure() {
    let c = ctx();
    *hooks::TOOLBOX.lock().unwrap() = Some(c.env.root.join("no-such-binary"));
    let out = read_file_call(true);
    assert!(out.starts_with("error: could not spawn tool runner: "), "{out}");
}

/// a ^C mid-call cuts the spawn short: Interrupted, not a result
#[test]
fn ctrl_c_mid_dispatch_is_interrupted() {
    let c = ctx();
    c.toolbox("", "", 0);
    std::fs::write(c.fake_dir().join("sleep"), "10").unwrap();
    let fire = std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        microprotocol_util::request_abort();
    });
    let out = spawn_executor("read-file", &Map::new(), true, None, 600);
    fire.join().unwrap();
    assert_eq!(out, Err(Interrupted));
    assert!(!microprotocol_util::abort_requested(), "the consumed ^C must not linger");
}

#[test]
fn test_dispatch_session_params_travel_on_argv() {
    let c = ctx();
    c.toolbox_ok("R");
    read_file_call(true);
    let argv = c.argv();
    let after = |flag: &str| argv[argv.iter().position(|a| a == flag).unwrap_or_else(|| panic!("no {flag}")) + 1].clone();
    let cfg = config::cfg();
    assert_eq!(after("--shell"), cfg.toolbox.shell);
    assert_eq!(after("--microspace"), cfg.microspace);
    assert_eq!(microprotocol_sandbox::policy::rules_from_json(&after("--rules")).unwrap(), cfg.toolbox.rules);
    let env: Value = serde_json::from_str(&after("--env")).unwrap();
    assert_eq!(env["TMPDIR"], json!(format!("{}/tmp/", cfg.microspace)));
    assert!(!argv.join(" ").contains("{{RULES}}")); // the harness passes policy, not a profile
}

#[test]
fn test_dispatch_env_lists_travel_on_argv_when_the_toolbox_takes_them() {
    let c = ctx();
    crate::tools::set_takes_env_lists(true);
    c.toolbox_ok("R");
    read_file_call(true);
    let argv = c.argv();
    let at = argv.iter().position(|a| a == "--env-lists").expect("no --env-lists");
    let lists = microprotocol_sandbox::env_lists::lists_from_json(&argv[at + 1]).unwrap();
    assert_eq!(lists, config::cfg().toolbox.env_lists);
    // the transfer dir goes with them, as an option (052737)
    let at = argv.iter().position(|a| a == "--transfer-dir").expect("no --transfer-dir");
    assert_eq!(std::path::Path::new(&argv[at + 1]), config::cfg().toolbox.transfer_dir);
}

#[test]
fn test_dispatch_one_shot_without_a_session_proxy_passes_no_ports() {
    let c = ctx();
    c.toolbox_ok("R");
    read_file_call(true);
    assert!(!c.argv().iter().any(|a| a.ends_with("proxy-port")));
}

#[test]
fn test_dispatch_one_shot_gets_the_session_proxys_ports() {
    // the proxy is the session's, not the toolbox's: one-shot runs get its ports too
    let c = ctx();
    c.toolbox_ok("R");
    let script = c.env.root.join("proxy.sh");
    std::fs::write(&script, "read -r rules\necho '{\"type\": \"ready\", \"protocol\": 2, \"port\": 7777, \"open_port\": 7778}'\nexec cat\n").unwrap();
    *netproxy::TEST_COMMAND.lock().unwrap() = Some(vec!["/bin/sh".into(), script.display().to_string()]);
    assert!(netproxy::start(&[], &[]));
    read_file_call(true);
    netproxy::stop();
    *netproxy::TEST_COMMAND.lock().unwrap() = None;
    let argv = c.argv().join(" ");
    assert!(argv.ends_with("--proxy-port 7777 --open-proxy-port 7778"), "{argv}");
}

#[test]
fn test_dispatch_runner_timeout_wraps_the_childs_own() {
    let c = ctx();
    c.toolbox_ok("R");
    spawn_executor("run-safe-script", &map(json!({"name": "x"})), true, None, 1200).unwrap();
    run_shell("sleep 1", 1_000_000_000, true, None, None, None).unwrap();
    let margin = microprotocol_util::KILL_GRACE + TOOL_RUNNER_MARGIN;
    assert_eq!(*hooks::BUDGETS.lock().unwrap(), vec![1200 + margin, microprotocol_util::MAX_SHELL_TIMEOUT + margin]);
    assert_eq!(c.request()["args"]["timeout"], json!(microprotocol_util::MAX_SHELL_TIMEOUT)); // clamped on the wire too
}

#[test]
fn test_dispatch_tool_runner_argv() {
    let c = ctx();
    c.toolbox_ok("");
    read_file_call(true);
    let argv = c.argv();
    assert_eq!(argv[0], "--rules"); // the session policy starts right after the executable
    let req = c.request();
    assert_eq!(req["protocol"], json!(TOOL_RUNNER_PROTOCOL));
    assert_eq!(req["tool"], "read-file");
}

/// code resolution never consults the model-writable cwd: the executor is
/// the sibling binary beside the harness's own executable --- never PATH, never
/// the microspace --- and without one the call fails closed.
#[test]
fn test_dispatch_tool_runner_isolation_flag_is_essential() {
    let c = ctx();
    // a planted toolbox in the microspace and on PATH changes nothing
    c.env.write("ms/fx-microtoolbox", "#!/bin/sh\necho planted\n");
    let me = std::env::current_exe().unwrap();
    let expected = std::fs::canonicalize(&me).unwrap().parent().unwrap().join(tp::TOOLBOX_BIN);
    match exe::sibling(tp::TOOLBOX_BIN) {
        Some(path) => assert_eq!(path, expected),
        None => assert_eq!(toolbox_path(), None),
    }
    if exe::sibling(tp::TOOLBOX_BIN).is_none() {
        let out = spawn_executor("web-search", &map(json!({"query": "q", "api_key": "k"})), true, None, 600).unwrap().text();
        assert_eq!(out, "error: fx-microtoolbox is not installed --- broken install");
    }
}

// --- unsandboxed tool twins (approval, no profile on the executor spawn) -------------

#[test]
fn test_unsandboxed_dispatch_keeps_the_runner() {
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("R");
    let out = spawn_executor("read-file", &map(json!({"path": "/etc/hosts"})), false, None, 600).unwrap().text();
    assert_eq!(out, "R");
    assert!(!c.argv().iter().any(|a| a.contains("sandbox-exec"))); // the executor runs bare either way
    assert_eq!(c.argv()[0], "--rules");
    assert_eq!(c.request()["sandboxed"], json!(false)); // the flag crosses to the toolbox
}

#[test]
fn test_sandboxed_dispatch_flags_the_request() {
    let c = ctx();
    c.toolbox_ok("R");
    read_file_call(true);
    assert_eq!(c.request()["sandboxed"], json!(true));
}

#[test]
fn the_request_carries_the_working_directory_and_run_shell_s_reply_moves_it() {
    let c = ctx();
    std::fs::create_dir_all(crate::conversation::current_path()).unwrap(); // the agent's own folder holds its cwd
    let root = std::fs::canonicalize(c.env.ms()).unwrap();
    let result = format!("cwd: {}\nexit code: 0\n", root.display());
    c.toolbox(&json!({"ok": true, "result": result, "cwd": "docs"}).to_string(), "", 0);
    let text = run_shell("cd docs", 5, true, None, None, None).unwrap().text();
    assert_eq!(c.request()["cwd"], json!("."));
    assert_eq!(text, "cwd: $/\nexit code: 0\nworking directory is now $/docs/ (it persists)");
    c.toolbox_ok("R");
    read_file_call(true);
    assert_eq!(c.request()["cwd"], json!("docs"));
}

#[test]
fn test_unsandboxed_dispatch_approval_sees_the_tool_call() {
    let c = ctx();
    c.gate(false);
    c.toolbox_ok("R");
    let out = spawn_executor("write-file", &map(json!({"path": "~/x.txt", "content": "s"})), false, None, 600).unwrap().text();
    assert_eq!(out, "user declined to run this command");
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed write-file: ~/x.txt"]);
    let out = spawn_executor("fetch-url", &map(json!({"url": "https://x.test/"})), false, None, 600).unwrap().text();
    assert_eq!(out, "user declined to run this command");
    assert_eq!(c.prompt_subjects().last().unwrap(), "unsandboxed fetch-url: https://x.test/");
    assert!(!c.spawned());
}

/// a decline reads as one bare, and as a toolbox built-in returns it behind `error: `; nothing else does
#[test]
fn a_decline_is_known_bare_and_behind_error() {
    assert!(is_declined("user declined to run this command"));
    assert!(is_declined("user declined to run this command: not now"));
    assert!(is_declined("error: user declined to run this command"));
    assert!(!is_declined("error: nothing ran --- /quit is the human's own command"));
    assert!(!is_declined("error: error: user declined to run this command"));
    assert!(!is_declined("ok"));
}

/// a decline's comment rides to the AI with the decision
#[test]
fn declined_with_a_comment() {
    let c = ctx();
    *hooks::GATE.lock().unwrap() = Some(Box::new(|_: &str, _: &str| Ok((false, "not now".to_string()))));
    c.toolbox_ok("R");
    assert_eq!(read_file_call(false), "user declined to run this command: not now");
    // an interrupted gate is Interrupted, not a result
    *hooks::GATE.lock().unwrap() = Some(Box::new(|_: &str, _: &str| Err(Interrupted)));
    assert_eq!(spawn_executor("read-file", &Map::new(), false, None, 600), Err(Interrupted));
    assert_eq!(read_file("x", 1, 10, false), Err(Interrupted));
    assert!(!c.spawned());
}

/// an unsandboxed call with no arguments shows its (empty) target as the detail
#[test]
fn gate_detail_without_arguments() {
    let c = ctx();
    c.gate(false);
    spawn_executor("run-shell", &Map::new(), false, None, 60).unwrap();
    assert_eq!(c.prompts.lock().unwrap()[0], ("unsandboxed run-shell:".to_string(), String::new()));
}

// --- the file/web script tools ------------------------------------------------------

#[test]
fn test_script_tool_dispatch_merges_injected_and_wins() {
    let c = ctx();
    c.env.write("xdg/fx-agents/secrets/credentials.toml", "[web-search]\napi-key = \"SECRET\"\n");
    crate::reload_config().unwrap();
    c.no_gate(); // already gated above; never twice
    c.toolbox_ok("searched");
    let out = dispatch_script_tool("web-search", map(json!({"query": "q", "api_key": "AI-SUPPLIED"})), false).unwrap().text();
    assert_eq!(out, "searched");
    let req = c.request();
    assert_eq!(req["tool"], "web-search");
    assert_eq!(req["args"], json!({"query": "q", "api_key": "SECRET"}));
    assert_eq!(req["sandboxed"], json!(false));
}

#[test]
fn test_script_tool_dispatch_unknown_script_lists_available() {
    let c = ctx();
    c.curate("unsafe-scripts", "present", "# args: []\n");
    c.env.write("ms/.microspace/unsafe-scripts/w.py", "print('no front matter')\n");
    let out = dispatch_script_tool("absent", Map::new(), true).unwrap().text();
    assert!(out.starts_with("error: no utility script named 'absent'"), "{out}");
    assert!(out.contains("present") && out.contains("read-file"), "{out}");
    assert!(out.contains("\n(note: ") && out.contains("w.py (microspace): no `description:`"), "{out}");
}

/// no curated script at all: the list says so
#[test]
fn find_script_with_nothing_curated() {
    let _c = ctx();
    std::fs::remove_file(_c.env.ms().join(".microspace/safe-scripts/greet.py")).unwrap();
    let out = find_script("x", false).unwrap_err();
    assert_eq!(out, "error: no utility script named 'x' --- available: (none found)");
}

#[test]
fn test_script_tool_dispatch_echoes_skip_warnings_for_a_named_script() {
    let c = ctx();
    let feed = c.feed();
    c.toolbox_ok("x");
    dispatch_script_tool("web-search", map(json!({"query": "q"})), true).unwrap();
    let lines = feed.lines();
    assert!(!lines.iter().any(|l| l.starts_with("warning:")), "{lines:?}"); // no warnings: nothing echoed
}

#[test]
fn test_script_tool_dispatch_missing_credential_resolves_empty() {
    let c = ctx();
    c.toolbox_ok("x");
    dispatch_script_tool("web-search", map(json!({"query": "q"})), true).unwrap();
    assert_eq!(c.request()["args"], json!({"query": "q", "api_key": ""}));
}

// --- run_shell (harness side: banner, gate, dispatch) --------------------------------

#[test]
fn test_run_shell_sandboxed_dispatches() {
    let c = ctx();
    c.toolbox_ok("exit code: 0 --- out");
    assert!(run_shell("ls", 60, true, None, None, None).unwrap().text().contains("exit code: 0"));
    assert_eq!(c.request()["tool"], "run-shell");
    assert_eq!(c.request()["args"], json!({"command": "ls", "timeout": 60}));
}

#[test]
fn test_run_shell_sandboxed_eperm_note() {
    let c = ctx();
    c.toolbox_ok("error: ... EPERM note ...");
    assert!(run_shell("ls", 60, true, None, None, None).unwrap().text().contains("EPERM"));
}

#[test]
fn test_run_shell_truncates_large_output() {
    let c = ctx();
    let big = "x".repeat(11_000);
    c.toolbox_ok(&big);
    let out = run_shell("yes", 60, true, None, None, None).unwrap().text();
    assert!(!out.contains("truncat") && out == big);
}

#[test]
fn test_run_shell_multiline_command_banner_on_own_line() {
    let c = ctx();
    c.toolbox("ok", "", 0);

    // the banner's SHAPE: the name on its own line, the multiline command's
    // lines under it (the drawing is the front end's; this reads the event)
    let banner = run_banner("RUN SHELL", || run_shell("echo one\necho two", 60, true, None, None, None));
    assert!(banner.contains(r#""name":"RUN SHELL""#), "{banner}");
    assert!(banner.contains(r#""args":"echo one\necho two""#), "{banner}");
}

#[test]
fn test_run_shell_timeout() {
    let c = ctx();
    c.toolbox("", "", 0);
    std::fs::write(c.fake_dir().join("sleep"), "10").unwrap();
    *hooks::RUNNER_TIMEOUT.lock().unwrap() = Some(1);
    assert!(run_shell("sleep", 5, true, None, None, None).unwrap().text().contains("timed out"));
}

#[test]
fn test_run_shell_unsandboxed_approved() {
    // the real terminal y/N: tests/tools.rs::unsandboxed_run_shell_at_the_terminal
    let c = ctx();
    c.gate(true);
    c.toolbox_ok("ok");
    let (out, _) = events::intercept(|| run_shell("echo hi", 60, false, None, None, None));
    assert_eq!(out.unwrap().text(), "ok");
    // red: the approved thing --- the banner's attention is Stop (drawing picks the colour)
    let banner = run_banner("RUN SHELL", || run_shell("echo hi", 60, false, None, None, None));
    assert!(banner.contains(r#""attention":"stop""#), "{banner}");
}

#[test]
fn test_run_shell_unsandboxed_declined() {
    let c = ctx();
    c.gate(false);
    c.toolbox_ok("ok");
    assert_eq!(run_shell("rm -rf /", 60, false, None, None, None).unwrap().text(), "user declined to run this command");
    assert!(!c.spawned());
}

#[test]
fn test_run_shell_unsandboxed_enter_means_no() {
    // a bare Enter is the empty answer: the gate's verdict is no
    let c = ctx();
    *hooks::GATE.lock().unwrap() = Some(Box::new(|_: &str, _: &str| Ok((false, String::new()))));
    assert_eq!(run_shell("rm -rf /", 60, false, None, None, None).unwrap().text(), "user declined to run this command");
    assert!(!c.spawned());
}

#[test]
fn test_a_gate_that_ended_on_eof_marks_the_call_unrun() {
    crate::resume::reset();
    let _ = gate_ended(GateEnd::Interrupted);
    assert_eq!(crate::resume::interrupted_text(false), "aborted by user (CTRL-C)", "a ^C is not an unrun call");
    let _ = gate_ended(GateEnd::Eof);
    assert_eq!(crate::resume::interrupted_text(false), crate::resume::UNRUN_RESULT);
}

#[test]
fn test_run_shell_unsandboxed_approval_names_the_whole_command() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    run_shell("echo one\necho two", 60, false, None, None, None).unwrap();
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-shell: echo one\necho two"]);
}

#[test]
fn test_run_shell_unsandboxed_single_line_approval_unchanged() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    run_shell("echo one", 60, false, None, None, None).unwrap();
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-shell: echo one"]);
}

// --- ask_human: tests/tools.rs (it reads the terminal) ---------------------------

// --- run_script ----------------------------------------------------------------------

#[test]
fn test_run_script_executes_without_approval() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.no_gate(); // reaching the executor proves no prompt
    c.toolbox_ok("hello world");
    assert_eq!(run_script("greet", None, None, false, None).unwrap().text(), "hello world");
    assert_eq!(c.request()["args"]["name"], "greet");
    assert_eq!(c.request()["tool"], "run-safe-script");
}

#[test]
fn test_run_script_named_arguments_become_request_args() {
    let c = ctx();
    c.trusted("# args:\n#   - name: message\n#     description: commit message\n#   - name: version\n#     description: version to tag\n");
    c.toolbox_ok("ok");
    run_script("greet", Some(&json!({"message": "ship it", "version": "0.25.0"})), None, false, None).unwrap();
    assert_eq!(c.request()["args"]["arguments"], json!({"message": "ship it", "version": "0.25.0"}));
}

#[test]
fn test_run_script_rejects_unpublished_argument() {
    let c = ctx();
    c.trusted("# args: []\n");
    let out = run_script("greet", Some(&json!({"bogus": "x"})), None, false, None).unwrap().text();
    assert_eq!(out, "error: 'greet' has no argument 'bogus' --- published arguments: (none)");
}

/// an injected name is not the model's to send (the shared check refuses it);
/// left out, the resolved value travels in the request's own field
#[test]
fn test_run_script_injected_argument_is_refused_from_the_model() {
    let c = ctx();
    c.env.write("xdg/fx-agents/secrets/credentials.toml", "[greet]\napi-key = \"SECRET\"\n");
    crate::reload_config().unwrap();
    c.trusted("# args: []\n# injected:\n#   - name: api_key\n#     source: credentials/greet\n");
    assert_eq!(run_script("greet", Some(&json!({"api_key": "AI-SUPPLIED"})), None, false, None).unwrap().text(),
               "error: 'greet' has no argument 'api_key' --- published arguments: (none)");
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", None, None, false, None).unwrap().text(), "ok");
    assert_eq!(c.request()["args"], json!({"name": "greet", "arguments": {}, "stdin": null, "injected": {"api_key": "SECRET"}}));
}

/// a credential's value reaches the toolbox in the request's `injected` field
/// and nowhere else: not the arguments, argv, the gate, a banner, the session
/// log or the result
#[test]
fn test_run_script_injected_value_reaches_only_the_injected_field() {
    const SENTINEL: &str = "SENTINEL-c0ffee-never-shown";
    let c = ctx();
    c.env.write("xdg/fx-agents/secrets/credentials.toml", &format!("[greet]\napi-key = \"{SENTINEL}\"\n"));
    crate::reload_config().unwrap();
    c.trusted("# args:\n#   - name: who\n#     description: d\n# stdin: input\n# injected:\n#   - name: api_key\n#     source: credentials/greet\n");
    c.toolbox_ok("hello");
    c.gate(true);
    let feed = c.feed();
    let (out, log) = crate::test_log::logged(|| {
        run_script("greet", Some(&json!({"who": "x"})), Some(&json!("in")), false, Some(true)).unwrap().text()
    });
    let request = c.request();
    assert_eq!(request["args"][microprotocol_sandbox::scripts::INJECTED_FIELD], json!({"api_key": SENTINEL}));
    let elsewhere = [request["args"]["arguments"].to_string(), c.argv().join(" "), format!("{:?}", c.prompts.lock().unwrap()),
                     feed.lines().join("\n"), log, out];
    for (i, text) in elsewhere.iter().enumerate() {
        assert!(!text.contains(SENTINEL), "the credential leaked into #{i}: {text}");
    }
    assert!(!c.prompts.lock().unwrap().is_empty(), "the gate was asked");
}

#[test]
fn test_run_script_refuses_a_credential_that_does_not_resolve() {
    let c = ctx();
    c.trusted("# args: []\n# injected:\n#   - name: api_key\n#     source: credentials/absent\n");
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", None, None, false, None).unwrap().text(),
               "error: 'greet' needs the injected credential 'api_key', which did not resolve (looked for: credentials/absent)");
    assert!(!c.spawned());
}

#[test]
fn test_run_script_sends_no_injected_field_to_a_script_that_declares_none() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox_ok("ok");
    run_script("greet", None, None, false, None).unwrap();
    assert!(c.request()["args"].get(microprotocol_sandbox::scripts::INJECTED_FIELD).is_none(), "{}", c.request());
}

#[test]
fn test_run_script_rejects_non_object_arguments() {
    let c = ctx();
    c.trusted("# args: []\n");
    let out = run_script("greet", Some(&json!("-v 0.25.0")), None, false, None).unwrap().text();
    assert!(out.contains("error") && out.contains("not valid JSON"), "{out}");
    let out = run_script("greet", Some(&json!("{\"verbose\": \"1\"}")), None, false, None).unwrap().text();
    assert!(out.contains("has no argument 'verbose'"), "{out}");
}

#[test]
fn test_run_script_no_args() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox_ok("ok");
    run_script("greet", None, None, false, None).unwrap();
    assert_eq!(c.request()["args"]["arguments"], json!({}));
}

#[test]
fn test_run_script_not_executable_and_timeout_move_inside() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox_ok("error: greet.sh is not executable --- chmod +x it");
    assert!(run_script("greet", None, None, false, None).unwrap().text().contains("not executable"));
}

#[test]
fn test_run_script_unknown_name_lists_available() {
    let c = ctx();
    c.trusted("# args: []\n");
    let out = run_script("nonsense", None, None, false, None).unwrap().text();
    assert_eq!(out, "error: no utility script named 'nonsense' --- available: greet");
}

#[test]
fn test_run_script_rejects_traversal_and_paths() {
    let _c = ctx();
    for bad in ["../etc/passwd", "a/b", "a/b.py", ".hidden", ""] {
        let out = run_script(bad, None, None, false, None).unwrap().text();
        assert!(out.contains("invalid script name"), "{bad}: {out}");
    }
}

#[test]
fn test_run_script_truncates_and_reports_exit_code_move_inside() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox_ok("exit code: 3\n--- stderr ---\nboom");
    let result = run_script("greet", None, None, false, None).unwrap().text();
    assert!(result.contains("exit code: 3") && result.contains("boom"));
}

#[test]
fn test_run_unsafe_script_spawns_inside_the_sandbox() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox("tested", "", 0);
    let result = run_script("greet", None, None, true, None).unwrap().text();
    assert!(result.contains("tested"), "{result}");
    assert_eq!(c.argv()[0], "--rules"); // the call reaches the executor
    assert_eq!(c.request()["sandboxed"], json!(true));
}

#[test]
fn test_run_safe_script_stays_bare() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.toolbox("hi", "", 0);
    run_script("greet", None, None, false, None).unwrap();
    assert_eq!(c.argv()[0], "--rules"); // one executor spawn either way
    assert_eq!(c.request()["sandboxed"], json!(false));
}

#[test]
fn test_run_script_names_its_own_runner_tool_on_the_wire() {
    for (sandboxed, unsafe_, wire_tool) in [(false, None, "run-safe-script"), (true, None, "run-unsafe-script"), (false, Some(true), "run-unsafe-script")] {
        let c = ctx();
        c.trusted("# args: []\n");
        c.gate(true);
        c.toolbox_ok("ok");
        run_script("greet", None, None, sandboxed, unsafe_).unwrap();
        assert_eq!(c.request()["tool"], wire_tool);
    }
}

#[test]
fn test_run_unsafe_script_resolves_from_unsafe_scripts_dir() {
    // same name in both dotdirs: only the unsafe-scripts one publishes `who`, so
    // the call validates only if the sandboxed call resolved that one
    let c = ctx();
    c.curate("safe-scripts", "greet", "# args: []\n");
    c.curate("unsafe-scripts", "greet", "# args:\n#   - name: who\n#     description: w\n");
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", Some(&json!({"who": "x"})), None, true, None).unwrap().text(), "ok");
    assert_eq!(c.request()["args"]["name"], "greet");
}

#[test]
fn test_run_script_passes_stdin_to_the_process() {
    let c = ctx();
    c.trusted("# args: []\n# stdin: markdown in, aligned markdown out\n");
    c.toolbox_ok("ok");
    let result = run_script("greet", None, Some(&json!("# a markdown document\n|---|---|\n")), false, None).unwrap().text();
    assert_eq!(result, "ok");
    assert_eq!(c.request()["args"]["stdin"], "# a markdown document\n|---|---|\n");
}

#[test]
fn test_run_script_stdin_absent_means_eof() {
    let c = ctx();
    c.trusted("# args: []\n# stdin: anything\n");
    c.toolbox_ok("ok");
    run_script("greet", Some(&json!({})), None, false, None).unwrap();
    assert_eq!(c.request()["args"]["stdin"], Value::Null); // the executor keeps its null stdin
}

#[test]
fn test_run_script_rejects_stdin_for_a_script_that_does_not_read_it() {
    let c = ctx();
    c.trusted("# args: []\n");
    let result = run_script("greet", None, Some(&json!("junk")), false, None).unwrap().text();
    assert_eq!(result, "error: 'greet' does not read standard input --- pass values as arguments (none published)");
}

#[test]
fn test_run_script_rejects_non_string_stdin() {
    let c = ctx();
    c.trusted("# args: []\n# stdin: declared\n");
    let out = run_script("greet", None, Some(&json!({"chunk": "nope"})), false, None).unwrap().text();
    assert!(out.contains("must be a string"), "{out}");
}

#[test]
fn test_run_unsafe_script_reads_stdin_inside_the_sandbox() {
    let c = ctx();
    c.trusted("# args: []\n# stdin: a markdown document\n# stdout: aligned markdown\n");
    c.toolbox_ok("| a | b |");
    let result = run_script("greet", None, Some(&json!("# chunk\n")), true, None).unwrap().text();
    assert_eq!(result, "| a | b |");
    assert_eq!(c.request()["args"]["stdin"], "# chunk\n");
}

#[test]
fn test_run_unsafe_script_unsandboxed_asks_then_runs_bare() {
    let c = ctx();
    c.curate("unsafe-scripts", "greet", "# args: []\n"); // resolved from unsafe-scripts/ only
    std::fs::remove_file(c.env.ms().join(".microspace/safe-scripts/greet.py")).unwrap();
    c.gate(true);
    c.toolbox_ok("all passed");
    let result = run_script("greet", None, None, false, Some(true));
    assert_eq!(result.unwrap().text(), "all passed");
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script greet"]); // gated once, by name
    assert_eq!(c.request()["args"]["name"], "greet");
    assert_eq!(c.request()["sandboxed"], json!(false));
    let banner = run_banner("RUN UNSAFE SCRIPT", || run_script("greet", None, None, false, Some(true)));
    assert!(banner.contains(r#""attention":"stop""#), "{banner}"); // red target: the gate follows
}

#[test]
fn test_run_unsafe_script_unsandboxed_declined_never_spawns() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.gate(false);
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", None, None, false, Some(true)).unwrap().text(), "user declined to run this script");
    assert!(!c.spawned(), "spawned despite decline");
}

#[test]
fn test_unsandboxed_script_gate_prompts_exactly_once_through_real_dispatch() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.gate(true);
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", None, None, false, Some(true)).unwrap().text(), "ok");
    assert_eq!(c.prompt_subjects(), vec!["unsandboxed run-unsafe-script greet"]); // once, with the name
}

/// the gate's subject names the arguments, its detail carries the whole call
#[test]
fn unsandboxed_script_gate_shows_arguments_and_stdin() {
    let c = ctx();
    c.curate("unsafe-scripts", "greet", "# args:\n#   - name: who\n#     description: w\n# stdin: text\n");
    c.gate(true);
    c.toolbox_ok("ok");
    let _ = run_script("greet", Some(&json!({"who": "alice"})), Some(&json!("in")), false, Some(true));
    let (subject, detail) = c.prompts.lock().unwrap()[0].clone();
    assert_eq!(subject, "unsandboxed run-unsafe-script greet {'who': 'alice'}");
    assert!(detail.contains("\"stdin\": \"in\"") && detail.contains("\"who\": \"alice\""), "{detail}");
    let banner = run_banner("RUN UNSAFE SCRIPT", || run_script("greet", Some(&json!({"who": "alice"})), Some(&json!("in")), false, Some(true)));
    assert!(banner.contains("greet {'who': 'alice'} <stdin>"), "{banner}");
}

#[test]
fn test_original_script_runners_never_ask() {
    // no gate on either shape: the sandbox makes the unsafe script safe, and a
    // safe script needs no approval unsandboxed --- only the icon differs
    for (banner_name, sandboxed, attention) in
        [("RUN UNSAFE SCRIPT", true, "plain"), ("RUN SAFE SCRIPT", false, "warn")]
    {
        let c = ctx();
        c.trusted("# args: []\n");
        c.no_gate();
        c.toolbox("ok", "", 0);
        let banner = run_banner(banner_name, || run_script("greet", None, None, sandboxed, None));
        assert!(banner.contains(&format!(r#""attention":"{attention}""#)), "{banner}");
    }
}

// --- the file/web wrapper bodies and their Attached plumbing ---------------------------

#[test]
fn test_read_file_wrapper_args() {
    let c = ctx();
    c.toolbox_ok("done");
    assert_eq!(read_file("x.txt", 3, 7, true).unwrap(), ToolOutput::Text("done".into()));
    assert_eq!(c.request()["tool"], "read-file");
    assert_eq!(c.request()["args"], json!({"path": "x.txt", "offset": 3, "limit": 7}));
}

#[test]
fn test_write_file_wrapper_args() {
    let c = ctx();
    c.toolbox_ok("done");
    assert_eq!(write_file("x.txt", &json!("hi"), &json!("abc123"), true, true).unwrap().text(), "done");
    assert_eq!(c.request()["tool"], "write-file");
    assert_eq!(c.request()["args"], json!({"path": "x.txt", "content": "hi", "expected_sha": "abc123", "append": true}));
}

#[test]
fn test_edit_file_wrapper_names_the_edit_count() {
    let c = ctx();
    c.toolbox_ok("done");
    let edits = json!([{"old_string": "a", "new_string": "b"}, {"old_string": "c", "new_string": "d"}]);
    let out = edit_file("x.txt", &json!(""), &json!(""), &json!(""), &edits, &Value::Null, true);
    assert_eq!(out.unwrap().text(), "done");
    assert_eq!(c.request()["tool"], "edit-file");
    assert_eq!(c.request()["args"], json!({"path": "x.txt", "old_string": "", "new_string": "", "expected_sha": "", "edits": edits}));
    let banner = run_banner("EDIT FILE", || edit_file("x.txt", &json!(""), &json!(""), &json!(""), &edits, &Value::Null, true));
    assert!(banner.contains(r#""args":"x.txt ×2""#), "{banner}");
}

#[test]
fn test_edit_file_wrapper_forwards_the_single_forms_anchor_only_when_given() {
    let c = ctx();
    c.toolbox_ok("done");
    let edits = Value::Null;
    edit_file("x.txt", &json!("a"), &json!("b"), &json!(""), &edits, &json!("line_start"), true).unwrap();
    assert_eq!(c.request()["args"], json!({"path": "x.txt", "old_string": "a", "new_string": "b", "expected_sha": "",
                                         "edits": null, "anchor": "line_start"}));
    for none in [Value::Null, json!("")] {
        c.toolbox_ok("done");
        edit_file("x.txt", &json!("a"), &json!("b"), &json!(""), &edits, &none, true).unwrap();
        assert!(c.request()["args"].get("anchor").is_none(), "{none}: a toolbox before anchors refuses the key");
    }
    // a per-edit anchor inside `edits` goes through as it came
    c.toolbox_ok("done");
    let edits = json!([{"old_string": "a", "new_string": "b", "anchor": "whole_line"}]);
    edit_file("x.txt", &json!(""), &json!(""), &json!(""), &edits, &Value::Null, true).unwrap();
    assert_eq!(c.request()["args"]["edits"], edits);
    assert!(c.request()["args"].get("anchor").is_none());
}

#[test]
fn test_fetch_url_wrapper_args() {
    let c = ctx();
    c.toolbox_ok("done");
    assert_eq!(fetch_url("https://x.test/", &json!("raw"), &Page::Lines { offset: 2, limit: 9 }, true).unwrap().text(), "done");
    assert_eq!(c.request()["args"], json!({"url": "https://x.test/", "format": "raw", "offset": 2, "limit": 9}));
}

#[test]
fn fetch_url_with_save_to_sends_no_window() {
    let c = ctx();
    c.toolbox_ok("saved to tmp/p.md");
    assert_eq!(fetch_url("https://x.test/", &json!("markdown"), &Page::SaveTo("tmp/".into()), true).unwrap().text(), "saved to tmp/p.md");
    assert_eq!(c.request()["args"], json!({"url": "https://x.test/", "format": "markdown", "save_to": "tmp/"}));
}

/// the runner's `saved` key is the audit entry's `saved`; a refused save (an
/// `ok` reply: the refusal, then the result cut to the cap, no `saved` key),
/// or a reply with none, notes nothing
#[test]
fn the_runner_s_saved_file_is_noted_for_the_audit() {
    let c = ctx();
    crate::audit::take_saved();
    c.toolbox(&json!({"ok": true, "result": "saved to tmp/p.md", "saved": {"path": "/r/tmp/p.md", "bytes": 42}}).to_string(), "", 0);
    fetch_url("https://x.test/", &json!("markdown"), &Page::SaveTo("tmp/".into()), true).unwrap();
    assert_eq!(crate::audit::take_saved(), Some(("/r/tmp/p.md".to_string(), 42)));
    c.toolbox(&json!({"ok": true, "result": "save_to refused: /etc/ is outside the sandbox\npage text"}).to_string(), "", 0);
    fetch_url("https://x.test/", &json!("markdown"), &Page::SaveTo("/etc/".into()), true).unwrap();
    assert_eq!(crate::audit::take_saved(), None, "a refused save");
    c.toolbox_ok("page text");
    fetch_url("https://x.test/", &json!("markdown"), &Page::Lines { offset: 1, limit: 9 }, true).unwrap();
    assert_eq!(crate::audit::take_saved(), None, "no save");
}

#[test]
fn test_web_search_wrapper_args() {
    let c = ctx();
    c.toolbox_ok("done");
    let feed = c.feed();
    assert_eq!(web_search("query", 3, true).unwrap().text(), "done");
    // the key is injected one layer down (no credential here: "")
    assert_eq!(c.request()["args"], json!({"query": "query", "num": 3, "api_key": ""}));
    assert!(feed.lines().contains(&"searches the web for 'query'".to_string()));
}

#[test]
fn test_read_binary_wrapper_args() {
    let c = ctx();
    c.toolbox_ok("done");
    assert_eq!(read_binary("x.png", true, true).unwrap().text(), "done");
    assert_eq!(c.request()["args"], json!({"path": "x.png", "meta_only": true}));
}

#[test]
fn test_read_binary_wrapper_returns_attached_verbatim() {
    let c = ctx();
    c.toolbox(r#"{"ok": true, "result": "pic", "attachments": ["pic.png"]}"#, "", 0);
    let out = read_binary("pic.png", false, true).unwrap();
    assert_eq!(out, ToolOutput::Attached { text: "pic".into(), names: vec!["pic.png".into()] });
}

#[test]
fn test_read_binary_attachment_survives_the_whole_dispatch_path() {
    let c = ctx();
    c.toolbox(r#"{"ok": true, "result": "attached as pic.png", "attachments": ["pic.png"]}"#, "", 0);
    let mut session = Session::default();
    let out = dispatch::run_tool(&mut session, "read-binary", &map(json!({"path": "pic.png"}))).ok().unwrap();
    assert_eq!(out, ToolOutput::Attached { text: "attached as pic.png".into(), names: vec!["pic.png".into()] });
    assert_eq!(read_file("x.txt", 1, 10, true).unwrap(), ToolOutput::Text("attached as pic.png".into())); // text wrappers unwrap
}

#[test]
fn test_script_tool_collision_mid_session_is_a_tool_error() {
    let c = ctx();
    for tier in ["xdg/fx-agents", "ms/.microspace"] {
        c.env.write(&format!("{tier}/unsafe-scripts/clash.py"), "# ---\n# description: d\n# args: []\n# ---\n");
    }
    assert!(run_script("clash", None, None, true, None).unwrap().text().contains("collision"));
    assert!(read_file("x.txt", 1, 10, true).unwrap().text().contains("collision"));
}

#[test]
fn test_run_shell_and_run_script_broken_install_fails_closed() {
    let c = ctx();
    c.trusted("# args: []\n");
    // no stand-in: the sibling lookup beside this test binary finds no toolbox
    if exe::sibling(tp::TOOLBOX_BIN).is_some() {
        return;
    }
    assert!(run_shell("ls", 60, true, None, None, None).unwrap().text().contains("broken install"));
    assert!(run_script("greet", None, None, false, None).unwrap().text().contains("broken install"));
}

#[test]
fn test_run_script_unsandboxed_approval_declined() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.gate(false);
    assert_eq!(run_script("greet", None, None, false, Some(true)).unwrap().text(), "user declined to run this script");
}

#[test]
fn test_run_script_json_object_string_arguments_flow() {
    let _c = ctx(); // greet is curated under safe-scripts only: the unsafe runner cannot find it
    let out = run_script("greet", Some(&json!("{\"query\": \"q\"}")), None, true, None).unwrap().text();
    assert!(out.contains("no utility script named"), "{out}");
}

#[test]
fn test_run_script_rejects_non_object_json() {
    let _c = ctx();
    for text in ["[]", "5", "\"s\""] {
        let out = run_script("greet", Some(&json!(text)), None, true, None).unwrap().text();
        assert!(out.contains("must be an object"), "{text}: {out}");
    }
    // a non-string, non-object value is the same error
    let out = run_script("greet", Some(&json!([1])), None, true, None).unwrap().text();
    assert!(out.contains("must be an object"), "{out}");
}

#[test]
fn test_file_tool_declined() {
    let c = ctx();
    c.gate(false);
    c.toolbox_ok("done");
    assert_eq!(read_file("x.txt", 1, 10, false).unwrap().text(), "user declined to run this command");
    assert!(!c.spawned()); // nothing dispatched
}

#[test]
fn test_run_shell_unwraps_attached() {
    let c = ctx();
    c.toolbox(r#"{"ok": true, "result": "out", "attachments": ["out.bin"]}"#, "", 0);
    assert_eq!(run_shell("ls", 60, true, None, None, None).unwrap(), ToolOutput::Text("out".into()));
}

#[test]
fn test_run_script_rejects_invalid_json_arguments() {
    let _c = ctx();
    let out = run_script("greet", Some(&json!("{not json")), None, true, None).unwrap().text();
    assert!(out.contains("not valid JSON"), "{out}");
}

#[test]
fn test_script_tool_dispatch_echoes_warnings_even_when_script_found() {
    let c = ctx();
    c.env.write("ms/.microspace/unsafe-scripts/sibling.py", "print('bad sibling')\n");
    let feed = c.feed();
    c.toolbox_ok("x");
    dispatch_script_tool("web-search", map(json!({"query": "q"})), true).unwrap();
    let lines = feed.lines();
    assert!(lines.iter().any(|l| l.starts_with("warning: ") && l.contains("sibling.py (microspace)")), "{lines:?}");
}

#[test]
fn test_run_script_echoes_curation_warnings() {
    let c = ctx();
    c.trusted("# args: []\n");
    c.env.write("ms/.microspace/safe-scripts/skipped.py", "print('no front matter')\n");
    let feed = c.feed();
    c.toolbox_ok("ok");
    assert_eq!(run_script("greet", None, None, false, None).unwrap().text(), "ok");
    let lines = feed.lines();
    assert!(lines.iter().any(|l| l.contains("skipped.py (microspace)")), "{lines:?}");
    assert!(lines.iter().any(|l| l == "runs safe script 'greet'"), "{lines:?}");
}

fn injected_script() -> TrustedScript {
    TrustedScript {
        name: "s".into(),
        description: String::new(),
        path: "/tmp/s.py".into(),
        source: "microspace".into(),
        timeout: 600,
        approve: false,
        arguments: Vec::new(),
        stdin: String::new(),
        stdout: String::new(),
        injected: vec![
            microprotocol_sandbox::scripts::InjectedArgument { name: "a".into(), source: "credentials/k".into() },
            microprotocol_sandbox::scripts::InjectedArgument { name: "b".into(), source: "nowhere/x".into() },
            microprotocol_sandbox::scripts::InjectedArgument { name: "c".into(), source: "credentials/absent".into() },
        ],
        builtin: false,
        report: false,
        report_key: false,
        always: false,
        when: String::new(),
        notify: false,
    }
}

/// a built-in's unresolved source is "" in its arguments; a curated script's
/// is left out of its `injected` field
#[test]
fn test_resolve_injected_unknown_source_is_empty_or_left_out() {
    let c = ctx();
    c.env.write("xdg/fx-agents/secrets/credentials.toml", "[k]\napi-key = \"K\"\n");
    crate::reload_config().unwrap();
    let script = injected_script();
    assert_eq!(Value::Object(resolve_injected(&script)), json!({"a": "K", "b": "", "c": ""}));
    assert_eq!(Value::Object(injected_field(&script)), json!({"a": "K"}));
}

// --- the slash tools -------------------------------------------------------------------

/// an agent's call to a slash tool, by its name and fields
fn slash(name: &str, args: Value) -> ToolResult {
    slash_tools::call(&mut Session::default(), name, &map(args))
}

/// a human-only command is no tool: its name or an alias is refused before anything runs, and asks nothing
#[test]
fn test_a_human_only_command_is_refused_by_name_and_alias() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    for name in ["quit", "exit", "e", "bye", "goodbye", "agent-new", "new", "new-agent", "new-convo"] {
        let result = dispatch::run_tool(&mut Session::default(), name, &Map::new()).ok().unwrap().text();
        assert!(result.contains("the human's own command, refused to an agent"), "{name}: {result}");
    }
    assert!(c.prompt_subjects().is_empty());
}

/// run-slash-command is gone: a call is refused, naming the tools that replace it, and runs nothing
#[test]
fn test_run_slash_command_is_refused_with_the_new_call() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    let out = dispatch::run_tool(&mut Session::default(), "run-slash-command", &map(json!({"command": "/version"}))).ok().unwrap().text();
    assert!(out.starts_with("error: nothing ran --- run-slash-command is gone") && out.contains("emergency-on"), "{out}");
    assert!(c.prompt_subjects().is_empty());
}

#[test]
fn test_a_slash_tool_gate_declines() {
    let c = ctx();
    set_slash_live(true);
    c.gate(false);
    let result = slash("provider", json!({}));
    assert_eq!(result.unwrap().text(), "user declined to run this command"); // refused at the gate: nothing ran
    let banner = run_banner("SLASH TOOL", || slash("provider", json!({})));
    assert!(banner.contains(r#""args":"/provider""#) && banner.contains(r#""attention":"stop""#), "{banner}");
}

#[test]
fn test_a_slash_tool_gate_sees_the_full_line() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    let (result, _) = events::intercept(|| slash("provider", json!({"name": "anth opus"})));
    assert_eq!(c.prompt_subjects(), vec!["provider --- /provider anth opus"]); // the command's own gate, the AI's exact line
    let result = result.unwrap().text();
    assert!(!result.starts_with("error:") && !result.starts_with("user declined"), "{result}"); // it ran
}

#[test]
fn test_a_slash_tool_with_no_live_repl_refuses() {
    let c = ctx();
    c.gate(true);
    let result = slash("version", json!({})).unwrap().text();
    assert!(result.starts_with("error: no interactive session"), "{result}");
}

#[test]
fn test_a_slash_tool_approval_auto_declined_at_eof() {
    // the real gate (no stand-in): a client that answers EOF (a scripted
    // one-shot, a hung-up pipe) declines
    use std::io::IsTerminal;
    let _c = ctx();
    if std::io::stdin().is_terminal() {
        return; // the real gate would wait on this terminal
    }
    set_slash_live(true);
    // no arming: the EOF client's answer IS the decline now
    let (result, out) = events::intercept(|| slash("provider", json!({})));
    assert_eq!(result.unwrap().text(), "user declined to run this command");
    // the decline rode the ApprovalDeclined event; what the HUMAN sees --- the
    // plain no-terminal line --- is the front end's. The activity stream does
    // carry the banner line for the command itself.
    assert_eq!(out, "\nruns slash command '/provider'\n", "{out}");
}

/// the 13:07 gate (110858): a slash tool's own y/N, asked through the real gate and the wire, says a `5` opens no
/// pass, and a `5` there approves the line alone
#[test]
fn a_slash_tool_s_own_gate_says_five_opens_no_pass_and_a_five_opens_none() {
    use crate::ui::jsonl::{Jsonl, Link};
    /// the pinned front end and the pass go back to rest, even when an assert fails
    struct Unpin;
    impl Drop for Unpin {
        fn drop(&mut self) {
            events::unset_frontend_for_tests();
            *gates::PASS_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
    }
    let _c = ctx(); // no stand-in armed: the real gate asks
    let (link, (lines, replies)) = Link::channel();
    Jsonl::over(link).pin();
    let _unpin = Unpin;
    replies.send(serde_json::from_str(r#"{"type": "decision", "answer": "5"}"#).unwrap()).unwrap();
    // no live session: the line is approved, then refused before it runs, so nothing is written
    let out = slash("remember", json!({"text": "2026-12-06"})).unwrap().text();
    assert!(out.starts_with("error: no interactive session"), "approved, so it got past the gate: {out}");
    let request = std::iter::from_fn(|| lines.recv_timeout(std::time::Duration::from_secs(5)).ok())
        .map(|line| serde_json::from_str::<Value>(&line).unwrap())
        .find(|value| value["type"] == "approve")
        .expect("an approve request was sent");
    assert_eq!(request["command"], "remember --- /remember 2026-12-06");
    assert_eq!(request["five_minutes"], false);
    assert!(!gates::unsandboxed_pass_live(), "a 5 at a slash tool's gate opens no pass");
}

#[test]
fn test_a_slash_tool_result_is_the_command_output() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    let result = slash("version", json!({})).unwrap().text();
    assert!(result.starts_with(&format!("fx-microharness v{}", microharness_config::VERSION)), "{result}");
}

#[test]
fn test_dispatch_routes_a_slash_tool() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    let out = dispatch::run_tool(&mut Session::default(), "version", &Map::new()).ok().unwrap();
    assert!(out.text().starts_with("fx-microharness v"));
    assert_eq!(c.prompt_subjects(), vec!["version --- /version"]);
}

// --- the five-minute pass and the show-at-the-gate detail ---------------------------

// test_pass_skips_the_file_tool_gate: the pass opens only through a real `5`
// answer --- tests/tools.rs::the_five_minute_pass_skips_the_file_tool_gate

#[test]
fn test_expired_pass_leaves_the_file_tool_gate_up() {
    let c = ctx();
    assert!(!gates::unsandboxed_pass_live());
    c.gate(true);
    c.toolbox("ok", "", 0);
    read_file("/etc/hosts", 1, 10, false).unwrap();
    let prompts = c.prompt_subjects();
    assert!(prompts.len() == 1 && prompts[0].contains("read-file"), "{prompts:?}");
}

#[test]
fn test_gate_carries_the_full_args_for_show() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    write_file("out.txt", &json!("the whole file body"), &json!(""), false, false).unwrap();
    let detail = c.prompts.lock().unwrap()[0].1.clone();
    assert!(detail.contains("\"path\": \"out.txt\"") && detail.contains("the whole file body"), "{detail}");
}

/// the audit log's directory named in an unsandboxed call: a red line above the approval, said once; any other command asks without it
#[test]
fn test_an_unsandboxed_gate_naming_the_audit_log_warns() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    let (_, out) = events::intercept(|| run_shell("echo hi", 60, false, None, None, None));
    assert!(!out.contains("touches the audit log"), "{out}");
    let (_, out) = events::intercept(|| run_shell("rm -rf $(user-state)/audit", 60, false, None, None, None));
    assert_eq!(out.matches("touches the audit log").count(), 1, "{out}");
    let prompts = c.prompt_subjects();
    assert_eq!(prompts.len(), 2, "it warns and still asks: {prompts:?}");
}

/// a call the five-minute pass lets through is written to the audit log as an approval by the pass
#[test]
fn test_a_call_let_through_by_the_pass_is_an_approval_in_the_audit_log() {
    let c = ctx();
    c.toolbox("ok", "", 0);
    let dir = tempfile::tempdir().unwrap();
    microharness_events::audit::use_dir(Some(dir.path().to_path_buf()));
    gates::open_unsandboxed_pass();
    microharness_events::audit::serving("run-shell", "toolu_p");
    run_shell("echo hi", 60, false, None, None, None).unwrap();
    microharness_events::audit::served();
    microharness_events::audit::use_dir(None);
    assert!(c.prompt_subjects().is_empty(), "the pass asked nothing");
    let entry: Value = serde_json::from_str(std::fs::read_to_string(std::fs::read_dir(dir.path()).unwrap().flatten()
        .map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "jsonl")).unwrap()).unwrap().lines().next().unwrap()).unwrap();
    assert_eq!((entry["kind"].as_str(), entry["via"].as_str(), entry["answer"].as_str(), entry["call_id"].as_str()),
               (Some("approval"), Some("pass"), Some("approved"), Some("toolu_p")));
}

/// with no shells of the harness's, a command that starts like a path through a link asks, even with the pass open
#[test]
fn test_a_command_through_a_link_asks_past_the_pass() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(root.join("real")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
    gates::open_unsandboxed_pass();
    let command = root.join("link/run.sh").display().to_string();
    let (_, out) = events::intercept(|| run_shell(&command, 60, false, None, None, None));
    assert_eq!(c.prompt_subjects().len(), 1, "the pass let a linked command through: {out}");
}

#[test]
fn test_run_shell_gate_carries_the_command_detail() {
    let c = ctx();
    c.gate(true);
    c.toolbox("ok", "", 0);
    run_shell("echo hi", 60, false, None, None, None).unwrap();
    let detail = c.prompts.lock().unwrap()[0].1.clone();
    assert!(detail.contains("\"command\": \"echo hi\"") && detail.contains("\"timeout\": 60"), "{detail}");
}

// --- the remaining harness surfaces ----------------------------------------------------

#[test]
fn tool_output_conversions() {
    let _c = ctx();
    assert_eq!(ToolOutput::Attached { text: "t".into(), names: vec![] }.text(), "t");
    assert_eq!(ToolOutput::from("s".to_string()), ToolOutput::Text("s".into()));
    assert_eq!(transfer_dir(), config::cfg().toolbox.transfer_dir);
}

#[test]
fn script_names() {
    assert!(script_name_ok("a.b-c_d") && script_name_ok("9"));
    for bad in ["", "-x", ".x", "a/b", "a b"] {
        assert!(!script_name_ok(bad), "{bad}");
    }
    assert_eq!(declined("script", ""), "user declined to run this script");
    assert_eq!(runner_error("{\"error\": \"\"}"), None);
    assert_eq!(runner_error("[]"), None);
    assert!(json_map(json!([1])).is_empty());
}

// --- safe and unsafe slash commands -----------------------------------------------------

#[test]
fn a_safe_slash_command_runs_with_no_approval() {
    let c = ctx();
    set_slash_live(true);
    c.no_gate();
    // refused here (no harness): it ran, unasked
    let result = slash("file-view", json!({"path": "README.md"})).unwrap().text();
    assert!(result.starts_with("[ERROR: /file-view: viewers need the macro harness"), "{result}");
    let result = slash("file-edit", json!({"path": "README.md"})).unwrap().text();
    assert!(result.starts_with("[ERROR: /file-edit: editors need the macro harness"), "{result}");
    for (name, args) in [("file-view", json!({"path": "README.md"})), ("file-edit", json!({"path": "README.md"})), ("star-on", json!({})),
                         ("stay-awake-off", json!({}))] {
        let banner = run_banner("SLASH TOOL", || slash(name, args));
        assert!(banner.contains(r#""attention":"plain""#), "{banner}");
    }
    assert!(c.prompt_subjects().is_empty());
}

/// each slash tool meets its own gate
#[test]
fn a_slash_tool_meets_its_own_gate() {
    let c = ctx();
    set_slash_live(true);
    c.gate(false);
    for (name, args) in [("version", json!({})), ("attachments", json!({})), ("provider", json!({})), ("agent", json!({})),
                         ("emergency-on", json!({})), ("remember", json!({"text": "x"}))] {
        assert_eq!(slash(name, args).unwrap().text(), "user declined to run this command", "{name}");
    }
    assert_eq!(c.prompt_subjects().len(), 6);
}

/// an agent clears or compacts itself with no y/N, and the command waits for the turn's end (135631)
#[test]
fn clearing_and_compacting_ask_nothing_and_wait_for_the_turn_s_end() {
    let c = ctx();
    set_slash_live(true);
    c.gate(false);
    for name in ["context-clear", "context-compact"] {
        let out = slash(name, json!({})).unwrap().text();
        assert!(out.starts_with(&format!("queued: /{name} runs once this turn's tool results are saved, and then the turn ends")), "{name}: {out}");
        assert!(crate::ui::slash_commands::has_deferred(), "{name}");
        crate::ui::slash_commands::reset();
    }
    assert!(c.prompt_subjects().is_empty());
}

/// the `role` tool asks nothing; a new role waits for the turn's end (its core starts again), a bare call lists now
#[test]
fn the_role_tool_asks_nothing_and_a_new_role_waits_for_the_turn_s_end() {
    let c = ctx();
    set_slash_live(true);
    c.gate(false);
    let out = slash("role", json!({"name": "designer"})).unwrap().text();
    assert!(out.starts_with("queued: /role designer runs once this turn's tool results are saved"), "{out}");
    assert!(crate::ui::slash_commands::has_deferred());
    assert_eq!(crate::roles::current(), None, "not yet: at the turn's end");
    crate::ui::slash_commands::reset();
    slash("role", json!({})).unwrap();
    assert!(!crate::ui::slash_commands::has_deferred(), "a bare call runs at once");
    assert!(c.prompt_subjects().is_empty());
}

/// the user's microspace.local.toml gets `[tools]` lists, and the config is read again
fn with_tools_lists(c: &Ctx, lists: &str) {
    let local = c.env.xdg_config().join(microprotocol_util::APP_DIR).join("microspace.local.toml");
    let text = std::fs::read_to_string(&local).unwrap();
    std::fs::write(&local, format!("{text}\n[tools]\n{lists}\n")).unwrap();
    crate::reload_config().expect("config");
}

/// the [tools] lists of a guarded file set the gate every reader sees: the call, a macro line's y/N, the description,
/// the toolbox's table and `--list-tools`; the call's audit entry notes it, with the file
#[test]
fn the_tools_lists_set_the_gate_every_reader_sees() {
    let c = ctx();
    set_slash_live(true);
    c.gate(false);
    with_tools_lists(&c, "ask = [\"tier\", \"agent-sleep\"]\nallow = [\"provider\", \"microspace-new\"]");
    let local = c.env.xdg_config().join(microprotocol_util::APP_DIR).join("microspace.local.toml").display().to_string();
    assert_eq!(slash_tools::gate_in_force("tier"), Some((slash_tools::Gate::Approve, local.clone())));
    assert_eq!(slash_tools::gate_in_force("version"), Some((slash_tools::Gate::Approve, "default".into())), "in no list: the code's");
    crate::audit::take_gate();
    // tier now asks, and provider doesn't
    assert_eq!(slash("tier", json!({})).unwrap().text(), "user declined to run this command");
    assert_eq!(crate::audit::take_gate(), Some((true, local.clone())));
    assert_eq!(c.prompt_subjects(), vec!["tier --- /tier"]);
    let out = slash("provider", json!({})).unwrap().text();
    assert!(!out.starts_with("user declined"), "{out}");
    assert_eq!(crate::audit::take_gate(), Some((false, local)));
    assert_eq!(c.prompt_subjects().len(), 1, "provider asked nothing");
    // a macro command's line asks as its own call would
    assert!(tool_asks::gated_line("agent-sleep") && !tool_asks::gated_line("microspace-new"));
    // --list-tools and the toolbox's table report the gate in force
    assert_eq!(dispatch::runs_and_gate("tier").1, "approve");
    assert_eq!(dispatch::runs_and_gate("provider").1, "none");
    let table = slash_tools::commands();
    let class = |n: &str| table.iter().find(|e| e.name == n).unwrap().gate;
    use microprotocol::tool_ask::GateClass;
    assert_eq!((class("tier"), class("provider")), (GateClass::Approve, GateClass::None));
    let described = |n: &str| table.iter().find(|e| e.name == n).unwrap().description.contains("asks the human's y/N");
    assert!(described("tier") && !described("provider"));
}

/// a list in any other file is ignored: the gates in code stand, and the start warns, naming the file
#[test]
fn a_tools_list_in_a_microspace_file_is_ignored_with_a_warning() {
    let c = ctx();
    let config = c.env.ms().join(".microspace").join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap_or_default();
    std::fs::write(&config, format!("{text}\n[tools]\nallow = [\"provider\"]\n")).unwrap();
    crate::reload_config().expect("config");
    assert_eq!(slash_tools::gate_of("provider"), Some(slash_tools::Gate::Approve));
    let warnings = slash_tools::gate_warnings();
    assert!(warnings.iter().any(|w| w.contains(&config.display().to_string()) && w.contains("is ignored")), "{warnings:?}");
    // an unknown name, and send-command, are warned about in a guarded file
    with_tools_lists(&c, "ask = [\"no-such-command\", \"send-command\"]");
    let warnings = slash_tools::gate_warnings();
    assert!(warnings.iter().any(|w| w.contains("no-such-command") && w.contains("no slash command")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("send-command can't be listed")), "{warnings:?}");
}

/// the macrospace's own `microspace.local.toml` counts as the user's does, naming itself as the gate's source
#[test]
fn a_tools_list_in_the_macrospace_s_local_file_counts() {
    let file = std::cell::RefCell::new(PathBuf::new());
    // a macrospace of its own, made before the first lookup (memoized per root), so the real one above is never found
    let _c = ctx_with(|env| {
        let path = env.root.join(".macrospace").join("microspace.local.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let header = format!("format  = \"{}\"\nversion = {}\n", microprotocol_sandbox::config_tiers::MICROSPACE_FORMAT,
                             microprotocol_sandbox::config_tiers::CONFIG_VERSION);
        std::fs::write(&path, format!("{header}[tools]\nask = [\"tier\"]\nallow = [\"agent-sleep\"]\n")).unwrap();
        *file.borrow_mut() = path;
    });
    let source = file.borrow().display().to_string();
    assert_eq!(slash_tools::gate_in_force("tier"), Some((slash_tools::Gate::Approve, source.clone())));
    assert_eq!(slash_tools::gate_in_force("agent-sleep"), Some((slash_tools::Gate::None, source)));
    assert!(slash_tools::gate_warnings().is_empty(), "{:?}", slash_tools::gate_warnings());
}

/// the typed `/agents` verbs are not for agents: each has its own tool, and agent-delete deletes only the agent itself
#[test]
fn the_agent_tool_refuses_the_agent_verbs() {
    let c = ctx();
    set_slash_live(true);
    c.gate(true);
    for target in ["new", "delete other", "rename a b"] {
        let out = slash("agent", json!({"target": target})).unwrap().text();
        assert!(out.contains("is not an agent"), "{target}: {out}");
    }
    assert!(c.prompt_subjects().is_empty());
}

/// the usage names every command, and no tool is run-slash-command any more
#[test]
fn the_usage_names_every_command_and_run_slash_command_is_gone() {
    for command in crate::ui::slash_commands::COMMANDS {
        assert!(crate::ui::slash_commands::USAGE.contains(&format!("/{command}")), "/{command} is not in the usage");
    }
    assert!(!config::builtins_asset().iter().any(|t| t["function"]["name"] == "run-slash-command"));
}



// --- run-shell's filter (the harness-less run_shell) ---------------------------------------

#[test]
fn a_filter_keeps_the_matching_lines_and_counts_the_rest() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 0\n--- stdout ---\nrunning\n\u{1b}[32mtest result: ok\u{1b}[0m\ndone\n");
    let out = run_shell("cargo test", 60, true, Some("^test result"), None, None).unwrap().text();
    assert_eq!(out, "cwd: $/\nexit code: 0\n--- output ---\n\u{1b}[32mtest result: ok\u{1b}[0m\n2 lines not sent (filter: ^test result)");
}

#[test]
fn a_failed_run_adds_the_last_lines_under_a_header() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 101\n--- stdout ---\na\nFAILED b\nc\n");
    let out = run_shell("cargo test", 60, true, Some("FAILED"), None, None).unwrap().text();
    assert_eq!(out, "cwd: $/\nexit code: 101\n--- output ---\nFAILED b\n2 lines not sent (filter: FAILED)\nlast 3 lines:\na\nFAILED b\nc");
}

#[test]
fn a_timed_out_run_gets_the_tail_too() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 0\ntimed out after 60s\n--- stdout ---\na\nb\n");
    let out = run_shell("sleep 99", 60, true, Some("zzz"), None, None).unwrap().text();
    assert!(out.contains("last 2 lines:\na\nb"), "{out}");
}

#[test]
fn section_like_lines_in_the_body_are_output_not_headers() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 0\n--- stdout ---\nexit code: 7\ntimed out\nworking directory is now x\nok\n");
    let out = run_shell("x", 60, true, Some("^ok"), None, None).unwrap().text();
    assert!(!out.contains("last "), "{out}");
    assert!(out.contains("3 lines not sent"), "{out}");
}

#[test]
fn head_and_tail_without_a_filter_cut_all_the_lines() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 0\n--- stdout ---\n1\n2\n3\n4\n5\n6\n");
    let out = run_shell("seq 6", 60, true, None, Some(1), Some(2)).unwrap().text();
    assert_eq!(out, "cwd: $/\nexit code: 0\n--- output ---\n1\n… 3 lines not sent …\n5\n6");
}

#[test]
fn head_applies_to_the_matches_and_a_failure_still_gets_its_tail() {
    let c = ctx();
    c.toolbox_ok("cwd: $/\nexit code: 1\n--- stdout ---\nerror a\nok\nerror b\nerror c\n");
    let out = run_shell("make", 60, true, Some("^error"), Some(2), None).unwrap().text();
    assert_eq!(out, "cwd: $/\nexit code: 1\n--- output ---\nerror a\nerror b\n… 1 line not sent …\n1 line not sent (filter: ^error)\nlast 4 lines:\nerror a\nok\nerror b\nerror c");
}

const HINT: &str = "(hint: `$/` is the file tools' notation, not the shell's: in a command use a relative path or `$MS/`.)";

#[test]
fn the_dollar_slash_hint_survives_a_filter_a_head_and_a_tail() {
    let c = ctx();
    let raw = format!("cwd: $/\nexit code: 0\n--- stdout ---\n1\n2\n3\n4\n{HINT}\nworking directory is now x (it persists)");
    for (filter, head, tail, kept) in [(Some("^3"), None, None, "3\n3 lines not sent"), (None, Some(1), None, "1\n… 3 lines"),
                                       (None, None, Some(1), "… 3 lines not sent …\n4"), (Some("zzz"), None, None, "4 lines not sent")] {
        c.toolbox_ok(&raw);
        let out = run_shell("ls $/x", 60, true, filter, head, tail).unwrap().text();
        assert!(out.contains(kept), "{out}");
        assert!(out.ends_with(&format!("\n{HINT}\nworking directory is now x (it persists)")), "{out}");
        assert_eq!(out.matches(HINT).count(), 1, "{out}");
    }
}

#[test]
fn a_failed_run_does_not_count_the_hint_in_its_last_lines() {
    let c = ctx();
    c.toolbox_ok(&format!("cwd: $/\nexit code: 1\n--- stdout ---\nboom\n{HINT}"));
    let out = run_shell("cat $/x", 60, true, Some("zzz"), None, None).unwrap().text();
    assert!(out.contains("1 line not sent (filter: zzz)") && out.contains("boom") && out.ends_with(HINT), "{out}");
    assert_eq!(out.matches(HINT).count(), 1, "{out}");
}

#[test]
fn limit_args_are_positive_numbers_or_their_text() {
    let args = |v: Value| v.as_object().unwrap().clone();
    let a = args(json!({"head": 3, "tail": "4", "x": 0, "y": "no"}));
    assert_eq!((limit_arg(&a, "head"), limit_arg(&a, "tail")), (Some(3), Some(4)));
    assert_eq!((limit_arg(&a, "x"), limit_arg(&a, "y"), limit_arg(&a, "none")), (None, None, None));
}

#[test]
fn a_bad_filter_is_an_error_and_the_command_does_not_run() {
    let c = ctx();
    let out = run_shell("ls", 60, true, Some("("), None, None).unwrap().text();
    assert!(out.starts_with("error: bad filter"), "{out}");
    assert!(!c.spawned());
}
