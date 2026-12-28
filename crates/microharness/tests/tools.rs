//! The tool surfaces that need the real binaries: a human at a terminal
//! (approval gates, ask-human, the five-minute pass), the install layout,
//! and the toolbox and the session proxy spawned the way the harness spawns
//! them. (The toolbox and the proxy are built from ../fx-microtoolbox and
//! ../fx-microproxy into tmp/target; their own behaviour is tested in those
//! repositories.)
//!
//! The in-process cases live beside the code: src/tools/tests.rs.

use std::io::{BufRead, BufReader};
#[cfg(target_os = "macos")]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use microprotocol as tp;
mod common;

use microprotocol_testkit::{have, Env};
use regex::Regex;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

fn sibling(name: &str) -> PathBuf {
    PathBuf::from(BIN).with_file_name(name)
}

/// an install directory of our own: the harness binary and the micro core
/// --- and no toolbox
fn install_without_toolbox(env: &Env) -> PathBuf {
    let dir = env.root.join("bin");
    std::fs::create_dir_all(&dir).unwrap();
    for name in [tp::AGENT_BIN, tp::MICRO_CORE_BIN] {
        let from = sibling(name);
        if from.is_file() && std::fs::hard_link(&from, dir.join(name)).is_err() {
            std::fs::copy(&from, dir.join(name)).unwrap();
        }
    }
    dir.join(tp::AGENT_BIN)
}

// --- the install layout ----------------------------------------------------------------------

/// no toolbox beside the harness: the shipped pattern rules need one, so the
/// start fails closed --- reported as a broken install, and the model never asked
#[test]
fn a_broken_install_fails_closed() {
    let env = common::env();
    let bin = install_without_toolbox(&env);
    env.model.script(json!([{"text": "never"}]));
    let run = microprotocol_testkit::run_one_shot_bin(&env, &bin, &[], "go");
    let said = format!("{}{}", run.stdout, run.stderr);
    assert!(said.contains("fx-microtoolbox is not installed --- broken install"), "{said}");
    assert!(env.model.requests().is_empty());
}

// --- the real zsh on a terminal ---------------------------------------

// (the zsh foreground test moved to crates/ui/fx-microscope/crates/microscope/tests/terminal.rs)

// --- the toolbox spawned the way the harness spawns it ----------------

/// the live e2e's rules (the default chain, with the install paths)
#[cfg(target_os = "macos")]
fn e2e_rules(ms: &Path) -> String {
    // the parser needs a frozen root (for `$/` rows) even though these rows
    // are all absolute; each nextest test is its own process, so freeze here
    let _g = microprotocol_testkit::serial();
    microprotocol_util::freeze_microspace(Some(&ms.display().to_string()));
    let toolbox_dir = sibling(tp::TOOLBOX_BIN).parent().unwrap().display().to_string();
    let mut raw = json!([
        {"action": "deny", "op": "files-write", "path": format!("{}/keep-out/", ms.display())},
        {"action": "allow", "op": "files-write", "path": format!("{}/", ms.display())},
        {"action": "allow", "op": "files-read", "path": format!("{}/", ms.display())},
        {"action": "allow", "op": "files-read", "path": "/etc/"},
        {"action": "allow", "op": "files-read", "path": format!("{toolbox_dir}/")},
        {"action": "allow", "op": "network", "host": "api.example.test", "port": "https"},
    ]);
    // the toolbox grants the script interpreter nothing (v1.68.0 on): its home
    // (the parent of its bin/) must be readable by the rules, as the global
    // config's ~/.local/share/uv/ rule makes it for a real session
    if let Some(home) = e2e_python().and_then(|p| Path::new(&p).parent().and_then(Path::parent).map(Path::to_path_buf)) {
        raw.as_array_mut().unwrap().push(json!({"action": "allow", "op": "files-read", "path": format!("{}/", home.display())}));
    }
    // resolved as the harness does at startup: the toolbox refuses a path rule without it
    let rules = microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "e2e", None).unwrap();
    microprotocol_sandbox::policy::rules_to_json(&microprotocol_sandbox::toolbox_config::resolve_rules(rules).unwrap())
}

#[cfg(target_os = "macos")]
fn sandbox_exec_ok() -> bool {
    Command::new("/usr/bin/sandbox-exec").args(["-p", "(version 1)(allow process-exec*)(allow file-read*)", "/usr/bin/true"])
        .output().is_ok_and(|o| o.status.success())
}

/// These tests run outside the sandbox (`.config/nextest.toml`): they run the toolbox under `sandbox-exec`, which cannot start inside
/// MICA's sandbox. Where it cannot start, they fail, rather than return and pass without testing anything
#[cfg(target_os = "macos")]
fn require_nested_seatbelt() {
    assert!(sandbox_exec_ok(), "this test runs outside the sandbox and needs a working /usr/bin/sandbox-exec; run it with the outside profile, not inside the sandbox");
}

#[cfg(target_os = "macos")]
fn run_toolbox(ms: &Path, request: Value) -> Value {
    let mut cmd = Command::new(sibling(tp::TOOLBOX_BIN));
    cmd.args(["--rules", &e2e_rules(ms), "--env", "{}", "--shell", "/bin/bash", "--microspace", &ms.display().to_string()]);
    // the harness passes its [toolbox] python-path
    if let Some(python) = e2e_python() {
        cmd.args(["--python", &python]);
    }
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(request.to_string().as_bytes());
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.trim().is_empty(), "toolbox produced no response ({}):\n{}", out.status, String::from_utf8_lossy(&out.stderr));
    serde_json::from_str(&stdout).unwrap()
}

/// the interpreter a user would put in python-path: a uv-managed Python when
/// uv is installed (macOS's /usr/bin/python3 is a launcher stub that the
/// seatbelt rightly stops from reaching into Xcode), else the PATH python3
#[cfg(target_os = "macos")]
fn e2e_python() -> Option<String> {
    let uv = Command::new("uv").args(["python", "find", "--managed-python"]).current_dir(std::env::temp_dir())
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok().filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|p| p.starts_with('/'));
    uv.and_then(|p| std::fs::canonicalize(p).ok()).map(|p| p.display().to_string())
        .or_else(|| std::env::var("PATH").ok()?.split(':').map(|d| Path::new(d).join("python3")).find(|p| p.is_file())
            .map(|p| p.display().to_string()))
}

#[cfg(target_os = "macos")]
fn e2e_microspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ms = dir.path().canonicalize().unwrap().join("ms");
    std::fs::create_dir_all(&ms).unwrap();
    (dir, ms)
}

#[cfg(target_os = "macos")]
#[test]
fn test_sandboxed_child_denied_outside_the_chain() {
    require_nested_seatbelt();
    let (_dir, ms) = e2e_microspace();
    let secret = ms.parent().unwrap().join("secret-outside-the-chain.txt");
    std::fs::write(&secret, "hidden\n").unwrap();
    let response = run_toolbox(&ms, json!({"protocol": 1, "tool": "run-shell", "args": {"command": format!("cat {}", secret.display())}}));
    assert_eq!(response["ok"], json!(true));
    assert!(response["result"].as_str().unwrap().contains("Operation not permitted"), "{response}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_sandboxed_child_allowed_inside_the_chain() {
    require_nested_seatbelt();
    let (_dir, ms) = e2e_microspace();
    std::fs::create_dir_all(ms.join("src")).unwrap();
    std::fs::write(ms.join("src/granted.txt"), "visible\n").unwrap();
    let response = run_toolbox(&ms, json!({"protocol": 1, "tool": "run-shell", "args": {"command": format!("cat {}/src/granted.txt", ms.display())}}));
    assert_eq!(response["ok"], json!(true));
    assert!(response["result"].as_str().unwrap().contains("visible"), "{response}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_sandboxed_curated_script_runs_under_the_seatbelt() {
    require_nested_seatbelt();
    assert!(have("python3"), "this outside-the-sandbox test needs python3 on the PATH");
    let (_dir, ms) = e2e_microspace();
    let staged = ms.join(".microspace/unsafe-scripts");
    std::fs::create_dir_all(&staged).unwrap();
    std::fs::write(staged.join("hello.py"), "# ---\n# description: e2e staged hello\n# args: []\n# timeout: 60\n# ---\nprint('hello from the staged script')\n").unwrap();
    let response = run_toolbox(&ms, json!({"protocol": 1, "tool": "run-unsafe-script", "args": {"name": "hello"}}));
    assert_eq!(response["ok"], json!(true));
    assert!(response["result"].as_str().unwrap().contains("hello from the staged script"), "{response}");
}

#[cfg(target_os = "macos")]
#[test]
fn test_sandboxed_child_write_denial_reports_eperm() {
    require_nested_seatbelt();
    let (_dir, ms) = e2e_microspace();
    std::fs::create_dir_all(ms.join("keep-out")).unwrap();
    let response = run_toolbox(&ms, json!({"protocol": 1, "tool": "run-shell", "args": {"command": format!("echo x > {}/keep-out/x", ms.display())}}));
    assert_eq!(response["ok"], json!(true));
    let result = response["result"].as_str().unwrap();
    assert!(result.contains("Operation not permitted") && result.contains("EPERM"), "{result}");
}

/// The claude core's transcripts (`~/.claude/projects/`, and each `~/.claude-NAME/projects/`, a real folder or a link
/// to the first) stay unreadable to a sandboxed child, through the real config chain: the harness itself loads it,
/// with the shipped defaults as tier 1 and nothing of the user's that reads the home folder. The home sits in the
/// test's macrospace, so the defaults' own `$(macrospace)/` read allow (below the transcripts deny) opens the rest of
/// it: `~/.claude/settings.json` must read, or the denials prove nothing
#[cfg(target_os = "macos")]
#[test]
fn outside_the_claude_transcripts_stay_unreadable_with_the_shipped_defaults() {
    require_nested_seatbelt();
    let env = Env::new_tiered_unix(Some(&microharness_config::config::tiers::shipped_defaults()));
    common::equip(&env);
    // tier 2 without the fixture's reads of the test root and of everything: either would open the home folder
    // ahead of the defaults' deny, as a user's own `~/` allow would
    let root_read = format!("  {{ action = \"allow\", op = \"files-read\", path = \"{}/\" }},\n", env.root.display());
    let any_read = "  { action = \"allow\", op = \"files-read\", path = \"*\" },\n";
    let fixture = env.tiered_fixture();
    assert!(fixture.contains(&root_read) && fixture.contains(any_read), "the testkit's fixture changed shape:\n{fixture}");
    env.write_global_local_config(&fixture.replacen(&root_read, "", 1).replacen(any_read, "", 1));
    let env = common::TestEnv::wrap(env);

    let home = env.home();
    env.write("home/.claude/settings.json", "settings-readable\n");
    env.write("home/.claude/projects/p/t.jsonl", "transcript-of-the-first-account\n");
    env.write("home/.claude-work/projects/p/t.jsonl", "transcript-of-a-second-account\n");
    std::fs::create_dir_all(home.join(".claude-alt")).unwrap();
    std::os::unix::fs::symlink("../.claude/projects", home.join(".claude-alt/projects")).unwrap();
    let h = home.display();
    // one line, so a refused read doesn't stop the rest
    let command = format!(
        "cat {h}/.claude/settings.json; cat {h}/.claude/projects/p/t.jsonl; cat {h}/.claude-work/projects/p/t.jsonl; \
         cat {h}/.claude-alt/projects/p/t.jsonl; ls {h}/.claude/projects/; ls {h}/.claude-work/projects/; echo end-of-reads"
    );
    env.model.script(json!([{"tools": [{"id": "1", "name": "run-shell", "args": {"command": command}}]}, {"text": "ok"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "go");
    let sent: Vec<Value> = env.model.requests().into_iter().map(|r| r["body"].clone()).collect();
    assert_eq!(sent.len(), 2, "{}{}", run.stdout, run.stderr);
    let result = sent[1]["messages"].as_array().unwrap().iter().rfind(|m| m["role"] == "tool")
        .and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
    assert!(result.contains("end-of-reads"), "the command did not run to its end: {result}");
    assert!(result.contains("settings-readable"), "the home folder is not readable, so the denials prove nothing: {result}");
    // stdout alone: stderr names each refused path, `t.jsonl` included
    let stdout = result.split("--- stdout ---\n").nth(1).and_then(|s| s.split("--- stderr ---").next()).unwrap_or("");
    let read: Vec<&str> = stdout.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(read, ["settings-readable", "end-of-reads"], "a transcript was read: {result}");
    // three cats and two listings, each refused
    assert!(result.matches("Operation not permitted").count() >= 5, "{result}");
}

/// the session proxy the way the harness runs it: a sibling process, the
/// network rules on its stdin, its handshake read, its reports on its own stdout
#[cfg(target_os = "macos")]
struct SessionProxy {
    child: std::process::Child,
    lifetime: Option<std::process::ChildStdin>,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    ready: microprotocol_sandbox::proxy_wire::Ready,
}

#[cfg(target_os = "macos")]
impl SessionProxy {
    fn start(rules: &str) -> SessionProxy {
        let mut child = Command::new(sibling(tp::PROXY_BIN))
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut lifetime = child.stdin.take();
        let line = microprotocol_sandbox::proxy_wire::rules_line(&microprotocol_sandbox::policy::rules_from_json(rules).unwrap());
        writeln!(lifetime.as_mut().unwrap(), "{line}").unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = lines.next().unwrap().unwrap();
        let ready = microprotocol_sandbox::proxy_wire::Ready::from_line(&first).unwrap_or_else(|| panic!("no handshake: {first}"));
        SessionProxy { child, lifetime, lines, ready }
    }

    fn next_report(&mut self) -> Value {
        let line = self.lines.next().unwrap().unwrap();
        microprotocol_sandbox::proxy_wire::report_from_line(&line).unwrap_or_else(|| panic!("not a report: {line}"))
    }
}

#[cfg(target_os = "macos")]
impl Drop for SessionProxy {
    fn drop(&mut self) {
        drop(self.lifetime.take()); // EOF on stdin is its shutdown
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// the toolbox the way the harness runs it (`--serve`): the control link on
/// its stdio, the ready line read, the session proxy's ports passed in
#[cfg(target_os = "macos")]
struct Serving {
    child: std::process::Child,
    control: Option<std::process::ChildStdin>,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    _run: tempfile::TempDir,
}

#[cfg(target_os = "macos")]
impl Serving {
    fn start(ms: &Path, rules: &str, proxy: &SessionProxy) -> Serving {
        let run = tempfile::tempdir().unwrap();
        let mut ports = vec![];
        if let Some(port) = proxy.ready.port {
            ports.extend(["--proxy-port".to_string(), port.to_string()]);
        }
        if let Some(port) = proxy.ready.open_port {
            ports.extend(["--open-proxy-port".to_string(), port.to_string()]);
        }
        let mut child = Command::new(sibling(tp::TOOLBOX_BIN))
            .args(["--serve", "--socket", &run.path().join("t.sock").to_string_lossy(), "--rules", rules, "--env", "{}",
                   "--shell", "/bin/bash", "--microspace", &ms.display().to_string()])
            .args(&ports)
            .env(tp::TOOLBOX_TOKEN_ENV, "e2e-token")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let control = child.stdin.take();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(ready["type"], "ready", "{ready}");
        Serving { child, control, lines, _run: run }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.control.as_mut().unwrap(), "{message}").unwrap();
    }

    fn next(&mut self) -> Value {
        serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap()
    }
}

#[cfg(target_os = "macos")]
impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// the proxy beside the toolbox: its handshake gives the port, the toolbox
/// points a sandboxed child at it, and the denial comes back on the proxy's
/// own channel as a structured report (the harness shows it on the console)
#[cfg(target_os = "macos")]
#[test]
fn test_session_proxy_enforces_for_a_sandboxed_child_and_reports_the_denial() {
    require_nested_seatbelt();
    let (_dir, ms) = e2e_microspace();
    let rules = e2e_rules(&ms);
    let mut proxy = SessionProxy::start(&rules);
    assert!(proxy.ready.port.is_some_and(|p| p > 0), "{:?}", proxy.ready);
    let mut toolbox = Serving::start(&ms, &rules, &proxy);
    toolbox.send(json!({"type": "exec", "id": 1, "request": {"protocol": 1, "tool": "run-shell",
        "args": {"command": "/usr/bin/curl -s -m 5 http://nope.example/"}, "sandboxed": true}}));
    let result = loop {
        let message = toolbox.next();
        if message["type"] == "exec_result" {
            break message;
        }
    };
    assert!(result["response"]["result"].as_str().unwrap().contains("sandbox network rules"), "{result}");
    let report = proxy.next_report();
    assert_eq!((report["event"].as_str(), report["host"].as_str()), (Some("denied"), Some("nope.example")), "{report}");
}

// --- a static scan of the curation ------------------------------

/// the env-var names a Python module hard-reads: `os.environ["NAME"]`,
/// `os.environ.get("NAME", ...)` (also via `from os import environ`, under any
/// alias) and `os.getenv("NAME")` --- found by scanning, never by executing
fn env_var_hard_reads(text: &str) -> std::collections::BTreeSet<String> {
    let mut os_names = vec![];
    let mut environ_names = vec![];
    let import = Regex::new(r"(?m)^\s*import\s+(.+)$").unwrap();
    for cap in import.captures_iter(text) {
        for item in cap[1].split(',') {
            let words: Vec<&str> = item.split_whitespace().collect();
            match words.as_slice() {
                [module] if *module == "os" || module.starts_with("os.") => os_names.push("os".to_string()),
                [module, "as", alias] if *module == "os" || module.starts_with("os.") => os_names.push(alias.to_string()),
                _ => {}
            }
        }
    }
    let from = Regex::new(r"(?m)^\s*from\s+os\s+import\s+(.+)$").unwrap();
    for cap in from.captures_iter(text) {
        for item in cap[1].split(',') {
            let words: Vec<&str> = item.split_whitespace().collect();
            match words.as_slice() {
                ["environ"] => environ_names.push("environ".to_string()),
                ["environ", "as", alias] => environ_names.push(alias.to_string()),
                _ => {}
            }
        }
    }
    let mut environs: Vec<String> = os_names.iter().map(|o| format!(r"{}\.environ", regex::escape(o))).collect();
    environs.extend(environ_names.iter().map(|e| regex::escape(e)));
    let mut reads = std::collections::BTreeSet::new();
    let key = r#"\s*['"]([^'"]+)['"]"#;
    for env in &environs {
        for pattern in [format!(r"\b{env}\[{key}\s*\]"), format!(r"\b{env}\.get\({key}")] {
            for cap in Regex::new(&pattern).unwrap().captures_iter(text) {
                reads.insert(cap[1].to_string());
            }
        }
    }
    for os in &os_names {
        for cap in Regex::new(&format!(r"\b{}\.getenv\({key}", regex::escape(os))).unwrap().captures_iter(text) {
            reads.insert(cap[1].to_string());
        }
    }
    reads
}

/// every curated .py script across the load tiers (helpers excluded); the
/// shipped tier is compiled into the toolbox (no .py files to scan)
fn curated_scripts(env: &Env, subdir: &str) -> Vec<PathBuf> {
    let dirs = [env.xdg_config().join(microprotocol_util::APP_DIR).join(subdir), env.ms().join(".microspace").join(subdir)];
    let mut out: Vec<PathBuf> = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "py") && !p.file_name().unwrap().to_string_lossy().starts_with('_'))
        .collect();
    out.sort();
    out
}

#[test]
fn test_no_curated_script_hard_reads_an_unprovided_env_var() {
    let env = common::env();
    env.write("ms/.microspace/unsafe-scripts/root.py", "import os\nprint(os.environ['MICA_MICROSPACE_ROOT'])\n");
    let mut pinned: std::collections::BTreeSet<String> = std::env::vars().map(|(k, _)| k).collect();
    pinned.insert(microprotocol_util::MICROSPACE_ENV_VAR.to_string());
    let mut scanned = 0;
    for subdir in ["safe-scripts", "unsafe-scripts"] {
        for path in curated_scripts(&env, subdir) {
            scanned += 1;
            let stale: Vec<String> = env_var_hard_reads(&std::fs::read_to_string(&path).unwrap()).into_iter()
                .filter(|n| !pinned.contains(n)).collect();
            assert!(stale.is_empty(), "{}: hard-reads {stale:?}, never provided --- the harness pins {}", path.display(), microprotocol_util::MICROSPACE_ENV_VAR);
        }
    }
    assert_eq!(scanned, 2);
    // and the name the scripts read is the one the toolbox really pins
    assert_eq!(microprotocol_util::MICROSPACE_ENV_VAR, "MICA_MICROSPACE_ROOT");
}

#[test]
fn test_scanner_finds_subscript_and_get_forms() {
    let probe = "import os\nimport os.path\nfrom os import environ\nfrom os import environ as env\n\
                 A = os.environ['MICA_MICROSPACE_ROOT']\nB = environ['OTHER']\nC = os.environ.get('MICA_TRANSFER_DIR', '')\n\
                 D = env['ALIASED']\nE = os.getenv('GETENV_FORM')\nF = os.path['NOT_AN_ENV_READ']\nG = other.get('NOT_OS')";
    let expected: std::collections::BTreeSet<String> =
        ["MICA_MICROSPACE_ROOT", "OTHER", "MICA_TRANSFER_DIR", "ALIASED", "GETENV_FORM"].iter().map(|s| s.to_string()).collect();
    assert_eq!(env_var_hard_reads(probe), expected);
}
