//! Conversations, slash commands and providers at the binary level: the real
//! `fx-microharness` run in a throwaway microspace against the scripted fake
//! model.

use std::path::PathBuf;

mod common;

use microprotocol_testkit::Env;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const STAMP_A: &str = "2026-01-03-140509+0100";
const STAMP_B: &str = "2026-01-04-090000+0100";

fn convos(env: &Env) -> PathBuf {
    env.ms().join(".microspace/agents")
}

/// a conversation seeded with these entries (`{"kind": ...}` objects)
fn convo(env: &Env, name: &str, entries: Value) -> PathBuf {
    common::seed_package(env, name, entries.as_array().unwrap())
}

/// the last-active `point_at` gives: after the fixtures' entries, long before any session's
const POINTED_AT: &str = "2026-01-05T00:00:00+00:00";

/// the conversations a session worked on: a last-active in meta.json the fixture did not write
fn touched(env: &Env) -> Vec<String> {
    common::touched(env, |at| at != POINTED_AT)
}

/// the one conversation the session worked on
fn pointer(env: &Env) -> String {
    let touched = touched(env);
    assert_eq!(touched.len(), 1, "{touched:?}");
    touched[0].clone()
}

/// make a conversation the default pick: the most recently active (a pin in its meta.json is kept)
fn point_at(env: &Env, name: &str) {
    let file = common::conversation_of(env, name).join("meta.json");
    let mut meta = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| json!({"format": "mica-conversation-meta"}));
    meta["version"] = json!(2);
    meta["last-active"] = json!(POINTED_AT);
    std::fs::write(file, format!("{meta}\n")).unwrap();
}

/// pin a provider in the conversation's meta.json
fn pin(conversation: &std::path::Path, provider: &str) {
    let file = conversation.join("meta.json");
    let mut meta: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    meta["provider"] = json!(provider);
    std::fs::write(file, format!("{meta}\n")).unwrap();
}

fn request_paths(env: &Env) -> Vec<String> {
    env.model.requests().iter().map(|r| r["path"].as_str().unwrap_or("").to_string()).collect()
}

/// the user-role contents, each submission's own text: a string, or the first
/// text block of a list (a core that sends the turn context adds a block after it)
fn user_contents(request: &Value) -> Vec<String> {
    request["body"]["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "user")
        .map(|m| common::human_text(&m["content"]).unwrap_or_default()).collect()
}

// --- launch: the conversation flag --------------------------------------------------------

#[test]
fn test_main_convo_flag_resolves_and_repoints_the_pointer() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    convo(&env, STAMP_B, json!([]));
    point_at(&env, STAMP_B);
    let run = microprotocol_testkit::run_one_shot(&env, &[STAMP_A], "/quit");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(pointer(&env), STAMP_A); // an explicit target outranks the most recently active
}

#[test]
fn test_main_convo_flag_dash_starts_fresh() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    let run = microprotocol_testkit::run_one_shot(&env, &["-"], "/quit");
    assert_eq!(run.code, 0, "{run:?}");
    let fresh = pointer(&env);
    assert_ne!(fresh, STAMP_A);
    assert!(microprotocol_testkit::current_segment(&common::conversation_of(&env, &fresh)).is_some()); // the pointer follows the fresh one
}

#[test]
fn test_main_a_new_agent_started_for_another_keeps_its_name_home_starter_and_role() {
    let env = common::env();
    std::fs::create_dir_all(env.ms().join("docs")).unwrap();
    let args = ["-", "--name", "Rev One", "--starter", "arch/comms", "--role", "review", "--home", "docs"];
    let run = microprotocol_testkit::run_one_shot(&env, &args, "/quit");
    assert_eq!(run.code, 0, "{run:?}");
    let packages = env.packages();
    let [conversation] = packages.as_slice() else { panic!("one package: {packages:?}") };
    let package = conversation.parent().unwrap();
    let agents = package.parent().unwrap();
    assert_eq!((agents.file_name().unwrap(), agents.parent().unwrap().file_name().unwrap()), ("agents".as_ref(), "docs".as_ref()), "made in its home's agents/: {package:?}");
    assert!(package.file_name().unwrap().to_string_lossy().starts_with("rev-one."), "named: {package:?}");
    let agent: Value = serde_json::from_str(&std::fs::read_to_string(package.join("agent.json")).unwrap()).unwrap();
    assert_eq!((agent["name"].as_str(), agent["starter"].as_str(), agent["role"].as_str()), (Some("Rev One"), Some("arch/comms"), Some("review")));
    assert!(agent["started"].is_string(), "{agent}");
}

/// a started agent is made under its `--name`, not as `new-agent` renamed after (013530): a name it can't take (a
/// reserved word) is refused before anything is made, never left as an unnamed agent
#[test]
fn test_main_a_new_agent_named_a_reserved_word_is_refused_before_its_package_is_made() {
    let env = common::env();
    let run = microprotocol_testkit::run_one_shot(&env, &["-", "--name", "All"], "/quit");
    assert_ne!(run.code, 0, "{run:?}");
    assert!(run.stderr.contains("is reserved"), "{}", run.stderr);
    let packages = env.packages();
    assert!(packages.is_empty(), "nothing made: {packages:?}");
}

#[test]
fn test_main_convo_flag_unknown_target_exits_two() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    let run = microprotocol_testkit::run_one_shot(&env, &["2099-01-01-000000+0000"], "/quit");
    assert_eq!(run.code, 2, "{run:?}");
    // a launch refusal is said on stderr, so the hub's crash line carries it (220500)
    assert!(run.stderr.contains("[ERROR: no agent matching"), "{run:?}");
}

#[test]
fn test_main_refuses_a_conversation_another_process_holds() {
    // the lock across two processes: the second launch on a held conversation names the holder and exits 2
    let env = common::env();
    let a = convo(&env, STAMP_A, json!([]));
    // the holder stays alive on the wire: a Robot session holds the lock at
    // its prompt gate until we drop it
    let mut holder = microprotocol_testkit::Robot::spawn(&env, &[STAMP_A]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !std::fs::read_to_string(a.join("mica.lock")).unwrap_or_default().contains("pid") {
        assert!(std::time::Instant::now() < deadline, "the first session never locked");
        assert!(holder.drive(std::time::Duration::from_millis(20)), "the holder hung up");
    }
    let run = microprotocol_testkit::run_one_shot(&env, &[STAMP_A], "/quit");
    // (the normaliser shows stamps as <STAMP>) the holder is the session's
    // core process --- the launcher's child, not the spawned pid itself --- so
    // read the refusal's pid from the lock the first session wrote
    let lock: Value = serde_json::from_str(&std::fs::read_to_string(a.join("mica.lock")).unwrap_or_default()).unwrap();
    let holder_pid = lock["pid"].to_string();
    holder.finish(); // the holder quits: its lock goes with it
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.stderr.contains(&format!("<STAMP> is active in another window: pid {holder_pid}, started ")), "{run:?}");
    assert!(run.stdout.contains("  <STAMP>  [in use]\npick one: microscope <a name from the list above>"), "{run:?}");
}

// --- the prompt never sends a slash command ------------------------------------------------

#[test]
fn test_main_slash_command_never_sent() {
    let env = common::env();
    env.model.script(json!([{"text": "hello!"}]));
    let run = microprotocol_testkit::run_jsonl(&env, &[], "/frobnicate\nreal prompt\n/quit\n");
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("unknown command '/frobnicate'"), "{run:?}");
    let requests = env.model.requests();
    assert_eq!(requests.len(), 1);
    let sent = user_contents(&requests[0]);
    assert!(sent.contains(&"real prompt".to_string()) && !sent.iter().any(|c| c.contains("/frobnicate")), "{sent:?}");
}

// --- the agent tool queues a re-point -----------------------------------------------------

#[test]
fn test_turn_runs_a_queued_switch_after_saving_and_ends() {
    let env = common::env();
    convo(&env, STAMP_A, json!([{"kind": "user", "text": "from the other conversation"}]));
    let origin = convo(&env, STAMP_B, json!([]));
    point_at(&env, STAMP_B);
    env.model.script(json!([{"tools": [{"id": "c1", "name": "agent", "args": {"target": STAMP_A}}]}]));
    // the switch's approval is a human's answer over the wire: the robot types it
    let mut robot = microprotocol_testkit::Robot::spawn(&env, &[STAMP_B]);
    robot.send("switch please\ny\n");
    // with no container, MICA re-executes onto A: its start resumes A on the same pipes
    robot.wait_for(r"Resumed \d+ entries from '2026-01-03-140509\+0100");
    let (code, _drawn, err) = robot.finish();
    assert_eq!(code, 0, "{err}");
    assert_eq!(env.model.requests().len(), 1); // the turn ended without another request
    let saved = microprotocol_testkit::segment_entries(&microprotocol_testkit::current_segment(&origin).unwrap());
    let result = saved.iter().rfind(|e| e["kind"] == "tool_result").expect("the tool result");
    assert!(result["content"].as_str().unwrap().starts_with("queued:"), "{result}"); // saved into the conversation that asked
    assert_eq!(touched(&env), vec![STAMP_A.to_string(), STAMP_B.to_string()]); // the switch worked on A too
}

// --- --provider and the conversation pin at start-up ---------------------------------------

#[test]
fn test_main_provider_flag_overrides_banner_and_api() {
    for flag in ["--provider", "-p"] {
        let env = common::env();
        env.model.script(json!([{"text": "from claude"}]));
        let run = microprotocol_testkit::run_one_shot(&env, &[flag, "fake-anthropic"], "hi");
        assert_eq!(run.code, 0, "{run:?}");
        assert_eq!(request_paths(&env), vec!["/anthropic"]);
        assert_eq!(env.model.requests()[0]["body"]["model"], "claude-fake");
    }
}

#[test]
fn test_main_provider_flag_resolves_a_substring() {
    let env = common::env();
    env.model.script(json!([{"text": "x"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &["-p", "anth"], "hi");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(request_paths(&env), vec!["/anthropic"]);
    // the launch pin is the flag's, not the conversation's: nothing is pinned
    let meta = std::fs::read_to_string(common::conversation_of(&env, &pointer(&env)).join("meta.json")).unwrap_or_default();
    assert!(!meta.contains("provider"), "{meta}");
}

#[test]
fn test_main_provider_flag_unknown_fragment_fails_fast() {
    let env = common::env();
    for fragment in ["fa", "nope"] {
        let run = microprotocol_testkit::run_one_shot(&env, &["--provider", fragment], "hi");
        assert_eq!(run.code, 79, "{run:?}"); // bad-provider's code
        assert!(run.stderr.contains(&format!("no provider matches '{fragment}'")), "{run:?}");
    }
    assert!(env.model.requests().is_empty()); // nothing half-applied
    assert!(!convos(&env).exists()); // failed before any conversation was opened
}

#[test]
fn test_startup_applies_the_conversation_pin() {
    let env = common::env();
    let a = convo(&env, STAMP_A, json!([]));
    pin(&a, "fake-anthropic");
    point_at(&env, STAMP_A);
    env.model.script(json!([{"text": "x"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "hi");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(request_paths(&env), vec!["/anthropic"]);
}

#[test]
fn test_startup_flag_outranks_the_conversation_pin() {
    let env = common::env();
    let a = convo(&env, STAMP_A, json!([]));
    pin(&a, "fake-anthropic");
    point_at(&env, STAMP_A);
    env.model.script(json!([{"text": "x"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &["-p", "fake"], "hi");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(request_paths(&env), vec!["/openai"]); // the flag wins for its launch
    assert!(std::fs::read_to_string(a.join("meta.json")).unwrap().contains("\"provider\":\"fake-anthropic\"")); // the pin itself is kept
}

#[test]
fn test_main_provider_flag_defaults_to_config() {
    let env = common::env();
    env.model.script(json!([{"text": "x"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "hi");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(request_paths(&env), vec!["/openai"]);
    assert_eq!(env.model.requests()[0]["body"]["model"], "fake-model");
}

#[test]
fn test_slash_provider_pin_survives_a_restart() {
    // /provider pins the conversation; the next launch resumes it on that provider
    let env = common::env();
    let first = microprotocol_testkit::run_one_shot(&env, &[], "/provider anth");
    assert_eq!(first.code, 0, "{first:?}");
    assert!(first.stdout.contains("[provider: fake-anthropic (claude-fake) --- pinned to this agent"), "{first:?}");
    env.model.script(json!([{"text": "x"}]));
    let second = microprotocol_testkit::run_one_shot(&env, &[], "hi");
    assert_eq!(second.code, 0, "{second:?}");
    assert_eq!(request_paths(&env), vec!["/anthropic"]);
}

#[test]
fn test_main_tool_budget_prints_the_three_counts() {
    let env = common::env();
    let r = env.run(BIN, &["--tool-budget"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    for line in ["core:", "catalogue:", "total:     about"] {
        assert!(r.stdout.contains(line), "{line}: {}", r.stdout);
    }
}

#[test]
fn test_main_prompt_change_compares_this_releases_hashes_with_an_earlier_file() {
    let env = common::env();
    let own = env.run(BIN, &["--prompt-hashes"]);
    assert_eq!(own.code, 0, "{}", own.stderr);
    assert!(own.stdout.starts_with("system: ") && own.stdout.contains("\ntools: "), "{}", own.stdout);
    let dir = tempfile::tempdir().unwrap();
    let (same, other) = (dir.path().join("same.txt"), dir.path().join("other.txt"));
    std::fs::write(&same, &own.stdout).unwrap();
    std::fs::write(&other, "system: 0000000000000000\ntools: 0000000000000000\n").unwrap();
    let kept = env.run(BIN, &["--prompt-change", same.to_str().unwrap()]);
    assert_eq!(kept.code, 0, "{}", kept.stderr);
    assert!(kept.stdout.contains("keeps every agent's prompt cache"), "{}", kept.stdout);
    let changed = env.run(BIN, &["--prompt-change", other.to_str().unwrap()]);
    assert!(changed.stdout.contains("system prompt: CHANGED") && changed.stdout.contains("core tools: CHANGED") && changed.stdout.contains("sends every warm agent cold"), "{}", changed.stdout);
    assert_ne!(env.run(BIN, &["--prompt-change"]).code, 0);
}

#[test]
fn test_main_check_clashes_takes_the_current_microspace_and_refuses_a_stray_flag() {
    let env = common::env();
    let bare = env.run(BIN, &["--check-clashes"]);
    assert_eq!(bare.code, 0, "the fixture's own macrospace holds no clash: {bare:?}");
    let stray = env.run(BIN, &["--check-clashes", "--bogus"]);
    assert_eq!(stray.code, 2, "{stray:?}");
    assert!(stray.stderr.contains("usage: fx-microharness --check-clashes"), "{}", stray.stderr);
}

#[test]
fn test_main_emergency_flags_switch_an_agent_no_session_runs() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    let off = env.run(BIN, &["--emergency-off", "--agent", STAMP_A]);
    assert_eq!(off.code, 0, "{off:?}");
    assert!(off.stdout.contains("was not switched"), "{}", off.stdout);
    let on = env.run(BIN, &["--emergency-on", "--agent", STAMP_A, "--json"]);
    assert_eq!(on.code, 1, "no emergency provider is set: {on:?}");
    let result: Value = serde_json::from_str(on.stdout.trim()).unwrap();
    assert!(result["detail"].as_str().unwrap_or("").contains("no emergency provider"), "{result}");
    let nobody = env.run(BIN, &["--emergency-on", "--agent", "no-such-agent"]);
    assert_eq!(nobody.code, 1, "{nobody:?}");
    assert!(nobody.stderr.contains("no agent matching 'no-such-agent'"), "{}", nobody.stderr);
    assert_eq!(env.run(BIN, &["--emergency-on"]).code, 2);
}

#[test]
fn test_main_set_default_provider_writes_the_key_and_names_a_pinned_agent() {
    let env = common::env();
    pin(&convo(&env, STAMP_A, json!([])), "somewhere-else");
    let r = env.run(BIN, &["--set-default-provider", "fake-anthropic"]);
    assert_eq!(r.code, 0, "{r:?}");
    assert!(r.stdout.contains("default provider: fake-anthropic"), "{}", r.stdout);
    assert!(r.stdout.contains("(somewhere-else)"), "the pinned agent is named: {}", r.stdout);
    let written = std::fs::read_to_string(env.xdg_config().join("fx-agents/microspace.local.toml")).unwrap_or_default();
    assert!(written.contains("provider = \"fake-anthropic\""), "{written}");
    let unknown = env.run(BIN, &["--set-default-provider", "zzz-none"]);
    assert_ne!(unknown.code, 0, "{unknown:?}");
    assert!(unknown.stderr.contains("no provider matches 'zzz-none'"), "{}", unknown.stderr);
    let bare = env.run(BIN, &["--set-default-provider"]);
    assert_ne!(bare.code, 0, "{bare:?}");
}

/// a plain folder (no `.microspace/`) and a macrospace beside it, for the default-provider commands (150511)
fn plain_and_macrospace(env: &Env) -> (PathBuf, PathBuf) {
    let root = env.ms().parent().unwrap().to_path_buf();
    let (plain, mac) = (root.join("plain"), root.join("mac"));
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::create_dir_all(mac.join(".macrospace")).unwrap();
    (plain, mac)
}

/// the harness run from `dir`, which need not be a microspace
fn run_in(env: &Env, dir: &std::path::Path, args: &[&str]) -> microprotocol_testkit::Run {
    let out = env.command(BIN).current_dir(dir).args(args).output().expect("spawn");
    microprotocol_testkit::Run {
        code: out.status.code().unwrap_or(-1),
        stdout: env.norm(&String::from_utf8_lossy(&out.stdout)),
        stderr: env.norm(&String::from_utf8_lossy(&out.stderr)),
    }
}

fn macrospace_file(mac: &std::path::Path) -> PathBuf {
    mac.join(".macrospace/microspace.local.toml")
}

#[test]
fn the_default_provider_is_set_and_unset_at_a_macrospace_from_a_folder_with_no_microspace() {
    let env = common::env();
    let (plain, mac) = plain_and_macrospace(&env);
    let dir = mac.display().to_string();
    let user = env.xdg_config().join("fx-agents/microspace.local.toml");
    let set = run_in(&env, &plain, &["--set-default-provider", "fake-anthropic", "--macrospace", &dir]);
    assert_eq!(set.code, 0, "{set:?}");
    assert!(set.stdout.contains("default provider of macrospace mac: fake-anthropic (was none)"), "{}", set.stdout);
    assert!(set.stdout.contains("every agent that follows macrospace mac's default moves to it"), "{}", set.stdout);
    assert!(std::fs::read_to_string(macrospace_file(&mac)).unwrap().contains("provider = \"fake-anthropic\""));
    assert!(!std::fs::read_to_string(&user).unwrap_or_default().contains("fake-anthropic"), "the user's file is not written");
    let unset = run_in(&env, &plain, &["--unset-default-provider", "--macrospace", &dir]);
    assert_eq!(unset.code, 0, "{unset:?}");
    assert!(unset.stdout.contains("default provider of macrospace mac: unset in") && unset.stdout.contains("(was fake-anthropic)"), "{}", unset.stdout);
    assert!(!std::fs::read_to_string(macrospace_file(&mac)).unwrap().contains("provider ="));
    let again = run_in(&env, &plain, &["--unset-default-provider", "--macrospace", &dir]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(again.stdout.contains("not set in") && again.stdout.contains("nothing to unset"), "{}", again.stdout);
}

#[test]
fn a_tracked_macrospace_file_that_still_sets_it_is_named_after_an_unset() {
    let env = common::env();
    let (plain, mac) = plain_and_macrospace(&env);
    let dir = mac.display().to_string();
    assert_eq!(run_in(&env, &plain, &["--set-default-provider", "fake-anthropic", "--macrospace", &dir]).code, 0);
    std::fs::copy(macrospace_file(&mac), mac.join(".macrospace/microspace.toml")).unwrap();
    let unset = run_in(&env, &plain, &["--unset-default-provider", "--macrospace", &dir]);
    assert_eq!(unset.code, 0, "{unset:?}");
    assert!(unset.stdout.contains("the default provider now is fake-anthropic, from") && unset.stdout.contains("microspace.toml"), "{}", unset.stdout);
    assert!(unset.stdout.contains("still sets it: only a hand edit"), "{}", unset.stdout);
}

#[test]
fn the_global_default_is_set_and_unset_from_a_folder_with_no_microspace() {
    let env = common::env();
    let (plain, _) = plain_and_macrospace(&env);
    let user = env.xdg_config().join("fx-agents/microspace.local.toml");
    let set = run_in(&env, &plain, &["--set-default-provider", "fake-anthropic"]);
    assert_eq!(set.code, 0, "{set:?}");
    assert!(set.stdout.contains("global default provider: fake-anthropic (was none)"), "{}", set.stdout);
    assert!(set.stdout.contains("every agent that follows the global default moves to it"), "{}", set.stdout);
    assert!(std::fs::read_to_string(&user).unwrap().contains("provider = \"fake-anthropic\""));
    let unset = run_in(&env, &plain, &["--unset-default-provider"]);
    assert_eq!(unset.code, 0, "{unset:?}");
    assert!(unset.stdout.contains("global default provider: unset in") && unset.stdout.contains("(was fake-anthropic)"), "{}", unset.stdout);
    assert!(!std::fs::read_to_string(&user).unwrap().contains("provider ="));
}

#[test]
fn a_macrospace_with_a_default_of_its_own_is_named_when_the_global_one_is_set() {
    let env = common::env();
    let (_, mac) = plain_and_macrospace(&env);
    let dir = mac.display().to_string();
    assert_eq!(run_in(&env, &mac, &["--set-default-provider", "fake", "--macrospace", &dir]).code, 0);
    let user = run_in(&env, &mac, &["--set-default-provider", "fake-anthropic"]);
    assert_eq!(user.code, 0, "{user:?}");
    assert!(user.stdout.contains("macrospaces whose own default provider is set"), "{}", user.stdout);
    assert!(user.stdout.contains("mac (fake, set in"), "{}", user.stdout);
}

#[test]
fn a_macrospace_flag_needs_a_macrospace_that_has_a_level() {
    let env = common::env();
    let (plain, _) = plain_and_macrospace(&env);
    let none = run_in(&env, &plain, &["--set-default-provider", "fake", "--macrospace", &plain.display().to_string()]);
    assert_ne!(none.code, 0, "{none:?}");
    assert!(none.stderr.contains("holds no .macrospace/ folder"), "{}", none.stderr);
    let scratch = env.state_dir().join("scratch");
    std::fs::create_dir_all(scratch.join(".macrospace")).unwrap();
    let refused = run_in(&env, &plain, &["--unset-default-provider", "--macrospace", &scratch.display().to_string()]);
    assert_ne!(refused.code, 0, "{refused:?}");
    assert!(refused.stderr.contains("scratch macrospace"), "{}", refused.stderr);
    assert_ne!(run_in(&env, &plain, &["--unset-default-provider", "--macrospace"]).code, 0, "a flag with no folder");
    assert_ne!(run_in(&env, &plain, &["--unset-default-provider", "fake"]).code, 0, "unset takes no name");
}

#[test]
fn test_main_claude_account_flags_list_switch_and_refuse_on_a_scratch_home() {
    let env = common::env();
    let listed = env.run(BIN, &["--claude-accounts"]);
    assert_eq!(listed.code, 0, "{listed:?}");
    assert!(listed.stdout.starts_with("Claude Code accounts:\n* anthropic1"), "{}", listed.stdout);
    let json = env.run(BIN, &["--claude-accounts", "--json"]);
    assert_eq!(json.code, 0, "{json:?}");
    serde_json::from_str::<Value>(json.stdout.trim()).unwrap();
    assert_ne!(env.run(BIN, &["--claude-accounts", "--bogus"]).code, 0);
    let again = env.run(BIN, &["--claude-account", "default"]);
    assert_eq!(again.code, 0, "{again:?}");
    assert!(again.stdout.contains("'anthropic1' is already the active account"), "{}", again.stdout);
    for alias in ["anthropic1", "anthropic"] {
        let base = env.run(BIN, &["--claude-account", alias]);
        assert_eq!(base.code, 0, "{base:?}");
        assert!(base.stdout.contains("'anthropic1' is already the active account"), "{}", base.stdout);
    }
    let unknown = env.run(BIN, &["--claude-account", "nobody"]);
    assert_ne!(unknown.code, 0, "{unknown:?}");
    assert!(unknown.stderr.contains("error: no account named 'nobody'"), "{}", unknown.stderr);
    let default = env.run(BIN, &["--remove-claude-account", "default"]);
    assert!(default.stderr.contains("can't be removed"), "{default:?}");
    for flag in ["--claude-account", "--remove-claude-account", "--add-claude-account"] {
        assert_ne!(env.run(BIN, &[flag]).code, 0, "{flag} with no name is a usage error");
    }
}

#[test]
fn test_main_starting_flags_are_refused_before_anything_is_made() {
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    let renamed = env.run(BIN, &["--rename-agent", STAMP_A, "taken"]);
    assert_eq!(renamed.code, 0, "{renamed:?}");
    for (args, says) in [(&["--name", "!!!", "--check"][..], "slugifies to nothing"), (&["--name", "taken", "--check"], "is taken by"),
                         (&["--tier", "no-such-tier", "--check"], "error:")] {
        let r = env.run(BIN, args);
        assert_ne!(r.code, 0, "{args:?}: {r:?}");
        assert!(r.stderr.contains(says), "{args:?}: {}", r.stderr);
    }
}

#[test]
fn test_main_a_refused_start_exits_with_its_reason_s_code() {
    // the codes maha reads before the words (mitp's StartRefusal::exit_code): 78 bad-config, 79 bad-provider,
    // 80 bad-model, 81 name-taken; any other refusal stays 1
    let env = common::env();
    convo(&env, STAMP_A, json!([]));
    assert_eq!(env.run(BIN, &["--rename-agent", STAMP_A, "taken"]).code, 0);
    for (args, code, says) in [(&["--pin-model", "two words", "--check"][..], 80, "no model of"),
                               (&["--pin-provider", "nope-nope", "--check"], 79, "no provider matches 'nope-nope'"),
                               (&["--provider", "nope-nope"], 79, "no provider matches 'nope-nope'"),
                               (&["--name", "taken", "--check"], 81, "is taken by"),
                               (&["--name", "!!!", "--check"], 1, "slugifies to nothing")] {
        let r = env.run(BIN, args);
        assert_eq!(r.code, code, "{args:?}: {r:?}");
        assert!(r.stderr.contains(says), "{args:?}: {}", r.stderr);
    }
    // a skill defined at two levels: a config failure, with the safe-mode hint, before anything is made
    env.write("xdg/fx-agents/skills/twice/SKILL.md", "---\nname: twice\ndescription: x\n---\n");
    env.write("ms/.microspace/skills/twice/SKILL.md", "---\nname: twice\ndescription: x\n---\n");
    let r = env.run(BIN, &[]);
    assert_eq!(r.code, 78, "{r:?}");
    assert!(r.stderr.contains("skill twice is defined at") && r.stderr.contains("--safe-mode"), "{}", r.stderr);
    // a config that reads but doesn't load: the same code, the same hint (the clash gone, so the load is what refuses)
    std::fs::remove_dir_all(env.ms().join(".microspace/skills")).unwrap();
    env.write("ms/.microspace/config.toml", "format = \"fx-microspace-config\"\nversion = 2\n[inference]\nprovider = \"nope-nope\"\n");
    let r = env.run(BIN, &[]);
    assert_eq!(r.code, 78, "{r:?}");
    assert!(r.stderr.contains("--safe-mode"), "{}", r.stderr);
    // a config that doesn't parse: the data check refuses it, earlier, with the same code
    env.write("ms/.microspace/config.toml", "this is = = not toml\n");
    let r = env.run(BIN, &[]);
    assert_eq!(r.code, 78, "{r:?}");
    assert!(r.stderr.contains("is not valid TOML") && r.stderr.contains("--safe-mode"), "{}", r.stderr);
}

#[test]
fn test_main_check_reports_a_broken_and_a_parentless_microspace_prompt_file() {
    let env = common::env();
    env.write("ms/.microspace/SYSTEM-PROMPT.md", "@frobnicate\n");
    let broken = env.run(BIN, &["--check"]);
    assert_ne!(broken.code, 0, "{broken:?}");
    assert!(broken.stdout.contains("recipe is broken") && broken.stdout.contains("@frobnicate"), "{}", broken.stdout);
    env.write("ms/.microspace/SYSTEM-PROMPT.md", "this level's own text, with no parent\n");
    let alone = env.run(BIN, &["--check"]);
    assert!(alone.stdout.contains("has no @parent line"), "{}", alone.stdout);
}

#[test]
fn test_main_usage_prints_the_report_or_the_file_and_says_when_there_is_none() {
    let env = common::env();
    let none = env.run(BIN, &["--usage"]);
    assert_eq!(none.code, 0, "{none:?}");
    assert!(none.stdout.starts_with("no usage figures yet: "), "{}", none.stdout);
    assert_eq!(env.run(BIN, &["--usage", "--json"]).code, 1, "JSON or nothing");
    let figures = r#"{"claude-subscription": {"source": "claude-subscription", "observed_at": 1, "status": "allowed", "windows": []}}"#;
    std::fs::create_dir_all(env.state_dir()).unwrap();
    std::fs::write(env.state_dir().join("usage-limits.json"), figures).unwrap();
    let text = env.run(BIN, &["--usage"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(text.stdout.starts_with("claude-subscription: allowed, seen "), "{}", text.stdout);
    let json = env.run(BIN, &["--usage", "--json"]);
    assert_eq!((json.code, json.stdout.as_str()), (0, figures), "the file as it is");
    // an account record that does not read: the report all the same, and a note why the extra usage is missing
    std::fs::write(env.state_dir().join("claude-accounts.json"), "not json").unwrap();
    let noted = env.run(BIN, &["--usage"]);
    assert!(noted.stdout.starts_with("claude-subscription: allowed"), "{}", noted.stdout);
    assert!(noted.stderr.contains("the account record cannot be read"), "{}", noted.stderr);
}

// --- `--check --role R` (161731) ---------------------------------------------------------------

#[test]
fn test_main_check_with_a_role_shows_that_roles_files_and_without_one_it_does_not() {
    let env = common::env();
    env.write("ms/.microspace/roles/designer/AGENTS.md", "DESIGNER TEXT\n");
    // no role: nothing of the role, the one row for every `$(role)` line
    let none = env.run(BIN, &["--check"]);
    assert!(!none.stdout.contains("roles/designer") && !none.stdout.contains("role: "), "{}", none.stdout);
    assert!(none.stdout.contains("no role (the agent has none)"), "{}", none.stdout);
    // a role with a folder: the role is named, its folder listed, and its file is in the prompt's tree
    let with = env.run(BIN, &["--check", "--role", "designer"]);
    assert!(with.stdout.contains("role: designer\n"), "{}", with.stdout);
    assert!(with.stdout.contains("role folder: ") && with.stdout.contains("roles/designer\n"), "{}", with.stdout);
    assert!(with.stdout.contains("$(microspace-config)/roles/$(role)/AGENTS.md --- microspace"), "{}", with.stdout);
    assert!(!with.stdout.contains("no role (the agent has none)"), "{}", with.stdout);
    // a role's own config: its tier and its always-seen tools, and a bare `tier` as a non-fatal finding
    env.write("ms/.microspace/roles/tiered/config.toml", "[inference]\ntier = \"small\"\n[tools]\nalways = [\"read-file\"]\n");
    env.write("ms/.microspace/roles/bare/config.toml", "tier = \"small\"\n");
    let tiered = env.run(BIN, &["--check", "--role", "tiered"]);
    assert!(tiered.stdout.contains("tier: small (role tiered)"), "{}", tiered.stdout);
    assert!(tiered.stdout.contains("role tools always: read-file"), "{}", tiered.stdout);
    let bare = env.run(BIN, &["--check", "--role", "bare"]);
    assert!(bare.stdout.contains("a bare `tier` is left out"), "{}{}", bare.stdout, bare.stderr);
    // a role with no folder: it says so
    let none_found = env.run(BIN, &["--check", "--role", "nosuch"]);
    assert!(none_found.stdout.contains("role: nosuch\nrole folders: no roles/nosuch/ found at any level"), "{}", none_found.stdout);
    // a bad name is a usage error, as at a start
    for bad in ["..", "default", "a/b"] {
        let r = env.run(BIN, &["--check", "--role", bad]);
        assert_eq!(r.code, 2, "{bad}: {r:?}");
    }
}
