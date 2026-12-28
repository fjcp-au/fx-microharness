//! `--safe-mode`: start with the config's broken parts left out, so MICA can
//! help fix them. Every part that fails to load is recorded (the error as a
//! normal launch would print it) and replaced:
//!
//! - an unparsable credentials file: read as empty
//! - a broken tier file (unparsable, an unknown table, an `api-key`, a bad
//!   [toolbox.env]): left out whole; a broken tier 1 gives way to the shipped
//!   defaults built into the binary
//! - [inference]: the first configured provider that loads with a key (the
//!   configured one first); or `--provider-url URL --model MODEL` (an
//!   OpenAI-compatible endpoint; the key from credentials.toml's
//!   `[safe-mode] api-key`, else MICA_SAFE_MODE_API_KEY, if any);
//!   or, with no provider at all, the claude core when it is installed. A
//!   given --provider-url is tried first
//! - [agent]: the shipped defaults'
//! - [toolbox]: the shipped defaults' rules and the microspace template's ---
//!   never looser than a fresh `--init`, never "allow all" --- plus a network
//!   rule for a fallback provider's host; the config's own shell-path and
//!   python-path where they hold, else /bin/bash and no python-path at all
//!   (curated .py scripts then cannot run: the session warns so at the top)
//!
//! The session says so at the top, carries `[SAFE MODE]` on its prompt and tab
//! title, and tells the model, which can read the config files (the defaults
//! keep them read-only: a fix goes through an approved unsandboxed edit).

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use microprotocol as tp;
use microprotocol_sandbox::config_tiers::{self, Tier};
use serde_json::{json, Map, Value};

use crate::config::{self, tiers, Fallible, Fatal};
use crate::config::inference::{self, Inference};

/// the shipped microspace template: tier 3 of safe mode's default toolbox
const MICROSPACE_TEMPLATE: &str = include_str!("../../assets/init/microspace/config.toml");
/// the provider name a `--provider-url` endpoint goes by
pub const URL_PROVIDER: &str = "safe-mode";
/// where a `--provider-url` endpoint's key comes from (local servers need
/// none): credentials.toml's `[safe-mode] api-key` first
pub const KEY_SECTION: &str = "safe-mode";
/// then this variable, kept for good: the way in when credentials.toml itself
/// won't parse (safe mode then reads it as empty)
pub const KEY_ENV: &str = "MICA_SAFE_MODE_API_KEY";
pub const TAG: &str = "[SAFE MODE]";

/// what `--safe-mode` was given
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SafeArgs {
    pub provider_url: Option<String>,
    pub model: Option<String>,
}

static ARGS: RwLock<Option<SafeArgs>> = RwLock::new(None);

/// arm (Some) or disarm safe mode for the next config load
pub fn set(args: Option<SafeArgs>) {
    *ARGS.write().expect("safe-mode lock") = args;
}

static NOTES: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// the data files the startup check found unreadable (`--check-data`'s
/// findings), which a safe-mode session reports among its problems rather than
/// refusing to start
pub fn set_notes(notes: Vec<String>) {
    *NOTES.write().expect("safe-mode notes lock") = notes;
}

/// the problems a config load starts with: the data findings
pub fn notes() -> Vec<String> {
    if armed() { NOTES.read().expect("safe-mode notes lock").clone() } else { Vec::new() }
}

pub fn armed() -> bool {
    ARGS.read().expect("safe-mode lock").is_some()
}

fn args() -> SafeArgs {
    ARGS.read().expect("safe-mode lock").clone().unwrap_or_default()
}

/// how the provider was settled
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    /// the config's own choice loaded
    Configured,
    /// another configured provider, the first that loaded with a key
    Fallback(String),
    /// the `--provider-url` endpoint
    Url(String),
    /// no provider: the session runs on the claude core
    Claude,
}

/// a safe-mode session's record: what was left out, and what stands in
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeMode {
    pub problems: Vec<String>,
    pub provider: Provider,
    /// the toolbox runs on the shipped templates' rules
    pub default_toolbox: bool,
}

/// a step's result: Ok(Some) loaded; in safe mode a refusal is recorded and
/// Ok(None) returned for the caller to replace; otherwise it stands. Either
/// way the message names the file and line where it can
pub fn attempt<T>(result: Fallible<T>, files: &[&Path], problems: &mut Vec<String>) -> Fallible<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(Fatal::Message(m)) => {
            let m = config::diagnose::annotate(&m, files);
            if armed() {
                problems.push(m);
                Ok(None)
            } else {
                Err(Fatal::Message(m))
            }
        }
        Err(code) => Err(code),
    }
}

/// the terminal UI's command: what a person types to start a session (it hands its argv to the core, which on its own speaks JSONL)
pub const UI_BIN: &str = "microscope";

/// what a normal launch that failed on the config says last
pub fn hint(e: Fatal) -> Fatal {
    match e {
        Fatal::Message(m) => Fatal::Message(format!(
            "{m}\n\nto start anyway, with the broken parts left out, and have MICA help fix them: {} --safe-mode \
             (add --provider-url URL --model MODEL for an OpenAI-compatible endpoint when no provider works)",
            UI_BIN)),
        code => code,
    }
}

/// the shipped defaults' table `name`
pub fn template_table(name: &str) -> Value {
    tiers::defaults_table().get(name).cloned().unwrap_or(Value::Object(Map::new()))
}

/// [inference] when the config's own does not load (allowed-providers, which
/// may be what broke it, is set aside: any provider that works will do)
pub fn inference(settings: &Map<String, Value>, credentials: &Value, problems: &[String]) -> Fallible<(Inference, Provider)> {
    let mut table = settings.get("inference").and_then(Value::as_object).cloned().unwrap_or_default();
    table.remove("allowed-providers");
    table.remove("model"); // the config's pick of a model of a provider that may be what broke
    table.remove("tier"); // and its tier, which maps through the same tables
    if let (Some(url), Some(model)) = (args().provider_url, args().model) {
        // a local server needs no key, but the provider binding wants one
        let key = url_key(credentials, std::env::var(KEY_ENV).ok());
        let mut providers = table.get("providers").and_then(Value::as_object).cloned().unwrap_or_default();
        providers.insert(URL_PROVIDER.into(), json!({"protocol": "openai-chat-completions", "api-url": url, "model": model}));
        let creds = with_key(credentials, &key);
        let mut t = table.clone();
        t.insert("provider".into(), json!(URL_PROVIDER));
        t.insert("providers".into(), Value::Object(providers));
        let g = Map::from_iter([("inference".to_string(), Value::Object(t))]);
        return match inference::load(&g, &creds) {
            Ok(i) => Ok((i, Provider::Url(url))),
            Err(e) => Err(Fatal::Message(format!("error: --provider-url {url} --model {model}: {e}"))),
        };
    }
    for name in candidates(&table) {
        let mut t = table.clone();
        t.insert("provider".into(), json!(name));
        let g = Map::from_iter([("inference".to_string(), Value::Object(t))]);
        if let Ok(loaded) = inference::load(&g, credentials) {
            if inference::provider().api_key.is_some() {
                return Ok((loaded, Provider::Fallback(name)));
            }
        }
    }
    if claude_installed() {
        // the stand-in's effort comes from the shipped file's claude-code provider, not from code
        let shipped = crate::config::tiers::defaults_table();
        let effort = shipped.get("inference").and_then(|i| i.get("providers")).and_then(|p| p.get("claude-code"))
            .and_then(|c| c.get("effort")).and_then(Value::as_str)
            .ok_or_else(|| Fatal::Message("error: the shipped microspace.toml has no [inference.providers.claude-code] effort".into()))?;
        inference::bind_fixed(inference::claude_code_binding(inference::SAFE_MODE_CLAUDE_NAME, inference::SAFE_MODE_CLAUDE_MODEL,
                                                             effort.to_string()));
        return Ok((Inference { table, allowed: None, default_provider: inference::SAFE_MODE_CLAUDE_NAME.into(), default_model: None,
                              default_tier: None, emergency_provider: None, emergency_tier: None },
                   Provider::Claude));
    }
    Err(Fatal::Message(format!(
        "{}\n\nsafe mode found no provider that works, and the claude core ({}) is not installed --- give an \
         OpenAI-compatible endpoint: {} --safe-mode --provider-url URL --model MODEL (the full endpoint, e.g. \
         http://localhost:11434/v1/chat/completions; a key, if it needs one, in {}'s [{KEY_SECTION}] api-key \
         or {KEY_ENV})",
        problems.join("\n\n"), tp::CLAUDE_CORE_BIN, UI_BIN, config::credentials_file().display())))
}

/// the `--provider-url` endpoint's key: the credential, else the variable's
/// value (`var`), else a placeholder (a local server needs none, but the
/// provider binding wants one)
pub(crate) fn url_key(credentials: &Value, var: Option<String>) -> String {
    let credential = credentials.get(KEY_SECTION).and_then(|t| t.get("api-key")).and_then(Value::as_str).map(str::to_string);
    [credential, var].into_iter().flatten().find(|k| !k.is_empty()).unwrap_or_else(|| "none".into())
}

/// tests stand in for the installed claude core (Some), or its absence
static CLAUDE_OVERRIDE: RwLock<Option<bool>> = RwLock::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn set_claude_installed(installed: Option<bool>) {
    *CLAUDE_OVERRIDE.write().expect("claude override lock") = installed;
}

fn claude_installed() -> bool {
    CLAUDE_OVERRIDE.read().expect("claude override lock")
        .unwrap_or_else(|| crate::exe::sibling(tp::CLAUDE_CORE_BIN).is_some())
}

/// the credentials with the `--provider-url` endpoint's key in its row
fn with_key(credentials: &Value, key: &str) -> Value {
    let mut creds = credentials.clone();
    if !creds.is_object() {
        creds = json!({});
    }
    let root = creds.as_object_mut().expect("an object");
    let inference = root.entry("inference").or_insert_with(|| json!({}));
    if !inference.is_object() {
        *inference = json!({});
    }
    let providers = inference.as_object_mut().expect("an object").entry("providers").or_insert_with(|| json!({}));
    if !providers.is_object() {
        *providers = json!({});
    }
    providers.as_object_mut().expect("an object").insert(URL_PROVIDER.into(), json!({"api-key": key}));
    creds
}

/// the configured provider (or shorthand) first, then the rest by name, the
/// shorthands left out: each provider runs on its own default model
fn candidates(table: &Map<String, Value>) -> Vec<String> {
    let providers = table.get("providers").and_then(Value::as_object);
    let mut names: Vec<String> = providers.into_iter().flatten()
        .filter(|(_, t)| !t.as_object().is_some_and(|t| t.contains_key("provider"))).map(|(n, _)| n.clone()).collect();
    names.sort();
    if let Some(chosen) = table.get("provider").and_then(Value::as_str).filter(|c| providers.is_some_and(|p| p.contains_key(*c))) {
        names.retain(|n| n != chosen);
        names.insert(0, chosen.to_string());
    }
    names
}

/// the shipped toolbox: the shipped defaults' [toolbox] as tier 1 (its shell
/// and python paths swapped for the user's own, or /bin/bash, when they do
/// not hold here) with the microspace template as tier 3 (none for an
/// anonymous session)
pub fn default_toolbox(settings: &Map<String, Value>, dotdir: &Path, anonymous: bool) -> Fallible<config::toolbox::Toolbox> {
    let mut table = template_table("toolbox").as_object().cloned().unwrap_or_default();
    let own = settings.get("toolbox").and_then(Value::as_object);
    let shell = [own.and_then(|t| t.get("shell-path")), table.get("shell-path")].into_iter().flatten()
        .find(|v| config::toolbox::parse_shell_config(Some(v)).is_ok()).cloned().unwrap_or_else(|| json!("/bin/bash"));
    table.insert("shell-path".into(), shell);
    table.remove("python-path");
    if let Some(p) = own.and_then(|t| t.get("python-path")).filter(|p| config::toolbox::parse_python_config(Some(p)).is_ok()) {
        table.insert("python-path".into(), p.clone());
    }
    let g = Map::from_iter([("toolbox".to_string(), Value::Object(table))]);
    // a stand-in tier is checked as a file is: it needs the header's two lines
    let mut headed = g.clone();
    headed.insert("format".into(), json!(config_tiers::MICROSPACE_FORMAT));
    headed.insert("version".into(), json!(config_tiers::CONFIG_VERSION));
    let mut stand_ins = vec![Tier::new(config_tiers::TIER_GLOBAL, config::global_config_file(), headed)?];
    if !anonymous {
        let microspace = tiers::parse_shipped(MICROSPACE_TEMPLATE);
        stand_ins.push(Tier::new(config_tiers::TIER_MICROSPACE, dotdir.join("config.toml"), microspace)?);
    }
    config::toolbox::load(&g, &stand_ins, dotdir, anonymous)
}

/// the prompt and tab title, tagged so the session is never taken for a normal one
pub fn tag(conversation: &mut config::conversation::Conversation) {
    conversation.prompt_template = format!("{}{TAG} ", conversation.prompt_template);
    conversation.tab_title_template = format!("{TAG} {}", conversation.tab_title_template);
}

/// the session's opening notices
pub fn announcement(s: &SafeMode) -> Vec<String> {
    let mut out = vec![if s.problems.is_empty() {
        format!("{TAG} no config problems found --- this agent runs on your own config; quit and start normally")
    } else {
        format!("{TAG} the config's broken parts are left out of this session; fix them (MICA can help), then quit and \
                 start normally. what was left out:")
    }];
    out.extend(s.problems.iter().map(|p| format!("- {p}")));
    match &s.provider {
        Provider::Configured => {}
        Provider::Fallback(name) => out.push(format!("{TAG} provider: '{name}', the first configured one that works")),
        Provider::Url(url) => out.push(format!("{TAG} provider: {url} (--provider-url)")),
        Provider::Claude => out.push(format!("{TAG} no provider works: this agent runs on the claude core")),
    }
    if s.default_toolbox {
        out.push(format!("{TAG} sandbox: the built-in default rules (a fresh --init's), not your [toolbox]; the config \
                          files are read-only to the tools, so a fix is an approved unsandboxed edit"));
    }
    out
}

/// the system prompt's section: what is broken, where the files are
pub fn prompt_note(s: &SafeMode) -> String {
    let files: Vec<PathBuf> = vec![config::global_config_file(), config_tiers::global_local_config_file(),
                                   config::credentials_file(), config::cfg().microspace_config_file.clone(),
                                   config::cfg().microspace_local_config_file.clone()];
    let mut note = String::from("\n- This session runs in MICA's safe mode: the human's config is broken, and the broken parts \
                                 are left out\n- Your first job is to help the human fix the config; the errors, as a normal \
                                 launch reports them:\n");
    for p in &s.problems {
        note.push_str(&format!("\n```\n{p}\n```\n"));
    }
    note.push_str("\n- The config files: ");
    note.push_str(&files.iter().map(|f| format!("`{}`", f.display())).collect::<Vec<_>>().join(", "));
    note.push_str("\n- Never read or quote the credentials file's keys; ask the human to fix that file by hand");
    if s.default_toolbox {
        note.push_str("\n- The sandbox runs on the built-in default rules: the config files are read-only to the sandboxed \
                       tools, so propose each fix and make it with the unsandboxed edit tool, which the human approves");
    }
    note.push_str("\n- Once fixed, `fx-microharness --check` validates the config; then the human quits and starts normally\n");
    note
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests;
