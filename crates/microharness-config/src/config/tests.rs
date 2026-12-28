//! The config core (load_toml, credentials, the global table check, the frozen
//! microspace) plus the shared fixtures the other config modules' tests use.
//! The per-module tests live beside each module (config/*/tests.rs).

#![cfg_attr(not(test), allow(unused_imports, dead_code))]

use std::path::{Path, PathBuf};

use microprotocol_testkit::{Entered, Env};
use serde_json::{json, Map, Value};

use super::*;

/// pytest's `microspace` fixture: an isolated microspace (here a whole testkit
/// Env) entered as the cwd, the config reloaded --- so the microspace root is
/// frozen into it. holds the global serial lock; the env vars the freeze pins
/// are restored on drop.
pub struct Micro {
    // field order is drop order: the cwd and env come back before the tempdir goes
    _entered: Entered,
    pub env: Env,
    pub root: PathBuf,
    saved: Vec<(&'static str, Option<String>)>,
}

impl Micro {
    pub fn dotdir(&self) -> PathBuf {
        self.root.join(".microspace")
    }

    /// reload the config from the files on disk
    pub fn reload(&self) -> Fallible<()> {
        reload()
    }
}

impl Drop for Micro {
    fn drop(&mut self) {
        for (k, v) in &self.saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }
}

/// a fresh testkit Env, given the python-path its tier 1 lacks (python-path
/// is mandatory): the testkit's stub Python, named in tier 2
pub fn test_env() -> Env {
    let env = Env::new();
    let local = env.xdg_config().join(microprotocol_util::APP_DIR).join("microspace.local.toml");
    let header = format!("format  = \"{}\"\nversion = {}\n", microprotocol_sandbox::config_tiers::MICROSPACE_FORMAT, microprotocol_sandbox::config_tiers::CONFIG_VERSION);
    std::fs::write(local, format!("{header}{}", python_tier(&env))).unwrap();
    // a delete moves the agent to the Bin, which a sandboxed test cannot write: a folder of its own stands in
    // (microharness-convos' `to_bin::BIN_FOR_TESTS`)
    std::env::set_var("MICA_TEST_BIN", env.root.join("Bin"));
    // the temp dir can sit inside a real macrospace (TMPDIR under a repo's tmp/), whose files would leak in
    // (its instructions, or a linked microspace.toml the test's own links don't declare): an empty macrospace of its own comes first
    if let Some(parent) = env.ms().parent() {
        let _ = std::fs::create_dir_all(parent.join(".macrospace"));
    }
    env
}

/// the python-path line test_env's tier 2 holds, for a test that writes a tier
/// file of its own
pub fn python_line(env: &Env) -> String {
    format!("python-path = \"{}\"\n", env.stub_python().display())
}

/// python_line as a [toolbox] table of its own
pub fn python_tier(env: &Env) -> String {
    format!("[toolbox]\n{}", python_line(env))
}

/// enter a fresh environment without loading its config (a test that writes
/// config files first, then reloads)
pub fn micro_unloaded() -> Micro {
    let env = test_env();
    let entered = env.enter();
    let saved = [microprotocol_util::MICROSPACE_ENV_VAR, microprotocol_util::MICROSPACE_DOTDIR_ENV_VAR, "MICA_TRANSFER_DIR"]
        .into_iter()
        .map(|k| (k, std::env::var(k).ok()))
        .collect();
    std::env::remove_var("MICA_TRANSFER_DIR");
    let root = env.ms();
    microprotocol_util::freeze_microspace(Some(&root.display().to_string()));
    Micro { _entered: entered, env, root, saved }
}

/// enter a fresh environment and load its (valid, default) config
pub fn micro() -> Micro {
    let m = micro_unloaded();
    reload().expect("the testkit's default config loads");
    m
}

/// the refusal message of a Fallible that must fail
pub fn fatal<T>(result: Fallible<T>) -> String {
    match result {
        Ok(_) => panic!("expected a refusal, got Ok"),
        Err(Fatal::Message(m)) => m,
        Err(Fatal::Code(c)) => panic!("expected a message, got exit code {c}"),
    }
}

/// a JSON object literal as a Map
pub fn obj(value: Value) -> Map<String, Value> {
    value.as_object().cloned().expect("an object")
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// a config file's text with the header every version 2 file starts with
/// (unless it has its own already)
pub fn headed(text: &str) -> String {
    if text.starts_with("format") {
        text.to_string()
    } else {
        format!("{}{text}", microprotocol_testkit::CONFIG_HEADER)
    }
}

/// write a config file, headed
pub fn write_tier(path: &Path, text: &str) {
    write(path, &headed(text));
}

/// `Env::write` for a config file: the text headed
pub trait TierWrite {
    fn write_tier(&self, rel: &str, text: &str);
}

impl TierWrite for Env {
    fn write_tier(&self, rel: &str, text: &str) {
        self.write(rel, &headed(text));
    }
}

pub fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

// --- parse_sandbox_rules (raw dicts in, dataclasses out) -------------------------

fn parse(raw: Value) -> Result<Vec<microprotocol_sandbox::policy::SandboxRule>, String> {
    microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "global", None)
}

fn parse_err(raw: Value) -> String {
    parse(raw).expect_err("expected a rule error")
}

fn rule(action: &str, op: &str) -> microprotocol_sandbox::policy::SandboxRule {
    microprotocol_sandbox::policy::SandboxRule::new(action, op)
}

#[test]
fn test_parse_rules_none_is_empty_chain() {
    assert_eq!(microprotocol_sandbox::policy::parse_sandbox_rules(None, "global", None).unwrap(), vec![]);
}

#[test]
fn test_parse_rules_valid_rules_round_trip() {
    let m = micro();
    let cwd = m.root.display().to_string();
    let raw = json!([
        {"action": "deny", "op": "files-write", "path": "$/.microspace/"},
        {"action": "allow", "op": "files-*", "path": "$/", "symlink": "ok"},
        {"action": "allow", "op": "files-read", "path": "$/opt/", "missing": "ok"},
        {"action": "allow", "op": "network", "host": "api.x.com", "port": "https"},
        {"action": "allow", "op": "network", "host": "*", "port": 80},
        {"action": "allow", "op": "network", "host": "*", "port": "*"},
        {"action": "deny", "op": "*"},
    ]);
    let mut symlink_ok = rule("allow", "files-*").with_path(&format!("{cwd}/"));
    symlink_ok.symlink = "ok".into();
    let mut missing_ok = rule("allow", "files-read").with_path(&format!("{cwd}/opt/"));
    missing_ok.missing = "ok".into();
    assert_eq!(parse(raw.clone()).unwrap(), vec![
        rule("deny", "files-write").with_path(&format!("{cwd}/.microspace/")),
        symlink_ok,
        missing_ok,
        rule("allow", "network").with_host("api.x.com", Some(443)),
        rule("allow", "network").with_host("*", Some(80)),
        rule("allow", "network").with_host("*", None),
        rule("deny", "*"),
    ]);
    assert!(parse(raw.clone()).unwrap().iter().all(|r| r.source == "global"));
    assert!(microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "microspace", None).unwrap().iter().all(|r| r.source == "microspace"));
    let policies: Vec<(String, String)> = parse(raw).unwrap().into_iter().map(|r| (r.symlink, r.missing)).collect();
    let expected: Vec<(String, String)> = [("warn", "warn"), ("ok", "warn"), ("warn", "ok"), ("warn", "warn"), ("warn", "warn"),
                                           ("warn", "warn"), ("warn", "warn")]
        .iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    assert_eq!(policies, expected);
}

#[test]
fn test_parse_rules_requires_host_and_port_on_network_rules() {
    assert!(parse_err(json!([{"action": "allow", "op": "network"}])).contains("require host"));
    assert!(parse_err(json!([{"action": "allow", "op": "network", "host": "*"}])).contains("require port"));
    assert!(parse_err(json!([{"action": "allow", "op": "network", "host": "*", "port": null}])).contains("require port"));
}

#[test]
fn test_parse_rules_rejects_bad_host_and_port() {
    for host in [json!(42), json!("https://x.com"), json!("*.*")] {
        assert!(parse_err(json!([{"action": "allow", "op": "network", "host": host}])).contains("host must be"));
    }
    for port in [json!("gopher"), json!(0), json!(true)] {
        assert!(parse_err(json!([{"action": "allow", "op": "network", "host": "*", "port": port}])).contains("port must be"));
    }
}

#[test]
fn test_parse_rules_accepts_uppercase_host_normalized() {
    let rules = parse(json!([{"action": "allow", "op": "network", "host": "Example.COM", "port": 443}])).unwrap();
    assert_eq!(rules[0].host.as_deref(), Some("example.com"));
}

#[test]
fn test_parse_rules_rejects_non_list() {
    assert!(parse_err(json!("nope")).contains("must be a list"));
}

#[test]
fn test_parse_rules_rejects_non_table_item() {
    assert!(parse_err(json!(["nope"])).contains("inline table"));
}

#[test]
fn test_parse_rules_rejects_unknown_key() {
    assert!(parse_err(json!([{"action": "allow", "op": "network", "path": null, "extra": 1}])).contains("unknown key"));
}

#[test]
fn test_parse_rules_rejects_bad_symlink_policy() {
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/x", "symlink": "maybe"}]))
        .contains("symlink must be ok | warn | critical"));
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/x", "symlink": true}])).contains("symlink must be"));
}

#[test]
fn test_parse_rules_rejects_bad_missing_policy() {
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/x", "missing": "maybe"}]))
        .contains("missing must be ok | warn | critical"));
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/x", "missing": 7}])).contains("missing must be"));
}

#[test]
fn test_parse_rules_rejects_bad_action() {
    assert!(parse_err(json!([{"action": "maybe", "op": "network"}])).contains("action"));
}

#[test]
fn test_parse_rules_rejects_unknown_op() {
    assert!(parse_err(json!([{"action": "allow", "op": "files"}])).contains("unknown op"));
}

#[test]
fn test_parse_rules_rejects_network_with_path() {
    assert!(parse_err(json!([{"action": "allow", "op": "network", "path": "/x"}])).contains("match by host"));
}

#[test]
fn test_parse_rules_rejects_host_on_files_ops_and_star() {
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/x", "host": "x.com"}]))
        .contains("take path, not host or port"));
    assert!(parse_err(json!([{"action": "deny", "op": "*", "host": "*"}])).contains("takes no path, host, port or policy"));
}

#[test]
fn test_parse_rules_rejects_symlink_on_network_and_star() {
    assert!(parse_err(json!([{"action": "allow", "op": "network", "host": "*", "port": "*", "symlink": "ok"}]))
        .contains("network rules take no path"));
    assert!(parse_err(json!([{"action": "deny", "op": "*", "symlink": "warn"}])).contains("takes no path, host, port or policy"));
}

#[test]
fn test_parse_rules_rejects_missing_on_network_and_star() {
    assert!(parse_err(json!([{"action": "allow", "op": "network", "host": "*", "port": "*", "missing": "ok"}]))
        .contains("network rules take no path"));
    assert!(parse_err(json!([{"action": "deny", "op": "*", "missing": "warn"}])).contains("takes no path, host, port or policy"));
}

#[test]
fn test_parse_rules_rejects_star_with_path() {
    assert!(parse_err(json!([{"action": "allow", "op": "*", "path": "/x"}])).contains("takes no path"));
}

#[test]
fn test_parse_rules_rejects_files_op_without_path() {
    assert!(parse_err(json!([{"action": "allow", "op": "files-read"}])).contains("require path"));
}

#[test]
fn test_parse_rules_rejects_retired_brace_placeholder() {
    let _m = micro();
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "{HOME}/x"}])).contains("does not start a valid path"));
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "${NOPE}/x"}])).contains("${NOPE} is not defined"));
}

#[test]
fn test_parse_rules_rejects_seatbelt_metacharacters_in_path() {
    let _m = micro();
    let evil = "/tmp/x\" ) (allow network*) (\"";
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": evil}])).contains("seatbelt metacharacters"));
    assert!(parse_err(json!([{"action": "allow", "op": "files-read", "path": "/tmp/x\ny"}])).contains("seatbelt metacharacters"));
}

#[test]
fn test_parse_rules_rejects_metacharacters_after_env_expansion() {
    let _m = micro();
    let env = std::collections::BTreeMap::from([(
        "EVIL_PATH".to_string(), "x\" ) (allow process-exec (literal \"/usr/bin/sudo\")) (dr".to_string())]);
    let raw = json!([{"action": "allow", "op": "files-read", "path": "/tmp/${EVIL_PATH}"}]);
    assert!(microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "global", Some(&env)).unwrap_err().contains("seatbelt metacharacters"));
}

#[test]
fn test_parse_rules_accepts_quiet_paths() {
    let _m = micro();
    let rules = parse(json!([{"action": "allow", "op": "files-read", "path": "/tmp/space dir/x"}])).unwrap();
    assert_eq!(rules[0].path.as_deref(), Some("/tmp/space dir/x"));
}

#[test]
fn test_doubled_brace_placeholder_is_a_syntax_error() {
    let _m = micro();
    assert!(parse_err(json!([{"action": "allow", "op": "files-write", "path": "{{MICROSPACE}}/"}])).contains("does not start a valid path"));
}

#[test]
fn test_undefined_env_name_in_microspace_rule_names_the_file() {
    let m = micro();
    let raw = json!([{"action": "allow", "op": "files-read", "path": format!("{}/tmp/${{NOPE_DIR}}", m.root.display())}]);
    let e = microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "microspace", Some(&Default::default())).unwrap_err();
    assert!(e.contains("in the microspace's .microspace/config.toml"), "{e}");
}

#[test]
fn test_rule_paths_see_the_toolbox_env() {
    let _m = micro();
    let env = std::collections::BTreeMap::from([("TMPDIR".to_string(), "/w/tmp".to_string())]);
    let raw = json!([{"action": "allow", "op": "files-read", "path": "${TMPDIR}/x"}]);
    assert_eq!(microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "global", Some(&env)).unwrap()[0].path.as_deref(), Some("/w/tmp/x"));
}

#[test]
fn test_rule_path_undefined_env_name_is_fatal() {
    let _m = micro();
    let raw = json!([{"action": "allow", "op": "files-read", "path": "${NOPE}/x"}]);
    assert!(microprotocol_sandbox::policy::parse_sandbox_rules(Some(&raw), "global", Some(&Default::default())).unwrap_err().contains("${NOPE} is not defined"));
}

// --- a tier's tables -----------------------------------------------------------------

#[test]
fn test_global_config_rejects_unknown_tables() {
    let m = micro_unloaded();
    m.env.write_global_config(&format!("{}[toolbowx]\nshell-path = \"/bin/bash\"\n", m.env.default_global_config()));
    let msg = fatal(m.reload());
    assert!(msg.contains("only format, version and the [toolbox], [inference], [agent], [usage], [tools], [harness], [mail], [microscope], [level] and [mcp] tables (found: toolbowx (did you mean `toolbox`?))"), "{msg}");
    assert!(msg.contains("microspace.toml"));
}

#[test]
fn test_every_tier_may_hold_the_three_tables() {
    // the microspace tiers too, now: no trust boundary (docs/config-tiers-design.md)
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[agent.context]\nkeep-recent-messages = 3\n[inference]\n[toolbox]\n");
    m.reload().unwrap();
    assert_eq!(cfg().conversation.keep_recent, 3);
}

#[test]
fn global_config_unknown_tables_refuse_the_whole_load() {
    // the same check, through the real startup path: sorted, comma-joined
    let m = micro_unloaded();
    m.env.write_global_config(&format!("{}[zeta]\nx = 1\n[alpha]\ny = 2\n", m.env.default_global_config()));
    let msg = fatal(m.reload());
    assert!(msg.ends_with("may contain only format, version and the [toolbox], [inference], [agent], [usage], [tools], [harness], [mail], [microscope], [level] and [mcp] tables (found: alpha, zeta)"), "{msg}");
}

// --- load_toml --------------------------------------------------------------------

#[test]
fn test_load_toml_missing_file_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_toml(&dir.path().join("nope.toml")).unwrap().is_empty());
}

#[test]
fn test_load_toml_unreadable_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("d.toml")).unwrap(); // a directory: the read fails
    assert!(load_toml(&dir.path().join("d.toml")).unwrap().is_empty());
}

#[test]
fn test_load_toml_malformed_is_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.toml");
    std::fs::write(&path, "this is not valid toml [").unwrap();
    let m = fatal(load_toml(&path));
    assert!(m.starts_with(&format!("error: {} is not valid TOML: ", path.display())), "{m}");
}

#[test]
fn test_load_toml_valid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("c.toml");
    std::fs::write(&path, "[toolbox]\nrules = []\n").unwrap();
    assert_eq!(Value::Object(load_toml(&path).unwrap()), json!({"toolbox": {"rules": []}}));
}

#[test]
fn test_web_search_key_from_credentials() {
    let m = micro_unloaded();
    m.env.write("xdg/fx-agents/secrets/credentials.toml",
                "[web-search]\napi-key = \"exa-key-123\"\n[inference.providers.fake]\napi-key = \"sk-fake\"\n\
                 [zero]\napi-key = 0\n[number]\napi-key = 42\n[empty]\napi-key = \"\"\n[nokey]\nx = 1\n[flat]\n");
    m.reload().unwrap();
    assert_eq!(credential("web-search").as_deref(), Some("exa-key-123"));
    assert_eq!(credential("nope"), None); // missing section, not a crash
    assert_eq!(credential("inference.providers.fake").as_deref(), Some("sk-fake")); // dotted sections nest
    assert_eq!(credential("inference.providers.ghost"), None);
    // a falsy key (0, "", [], {}) is no key
    assert_eq!(credential("zero"), None);
    assert_eq!(credential("empty"), None);
    assert_eq!(credential("number").as_deref(), Some("42"));
    assert_eq!(credential("nokey"), None);
    assert_eq!(credential("web-search.api-key"), None); // a string node has no api-key
}

// --- the frozen microspace ------------------------------------------------------------

#[test]
fn test_resolve_rule_path_semi_and_real_pair() {
    let m = micro();
    std::fs::create_dir(m.root.join("real")).unwrap();
    symlink(&m.root.join("real"), &m.root.join("link"));
    let (semi, resolved) = microprotocol_sandbox::policy::resolve_rule_path("link/{MICROSPACE_NAME_NOPE}");
    assert_eq!(semi, m.root.join("link/{MICROSPACE_NAME_NOPE}").display().to_string());
    assert_eq!(resolved, m.root.join("real/{MICROSPACE_NAME_NOPE}").display().to_string());
}

#[test]
fn test_resolve_rule_path_expands_tilde_and_microspace() {
    let m = micro();
    let (semi, resolved) = microprotocol_sandbox::policy::resolve_rule_path(&format!("{}/sub/../f.txt", m.root.display()));
    assert_eq!(semi, m.root.join("f.txt").display().to_string());
    assert_eq!(resolved, semi);
}

#[test]
fn test_microspace_frozen_once_cwd_reads_have_no_effect_after() {
    let m = micro();
    let other = m.root.join("other");
    std::fs::create_dir(&other).unwrap();
    std::env::set_current_dir(&other).unwrap(); // a later cwd change (restored by the guard) ...
    let ms = m.root.display().to_string();
    assert_eq!(microprotocol_sandbox::policy::expand_placeholders(&format!("{ms}/tmp"), &Default::default()).unwrap(), format!("{ms}/tmp"));
    assert_eq!(microprotocol_sandbox::policy::resolve_rule_path(&format!("{ms}/f.txt")).0, format!("{ms}/f.txt"));
    assert_eq!(microprotocol_util::microspace_dotdir(), m.dotdir()); // ... rebinds nothing
    assert_eq!(cfg().microspace, ms);
}

/// the frozen microspace's variables, as a child's environment gets them (since mitp 7.8.0 they are no longer set in this
/// process's own environment)
fn pinned(name: &str) -> String {
    microprotocol_util::microspace_env_pairs().into_iter().find(|(n, _)| *n == name).map(|(_, v)| v).unwrap_or_default()
}

#[test]
fn test_microspace_env_var_is_pinned_for_children() {
    let m = micro();
    assert_eq!(pinned(microprotocol_util::MICROSPACE_ENV_VAR), m.root.display().to_string());
    assert_eq!(microprotocol_sandbox::policy::expand_placeholders("$/tmp", &Default::default()).unwrap(), format!("{}/tmp", m.root.display()));
}

#[test]
fn test_microspace_dotdir_env_var_is_pinned_at_import() {
    let _m = micro();
    assert!(pinned("MICA_MICROSPACE_DOTDIR").ends_with(".microspace"));
    assert_eq!(microprotocol_util::MICROSPACE_DOTDIR_ENV_VAR, "MICA_MICROSPACE_DOTDIR");
}

#[test]
fn test_microspace_dotdir_pin_survives_a_re_freeze() {
    let m = micro();
    assert_eq!(pinned("MICA_MICROSPACE_DOTDIR"), m.dotdir().display().to_string());
    // a re-freeze elsewhere re-pins it: there, a plain folder, to its anonymous state dir
    let elsewhere = m.root.join("tmp").display().to_string();
    microprotocol_util::freeze_microspace(Some(&elsewhere));
    assert_eq!(pinned("MICA_MICROSPACE_DOTDIR"), microprotocol_util::anonymous_state_dir(&elsewhere).display().to_string());
}

#[test]
fn test_config_reexports_the_dotdir_env_var() {
    assert_eq!(microprotocol_util::MICROSPACE_DOTDIR_ENV_VAR, "MICA_MICROSPACE_DOTDIR");
}

// --- expand_placeholders / expand_text_value ----------------------------------------

fn env_of(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn test_expand_placeholders_interpolates_microspace() {
    let m = micro();
    let ms = m.root.display().to_string();
    let var = microprotocol_util::MICROSPACE_ENV_VAR;
    let ok = |t: &str| microprotocol_sandbox::policy::expand_placeholders(t, &Default::default()).unwrap();
    assert_eq!(ok("$/"), format!("{ms}/"));
    assert_eq!(ok("$/tmp/uv-cache"), format!("{ms}/tmp/uv-cache"));
    assert_eq!(ok("$(microspace-config)/"), format!("{ms}/.microspace/"));
    assert_eq!(ok("$(microspace-config)/transfer/x"), format!("{ms}/.microspace/transfer/x"));
    assert_eq!(microprotocol_sandbox::policy::expand_placeholders(&format!("${{{var}}}"), &env_of(&[(var, &ms)])).unwrap(), ms);
    assert_eq!(microprotocol_sandbox::policy::expand_placeholders(&format!("${{{var}}}/tmp"), &env_of(&[(var, &ms)])).unwrap(), format!("{ms}/tmp"));
    assert_eq!(ok("/usr/bin"), "/usr/bin");
    assert_eq!(ok("//etc/"), "//etc/");
    assert_eq!(ok("a//b"), "a//b");
    assert_eq!(ok("plain"), "plain");
}

#[test]
fn test_expand_placeholders_segments_are_pure() {
    let m = micro();
    let env = env_of(&[("A", "/a"), ("B", "/b")]);
    let ok = |t: &str| microprotocol_sandbox::policy::expand_placeholders(t, &env).unwrap();
    assert_eq!(ok("${A}${B}"), "/a/b");
    assert_eq!(ok("${A}//${B}/"), "/a///b/");
    assert_eq!(ok("/${A}/x"), "//a/x");
    assert_eq!(ok("$/${A}"), format!("{}//a", m.root.display()));
    assert_eq!(ok("${A}/"), "/a/");
    for bad in ["a${A}b", "${A}b", "a${A}"] {
        match microprotocol_sandbox::policy::expand_placeholders(bad, &env) {
            Err(microprotocol_util::roots::PlaceholderError::Syntax(e)) => assert!(e.contains("all-literal or all"), "{bad}: {e}"),
            other => panic!("{bad}: {other:?}"),
        }
    }
}

#[test]
fn test_expand_placeholders_rejects_stray_dollars_and_braces() {
    let _m = micro();
    for bad in ["a$/b", "a$$/b", "$x", "$", "${NOPE", "${}", "${A/B}", "{}", "a{b}c", "dir{x}"] {
        assert!(matches!(microprotocol_sandbox::policy::expand_placeholders(bad, &Default::default()), Err(microprotocol_util::roots::PlaceholderError::Syntax(_))), "{bad}");
    }
}

#[test]
fn test_expand_placeholders_undefined_names() {
    let _m = micro();
    match microprotocol_sandbox::policy::expand_placeholders("${NOPE}", &Default::default()) {
        Err(microprotocol_util::roots::PlaceholderError::Undefined(e)) => assert!(e.contains("not defined")),
        other => panic!("{other:?}"),
    }
    assert!(matches!(microprotocol_sandbox::policy::expand_placeholders("${my-var}", &Default::default()), Err(microprotocol_util::roots::PlaceholderError::Undefined(_))));
}

#[test]
fn test_expand_text_value_mixes_literals_and_refs() {
    let ok = |t: &str, env: &[(&str, &str)]| microprotocol_sandbox::policy::expand_text_value(t, &env_of(env)).unwrap();
    assert_eq!(ok("-o cache_dir=${C}", &[("C", "/tmp/pc")]), "-o cache_dir=/tmp/pc");
    assert_eq!(ok("prefix ${C} suffix", &[("C", "/tmp/pc")]), "prefix /tmp/pc suffix");
    assert_eq!(ok("a//b", &[]), "a//b");
    assert_eq!(ok("", &[]), "");
    assert_eq!(ok("${D}", &[("D", "$/ {x} $$")]), "$/ {x} $$");
    assert_eq!(ok("${D}/tail", &[("D", "$/x")]), "$/x/tail");
    for bad in ["PS1=$ ", "a{b}", "${NOPE", "${}"] {
        assert!(matches!(microprotocol_sandbox::policy::expand_text_value(bad, &Default::default()), Err(microprotocol_util::roots::PlaceholderError::Syntax(_))), "{bad}");
    }
    assert!(matches!(microprotocol_sandbox::policy::expand_text_value("${NOPE}", &Default::default()), Err(microprotocol_util::roots::PlaceholderError::Undefined(_))));
}

// --- the frozen result -------------------------------------------------------------------

#[test]
fn test_sandbox_rules_loaded_from_user_config() {
    let _m = micro();
    let rules = &cfg().toolbox.rules;
    assert!(!rules.is_empty());
    assert!(rules.iter().all(|r| r.action == "allow" || r.action == "deny"));
}

#[test]
fn test_sandbox_env_loaded_from_user_config() {
    let m = micro();
    let tmpdir = crate::config::toolbox::env_get(&cfg().toolbox.env, "TMPDIR").unwrap();
    assert_eq!(tmpdir.value, format!("{}/tmp/", m.root.display()));
}

#[test]
fn test_shell_configured_and_executable_in_this_environment() {
    let _m = micro();
    let shell = &cfg().toolbox.shell;
    assert!(shell.starts_with('/') && Path::new(shell).is_file());
}

#[test]
fn test_transfer_dir_defaults_to_the_documented_microspace_path() {
    let m = micro();
    assert_eq!(cfg().toolbox.transfer_dir, m.dotdir().join("transfer"));
}

#[test]
fn test_transfer_dir_explicit_row_wins_over_the_default() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml",
                "[toolbox.env]\nMICA_TRANSFER_DIR = { path = \"$(microspace-config)/transfer/\" }\n[inference]\nallowed-providers = \"all\"\n");
    std::env::set_var("MICA_TRANSFER_DIR", "/somewhere/else"); // a lying inherited value (restored by the fixture)
    m.reload().unwrap();
    assert_eq!(cfg().toolbox.transfer_dir, m.dotdir().join("transfer"));
    // and a row pointing elsewhere is followed verbatim
    m.env.write_tier("ms/.microspace/config.toml",
                "[toolbox.env]\nMICA_TRANSFER_DIR = { path = \"$/tmp/xfer\" }\n[inference]\nallowed-providers = \"all\"\n");
    m.reload().unwrap();
    assert_eq!(cfg().toolbox.transfer_dir, m.root.join("tmp/xfer"));
}

/// a link planted at the transfer dir, or below the root on the way to it, is not resolved at load: the
/// anchor is the realpath of a root agents cannot write, and the rest is kept as written
#[test]
fn test_transfer_dir_is_not_resolved_through_a_planted_link() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml",
                "[toolbox.env]\nMICA_TRANSFER_DIR = { path = \"$/tmp/xfer\" }\n[inference]\nallowed-providers = \"all\"\n");
    let docs = m.root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    let _ = std::fs::remove_dir_all(m.root.join("tmp"));
    std::os::unix::fs::symlink(&docs, m.root.join("tmp")).unwrap();
    m.reload().unwrap();
    let toolbox = &cfg().toolbox;
    assert_eq!(toolbox.transfer_dir, m.root.join("tmp/xfer"));
    assert_eq!(toolbox.transfer_anchor, std::fs::canonicalize(&m.root).unwrap());
    // and the default, planted as a link to a folder
    m.env.write_tier("ms/.microspace/config.toml", "[inference]\nallowed-providers = \"all\"\n");
    let _ = std::fs::remove_dir_all(m.dotdir().join("transfer"));
    std::os::unix::fs::symlink(&docs, m.dotdir().join("transfer")).unwrap();
    m.reload().unwrap();
    let toolbox = &cfg().toolbox;
    assert_eq!(toolbox.transfer_dir, m.dotdir().join("transfer"));
    assert_eq!(toolbox.transfer_anchor, std::fs::canonicalize(m.dotdir()).unwrap());
    assert!(!toolbox.transfer_outside);
    // a folder outside the microspace is anchored at its parent, and said to be outside
    let outside = m.root.parent().unwrap().join("xfer-outside");
    m.env.write_tier("ms/.microspace/config.toml",
                &format!("[toolbox.env]\nMICA_TRANSFER_DIR = {{ path = \"{}\" }}\n[inference]\nallowed-providers = \"all\"\n", outside.display()));
    m.reload().unwrap();
    let toolbox = &cfg().toolbox;
    assert!(toolbox.transfer_outside);
    assert_eq!(toolbox.transfer_dir, std::fs::canonicalize(m.root.parent().unwrap()).unwrap().join("xfer-outside"));
}

#[test]
fn test_trusted_script_writable_warning_matches_shipped_config() {
    // a config that denies the microspace dotdir ahead of its broad write grant
    // exposes no curated-script dir
    let m = micro_unloaded();
    let config = m.env.default_global_config().replace(
        "rules = [\n",
        "rules = [\n  { action = \"deny\", op = \"files-write\", path = \"$(microspace-config)/\" },\n");
    m.env.write_global_config(&config);
    m.reload().unwrap();
    assert!(cfg().warnings.trusted_script_writable.is_empty());
    // the testkit's own default (no deny) does expose it
    m.env.write_global_config(&m.env.default_global_config());
    m.reload().unwrap();
    assert!(cfg().warnings.trusted_script_writable.iter().any(|(d, s, t)| d == &m.dotdir().join("safe-scripts")
                                                                    && s == "microspace" && t == "safe"));
}

// --- the loader itself ------------------------------------------------------------------

#[test]
fn load_is_once_reload_rebuilds() {
    let m = micro();
    assert!(is_loaded());
    let before = cfg() as *const Config;
    load().unwrap(); // already loaded: a no-op
    assert!(std::ptr::eq(before, cfg()));
    m.reload().unwrap();
    assert!(!std::ptr::eq(before, cfg()));
    let c = cfg();
    assert_eq!(c.microspace_dotdir, m.dotdir());
    assert_eq!(c.agents_dir, m.dotdir().join("agents"));
    assert_eq!(c.microspace_config_file, m.dotdir().join("config.toml"));
    assert_eq!(c.microspace_local_config_file, m.dotdir().join("config.local.toml"));
    assert_eq!(c.system_prompt, SYSTEM_PROMPT_ASSET);
    assert_eq!(c.builtins, builtins_asset());
    assert!(c.settings.contains_key("inference"));
    // [toolbox] rules and env aren't settings: they come from the tiers' chain
    assert!(c.settings["toolbox"].get("rules").is_none() && c.settings["toolbox"].get("env").is_none());
    assert_eq!(config_dir(), m.env.xdg_config().join("fx-agents"));
    assert_eq!(state_dir(), m.env.state_dir());
    assert_eq!(global_config_file(), config_dir().join("microspace.toml"));
    assert_eq!(credentials_file(), config_dir().join("secrets/credentials.toml"));
    assert_eq!(environ().get("HOME").map(PathBuf::from), Some(m.env.home()));
}

#[test]
fn builtins_asset_names_every_tool() {
    let tools = builtins_asset();
    assert!(!tools.is_empty());
    assert!(tools.iter().all(|t| t["function"]["name"].as_str().is_some_and(|n| !n.is_empty())));
}

#[test]
fn fatal_displays_its_message_or_code() {
    assert_eq!(Fatal::from("boom".to_string()), Fatal::Message("boom".into()));
    assert_eq!(Fatal::Message("boom".into()).to_string(), "boom");
    assert_eq!(Fatal::Code(2).to_string(), "2");
}

#[test]
fn malformed_credentials_and_global_files_are_fatal() {
    let m = micro_unloaded();
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "[x\n");
    assert!(fatal(m.reload()).contains("credentials.toml is not valid TOML"));
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "");
    m.env.write_global_config("[inference\n");
    assert!(fatal(m.reload()).contains("microspace.toml is not valid TOML"));
}
