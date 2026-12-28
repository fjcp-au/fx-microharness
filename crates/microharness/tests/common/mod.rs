//! What the integration tests share: the testkit's Env, given the python-path
//! its tier 1 lacks (python-path is mandatory, with no search of PATH), and
//! the shipped system prompt on disk, as an install puts it there.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use microprotocol_testkit::{current_segment, segment_entries, Env};
use serde_json::Value;

/// the testkit's Env, reading the agents of the new layout too: the testkit's `conversations` looks in the old store
/// alone, and a new agent is a package (`<name>.agent/conversation`) in the microspace
pub struct TestEnv(Env);

impl Deref for TestEnv {
    type Target = Env;
    fn deref(&self) -> &Env {
        &self.0
    }
}

impl DerefMut for TestEnv {
    fn deref_mut(&mut self) -> &mut Env {
        &mut self.0
    }
}

impl TestEnv {
    /// an Env made another way (tiered, say) reads the new layout too
    #[allow(dead_code)] // only the tiered tests wrap one
    pub fn wrap(env: Env) -> TestEnv {
        TestEnv(env)
    }

    /// every conversation's current segment (the last by name), oldest write first: an array of its entries as
    /// written, the header dropped; the old store's and the packages' alike
    #[allow(dead_code)] // not every test binary reads the conversations
    pub fn conversations(&self) -> Vec<Value> {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = conversation_dirs(&self.0.ms())
            .iter()
            .filter_map(|dir| current_segment(dir))
            .map(|p| (std::fs::metadata(&p).and_then(|m| m.modified()).unwrap(), p))
            .collect();
        files.sort();
        files.into_iter().map(|(_, p)| Value::Array(segment_entries(&p))).collect()
    }

    /// the session log's event names, in order: the events the harness and its core logged (the testkit's own reads
    /// the session YAML, which nothing writes now). Their lines are merged by time, as the shared file once kept them
    #[allow(dead_code)] // not every test binary reads the log
    pub fn log_events(&self) -> Vec<String> {
        let mut lines: Vec<(String, String)> = ["fx-microharness", "fx-microloop"].iter()
            .flat_map(|program| log_lines(&self.0, program))
            .filter_map(|line| Some((line.split(' ').next()?.to_string(), event_of(&line)?.0)))
            .collect();
        lines.sort_by(|a, b| a.0.cmp(&b.0)); // stable: a process's own lines keep their order
        lines.into_iter().map(|(_, kind)| kind).collect()
    }

    /// the conversation folders of the packages in the microspace, not those of the old store
    #[allow(dead_code)] // not every test binary looks for packages
    pub fn packages(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        packages_under(&self.0.ms(), 4, &mut found);
        found.sort();
        found
    }
}

/// the lines of `program`'s log in the state dir (`logs/<program>/`), oldest file first (by name, a file's stamp);
/// `current.log` is a link to the newest, so it is not read twice
#[allow(dead_code)] // not every test binary reads the log
pub fn log_lines(env: &Env, program: &str) -> Vec<String> {
    let dir = env.state_dir().join("logs").join(program);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "log") && !p.is_symlink()).collect();
    files.sort();
    files.iter().flat_map(|p| std::fs::read_to_string(p).unwrap_or_default().lines().map(str::to_string).collect::<Vec<_>>())
        .collect()
}

/// a log line's session-log event: its kind and its fields (`event: <kind> <compact JSON>`)
#[allow(dead_code)] // not every test binary reads the log
pub fn event_of(line: &str) -> Option<(String, Value)> {
    let (_, event) = line.split_once(": event: ")?;
    let (kind, fields) = event.split_once(' ').unwrap_or((event, "{}"));
    Some((kind.to_string(), serde_json::from_str(fields).unwrap_or(Value::Null)))
}

/// the harness's own session-log events, in order: its kind and fields each
#[allow(dead_code)] // not every test binary reads the log
pub fn harness_events(env: &Env) -> Vec<(String, Value)> {
    log_lines(env, "fx-microharness").iter().filter_map(|l| event_of(l)).collect()
}

/// the config that has the harness log its debug lines, the session log's events among them
#[allow(dead_code)] // not every test binary writes a config of its own
pub const DEBUG_LOG: &str = "[harness]\nlog-level = \"debug\"\n";

/// `s` with each `.agent` as this build's package suffix (`locations::package_suffix`): the binaries a test runs are
/// debug builds, and make `*.agent-test` packages, so no inside test makes a `.agent`
#[allow(dead_code)] // not every test binary names packages
pub fn t(s: &str) -> String {
    s.replace(".agent", &microprotocol_util::locations::package_suffix())
}

/// a package seeded with these entries (`{"kind": ...}` objects), as a start leaves a new agent: `<stamp>.agent/` in
/// the microspace with its `agent.json` and a `conversation/` folder; returns the conversation folder
#[allow(dead_code)] // only the tests that seed agents use it
pub fn seed_package(env: &Env, stamp: &str, entries: &[Value]) -> PathBuf {
    let package = env.ms().join(t(&format!("{stamp}.agent")));
    let conversation = package.join("conversation");
    microprotocol_testkit::write_conversation(&conversation, entries);
    let agent = serde_json::json!({"format": "fx-agent", "version": 1, "stamp": stamp});
    std::fs::write(package.join("agent.json"), format!("{agent}\n")).unwrap();
    let meta = serde_json::json!({"format": "mica-conversation-meta", "version": 2, "stamp": stamp});
    std::fs::write(conversation.join("meta.json"), format!("{meta}\n")).unwrap();
    conversation
}

/// the conversation folder of the agent with this stamp: a package's, or the old store's
#[allow(dead_code)] // only the tests that seed agents use it
pub fn conversation_of(env: &Env, stamp: &str) -> PathBuf {
    conversation_dirs(&env.ms()).into_iter().find(|dir| stamp_of(dir) == stamp).unwrap_or_else(|| panic!("no agent {stamp}"))
}

/// an agent's stamp: its package's `agent.json`, or the old store's folder name
fn stamp_of(conversation: &Path) -> String {
    let package = conversation.parent().map(|p| p.join("agent.json"));
    package
        .filter(|_| conversation.file_name().is_some_and(|n| n == "conversation"))
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|agent| agent["stamp"].as_str().map(str::to_string))
        .unwrap_or_else(|| conversation.file_name().unwrap().to_string_lossy().into_owned())
}

/// the agents a session worked on, as stamps `conversation_of` finds: a last-active in meta.json that `keep` accepts
#[allow(dead_code)] // only the tests that seed agents look at the pointer
pub fn touched(env: &Env, keep: impl Fn(&str) -> bool) -> Vec<String> {
    let mut names: Vec<String> = conversation_dirs(&env.ms())
        .into_iter()
        .filter_map(|path| {
            let meta: Value = serde_json::from_str(&std::fs::read_to_string(path.join("meta.json")).ok()?).ok()?;
            let at = meta["last-active"].as_str()?;
            keep(at).then(|| stamp_of(&path))
        })
        .collect();
    names.sort();
    names
}

/// the conversation folders of the old store and of the packages beneath the microspace
#[allow(dead_code)] // not every test binary looks for them
pub fn conversation_dirs(ms: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(ms.join(".microspace/agents")).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.is_dir()).collect();
    packages_under(ms, 4, &mut dirs);
    dirs.sort();
    dirs
}

fn packages_under(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || name == ".git" || name == ".microspace" || name == "tmp" {
            continue;
        }
        if name.ends_with(&microprotocol_util::locations::package_suffix()) && path.join("conversation").is_dir() {
            found.push(path.join("conversation"));
        } else {
            packages_under(&path, depth - 1, found);
        }
    }
}

/// a fresh testkit Env whose tier 2 names a stub Python (at the shipped
/// path, handing over to the first python3 on PATH), with the shipped
/// `SYSTEM-PROMPT.md` in its user-level config. Its fake model serves on a
/// Unix socket and the session runs with no proxy (`equip`), so the test runs in
/// the sandbox; a test that needs a TCP model, the proxy or the cage takes
/// `env_tcp` and runs outside the sandbox (`.config/nextest.toml`)
#[allow(dead_code)] // not every test binary makes a plain Env
pub fn env() -> TestEnv {
    let env = Env::new_unix();
    equip(&env);
    TestEnv(env)
}

/// the same with the fake model on a TCP loopback port, the session proxy running and the micro core caged:
/// runs outside the sandbox
#[allow(dead_code)] // not every test binary needs a TCP model
pub fn env_tcp() -> TestEnv {
    let env = Env::new();
    equip(&env);
    TestEnv(env)
}

/// the part of `equip` every test Env needs, even one that keeps the testkit's own config (no `python-path`): no
/// `[now: ...]` line, no session proxy on a socket model's run, and a macrospace of its own
#[allow(dead_code)] // not every test binary equips
pub fn isolate(env: &Env) {
    // no `[now: ...]` line on the messages: the time differs every run, and most tests match a
    // message exactly (the harness's own `MICA_TEST_NOW`: empty means none, anything else is the time)
    std::env::set_var("MICA_TEST_NOW", "");
    // a model on a socket is the sandboxed run, which cannot bind the session proxy's port: none runs (the
    // harness's `MICA_TEST_NO_PROXY`, which only a build with the `unix-endpoint` feature heeds)
    if env.model.socket_path().is_some() {
        std::env::set_var("MICA_TEST_NO_PROXY", "1");
    } else {
        std::env::remove_var("MICA_TEST_NO_PROXY");
    }
    // a macrospace of its own, so the fixture does not find the one the repo's checkout sits in (its links and files
    // would show in the output, and differ from machine to machine)
    std::fs::create_dir_all(env.root.join(".macrospace")).expect("a macrospace of its own");
    // a delete moves the agent to the Bin, which a sandboxed test cannot write (and no test should fill): a folder of
    // its own stands in (the harness's `MICA_TEST_BIN`)
    std::env::set_var("MICA_TEST_BIN", env.root.join("Bin"));
}

/// what `env` adds to a testkit Env (one made another way, e.g. tiered, takes it too)
#[allow(dead_code)] // not every test binary tiers
pub fn equip(env: &Env) {
    isolate(env);
    let local = env.xdg_config().join(microprotocol_util::APP_DIR).join("microspace.local.toml");
    if !local.exists() {
        env.write_global_local_config(&format!(
            "format  = \"{}\"\nversion = {}\n[toolbox]\npython-path = \"{}\"\n{DEBUG_LOG}",
            microprotocol_sandbox::config_tiers::MICROSPACE_FORMAT,
            microprotocol_sandbox::config_tiers::CONFIG_VERSION,
            env.stub_python().display()
        ));
    }
    let prompt = env.xdg_config().join(microprotocol_util::APP_DIR).join(microharness_config::config::prompt_file::FILE_NAME);
    std::fs::write(prompt, microharness_config::config::prompt_file::shipped_file()).expect("the system prompt");
}

/// The MCP end-to-end tests' pieces: mitp's `mcp-fixture-server`, and a toolbox new enough to
/// host MCP servers (the one built beside the tests is whatever the last build left, so the
/// installed one stands in).
#[allow(dead_code)] // not every test binary drives MCP
pub struct McpRig {
    pub fixture: std::path::PathBuf,
    pub toolbox: std::path::PathBuf,
}

/// a test that cannot run here says so and passes; under CI (`CI` set) a quiet pass is not a test, so it fails
#[allow(dead_code)] // not every test binary skips
pub fn skipped(why: &str) {
    eprintln!("{why}");
    assert!(std::env::var_os("CI").is_none(), "{why}: under CI every test runs, none is skipped");
}

/// the toolbox version that first hosts MCP servers
const MCP_TOOLBOX: (u64, u64) = (1, 115);

/// the fixture (`MICA_MCP_FIXTURE`, else `tmp/mcp-fixture/bin/`, else `~/.cargo/bin/`) and the
/// toolbox (`MICA_MCP_TOOLBOX`, else `~/.cargo/bin/`); None, with a word on stderr, when either
/// is missing or too old: these tests need installed binaries, so they skip rather than fail
#[allow(dead_code)] // not every test binary drives MCP
pub fn mcp_rig() -> Option<McpRig> {
    use std::path::PathBuf;
    let cargo_bin = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo/bin"))?;
    let tmp_fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/mcp-fixture/bin/mcp-fixture-server");
    let fixture = std::env::var_os("MICA_MCP_FIXTURE").map(PathBuf::from)
        .into_iter().chain([tmp_fixture, cargo_bin.join("mcp-fixture-server")]).find(|p| p.is_file());
    let toolbox = std::env::var_os("MICA_MCP_TOOLBOX").map(PathBuf::from)
        .into_iter().chain([cargo_bin.join("fx-microtoolbox")]).find(|p| p.is_file());
    let (Some(fixture), Some(toolbox)) = (fixture, toolbox) else {
        skipped("skipped: no mcp-fixture-server (MICA_MCP_FIXTURE) or no installed fx-microtoolbox");
        return None;
    };
    let said = std::process::Command::new(&toolbox).arg("--version").output().ok()?;
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    let version = said.split_whitespace().nth(1)?.split('.').map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    if (version.first().copied().unwrap_or(0), version.get(1).copied().unwrap_or(0)) < MCP_TOOLBOX {
        skipped(&format!("skipped: the toolbox is {said:?}, MCP needs {}.{}", MCP_TOOLBOX.0, MCP_TOOLBOX.1));
        return None;
    }
    Some(McpRig { fixture: std::fs::canonicalize(fixture).ok()?, toolbox: std::fs::canonicalize(toolbox).ok()? })
}

/// the user tier with the fixture configured as server `fixture`: `command` (the fixture's own
/// when None), its keys `extra` (TOML lines of the server's table), and a read rule for the
/// fixture's directory, as its sandbox needs to start it
#[allow(dead_code)] // not every test binary drives MCP
pub fn write_mcp_config(env: &Env, rig: &McpRig, command: Option<&str>, extra: &str) {
    let command = command.map(String::from).unwrap_or_else(|| rig.fixture.display().to_string());
    let dir = rig.fixture.parent().unwrap().display();
    env.write_global_local_config(&format!(
        "format  = \"{}\"\nversion = {}\n[toolbox]\npython-path = \"{}\"\n\n[mcp.servers.fixture]\ncommand = \"{command}\"\n{extra}\n\
         [mcp.servers.fixture.toolbox]\nrules = [{{ action = \"allow\", op = \"files-read\", path = \"{dir}/\" }}]\n",
        microprotocol_sandbox::config_tiers::MICROSPACE_FORMAT,
        microprotocol_sandbox::config_tiers::CONFIG_VERSION,
        env.stub_python().display()
    ));
}

/// replace `dir`'s toolbox with the rig's
#[allow(dead_code)] // not every test binary drives MCP
pub fn use_mcp_toolbox(dir: &std::path::Path, rig: &McpRig) {
    let to = dir.join("fx-microtoolbox");
    let _ = std::fs::remove_file(&to);
    std::fs::copy(&rig.toolbox, &to).expect("copy the toolbox");
}

/// the hello's `proxy` ports, which differ every run, as fixed ones
#[allow(dead_code)] // not every test binary masks
pub fn mask_proxy_ports(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#""proxy":\{"port":\d+,"open_port":\d+\}"#).unwrap());
    re.replace_all(text, r#""proxy":{"port":0,"open_port":0}"#).into_owned()
}

/// the human's words in a message `content` as the model gets it: a string, or a list of blocks whose first text block
/// is the human's text (a core that sends the turn context adds a `<turn-context>` block after it)
/// - in the grouped layout of a first message (the recipe's `@cache-point` marks), group blocks of context come first,
///   and the text block is led by one newline
#[allow(dead_code)]
pub fn human_text(content: &Value) -> Option<String> {
    match content {
        Value::Array(blocks) => {
            let texts: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
            if texts.first().is_some_and(|t| t.starts_with("<turn-context>")) {
                texts.iter().find(|t| !t.trim_start_matches('\n').starts_with("<turn-context>")).map(|t| t.strip_prefix('\n').unwrap_or(t).to_string())
            } else {
                texts.first().map(|t| t.to_string())
            }
        }
        other => other.as_str().map(str::to_string),
    }
}
