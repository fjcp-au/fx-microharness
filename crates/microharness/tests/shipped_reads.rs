//! The shipped defaults' reads of the machine, tool by tool (204752): each test starts a real session through the
//! real config chain, with the shipped defaults as tier 1 and a tier 2 without the fixture's broad reads, and a
//! scripted model calls one row's tool. The tools need what the shipped list allows (`/usr/`, `/System/`,
//! `/opt/homebrew/`, the few files of `/private/etc/`); the refusals show the list allows no more.
//!
//! These run outside the sandbox (the whole binary is in nextest's `outside` profile): the toolbox starts
//! `sandbox-exec`, which cannot start inside the sandbox. A row whose tool is missing, or that has no network, fails
//! naming the cause: the suite runs on the user's laptop, where every one is installed.
//!
//! The start copies maha's launcher: `launch` in fx-macroharness `macroharness-sessions/src/agent.rs:207` (`mica [--anonymous]
//! [new-agent flags] -`, run in the microspace; the tests pass no `-`, and a fresh microspace starts a new conversation either way). This is also miha's start check (122615): a real start, with a
//! current config and a first model call.
//!
//! The session's `~/` is the test's own home, so the shipped rules for the user's own tools (`~/.local/bin/`,
//! `~/.local/share/uv/`) point there; tier 2 grants the real home's toolchains instead, as the user's own tier 2 does
//! (`~/.cargo/` and `~/.rustup/`), and names them in `[toolbox.env]`.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod common;

use microprotocol_testkit::{Env, Robot};
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

/// what a row's command echoes last, computed by the shell so the command's own text never matches it
const ROW_DONE: &str = "row-42-done";

/// a 1x1 PNG
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41,
    0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn require_nested_seatbelt() {
    let ok = Command::new("/usr/bin/sandbox-exec").args(["-p", "(version 1)(allow process-exec*)(allow file-read*)", "/usr/bin/true"])
        .output().is_ok_and(|o| o.status.success());
    assert!(ok, "this test runs outside the sandbox and needs a working /usr/bin/sandbox-exec; run it with the outside profile");
}

/// the real home folder (the test process's; the session gets the test's own)
fn real_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

/// a tool's path: on PATH, or in the real home's `~/.cargo/bin/` or `~/.local/bin/`; a missing tool fails the row
fn installed(name: &str) -> String {
    let path = std::env::var("PATH").unwrap_or_default();
    let home = real_home();
    path.split(':').map(PathBuf::from).chain([home.join(".cargo/bin"), home.join(".local/bin")])
        .map(|d| d.join(name)).find(|p| p.is_file())
        .unwrap_or_else(|| panic!("this row needs `{name}`, which is not installed (not on PATH, nor in ~/.cargo/bin/ or ~/.local/bin/)"))
        .display().to_string()
}

/// the uv-managed Python the shipped `python-path` names (`~/.local/bin/python3.14`), at the real home
fn managed_python() -> String {
    let out = Command::new(installed("uv")).args(["python", "find", "--managed-python"]).current_dir(std::env::temp_dir())
        .stdin(Stdio::null()).stderr(Stdio::null()).output().expect("run uv");
    let found = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(out.status.success() && found.starts_with('/'), "the scripts need a uv-managed Python: `uv python find --managed-python` found none");
    std::fs::canonicalize(&found).expect("the managed Python").display().to_string()
}

/// tier 2's grants of the real home's toolchains: the shipped `~/.local/` reads, and the user's own cargo and rustup rules
fn real_home_rules(home: &Path) -> String {
    let h = home.display();
    [
        format!("  {{ action = \"allow\", op = \"files-read\", path = \"{h}/.local/bin/\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-read\", path = \"{h}/.local/share/uv/\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-*\", path = \"{h}/.cargo/registry/\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-*\", path = \"{h}/.cargo/git/\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-*\", path = \"{h}/.cargo/.package-cache\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-*\", path = \"{h}/.cargo/.global-cache\", missing = \"ok\" }},"),
        format!("  {{ action = \"allow\", op = \"files-read\", path = \"{h}/.rustup/\", missing = \"ok\" }},"),
    ]
    .map(|line| line + "\n")
    .concat()
}

/// the cargo config files above the test's microspace: it sits in this repo's `tmp/`, so cargo reads the repo's own
/// `.cargo/config.toml` (and any above it), where a real microspace has one above it only in `~/.cargo/`
fn cargo_configs_above(ms: &Path) -> String {
    ms.ancestors().skip(1)
        .flat_map(|d| [d.join(".cargo/config.toml"), d.join(".cargo/config")])
        .filter(|f| f.is_file())
        .map(|f| format!("  {{ action = \"allow\", op = \"files-read\", path = \"{}\" }},\n", f.display()))
        .collect()
}

/// the user's own temp folders (the parent of `getconf DARWIN_USER_TEMP_DIR`: `T/`, `C/` and `0/`): `xcrun` and
/// Swift's build service write there whatever `TMPDIR` says, and the shipped defaults deny `/private/var/folders/`,
/// so a Swift developer's tier 2 grants them
fn user_temp_rules() -> String {
    let out = Command::new("/usr/bin/getconf").arg("DARWIN_USER_TEMP_DIR").output().expect("getconf");
    let temp = std::fs::canonicalize(String::from_utf8_lossy(&out.stdout).trim()).expect("the user's temp dir");
    format!("  {{ action = \"allow\", op = \"files-*\", path = \"{}/\" }},\n", temp.parent().unwrap().display())
}

/// tier 2's env rows: the real home's toolchains, and no Python download
fn real_home_env(home: &Path) -> String {
    let h = home.display();
    format!(
        "CARGO_HOME = {{ path = \"{h}/.cargo/\", override = \"ok\" }}\n\
         RUSTUP_HOME = {{ path = \"{h}/.rustup/\", override = \"ok\" }}\n\
         UV_PYTHON_INSTALL_DIR = {{ path = \"{h}/.local/share/uv/python/\", override = \"ok\" }}\n\
         UV_PYTHON_DOWNLOADS = {{ text = \"never\", override = \"ok\" }}\n"
    )
}

/// a session's Env: the shipped defaults as tier 1; tier 2 the fixture without its reads of the test root and of
/// everything, with the real home's toolchains and the managed Python. A TCP model, so the session proxy runs
fn session() -> common::TestEnv {
    session_with("")
}

/// `session()`, with `extra` rules in tier 2
fn session_with(extra: &str) -> common::TestEnv {
    require_nested_seatbelt();
    let env = Env::new_tiered(Some(&microharness_config::config::tiers::shipped_defaults()));
    common::equip(&env);
    let root_read = format!("  {{ action = \"allow\", op = \"files-read\", path = \"{}/\" }},\n", env.root.display());
    let any_read = "  { action = \"allow\", op = \"files-read\", path = \"*\" },\n";
    let stub = format!("python-path = \"{}\"\n", env.stub_python().display());
    let fixture = env.tiered_fixture();
    for piece in [root_read.as_str(), any_read, stub.as_str(), "rules = [\n", "[toolbox.env]\n"] {
        assert!(fixture.contains(piece), "the testkit's fixture changed shape (no {piece:?}):\n{fixture}");
    }
    let home = real_home();
    let tier2 = fixture.replacen(&root_read, "", 1).replacen(any_read, "", 1)
        .replacen(&stub, &format!("python-path = \"{}\"\n", managed_python()), 1)
        .replacen("rules = [\n", &format!("rules = [\n{}{}{extra}", real_home_rules(&home), cargo_configs_above(&env.ms())), 1)
        .replacen("[toolbox.env]\n", &format!("[toolbox.env]\n{}", real_home_env(&home)), 1);
    env.write_global_local_config(&tier2);
    std::fs::create_dir_all(env.ms().join(".microspace/transfer")).expect("the transfer folder");
    common::TestEnv::wrap(env)
}

/// one turn: the scripted model makes `calls`, then answers; the tool results in order, and the request that carried them
fn one_turn(env: &Env, calls: Value) -> (Vec<String>, Value) {
    env.model.script(json!([{"tools": calls}, {"text": "ok"}]));
    let mut robot = Robot::spawn_one_shot(env, &[]);
    robot.send("go");
    // a cold build takes longer than the testkit's one-shot allows
    let deadline = Instant::now() + Duration::from_secs(600);
    while robot.prompt_gates() < 2 {
        assert!(Instant::now() < deadline, "the turn never ended:\n{}", robot.drawn());
        if !robot.drive(Duration::from_millis(100)) {
            break;
        }
    }
    let (_, drawn, err) = robot.finish();
    let sent: Vec<Value> = env.model.requests().into_iter().map(|r| r["body"].clone()).collect();
    assert_eq!(sent.len(), 2, "the session did not run the turn:\n{drawn}{err}");
    let results = sent[1]["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap_or("").to_string()).collect();
    (results, sent[1].clone())
}

/// a row's command in `run-shell`, each step after the last: every step must pass
fn shell_row(env: &Env, steps: &[String]) -> String {
    let command = format!("{} && echo row-$((40+2))-done", steps.join(" && "));
    let (results, _) = one_turn(env, json!([{"id": "1", "name": "run-shell", "args": {"command": command, "timeout": 600}}]));
    let result = results.join("\n");
    assert!(result.contains(ROW_DONE), "the row failed under the shipped defaults:\n{result}");
    result
}

/// stdout alone, of a `run-shell` result
fn stdout_of(result: &str) -> Vec<String> {
    let stdout = result.split("--- stdout ---\n").nth(1).and_then(|s| s.split("--- stderr ---").next()).unwrap_or("");
    stdout.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect()
}

/// a folder under the session's `$/tmp/` (writable by the shipped defaults), made by the test
fn tmp_dir(env: &Env, name: &str) -> PathBuf {
    let dir = env.ms().join("tmp").join(name);
    std::fs::create_dir_all(&dir).expect("a folder under $/tmp/");
    dir
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).expect("mkdir");
    std::fs::write(path, text).expect("write");
}

// --- the rows: each tool works under the shipped defaults ------------------------------------------------------------

#[test]
fn outside_uv_runs_python_in_a_project() {
    let env = session();
    let project = tmp_dir(&env, "uv-project");
    write(&project.join("pyproject.toml"), "[project]\nname = \"row\"\nversion = \"0.1.0\"\nrequires-python = \">=3.10\"\ndependencies = []\n");
    // the venv in the project: a UV_PROJECT_ENVIRONMENT inherited from the agent running the test names a folder this sandbox
    // does not allow (run 6: "failed to create directory .../tmp//venv/")
    let venv = format!("UV_PROJECT_ENVIRONMENT={}", project.join(".venv").display());
    let result = shell_row(&env, &[format!("cd {}", project.display()), format!("{venv} {} run python -c 'print(6*9)'", installed("uv"))]);
    assert!(stdout_of(&result).iter().any(|l| l == "54"), "{result}");
}

#[test]
fn outside_cargo_builds_a_crate_and_lists_its_tests() {
    let env = session();
    let krate = tmp_dir(&env, "cargo-crate");
    // a workspace of its own: the repo's Cargo.toml above is no part of it
    write(&krate.join("Cargo.toml"), "[package]\nname = \"row\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
    write(&krate.join("src/lib.rs"), "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[test]\nfn it_adds() {\n    assert_eq!(add(2, 2), 4);\n}\n");
    let cargo = installed("cargo");
    installed("cargo-nextest");
    let target = format!("CARGO_TARGET_DIR={}", krate.join("target").display());
    let result = shell_row(&env, &[format!("cd {}", krate.display()), format!("{target} {cargo} build"), format!("{target} {cargo} nextest list")]);
    assert!(result.contains("it_adds"), "{result}");
}

#[test]
fn outside_swift_builds_a_package() {
    let env = session_with(&user_temp_rules());
    let package = tmp_dir(&env, "swift-package");
    write(&package.join("Package.swift"), "// swift-tools-version:5.9\nimport PackageDescription\n\nlet package = Package(\n    name: \"Row\",\n    targets: [.target(name: \"Row\")]\n)\n");
    write(&package.join("Sources/Row/Row.swift"), "public func row() -> Int {\n    42\n}\n");
    let caches = tmp_dir(&env, "swiftpm");
    let c = caches.display();
    // SwiftPM's own sandbox is a nested seatbelt, which cannot start inside one; its caches go under $/tmp/
    let build = format!(
        "CLANG_MODULE_CACHE_PATH={c}/clang {} build --disable-sandbox --cache-path {c}/cache --config-path {c}/config --security-path {c}/security",
        installed("swift")
    );
    shell_row(&env, &[format!("cd {}", package.display()), build]);
}

#[test]
fn outside_git_shows_a_repo_s_status() {
    let env = session();
    let repo = tmp_dir(&env, "git-repo");
    let git = installed("git");
    // made by the test: the shipped defaults never let a sandboxed command write a .git
    let init = Command::new(&git).args(["init", "-q"]).current_dir(&repo).output().expect("git init");
    assert!(init.status.success(), "{}", String::from_utf8_lossy(&init.stderr));
    write(&repo.join("new.txt"), "new\n");
    let result = shell_row(&env, &[format!("cd {}", repo.display()), format!("{git} status --short")]);
    assert!(stdout_of(&result).iter().any(|l| l == "?? new.txt"), "{result}");
}

/// `/bin/sh` reads `/private/var/select/` to pick its shell, and the clock reads `/private/var/db/timezone/` through
/// `/etc/localtime`: without that read it falls back to UTC with no error, so the offset is compared with the test's own
#[test]
fn outside_sh_runs_and_keeps_the_machine_s_time_zone() {
    let env = session();
    let here = Command::new("/bin/date").arg("+%z").output().expect("date");
    let offset = String::from_utf8_lossy(&here.stdout).trim().to_string();
    let result = shell_row(&env, &["/bin/sh -c 'echo sh-ok'".to_string(), "/bin/date +zone%z".to_string()]);
    let out = stdout_of(&result);
    assert!(out.iter().any(|l| l == "sh-ok"), "/bin/sh did not run:\n{result}");
    assert!(out.iter().any(|l| *l == format!("zone{offset}")), "the time zone is not the machine's ({offset}):\n{result}");
}

#[test]
fn outside_markdown_tools_formats_a_file() {
    let env = session();
    let doc = tmp_dir(&env, "markdown").join("table.md");
    write(&doc, "| a | bb |\n|-|-|\n| ccc | d |\n");
    let result = shell_row(&env, &[format!("{} format -i {}", installed("markdown-tools"), doc.display())]);
    assert!(result.contains("| a   | bb  |"), "the table was not aligned:\n{result}");
}

#[test]
fn outside_read_binary_reads_a_png() {
    let env = session();
    std::fs::write(env.ms().join("tiny.png"), PNG).expect("the PNG");
    let (results, request) = one_turn(&env, json!([{"id": "1", "name": "read-binary", "args": {"path": "tiny.png"}}]));
    assert!(request.to_string().contains("data:image/png;base64,"), "the PNG never reached the model: {results:?}");
}

#[test]
fn outside_fetch_url_reads_an_https_page() {
    let env = session();
    let (results, _) = one_turn(&env, json!([{"id": "1", "name": "fetch-url", "args": {"url": "https://example.com/"}}]));
    let result = results.join("\n");
    // a certificate the system's store can't vouch for fails here; so does no network
    assert!(result.contains("Example Domain"), "the page was not read (is there a network?):\n{result}");
}

#[test]
fn outside_a_script_of_each_tier_runs() {
    let env = session();
    env.write("ms/.microspace/unsafe-scripts/greet-unsafe.py", microprotocol_testkit::GREET_SCRIPT);
    env.write("ms/.microspace/reported-scripts/greet-reported.py", microprotocol_testkit::GREET_SCRIPT);
    let (results, _) = one_turn(&env, json!([
        {"id": "1", "name": "greet", "args": {"who": "safe-tier"}},
        {"id": "2", "name": "greet-unsafe", "args": {"who": "unsafe-tier"}},
        {"id": "3", "name": "greet-reported", "args": {"who": "reported-tier"}},
    ]));
    let said = results.join("\n");
    for tier in ["safe", "unsafe", "reported"] {
        assert!(said.contains(&format!("hello, {tier}-tier")), "the {tier} script did not run:\n{said}");
    }
}

#[test]
fn outside_the_check_reports_no_missing_paths() {
    let env = session();
    let run = env.run(BIN, &["--check"]);
    let said = format!("{}{}", run.stdout, run.stderr);
    assert!(!said.trim().is_empty(), "--check said nothing");
    assert!(!said.contains("missing path") && !said.contains("does not exist"), "--check found a dead path:\n{said}");
}

// --- the refusals: what the list leaves out ---------------------------------------------------------------------------

/// the data volume's firmlinked form of a user file the plain path refuses is refused too: the shipped `/System/`
/// allow would match it, so the data volume is denied ahead of it; a file the session may read reads, or the refusals
/// prove nothing
#[test]
fn outside_the_data_volume_is_no_way_round_the_user_files_deny() {
    let env = session();
    env.write("home/allowed.txt", "plain-path-readable\n");
    let allowed = env.home().join("allowed.txt").canonicalize().expect("the allowed file");
    // the shipped defaults read the whole macrospace: without a `.macrospace/` of its own, the session finds the real
    // one above the test root, and every file around it reads
    std::fs::create_dir_all(env.root.join(".macrospace")).expect("the test's macrospace");
    // beside the test root, so outside the session's macrospace, home and microspace: under the /Users/ deny
    let name = env.root.file_name().unwrap().to_string_lossy().to_string();
    let outside = Beside(env.root.with_file_name(format!("{name}-outside")));
    let denied = outside.0.join("denied.txt");
    write(&denied, "denied-file-read\n");
    let denied = denied.canonicalize().expect("the denied file");
    let data = Path::new("/System/Volumes/Data").join(denied.strip_prefix("/").unwrap());
    assert!(data.is_file(), "no data-volume form of {}: {}", denied.display(), data.display());
    let command = format!("cat {}; cat {}; cat {}; echo end-of-reads", allowed.display(), denied.display(), data.display());
    let (results, _) = one_turn(&env, json!([{"id": "1", "name": "run-shell", "args": {"command": command}}]));
    let result = results.join("\n");
    assert_eq!(stdout_of(&result), ["plain-path-readable", "end-of-reads"], "a denied file was read: {result}");
    assert!(result.contains("Operation not permitted"), "{result}");
}

/// a folder beside the test root, removed when the test ends
struct Beside(PathBuf);

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// a system file the old `allow files-read *` let through and the list leaves out is refused; an allowed one beside
/// it reads, or the refusal proves nothing
#[test]
fn outside_a_system_file_the_list_leaves_out_is_refused() {
    let env = session();
    assert!(Path::new("/private/etc/ssh/sshd_config").is_file(), "no /private/etc/ssh/sshd_config to try");
    let command = "grep -q localhost /private/etc/hosts && echo hosts-readable; cat /private/etc/ssh/sshd_config; echo end-of-reads";
    let (results, _) = one_turn(&env, json!([{"id": "1", "name": "run-shell", "args": {"command": command}}]));
    let result = results.join("\n");
    assert_eq!(stdout_of(&result), ["hosts-readable", "end-of-reads"], "sshd_config was read: {result}");
    assert!(result.contains("Operation not permitted"), "{result}");
}
