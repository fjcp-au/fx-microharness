//! `--safe-mode`: each broken part left out and replaced, each provider
//! fallback, and the sandbox defaults holding --- plus the error texts a
//! normal launch gives for the same breakage.
#![cfg_attr(not(test), allow(unused_imports, dead_code))]


use super::*;
use crate::config::tests::TierWrite;
use crate::config::tests::{fatal, micro_unloaded, Micro};
use crate::config::{cfg, inference};

/// arms safe mode (and the claude core's presence) for one test; disarms on drop
pub struct Armed;

impl Armed {
    pub fn new(args: SafeArgs, claude: bool) -> Armed {
        set(Some(args));
        set_claude_installed(Some(claude));
        Armed
    }
}

impl Drop for Armed {
    fn drop(&mut self) {
        set(None);
        set_claude_installed(None);
    }
}

/// the testkit's global config with `from` replaced by `to`
pub fn global_with(m: &Micro, from: &str, to: &str) {
    let text = m.env.default_global_config();
    assert!(text.contains(from), "the fixture has no {from:?}");
    m.env.write_global_config(&text.replacen(from, to, 1));
}

pub fn safe() -> &'static SafeMode {
    cfg().safe_mode.as_ref().expect("a safe-mode config")
}

fn has_rule(rules: &[microprotocol_sandbox::policy::SandboxRule], action: &str, op: &str, host: Option<&str>, path: Option<&str>) -> bool {
    rules.iter().any(|r| r.action == action && r.op == op && r.host.as_deref() == host
                         && path.is_none_or(|p| r.path.as_deref() == Some(p)))
}

// --- a normal launch: the errors, located, with the way out ---------------------------

#[test]
fn a_toml_syntax_error_names_line_column_and_fix() {
    let m = micro_unloaded();
    global_with(&m, "model    = \"fake-model\"", "model    = [\"a\" \"b\"]");
    let msg = fatal(m.reload());
    assert!(msg.starts_with(&format!("error: {} is not valid TOML: line 8, column ", config::global_config_file().display())), "{msg}");
    assert!(msg.contains("expected"), "{msg}");
    assert!(msg.contains("\n  8 | model    = [\"a\" \"b\"]\n"), "{msg}");
    assert!(msg.ends_with('^'), "{msg}");
}

#[test]
fn a_credentials_syntax_error_is_located_but_never_quoted() {
    let m = micro_unloaded();
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"sk-secret\n");
    let msg = fatal(m.reload());
    assert!(msg.contains("is not valid TOML: line 2, column"), "{msg}");
    assert!(!msg.contains("sk-secret"), "{msg}");
}

#[test]
fn a_bad_value_names_the_file_and_line() {
    let m = micro_unloaded();
    global_with(&m, "protocol = \"openai-chat-completions\"", "protocol = \"openai-chat\"");
    let msg = fatal(m.reload());
    assert!(msg.starts_with("error: [inference.providers.fake] protocol must be openai-chat-completions | anthropic-messages"), "{msg}");
    assert!(msg.ends_with(&format!("at {} line 6", config::global_config_file().display())), "{msg}");
}

#[test]
fn an_unknown_provider_suggests_the_nearest() {
    let m = micro_unloaded();
    global_with(&m, "provider = \"fake\"", "provider = \"fak\"");
    let msg = fatal(m.reload());
    assert!(msg.contains("(did you mean `fake`?)"), "{msg}");
}

#[test]
fn an_unknown_provider_key_suggests_the_nearest() {
    let m = micro_unloaded();
    global_with(&m, "model    = \"fake-model\"", "model    = \"fake-model\"\napi-ulr = \"x\"");
    let msg = fatal(m.reload());
    assert!(msg.contains("api-ulr (did you mean `api-url`?)"), "{msg}");
}

#[test]
fn an_unknown_table_suggests_the_nearest() {
    let m = micro_unloaded();
    m.env.write_global_config(&format!("{}[toolbx]\nx = 1\n", m.env.default_global_config()));
    let msg = fatal(m.reload());
    assert!(msg.contains("(found: toolbx (did you mean `toolbox`?))"), "{msg}");
}

#[test]
fn a_bad_sandbox_rule_names_the_rule() {
    let m = micro_unloaded();
    global_with(&m, "op = \"files-write\"", "op = \"files-writ\"");
    let msg = fatal(m.reload());
    assert!(msg.contains("unknown op 'files-writ'"), "{msg}");
}

#[test]
fn the_hint_says_how_to_start_in_safe_mode() {
    let Fatal::Message(m) = hint(Fatal::Message("error: broken".into())) else { panic!("a message") };
    assert!(m.starts_with("error: broken\n\nto start anyway"), "{m}");
    assert!(m.contains(&format!("{UI_BIN} --safe-mode")) && m.contains("--provider-url URL --model MODEL"), "{m}");
    assert_eq!(hint(Fatal::Code(2)), Fatal::Code(2));
}

// --- safe mode: what is left out, what stands in ---------------------------------

#[test]
fn a_sound_config_in_safe_mode_loads_whole() {
    let m = micro_unloaded();
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    assert_eq!(safe(), &SafeMode { problems: vec![], provider: Provider::Configured, default_toolbox: false });
    assert!(cfg().conversation.prompt_template.ends_with("[SAFE MODE] "));
    assert!(cfg().conversation.tab_title_template.starts_with("[SAFE MODE] "));
    assert!(announcement(safe())[0].contains("no config problems found"));
}

#[test]
fn a_normal_launch_has_no_safe_mode_record() {
    let m = micro_unloaded();
    m.reload().unwrap();
    assert!(cfg().safe_mode.is_none());
    assert!(!cfg().conversation.prompt_template.contains(TAG));
}

#[test]
fn an_unparsable_global_is_skipped_whole() {
    let m = micro_unloaded();
    m.env.write_global_config("[inference\nprovider = \"fake\"\n");
    let _armed = Armed::new(SafeArgs::default(), true);
    m.reload().unwrap();
    let s = safe();
    assert!(s.problems[0].contains("is not valid TOML: line 1"), "{:?}", s.problems);
    // nothing of the file is left: the binary's copy of tier 1 stands in, its pick with it
    assert_eq!(cfg().defaults, crate::config::tiers::Defaults::Replaced);
    assert!(!inference::provider_names().contains(&"fake".to_string()));
    assert!(cfg().inference.allowed.is_none());
}

#[test]
fn a_broken_tier_is_left_out_whole_and_the_rest_kept() {
    // the file is the unit: tier 2's unknown table drops all of tier 2
    let m = micro_unloaded();
    m.env.write_tier("xdg/fx-agents/microspace.local.toml", "[toolbx]\nx = 1\n[conversation.context]\nkeep-recent-messages = 3\n");
    // python-path from tier 4: tier 2, which test_env gives it in, is the one left out
    m.env.write_tier("ms/.microspace/config.local.toml", &crate::config::tests::python_tier(&m.env));
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    let s = safe();
    assert_eq!(s.problems.len(), 1, "{:?}", s.problems);
    assert!(s.problems[0].contains("microspace.local.toml may contain only") && s.problems[0].contains("did you mean `toolbox`"));
    assert_eq!((&s.provider, s.default_toolbox), (&Provider::Configured, false));
    assert!(!cfg().settings.contains_key("toolbx"));
    assert_eq!(cfg().conversation.keep_recent, 10); // tier 2's setting went with it
}

#[test]
fn a_python_path_naming_a_missing_file_starts_the_session_without_one_and_says_why() {
    let m = micro_unloaded();
    std::fs::write(microprotocol_sandbox::config_tiers::global_local_config_file(),
                   "format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\npython-path = \"/no/such/dir/python3\"\n").unwrap();
    m.reload().unwrap();
    assert_eq!(cfg().toolbox.python, None);
    let problem = cfg().toolbox.python_problem.clone().unwrap();
    assert!(problem.contains("python-path") && problem.contains("/no/such/dir/python3")
            && problem.contains("uv python find --managed-python"), "{problem}");
}

#[test]
fn a_python_path_naming_a_real_python_is_kept_with_no_problem() {
    let m = micro_unloaded();
    m.reload().unwrap(); // test_env's python-path
    assert!(cfg().toolbox.python.is_some());
    assert_eq!(cfg().toolbox.python_problem, None);
}

#[test]
fn a_broken_tier_1_gives_way_to_the_shipped_defaults() {
    let m = micro_unloaded();
    m.env.write_global_config(&format!("{}[toolbx]\nx = 1\n", m.env.default_global_config()));
    let _armed = Armed::new(SafeArgs::default(), true);
    m.reload().unwrap();
    let s = safe();
    assert!(s.problems[0].contains("did you mean `toolbox`"), "{:?}", s.problems);
    assert_eq!(cfg().defaults, crate::config::tiers::Defaults::Replaced);
    // the shipped defaults' sandbox, prompt and provider pick stand in
    assert!(!cfg().toolbox.rules.is_empty());
    assert!(!cfg().conversation.prompt_template.is_empty());
}

#[test]
fn a_broken_provider_falls_back_on_the_first_that_works() {
    let m = micro_unloaded();
    global_with(&m, "protocol = \"openai-chat-completions\"", "protocol = \"openai-chat\"");
    let _armed = Armed::new(SafeArgs::default(), true);
    m.reload().unwrap();
    let s = safe();
    assert_eq!(s.provider, Provider::Fallback("fake-anthropic".into()));
    assert!(s.problems[0].contains("[inference.providers.fake] protocol must be"), "{:?}", s.problems);
    assert_eq!(inference::provider().name, "fake-anthropic");
    assert!(!s.default_toolbox);
    // the fallback's host is among the ones the cores' proxy listener reaches (no [toolbox] rule is added for it)
    assert!(inference::provider_api_urls().contains(&inference::provider().api_url), "{:?}", inference::provider_api_urls());
    assert!(cfg().toolbox.harness_rules.is_empty());
    assert!(announcement(s).iter().any(|l| l.contains("provider: 'fake-anthropic'")));
}

#[test]
fn a_provider_without_a_key_is_passed_over() {
    let m = micro_unloaded();
    global_with(&m, "protocol = \"openai-chat-completions\"", "protocol = \"openai-chat\"");
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "[inference.providers.fake]\napi-key = \"sk-fake\"\n");
    let _armed = Armed::new(SafeArgs::default(), true);
    m.reload().unwrap();
    assert_eq!(safe().provider, Provider::Claude);
}

#[test]
fn the_provider_url_comes_first_when_given() {
    let m = micro_unloaded();
    global_with(&m, "provider = \"fake\"", "provider = \"nope\"");
    let url = "http://localhost:11434/v1/chat/completions";
    let _armed = Armed::new(SafeArgs { provider_url: Some(url.into()), model: Some("qwen3".into()) }, true);
    m.reload().unwrap();
    let s = safe();
    assert_eq!(s.provider, Provider::Url(url.into()));
    let p = inference::provider();
    assert_eq!((p.name.as_str(), p.api_url.as_str(), p.model.as_str()), (URL_PROVIDER, url, "qwen3"));
    assert!(p.api_key.is_some());
    // its host is among the ones the cores' proxy listener reaches (no [toolbox] rule is added for it)
    assert!(inference::provider_api_urls().contains(&url.to_string()), "{:?}", inference::provider_api_urls());
    assert!(cfg().toolbox.rules.iter().all(|r| r.host.as_deref() != Some("localhost")));
}

#[test]
fn the_provider_url_s_key_comes_from_the_credential_first() {
    let m = micro_unloaded();
    global_with(&m, "provider = \"fake\"", "provider = \"nope\"");
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "[safe-mode]\napi-key = \"sk-safe\"\n");
    let url = "http://localhost:11434/v1/chat/completions";
    let _armed = Armed::new(SafeArgs { provider_url: Some(url.into()), model: Some("qwen3".into()) }, true);
    m.reload().unwrap();
    assert_eq!(inference::provider().api_key.as_deref(), Some("sk-safe"));
}

#[test]
fn the_provider_url_s_key_falls_back_on_the_variable_and_then_a_placeholder() {
    let creds = json!({"safe-mode": {"api-key": "sk-cred"}});
    assert_eq!(url_key(&creds, Some("sk-var".into())), "sk-cred");
    // an unparsable credentials.toml is read as empty: the variable is the way in
    assert_eq!(url_key(&json!({}), Some("sk-var".into())), "sk-var");
    assert_eq!(url_key(&json!({"safe-mode": {"api-key": ""}}), Some("sk-var".into())), "sk-var");
    assert_eq!(url_key(&json!({}), Some(String::new())), "none");
    assert_eq!(url_key(&json!({}), None), "none");
}

#[test]
fn safe_mode_reads_an_unparsable_credentials_file_as_empty_for_the_provider_url() {
    let m = micro_unloaded();
    global_with(&m, "provider = \"fake\"", "provider = \"nope\"");
    m.env.write("xdg/fx-agents/secrets/credentials.toml", "[safe-mode]\napi-key = \"sk-broken\n");
    let url = "http://localhost:11434/v1/chat/completions";
    let _armed = Armed::new(SafeArgs { provider_url: Some(url.into()), model: Some("qwen3".into()) }, true);
    m.reload().unwrap();
    assert!(safe().problems.iter().any(|p| p.contains("is not valid TOML")), "{:?}", safe().problems);
    assert_eq!(safe().provider, Provider::Url(url.into()));
    assert_ne!(inference::provider().api_key.as_deref(), Some("sk-broken"));
}

#[test]
fn a_bad_provider_url_is_refused() {
    let m = micro_unloaded();
    global_with(&m, "provider = \"fake\"", "provider = \"nope\"");
    let _armed = Armed::new(SafeArgs { provider_url: Some(String::new()), model: Some("m".into()) }, true);
    let msg = fatal(m.reload());
    assert!(msg.starts_with("error: --provider-url  --model m: "), "{msg}");
}

#[test]
fn no_provider_and_no_claude_core_says_what_to_give() {
    let m = micro_unloaded();
    m.env.write_global_config(&m.env.default_global_config().replace("protocol = \"", "protocol = \"x-"));
    let _armed = Armed::new(SafeArgs::default(), false);
    let msg = fatal(m.reload());
    assert!(msg.contains("protocol must be"), "{msg}");
    assert!(msg.contains("found no provider that works") && msg.contains("--safe-mode --provider-url URL --model MODEL"), "{msg}");
}

#[test]
fn a_broken_toolbox_runs_on_the_default_rules_never_looser() {
    let m = micro_unloaded();
    global_with(&m, "op = \"files-write\"", "op = \"files-writ\"");
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    let s = safe();
    assert!(s.default_toolbox);
    assert_eq!(s.provider, Provider::Configured);
    assert!(s.problems[0].contains("unknown op 'files-writ'"), "{:?}", s.problems);
    let rules = &cfg().toolbox.rules;
    // the user's allow-all network rule is gone; the template's denies stand
    assert!(!has_rule(rules, "allow", "network", Some("*"), None));
    assert!(!rules.iter().any(|r| r.action == "allow" && r.op == "*"));
    assert!(has_rule(rules, "deny", "files-*", None, None));
    assert!(rules.iter().any(|r| r.action == "deny" && r.path.as_deref().is_some_and(|p| p.ends_with("/secrets/"))));
    // the config files stay read-only: no rule grants a write to the config dir
    let config_dir = config::config_dir().display().to_string();
    let writes_config = rules.iter().take_while(|r| r.action != "deny" || !r.path.as_deref().is_some_and(|p| p.starts_with("/Users/")))
        .any(|r| r.action == "allow" && r.op != "files-read" && r.path.as_deref() == Some(&format!("{config_dir}/")));
    assert!(!writes_config);
    // the shell is the user's own, where it holds
    assert_eq!(cfg().toolbox.shell, "/bin/bash");
    assert!(announcement(s).iter().any(|l| l.contains("sandbox: the built-in default rules")));
}

#[test]
fn a_broken_microspace_file_drops_its_restriction_and_rules() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[inference]\nallowed-providers = [\"fake\"\n");
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    let s = safe();
    // the file is the unit: left out once, whole
    assert_eq!(s.problems.len(), 1, "{:?}", s.problems);
    assert!(s.problems[0].contains("config.toml is not valid TOML"));
    // its restriction went with it: the pick stands, and the other tiers' sandbox
    assert_eq!(s.provider, Provider::Configured);
    assert!(!s.default_toolbox);
    assert!(cfg().inference.allowed.is_none());
}

#[test]
fn a_bad_conversation_value_falls_back_on_the_template() {
    let m = micro_unloaded();
    m.env.write_global_config(&format!("{}[conversation.context]\nkeep-recent-messages = \"lots\"\n", m.env.default_global_config()));
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    let s = safe();
    assert!(s.problems[0].contains("keep-recent-messages"), "{:?}", s.problems);
    assert_eq!(cfg().conversation.keep_recent, 10);
}


#[test]
fn safe_mode_never_starts_with_a_refused_toolbox_live() {
    let m = micro_unloaded();
    let home = microprotocol_util::realpath(&m.env.home());
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    m.env.write("xdg/fx-agents/microspace.toml", crate::config::tiers::DEFAULTS);
    // the user's own allow of a folder that holds a shipped secret, without `secret = "ok"`: the start is refused
    m.env.write_tier("xdg/fx-agents/microspace.local.toml", &format!(
        "[toolbox]\n{}rules = [{{ action = \"allow\", op = \"files-read\", path = \"{}/\" }}]\n",
        crate::config::tests::python_line(&m.env), home.display()));
    m.reload().unwrap();
    assert!(!cfg().refusals.is_empty() && !cfg().toolbox.refusals.is_empty(), "{:?}", cfg().refusals);
    assert!(cfg().safe_mode.is_none());
    // in safe mode the toolbox with the refusal is replaced by the defaults, and the refusal is a problem, not a start
    let _armed = Armed::new(SafeArgs::default(), false);
    m.reload().unwrap();
    assert!(cfg().toolbox.refusals.is_empty(), "{:?}", cfg().toolbox.refusals);
    // an allow: the shipped deny of the Claude transcripts is scoped to the home folder too
    assert!(!cfg().toolbox.rules.iter().any(|r| r.action == "allow" && r.path.as_deref() == Some(&format!("{}/", home.display()))),
            "the refused allow is not live");
    let s = safe();
    assert!(s.default_toolbox, "{s:?}");
    assert!(s.problems.iter().any(|p| p.contains(".ssh") && p.ends_with("(left out in safe mode)")), "{:?}", s.problems);
}
