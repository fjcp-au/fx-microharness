//! The [inference] provider and model: the tables, the pick and the
//! allowed-providers restriction, as the config's tiers merge them, and the
//! live PROVIDER binding (docs/providers-and-models.md).
//!
//! One binding per launch: a PROVIDER (an endpoint and its credentials) and a
//! MODEL of it. [inference] provider names a table under
//! [inference.providers.<name>]: a provider table (protocol, endpoint,
//! quirks, its `models` and `default-model`), a shorthand (`provider` and
//! `model` keys: a name for the pair, which is how every old name such as
//! claude-code-opus keeps working), or a legacy table (protocol and `model`
//! together: a provider with that one model, which is also its own
//! shorthand). The harness hardcodes no hosts, no model ids and no provider
//! names. Every tier may set every key (docs/config-tiers-design.md: no trust
//! boundary, for now); only the API keys stay out of them, in the
//! credentials file. [inference] allowed-providers, when a tier sets it,
//! RESTRICTS: every rebind --- the config's pick, --provider, --model, a
//! conversation's pin, /provider, /model --- is refused outside it; unset,
//! every provider is allowed.

use std::collections::BTreeSet;
use std::sync::RwLock;
use std::time::Duration;

use microprotocol_util::pyfmt::repr;
use serde_json::{json, Map, Value};

use crate::config::{self, Fallible, Fatal};

mod live;
mod starts_with;

pub use live::{note_loaded, refresh, Refresh};
pub use starts_with::{emergency_provider, starts_with, Resolved, StartPick};
pub use microprotocol::ApiProvider;

pub(crate) const PROVIDER_KEYS: [&str; 23] = ["protocol", "display-name", "auth", "api-url", "model", "anthropic-max-tokens", "openai-service-tier",
                                   "effort", "anthropic-effort", "anthropic-thinking", "openai-reasoning-effort", "headers",
                                   "fireworks-session-affinity", "compact-at-tokens", "prompt-cache-ttl", "prompt-cache-points", "idle-compact",
                                   "idle-compact-min-tokens", "cold-resume-min-tokens", "provider", "models", "default-model", "tiers"];
/// what a model's table (under a provider's `models`) may set: its wire id and
/// the per-model settings
pub(crate) const MODEL_KEYS: [&str; 13] = ["id", "anthropic-max-tokens", "openai-service-tier", "effort", "anthropic-effort",
                                           "anthropic-thinking", "openai-reasoning-effort", "compact-at-tokens", "prompt-cache-ttl",
                                           "prompt-cache-points", "idle-compact", "idle-compact-min-tokens", "cold-resume-min-tokens"];
/// what a shorthand's table may set: the pair, and the settings the pair runs on
pub(crate) const SHORTHAND_KEYS: [&str; 15] = ["provider", "model", "display-name", "anthropic-max-tokens", "openai-service-tier", "effort",
                                               "anthropic-effort", "anthropic-thinking", "openai-reasoning-effort", "compact-at-tokens",
                                               "prompt-cache-ttl", "prompt-cache-points", "idle-compact", "idle-compact-min-tokens", "cold-resume-min-tokens"];
/// the most cache points a provider's `prompt-cache-points` may ask for; a recipe holds no more `@cache-point` lines than this
pub const CACHE_POINTS_MOST: u8 = 2;

/// the most cache points Claude Code accepts: a check showed it refuses 2, and one refusal breaks every later request of the
/// session, so a claude-code table may not set more
pub const CLAUDE_CODE_CACHE_POINTS_MOST: u8 = 1;
/// the prompt-cache lifetimes a provider may state (Anthropic's two)
const CACHE_TTLS: [(&str, Duration); 2] = [("5m", Duration::from_secs(5 * 60)), ("1h", Duration::from_secs(60 * 60))];
/// an anthropic-messages provider's lifetime when it states none: what the
/// micro core asks for then (ApiProvider.anthropic_cache_ttl absent)
const ANTHROPIC_DEFAULT_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// the protocol of a provider that runs on the claude core (Claude Code on
/// the user's subscription): its table gives the `model` (and `effort`, and
/// the harness-side settings); the login and the endpoint are Claude Code's
pub const CLAUDE_CODE: &str = "claude-code";
const PROTOCOLS: [&str; 3] = ["openai-chat-completions", "anthropic-messages", CLAUDE_CODE];
/// the keys a claude-code table may set (the rest are API-only)
const CLAUDE_CODE_KEYS: [&str; 9] = ["protocol", "display-name", "model", "effort", "compact-at-tokens", "idle-compact", "idle-compact-min-tokens",
                                     "cold-resume-min-tokens", "prompt-cache-points"];
/// safe mode's claude fallback, which has no table: its name and model
pub const SAFE_MODE_CLAUDE_NAME: &str = "claude-code (safe mode)";
pub const SAFE_MODE_CLAUDE_MODEL: &str = "claude-opus-5-5";
const AUTH_SCHEMES: [&str; 3] = ["bearer", "x-api-key", "api-key"];
/// the allowed-providers restriction: None = all
pub type Allowed = Option<BTreeSet<String>>;

/// the keys that set a model's effort, by protocol
const EFFORT_KEYS: [&str; 3] = ["effort", "anthropic-effort", "openai-reasoning-effort"];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// the resolved [inference] state, frozen at startup
pub struct Inference {
    /// the merged [inference] table: the pick and the provider tables
    pub table: Map<String, Value>,
    /// None = all providers allowed
    pub allowed: Option<BTreeSet<String>>,
    pub default_provider: String,
    /// [inference] model: the config's pick of a model of its provider
    pub default_model: Option<String>,
    /// [inference] tier: the tier an agent runs unless it pins one
    pub default_tier: Option<String>,
    /// [inference] emergency-provider: the API provider agents are switched to when Claude is limited (docs/emergency-provider.md);
    /// None: the feature is off
    pub emergency_provider: Option<String>,
    /// [inference] emergency-tier: the tier an agent runs on while it is on the emergency provider, over its own tier pin, its
    /// role's tier and a model pin; None: it keeps its own tier
    pub emergency_tier: Option<String>,
}

/// what the session runs on: a provider and one of its models. The label is
/// the one string the front ends, the record and the usage log show for it
/// (ApiProvider.name): the name of the shorthand that stands for the pair,
/// else `provider/model`; it is display only, never parsed back
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Binding {
    /// the provider's table name
    pub provider: String,
    /// the model's name in the provider's `models`; a raw model id when the
    /// provider has no model of that name (`configured` false)
    pub model: String,
    pub configured: bool,
    pub label: String,
    /// the `display-name` the config gives the provider (a shorthand's own, else its provider's); None when it gives none,
    /// and the protocol's name is sent instead (`provider_display_name`)
    pub display_name: Option<String>,
}

static PROVIDER: RwLock<Option<ApiProvider>> = RwLock::new(None);
static BINDING: RwLock<Option<Binding>> = RwLock::new(None);
/// the tier the binding's model came from, when it came from one (the wire's `provider-changed.tier`)
static ACTIVE_TIER: RwLock<Option<String>> = RwLock::new(None);
static FLAG_PROVIDER: RwLock<Option<String>> = RwLock::new(None);
static FLAG_MODEL: RwLock<Option<String>> = RwLock::new(None);
/// the Claude account name the last `provider-changed` carried, so a switch since is sent at the next turn
static LAST_ACCOUNT: RwLock<Option<String>> = RwLock::new(None);
/// the emergency provider the agent is switched to (its `meta.json` override, as the resolution read it): what the wire's
/// `provider-changed` carries as `emergency`, set before the binding it describes
static EMERGENCY: RwLock<Option<String>> = RwLock::new(None);

/// the emergency provider the live binding is on, None when the agent runs on its own pins and the config
pub fn emergency_active() -> Option<String> {
    EMERGENCY.read().expect("emergency lock").clone()
}

/// say whether the binding about to be made is the emergency provider's (`Some(name)`) or not (`None`); `provider-changed`
/// carries it
pub fn set_emergency_active(provider: Option<String>) {
    *EMERGENCY.write().expect("emergency lock") = provider;
}

/// the Claude account name the agent last told the core it runs on (the last `provider-changed`'s `account`): none for another
/// provider, and for a lone `default` account (a limit that stops a turn carries it: `limit.account`)
pub fn last_account() -> Option<String> {
    LAST_ACCOUNT.read().expect("account lock").clone()
}

/// the Claude account a subscription limit is on: [`last_account`], else the record's active account, else `default`;
/// always a name, a lone `default` included (the status line leaves that one out, a limit's resume needs it: maha's
/// `resume_off_account` acts only on a named account)
pub fn limit_account() -> String {
    last_account().or_else(active_account).unwrap_or_else(|| microprotocol_util::claude_accounts::DEFAULT_ACCOUNT.to_string())
}

/// the Claude account the record says is active now: a switch moves it at once, where [`last_account`] follows only at
/// the next turn. None without a record, or when its active name is not one of its accounts
pub fn active_account() -> Option<String> {
    use microprotocol_util::claude_accounts::{is_valid_name, try_read_from};
    let record = try_read_from(&microprotocol_util::claude_accounts::path()).ok().flatten()?;
    (is_valid_name(&record.active) && record.accounts.contains_key(&record.active)).then_some(record.active)
}

/// a test's stand-in for a `provider-changed` that named `account`
#[cfg(any(test, feature = "test-support"))]
pub fn set_last_account(account: Option<&str>) {
    *LAST_ACCOUNT.write().expect("account lock") = account.map(str::to_string);
}

/// the live provider and model
pub fn binding() -> Binding {
    BINDING.read().expect("binding lock").clone().unwrap_or_default()
}

/// the session's whole provider state, to put back after a refused switch
pub struct Snapshot {
    provider: ApiProvider,
    tuning: Tuning,
    binding: Binding,
    tier: Option<String>,
}

pub fn snapshot() -> Snapshot {
    Snapshot { provider: provider(), tuning: tuning(), binding: binding(), tier: active_tier() }
}

/// the tier the live binding runs, when its model came from a tier
pub fn active_tier() -> Option<String> {
    ACTIVE_TIER.read().expect("tier lock").clone()
}

fn set_active_tier(tier: Option<String>) {
    *ACTIVE_TIER.write().expect("tier lock") = tier;
}

pub fn restore(s: Snapshot) {
    set_active_tier(s.tier);
    // the binding first: `provider-changed` takes its display name from it
    *BINDING.write().expect("binding lock") = Some(s.binding);
    set_provider(s.provider);
    *TUNING.write().expect("tuning lock") = s.tuning;
}

/// bind a provider that has no table (safe mode's claude fallback): its own
/// name is its label
pub fn bind_fixed(p: ApiProvider) {
    *BINDING.write().expect("binding lock") =
        Some(Binding { provider: p.name.clone(), model: p.model.clone(), configured: false, label: p.name.clone(), display_name: None });
    set_active_tier(None);
    set_provider(p);
}

/// bind a provider that has no table, with the harness-side settings given
pub fn restore_provider(p: ApiProvider, tuning: Tuning) {
    bind_fixed(p);
    *TUNING.write().expect("tuning lock") = tuning;
}

/// a provider table's harness-side settings: ApiProvider has no fields for
/// them. None = the global [agent.context] one applies
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tuning {
    /// compact-at-tokens
    pub compact_at: Option<i64>,
    /// prompt-cache-ttl: None = no stated lifetime, so no idle compaction
    pub cache_ttl: Option<Duration>,
    /// prompt-cache-points: how many of a first message's group blocks to mark for the cache (0 to 2); None = each core's own
    pub cache_points: Option<u8>,
    /// idle-compact
    pub idle_compact: Option<bool>,
    /// idle-compact-min-tokens
    pub idle_compact_min: Option<i64>,
    /// cold-resume-min-tokens
    pub cold_resume_min: Option<i64>,
}

/// the bound provider's own settings
static TUNING: RwLock<Tuning> = RwLock::new(Tuning { compact_at: None, cache_ttl: None, cache_points: None, idle_compact: None, idle_compact_min: None,
                                                     cold_resume_min: None });

/// the bound provider's harness-side settings
pub fn tuning() -> Tuning {
    *TUNING.read().expect("tuning lock")
}

/// the bound provider's compact-at-tokens, if its table sets one
pub fn provider_compact_at() -> Option<i64> {
    tuning().compact_at
}

/// whether `p` runs on the claude core
pub fn is_claude_code(p: &ApiProvider) -> bool {
    p.protocol == CLAUDE_CODE
}

/// whether the config's table `name` is a claude-code one
pub fn is_claude_code_table(name: &str) -> bool {
    protocol_of(name).as_deref() == Some(CLAUDE_CODE)
}

/// the `protocol` of the config's table `name`, if it has one (a shorthand
/// has its provider's)
fn protocol_of(name: &str) -> Option<String> {
    protocol_in(&live::live().table, name)
}

/// [`protocol_of`] in the [inference] table `api`
fn protocol_in(api: &Map<String, Value>, name: &str) -> Option<String> {
    let providers = api.get("providers")?.as_object()?;
    let table = providers.get(name)?.as_object()?;
    let table = match opt(table, "provider").and_then(Value::as_str) {
        Some(provider) => providers.get(provider)?.as_object()?,
        None => table,
    };
    table.get("protocol")?.as_str().map(String::from)
}

/// the claude-code tables the config defines, sorted
pub fn claude_code_names() -> Vec<String> {
    provider_names().into_iter().filter(|n| is_claude_code_table(n)).collect()
}

/// the bound provider's prompt-cache lifetime: its prompt-cache-ttl, else an
/// anthropic-messages provider's default; None for a provider that states
/// none (one with automatic caching, such as Fireworks or Z.ai)
pub fn cache_ttl() -> Option<Duration> {
    tuning().cache_ttl.or_else(|| (provider().protocol == "anthropic-messages").then_some(ANTHROPIC_DEFAULT_CACHE_TTL))
}

/// the live provider (model/api.rs reads it per request)
pub fn provider() -> ApiProvider {
    PROVIDER.read().expect("provider lock").clone().expect("provider bound at startup")
}

/// bind the live provider and tell the front end (startup binds it after a
/// JSONL session's hello, so a client hears the first one too)
/// the active provider's API key: a session on the micro core cannot start
/// (or switch) without one
pub fn api_key() -> Fallible<String> {
    let provider = provider();
    if is_claude_code(&provider) {
        return Ok(String::new()); // Claude Code brings its own login
    }
    provider.api_key.clone().ok_or_else(|| Fatal::Message(format!(
        "error: no API key for provider '{}' --- add it to {}:\n  \
         [inference.providers.{}]\n  api-key = \"...\"", provider.name, crate::config::credentials_file().display(), binding().provider)))
}

/// the notice for a bound provider with no API key, or None when it has one.
/// A missing key never stops the session: it starts with this notice, and a
/// micro-core turn fails with it, so `/provider` can still switch away (to
/// the Claude subscription, say)
pub fn missing_key_notice() -> Option<String> {
    let provider = provider();
    if provider.api_key.is_some() || is_claude_code(&provider) {
        return None;
    }
    let claude = claude_code_names().into_iter().find(|n| ensure_provider_allowed(n, &allowed_providers()).is_ok());
    let example = claude.map(|n| format!("; /provider {n} runs on the Claude subscription")).unwrap_or_default();
    Some(format!("[no API key for provider '{}': add it to {} as [inference.providers.{}] api-key = \"...\", or switch \
                  provider with /provider (bare, it lists them{example})]",
                 provider.name, crate::config::credentials_file().display(), binding().provider))
}

pub fn set_provider(p: ApiProvider) {
    let account = recorded_account(&p, &microprotocol_util::claude_accounts::path());
    emit_provider(p, account);
}

/// make `p` the live provider, and tell the front end with the account name it runs under
fn emit_provider(p: ApiProvider, account: Option<String>) {
    let name = p.name.clone();
    // a subscription (the claude core) reports usage figures; an API key does not
    let usage_limits = Some(is_claude_code(&p));
    *LAST_ACCOUNT.write().expect("account lock") = account.clone();
    let emergency_provider = emergency_active();
    let display_name = provider_display_name(&binding(), &p);
    let model = Some(p.model.clone()).filter(|m| !m.is_empty());
    *PROVIDER.write().expect("provider lock") = Some(p);
    microharness_events::events::emit(microharness_events::events::Event::ProviderChanged {
        name, usage_limits, tier: active_tier(), account, emergency: emergency_provider.is_some(), emergency_provider,
        display_name, model,
    });
}

/// the provider's name a person reads, for `provider-changed.display_name`: the config's `display-name` (when the binding is
/// `p`'s), else the protocol's own name, else None (front ends then fall back to the label)
pub fn provider_display_name(binding: &Binding, p: &ApiProvider) -> Option<String> {
    let configured = binding.display_name.clone().filter(|_| binding.label == p.name);
    configured.or_else(|| protocol_display_name(&p.protocol, &p.api_url).map(String::from))
}

/// the name a protocol gives a provider with no `display-name`: Claude Code, the Anthropic API, and chat completions at
/// OpenAI's own host; any other host has none
fn protocol_display_name(protocol: &str, api_url: &str) -> Option<&'static str> {
    match protocol {
        CLAUDE_CODE => Some("Claude Code"),
        "anthropic-messages" => Some("Anthropic API"),
        "openai-chat-completions" if url_host(api_url) == "api.openai.com" => Some("OpenAI API"),
        _ => None,
    }
}

/// the host of an endpoint URL, lower-cased, without scheme, credentials or port
fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    host.split(':').next().unwrap_or_default().to_ascii_lowercase()
}

/// the Claude account's name that `provider-changed` carries for `p`: the record's active account, on the Claude subscription
/// only, when it passes `is_valid_name`, and not a lone `default` (docs/claude-accounts.md, "In the status line")
pub fn account_name(p: &ApiProvider, record: &microprotocol_util::claude_accounts::Accounts) -> Option<String> {
    account_on(is_claude_code(p), record)
}

/// [`account_name`] for a provider known to be a claude-code one, or not
fn account_on(claude_code: bool, record: &microprotocol_util::claude_accounts::Accounts) -> Option<String> {
    use microprotocol_util::claude_accounts::{is_valid_name, DEFAULT_ACCOUNT};
    if !claude_code || !is_valid_name(&record.active) || !record.accounts.contains_key(&record.active) {
        return None;
    }
    if record.active == DEFAULT_ACCOUNT && record.accounts.len() <= 1 {
        return None;
    }
    Some(record.active.clone())
}

/// the account name for `p` from the record at `file`; no record (or one that will not read) names none
fn recorded_account(p: &ApiProvider, file: &std::path::Path) -> Option<String> {
    microprotocol_util::claude_accounts::try_read_from(file).ok().flatten().and_then(|record| account_name(p, &record))
}

/// at a turn's start: an account switched since the last `provider-changed` sends its new name now, with this turn's
/// first one (docs/claude-accounts.md: the next turn after a switch)
pub fn refresh_account() {
    refresh_account_from(&microprotocol_util::claude_accounts::path());
}

/// [`refresh_account`] with the record at `file`
fn refresh_account_from(file: &std::path::Path) {
    let p = provider();
    let account = recorded_account(&p, file);
    if *LAST_ACCOUNT.read().expect("account lock") != account {
        emit_provider(p, account);
    }
}

/// the --provider flag's name: outranks a conversation's pin
pub fn flag_provider() -> Option<String> {
    FLAG_PROVIDER.read().expect("flag lock").clone()
}

pub fn set_flag_provider(name: Option<String>) {
    *FLAG_PROVIDER.write().expect("flag lock") = name;
}

/// the --model flag's model: outranks a conversation's pin
pub fn flag_model() -> Option<String> {
    FLAG_MODEL.read().expect("flag lock").clone()
}

pub fn set_flag_model(model: Option<String>) {
    *FLAG_MODEL.write().expect("flag lock") = model;
}

fn err<T>(message: String) -> Fallible<T> {
    Err(Fatal::Message(message))
}

/// the allowed-providers value as a name set, None meaning all of them; every
/// name must be a provider the config defines
fn parse_allowed_providers(raw: &Value, defined: &BTreeSet<String>) -> Fallible<Allowed> {
    let file = || config::tiers::file_of(&["inference", "allowed-providers"]);
    let allowed = match raw {
        Value::String(s) if s == "all" => return Ok(None),
        Value::Array(names) if names.iter().all(|n| n.as_str().is_some_and(|s| !s.is_empty())) => {
            names.iter().filter_map(|n| n.as_str().map(String::from)).collect::<BTreeSet<String>>()
        }
        other => return err(format!("error: [inference] allowed-providers in {} must be \"all\" or a list of provider \
                                     names (got {})", file(), repr(other))),
    };
    let unknown: Vec<&String> = allowed.iter().filter(|n| !defined.contains(*n)).collect();
    if !unknown.is_empty() {
        return err(format!("error: [inference] allowed-providers in {} names provider(s) no config file defines: {} --- \
                            defined: {}", file(),
                           config::diagnose::with_hints(&unknown, &defined.iter().map(String::as_str).collect::<Vec<_>>()),
                           defined.iter().map(String::as_str).collect::<Vec<_>>().join(", ")));
    }
    Ok(Some(allowed))
}

/// the allowed-providers restriction for a name (a provider, or a shorthand)
/// as the config resolves it, with no model asked for
pub fn ensure_provider_allowed(name: &str, allowed: &Option<BTreeSet<String>>) -> Fallible<()> {
    let api = &live::live().table;
    // a name no table defines is only a name: the list judges it as it stands
    let binding = resolve_binding(api, name, None).map(|(b, _)| b)
        .unwrap_or_else(|_| Binding { provider: name.to_string(), label: name.to_string(), ..Binding::default() });
    ensure_binding_allowed(api, name, None, &binding, allowed)
}

/// the allowed-providers restriction, enforced at every rebind: a provider's
/// name allows all its models, a shorthand's name allows its pair only; a name
/// asked for with no model of its own (`requested` None) is allowed by itself
fn ensure_binding_allowed(api: &Map<String, Value>, asked: &str, requested: Option<&str>, binding: &Binding,
                          allowed: &Allowed) -> Fallible<()> {
    let Some(allowed) = allowed else { return Ok(()) };
    let providers = api.get("providers").and_then(Value::as_object);
    let names_the_pair = |n: &String| {
        (requested.is_none() && n == asked) || *n == binding.provider
            || providers.and_then(|p| p.get(n)).and_then(Value::as_object).is_some_and(|t| {
                opt(t, "provider").and_then(Value::as_str) == Some(binding.provider.as_str())
                    && opt(t, "model").and_then(Value::as_str) == Some(binding.model.as_str())
            })
    };
    if allowed.iter().any(names_the_pair) {
        return Ok(());
    }
    let listed = if allowed.is_empty() { "none allowed".to_string() }
                 else { allowed.iter().map(String::as_str).collect::<Vec<_>>().join(", ") };
    err(format!("error: provider '{}' is not in [inference] allowed-providers ({listed}), set in {}", binding.label,
                config::tiers::file_of(&["inference", "allowed-providers"])))
}

/// the name `api["provider"]` asks for
fn chosen_name(api: &Map<String, Value>) -> Fallible<String> {
    match api.get("provider").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(name) => Ok(name.to_string()),
        None => err(format!("error: [inference] provider is required, as a provider's name --- e.g. provider = \
                             \"my-provider\" in {}, with a matching [inference.providers.my-provider] table",
                            microprotocol_sandbox::config_tiers::global_local_config_file().display())),
    }
}

/// the model [inference] asks for (the config's pick, or an override's)
fn chosen_model(api: &Map<String, Value>) -> Option<&str> {
    opt(api, "model").and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn providers_of(api: &Map<String, Value>) -> Option<&Map<String, Value>> {
    api.get("providers").and_then(Value::as_object)
}

/// a shorthand is a table that names a provider (and a model of it)
fn is_shorthand(table: &Map<String, Value>) -> bool {
    table.contains_key("provider")
}

fn check_keys(name: &str, table: &Map<String, Value>, allowed: &[&str]) -> Fallible<()> {
    let mut unknown: Vec<&String> = table.keys().filter(|k| !allowed.contains(&k.as_str())).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort();
    err(format!("error: unknown key(s) in [inference.providers.{name}]: {} --- expected {}",
                config::diagnose::with_hints(&unknown, allowed), allowed.join(", ")))
}

fn check_shorthand(name: &str, table: &Map<String, Value>) -> Fallible<()> {
    let mut provider_only: Vec<&String> = table.keys()
        .filter(|k| PROVIDER_KEYS.contains(&k.as_str()) && !SHORTHAND_KEYS.contains(&k.as_str())).collect();
    if !provider_only.is_empty() {
        provider_only.sort();
        return err(format!("error: [inference.providers.{name}] is a shorthand (it has `provider`) but sets {} --- those \
                            belong in the provider's own table", provider_only.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")));
    }
    check_keys(name, table, &SHORTHAND_KEYS)
}

/// a model a provider offers: its name in the config, and the id the endpoint takes
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub name: String,
    pub id: String,
}

type ModelEntries = Vec<(String, Map<String, Value>)>;

/// a provider table's configured models, sorted by name; a legacy table (no
/// `models`) offers its `model` as the one
fn model_entries(name: &str, table: &Map<String, Value>) -> Fallible<ModelEntries> {
    match opt(table, "models") {
        None => Ok(opt(table, "model").and_then(Value::as_str).filter(|s| !s.is_empty())
            .map(|m| vec![(m.to_string(), Map::new())]).unwrap_or_default()),
        Some(Value::Object(models)) => {
            let mut entries = ModelEntries::new();
            for (model, entry) in models {
                let Some(entry) = entry.as_object() else {
                    return err(format!("error: [inference.providers.{name}.models.{model}] must be a table"));
                };
                check_keys(&format!("{name}.models.{model}"), entry, &MODEL_KEYS)?;
                entries.push((model.clone(), entry.clone()));
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Ok(entries)
        }
        Some(_) => err(format!("error: [inference.providers.{name}] models must be a table of model tables")),
    }
}

/// a model the endpoint takes: the configured one `want` names (by name, else
/// by id), else `want` itself as a raw id
struct Pick {
    name: String,
    id: String,
    configured: bool,
    entry: Map<String, Value>,
}

fn pick_model(entries: &ModelEntries, want: &str) -> Pick {
    let id_of = |name: &str, entry: &Map<String, Value>| entry.get("id").and_then(Value::as_str).unwrap_or(name).to_string();
    let found = entries.iter().find(|(n, _)| n == want).or_else(|| entries.iter().find(|(n, e)| id_of(n, e) == want));
    match found {
        Some((n, e)) => Pick { name: n.clone(), id: id_of(n, e), configured: true, entry: e.clone() },
        None => Pick { name: want.to_string(), id: want.to_string(), configured: false, entry: Map::new() },
    }
}

/// the model a provider table runs when nothing asks for another
fn default_model_name(table: &Map<String, Value>, entries: &ModelEntries) -> Option<String> {
    ["default-model", "model"].iter().find_map(|k| opt(table, k).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .map(String::from).or_else(|| (entries.len() == 1).then(|| entries[0].0.clone()))
}

/// resolve a table name (a provider, a shorthand, a legacy table) and a model
/// request into the binding, and the flat settings table it runs on: the
/// provider's table minus `models` and `default-model`, the model's keys over
/// it (`id` becoming `model`), then the shorthand's own settings when the
/// shorthand stands for the model that results
fn resolve_binding(api: &Map<String, Value>, name: &str, requested: Option<&str>) -> Fallible<(Binding, Map<String, Value>)> {
    resolve_binding_for(api, name, requested, None)
}

/// as `resolve_binding`, for a model that came from `tier`: when that tier gives an effort, the model runs on it, unless the
/// model's own table sets one (the model's setting wins; the tier's wins over the provider's)
fn resolve_binding_for(api: &Map<String, Value>, name: &str, requested: Option<&str>, tier: Option<&str>)
                       -> Fallible<(Binding, Map<String, Value>)> {
    let providers = providers_of(api);
    let Some(table) = providers.and_then(|p| p.get(name)).and_then(Value::as_object) else {
        let defined: Vec<&str> = providers.map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
        return err(format!("error: provider '{name}' (named in {}) has no [inference.providers.{name}] table in any config \
                            file{}", config::tiers::file_of(&["inference", "provider"]), config::diagnose::did_you_mean(name, defined)));
    };
    let (provider, provider_table, shorthand) = if is_shorthand(table) {
        check_shorthand(name, table)?;
        let provider = table.get("provider").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or_default();
        let target = providers.and_then(|p| p.get(provider)).and_then(Value::as_object);
        let Some(target) = target else {
            let defined: Vec<&str> = providers.map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
            return err(format!("error: [inference.providers.{name}] names provider '{provider}', which has no \
                                [inference.providers.{provider}] table{}", config::diagnose::did_you_mean(provider, defined)));
        };
        if is_shorthand(target) {
            return err(format!("error: [inference.providers.{name}] names '{provider}', which is itself a shorthand --- name \
                                the provider"));
        }
        if opt(table, "model").and_then(Value::as_str).filter(|s| !s.is_empty()).is_none() {
            return err(format!("error: [inference.providers.{name}] requires model --- the provider's model, by name or id"));
        }
        (provider.to_string(), target, Some((name, table)))
    } else {
        (name.to_string(), table, None)
    };
    check_keys(&provider, provider_table, &PROVIDER_KEYS)?;
    let entries = model_entries(&provider, provider_table)?;
    let shorthand_model = shorthand.and_then(|(_, t)| opt(t, "model")).and_then(Value::as_str);
    let want = requested.or(shorthand_model).map(String::from).or_else(|| default_model_name(provider_table, &entries));
    let display_name = match shorthand.map(|(sname, st)| display_name_in(sname, st)).transpose()?.flatten() {
        Some(own) => Some(own),
        None => display_name_in(&provider, provider_table)?,
    };
    let mut flat = provider_table.clone();
    for key in ["models", "default-model", "model", "tiers", "display-name"] {
        flat.remove(key);
    }
    let Some(want) = want else {
        let binding = Binding { provider: provider.clone(), model: String::new(), configured: false, label: name.to_string(),
                                display_name };
        return Ok((binding, flat));
    };
    let pick = pick_model(&entries, &want);
    flat.extend(pick.entry.iter().filter(|(k, _)| *k != "id").map(|(k, v)| (k.clone(), v.clone())));
    flat.insert("model".into(), Value::String(pick.id.clone()));
    let tier_effort = tier.filter(|t| tier_model_in(api, &provider, t).as_deref() == Some(pick.name.as_str()))
        .and_then(|t| tier_effort_in(api, &provider, t));
    if let Some(effort) = tier_effort.filter(|_| !EFFORT_KEYS.iter().any(|k| pick.entry.contains_key(*k))) {
        for key in EFFORT_KEYS {
            flat.remove(key);
        }
        flat.insert("effort".into(), Value::String(effort));
    }
    // the shorthand's settings apply when it stands for the model that resulted
    let stands_for = shorthand_model.is_some_and(|m| pick_model(&entries, m).name == pick.name);
    if let (Some((_, st)), true) = (shorthand, stands_for) {
        flat.extend(st.iter().filter(|(k, _)| !["provider", "model", "display-name"].contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone())));
    }
    let label = match shorthand {
        Some((sname, _)) if stands_for => sname.to_string(),
        _ => label_for(providers, &provider, provider_table, &entries, &pick),
    };
    Ok((Binding { provider, model: pick.name.clone(), configured: pick.configured, label, display_name }, flat))
}

/// a table's `display-name`: a non-empty string, or absent
fn display_name_in(name: &str, table: &Map<String, Value>) -> Fallible<Option<String>> {
    match opt(table, "display-name") {
        None => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.clone())),
        Some(other) => err(format!("error: [inference.providers.{name}] display-name must be a non-empty string, the provider's \
                                    name to show (got {})", repr(other))),
    }
}

/// the name the front ends show for a provider and model: the legacy table's
/// own name when it is that table's model, else the first shorthand that is
/// exactly the pair, else `provider/model`
fn label_for(providers: Option<&Map<String, Value>>, provider: &str, table: &Map<String, Value>, entries: &ModelEntries,
             pick: &Pick) -> String {
    if pick.configured {
        if !table.contains_key("models") {
            return provider.to_string();
        }
        let mut names: Vec<&String> = providers.into_iter().flatten().map(|(n, _)| n).collect();
        names.sort();
        let exact = names.into_iter().find(|n| {
            let t = providers.and_then(|p| p.get(*n)).and_then(Value::as_object);
            t.is_some_and(|t| t.len() == 2 && opt(t, "provider").and_then(Value::as_str) == Some(provider)
                && opt(t, "model").and_then(Value::as_str).is_some_and(|m| pick_model(entries, m).name == pick.name))
        });
        if let Some(n) = exact {
            return n.clone();
        }
    }
    format!("{provider}/{}", pick.name)
}

/// the API key for a table asked for: under its own name, else its provider's
fn credential(credentials: &Value, asked: &str, provider: &str) -> Option<String> {
    [asked, provider].iter().find_map(|s| lookup_credential(credentials, &format!("inference.providers.{s}")))
}

fn opt<'a>(table: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    table.get(key).filter(|v| !v.is_null())
}

/// a provider table's harness-side settings: compact-at-tokens and
/// idle-compact-min-tokens positive integers, as the global
/// [agent.context] ones must be; prompt-cache-ttl one of CACHE_TTLS;
/// idle-compact a boolean
fn tuning_of(name: &str, table: &Map<String, Value>) -> Fallible<Tuning> {
    let invalid = |key: &str, other: &Value, expected: &str| -> Fatal {
        Fatal::Message(format!("error: invalid [inference.providers.{name}] {key} in {}: {} --- expected {expected}",
                               config::tiers::file_of(&["inference", "providers", name, key]), repr(other)))
    };
    let positive = |key: &str| -> Fallible<Option<i64>> {
        match opt(table, key) {
            None => Ok(None),
            Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n > 0) => Ok(n.as_i64()),
            Some(other) => Err(invalid(key, other, "a positive integer")),
        }
    };
    let cache_ttl = match opt(table, "prompt-cache-ttl") {
        None => None,
        Some(other) => match other.as_str().and_then(|s| CACHE_TTLS.iter().find(|(t, _)| *t == s)) {
            Some((_, ttl)) => Some(*ttl),
            None => return Err(invalid("prompt-cache-ttl", other, &CACHE_TTLS.map(|(t, _)| format!("\"{t}\"")).join(" | "))),
        },
    };
    let cache_points = match opt(table, "prompt-cache-points") {
        None => None,
        Some(other) => {
            // Claude Code refuses more than one: a refusal breaks every later request of the session
            let most = if opt(table, "protocol").and_then(Value::as_str) == Some(CLAUDE_CODE) { CLAUDE_CODE_CACHE_POINTS_MOST } else { CACHE_POINTS_MOST };
            match other.as_u64().filter(|n| *n <= u64::from(most)) {
                Some(n) => Some(n as u8),
                None => return Err(invalid("prompt-cache-points", other, &format!("an integer from 0 to {most}"))),
            }
        }
    };
    let idle_compact = match opt(table, "idle-compact") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(other) => return Err(invalid("idle-compact", other, "true or false")),
    };
    Ok(Tuning { compact_at: positive("compact-at-tokens")?, cache_ttl, cache_points, idle_compact, idle_compact_min: positive("idle-compact-min-tokens")?,
                  cold_resume_min: positive("cold-resume-min-tokens")? })
}

/// startup: every defined table and configured model resolves, with its
/// harness-side settings, so a bad one fails now, not at the /provider or
/// /model switch that would bind it
fn check_providers(api: &Map<String, Value>) -> Fallible<()> {
    fn check_effort(binding: &Binding, flat: &Map<String, Value>) -> Fallible<()> {
        if binding.model.is_empty() {
            return Ok(());
        }
        let protocol = opt(flat, "protocol").and_then(Value::as_str).unwrap_or_default();
        require_effort(&binding.provider, protocol, &binding.model, flat)
    }
    for (name, table) in providers_of(api).into_iter().flatten() {
        let Some(table) = table.as_object() else { continue };
        let (binding, flat) = resolve_binding(api, name, None)?;
        tuning_of(&binding.provider, &flat)?;
        // a model whose effort a tier gives is checked through that tier below; asked for by name it is checked at bind
        let by_tier = |model: &str| tier_effort_for_model(api, name, model);
        if !by_tier(&binding.model) {
            check_effort(&binding, &flat)?;
        }
        if !is_shorthand(table) {
            check_tiers(name, table, &model_entries(name, table)?)?;
            for (model, _) in model_entries(name, table)? {
                let (binding, flat) = resolve_binding(api, name, Some(&model))?;
                tuning_of(&binding.provider, &flat)?;
                if !by_tier(&binding.model) {
                    check_effort(&binding, &flat)?;
                }
            }
            let tiers = opt(table, "tiers").and_then(Value::as_object).into_iter().flatten();
            for (tier, entry) in tiers {
                if let Some(model) = tier_entry_model(entry) {
                    let (binding, flat) = resolve_binding_for(api, name, Some(model), Some(tier))?;
                    check_effort(&binding, &flat)?;
                }
            }
        }
    }
    Ok(())
}

/// whether some tier of `provider` maps to the model `model` (by name) and gives it an effort
fn tier_effort_for_model(api: &Map<String, Value>, provider: &str, model: &str) -> bool {
    let tiers = providers_of(api).and_then(|p| p.get(provider)).and_then(Value::as_object)
        .and_then(|t| opt(t, "tiers")).and_then(Value::as_object);
    tiers.into_iter().flat_map(|t| t.keys()).any(|tier| {
        tier_model_in(api, provider, tier).as_deref() == Some(model) && tier_effort_in(api, provider, tier).is_some()
    })
}

/// a Claude model (protocol claude-code or anthropic-messages) must resolve an
/// effort from its model, its tier or its provider: no effort is built into code
fn require_effort(name: &str, protocol: &str, model: &str, flat: &Map<String, Value>) -> Fallible<()> {
    if protocol != CLAUDE_CODE && protocol != "anthropic-messages" {
        return Ok(());
    }
    // claude-code reads only `effort`; anthropic-messages `effort` or `anthropic-effort`
    let keys: &[&str] = if protocol == CLAUDE_CODE { &["effort"] } else { &["effort", "anthropic-effort"] };
    if keys.iter().any(|k| opt(flat, k).is_some()) {
        return Ok(());
    }
    err(no_effort(name, model))
}

fn no_effort(name: &str, model: &str) -> String {
    format!("error: [inference.providers.{name}] model {model} has no effort --- set effort on the provider, the model \
             or the tier, in {}", config::tiers::file_of(&["inference", "providers", name]))
}

/// a provider's `tiers` table: each value names one of its models, or is a table of the `model` and an `effort`
fn check_tiers(name: &str, table: &Map<String, Value>, entries: &ModelEntries) -> Fallible<()> {
    let Some(raw) = opt(table, "tiers") else { return Ok(()) };
    let Value::Object(tiers) = raw else {
        return err(format!("error: [inference.providers.{name}] tiers in {} must be a table of tier = \"model\" or tier = {{ model = \"model\", effort = \"high\" }}",
                           config::tiers::file_of(&["inference", "providers", name, "tiers"])));
    };
    let models: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    for (tier, model) in tiers {
        let file = config::tiers::file_of(&["inference", "providers", name, "tiers", tier]);
        if tier.is_empty() || tier.contains(char::is_whitespace) {
            return err(format!("error: [inference.providers.{name}] tiers in {file} has the tier name {} --- a tier is a word, \
                                such as large", repr(&Value::String(tier.clone()))));
        }
        if let Value::Object(entry) = model {
            if let Some(key) = entry.keys().find(|k| *k != "model" && *k != "effort") {
                return err(format!("error: [inference.providers.{name}] tiers.{tier} in {file} has the key '{key}' --- a tier's table \
                                    takes model and effort"));
            }
            if let Some(effort) = entry.get("effort").filter(|e| e.as_str().is_none_or(|s| !EFFORTS.contains(&s))) {
                return err(format!("error: invalid [inference.providers.{name}] tiers.{tier} effort in {file}: {} --- expected {}",
                                   repr(effort), EFFORTS.join(" | ")));
            }
        }
        let Some(model) = tier_entry_model(model) else {
            return err(format!("error: [inference.providers.{name}] tiers.{tier} in {file} must be the name of one of its \
                                models{} (got {})", if model.is_object() { " --- a tier's table needs its `model`" } else { "" }, repr(model)));
        };
        if !pick_model(entries, model).configured {
            return err(format!("error: [inference.providers.{name}] tiers.{tier} in {file} names '{model}', which is not a \
                                model of {name}{} --- its models: {}", config::diagnose::did_you_mean(model, models.clone()),
                               models.join(", ")));
        }
    }
    Ok(())
}

/// the model of `provider` (a provider's table name) that `tier` maps to in `api`, by name
fn tier_model_in(api: &Map<String, Value>, provider: &str, tier: &str) -> Option<String> {
    let table = providers_of(api)?.get(provider)?.as_object()?;
    if is_shorthand(table) {
        return None; // a shorthand names its pair: no tier moves it
    }
    let model = tier_entry_model(opt(table, "tiers")?.as_object()?.get(tier)?)?;
    let entries = model_entries(provider, table).ok()?;
    Some(pick_model(&entries, model).name)
}

/// the model a `tiers` value names: the value is the model's name, or a table with it as `model`
fn tier_entry_model(value: &Value) -> Option<&str> {
    match value {
        Value::Object(entry) => entry.get("model").and_then(Value::as_str),
        other => other.as_str(),
    }.filter(|m| !m.is_empty())
}

/// the effort `tier` gives on `provider` (a table with an `effort`), when it names one
fn tier_effort_in(api: &Map<String, Value>, provider: &str, tier: &str) -> Option<String> {
    let table = providers_of(api)?.get(provider)?.as_object()?;
    if is_shorthand(table) {
        return None;
    }
    opt(table, "tiers")?.as_object()?.get(tier)?.as_object()?.get("effort")?.as_str().map(String::from)
}

/// every tier name some provider of `api` maps, sorted
fn tier_names_in(api: &Map<String, Value>) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for table in providers_of(api).into_iter().flatten().filter_map(|(_, t)| t.as_object()) {
        if let Some(tiers) = opt(table, "tiers").and_then(Value::as_object) {
            names.extend(tiers.keys().cloned());
        }
    }
    names.into_iter().collect()
}

/// the model and the tier an unasked-for model falls to: the config's `[inference] tier` mapped through `name`,
/// when it maps one (None for both when [inference] sets no tier, or `name` has no model for it)
fn chain_tier_pick(api: &Map<String, Value>, name: &str) -> (Option<String>, Option<String>) {
    let Some(tier) = opt(api, "tier").and_then(Value::as_str).filter(|t| !t.is_empty()) else { return (None, None) };
    match tier_model_in(api, name, tier) {
        Some(model) => (Some(model), Some(tier.to_string())),
        None => (None, None),
    }
}

/// bind the provider and model `api` asks for, and its harness-side settings; `tier` is the tier an override took
/// its model from, else the config's tier when that is where the model came from
fn bind(api: &Map<String, Value>, credentials: &Value, allowed: &Allowed, tier: Option<&str>) -> Fallible<()> {
    let name = chosen_name(api)?;
    let chosen = chosen_model(api).map(String::from);
    let (from_tier, chain_tier) = if chosen.is_some() { (None, None) } else { chain_tier_pick(api, &name) };
    let requested = chosen.or(from_tier);
    let tier = tier.map(String::from).or(chain_tier);
    let requested = requested.as_deref();
    let (binding, flat) = resolve_binding_for(api, &name, requested, tier.as_deref())?;
    ensure_binding_allowed(api, &name, requested, &binding, allowed)?;
    let provider = build_provider(credentials, &name, &binding, &flat)?;
    let tuning = tuning_of(&binding.provider, &flat)?;
    *BINDING.write().expect("binding lock") = Some(binding);
    *TUNING.write().expect("tuning lock") = tuning;
    set_active_tier(tier);
    set_provider(provider);
    Ok(())
}

/// build the provider and model `api["provider"]` and `api["model"]` name,
/// validating their settings
pub fn api_provider(api: &Map<String, Value>, credentials: &Value) -> Fallible<ApiProvider> {
    let name = chosen_name(api)?;
    let (binding, flat) = resolve_binding(api, &name, chosen_model(api))?;
    build_provider(credentials, &name, &binding, &flat)
}

/// the ApiProvider for a resolved binding: `table` is its flat settings; `asked`
/// the table name the request named (its key may be under that name)
fn build_provider(credentials: &Value, asked: &str, binding: &Binding,
                  table: &Map<String, Value>) -> Fallible<ApiProvider> {
    let name = binding.provider.as_str();
    let protocol = match opt(table, "protocol").and_then(Value::as_str).filter(|p| PROTOCOLS.contains(p)) {
        Some(p) => p.to_string(),
        None => return err(format!("error: [inference.providers.{name}] protocol must be {} (got {})",
                                   PROTOCOLS.join(" | "), repr(table.get("protocol").unwrap_or(&Value::Null)))),
    };
    if protocol == CLAUDE_CODE {
        let mut provider = claude_code_provider(name, table)?;
        provider.name = binding.label.clone();
        return Ok(provider);
    }
    let Some(url) = opt(table, "api-url").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return err(format!("error: [inference.providers.{name}] requires api-url --- the full endpoint, e.g. \
                            'https://api.anthropic.com/v1/messages'"));
    };
    let Some(model) = opt(table, "model").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return err(format!("error: [inference.providers.{name}] requires model --- the provider's model id"));
    };
    require_effort(name, &protocol, model, table)?;
    let auth_raw = opt(table, "auth").filter(|v| crate::truthy(v)).cloned()
        .unwrap_or_else(|| Value::String(if protocol == "anthropic-messages" { "x-api-key" } else { "bearer" }.into()));
    let Some(auth) = auth_raw.as_str().filter(|a| AUTH_SCHEMES.contains(a)) else {
        return err(format!("error: [inference.providers.{name}] auth must be {} (got {})", AUTH_SCHEMES.join(" | "), repr(&auth_raw)));
    };
    let headers = match opt(table, "headers").filter(|v| crate::truthy(v)) {
        None => Vec::new(),
        Some(Value::Object(h)) if h.values().all(Value::is_string) => {
            h.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string())).collect()
        }
        Some(_) => return err(format!("error: [inference.providers.{name}] headers must be a table of string = \"string\"")),
    };

    let anthropic_max_tokens = match opt(table, "anthropic-max-tokens") {
        None => None,
        Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n > 0) => n.as_i64(),
        Some(other) => return err(format!("error: invalid [inference.providers.{name}] anthropic-max-tokens: {} --- \
                                           expected a positive integer", repr(other))),
    };
    if anthropic_max_tokens.is_some() && protocol != "anthropic-messages" {
        return err(format!("error: [inference.providers.{name}] anthropic-max-tokens only applies to the \
                            anthropic-messages protocol (chat-completions hosts reject it; remove it or set it to null)"));
    }
    let openai_service_tier = match opt(table, "openai-service-tier") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => return err(format!("error: [inference.providers.{name}] openai-service-tier must be a string (got {})", repr(other))),
    };
    if openai_service_tier.is_some() && protocol != "openai-chat-completions" {
        return err(format!("error: [inference.providers.{name}] openai-service-tier only applies to the \
                            openai-chat-completions protocol (remove it or set it to null)"));
    }
    let effort_value = |key: &str| -> Fallible<Option<String>> {
        match opt(table, key) {
            None => Ok(None),
            Some(Value::String(s)) if EFFORTS.contains(&s.as_str()) => Ok(Some(s.clone())),
            Some(other) => err(format!("error: invalid [inference.providers.{name}] {key}: {} --- expected {}",
                                       repr(other), EFFORTS.join(" | "))),
        }
    };
    let mut anthropic_effort = effort_value("anthropic-effort")?;
    if anthropic_effort.is_some() && protocol != "anthropic-messages" {
        return err(format!("error: [inference.providers.{name}] anthropic-effort only applies to the anthropic-messages \
                            protocol (chat-completions hosts take reasoning_effort instead; remove it or set it to null)"));
    }
    let effort = effort_value("effort")?;
    let mut openai_reasoning_effort = effort_value("openai-reasoning-effort")?;
    // the protocol-neutral spelling folds into whichever key the protocol takes;
    // it must not coexist with the specific key it would shadow
    if let Some(effort) = effort {
        let specific = if protocol == "anthropic-messages" { "anthropic-effort" } else { "openai-reasoning-effort" };
        if opt(table, specific).is_some() {
            return err(format!("error: [inference.providers.{name}] has both effort and {specific} --- the same setting \
                                twice: set one, not both"));
        }
        if protocol == "anthropic-messages" {
            anthropic_effort = Some(effort);
        } else {
            openai_reasoning_effort = Some(effort);
        }
    }
    if openai_reasoning_effort.is_some() && protocol != "openai-chat-completions" {
        return err(format!("error: [inference.providers.{name}] openai-reasoning-effort only applies to the \
                            openai-chat-completions protocol (messages hosts take a thinking budget instead; remove it \
                            or set it to null)"));
    }
    let thinking = opt(table, "anthropic-thinking");
    if thinking.is_some() && protocol != "anthropic-messages" {
        return err(format!("error: [inference.providers.{name}] anthropic-thinking only applies to the anthropic-messages \
                            protocol (remove it)"));
    }
    // a default, against the all-config-explicit rule: the API's own default
    // (display "omitted") streams no thinking text at all
    let anthropic_thinking = match thinking {
        None if protocol == "anthropic-messages" => Some(json!({"type": "adaptive", "display": "summarized"})),
        None | Some(Value::Bool(false)) => None,
        Some(t @ Value::Object(o)) if o.get("type").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) => Some(t.clone()),
        Some(other) => return err(format!("error: invalid [inference.providers.{name}] anthropic-thinking: {} --- expected \
                                           the API's thinking object as a table, e.g. {{ type = \"adaptive\", display = \
                                           \"summarized\" }}, or false to send none", repr(other))),
    };
    let fireworks_session_affinity = match opt(table, "fireworks-session-affinity") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(other) => return err(format!("error: [inference.providers.{name}] fireworks-session-affinity must be true or \
                                           false (got {})", repr(other))),
    };
    tuning_of(name, table)?;
    // the lifetime an anthropic-messages provider states is the one the core asks for
    let anthropic_cache_ttl = opt(table, "prompt-cache-ttl").and_then(Value::as_str).filter(|_| protocol == "anthropic-messages")
        .map(String::from);
    let api_key = credential(credentials, asked, name);
    Ok(ApiProvider {
        name: binding.label.clone(),
        protocol,
        auth: auth.to_string(),
        api_url: url.to_string(),
        model: model.to_string(),
        api_key,
        anthropic_max_tokens,
        openai_service_tier,
        headers,
        fireworks_session_affinity,
        anthropic_effort,
        anthropic_thinking,
        openai_reasoning_effort,
        anthropic_cache_ttl,
    })
}

/// a `protocol = "claude-code"` table: the model (required), an effort, and
/// the harness-side settings; the API-only keys are errors. It binds as an
/// ApiProvider with no endpoint, which says the claude core runs it: `effort`
/// rides in `anthropic_effort`, the one effort field the type has
fn claude_code_provider(name: &str, table: &Map<String, Value>) -> Fallible<ApiProvider> {
    let mut api_only: Vec<&String> = table.keys().filter(|k| !CLAUDE_CODE_KEYS.contains(&k.as_str()) && opt(table, k).is_some()).collect();
    if !api_only.is_empty() {
        api_only.sort();
        return err(format!("error: [inference.providers.{name}] sets {} --- not for protocol \"{CLAUDE_CODE}\": Claude Code \
                            brings its own login, endpoint and cache; its table takes {}",
                           api_only.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", "), CLAUDE_CODE_KEYS.join(", ")));
    }
    let Some(model) = opt(table, "model").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return err(format!("error: [inference.providers.{name}] requires model --- Claude Code's model, e.g. \
                            'claude-opus-5-5'"));
    };
    let effort = match opt(table, "effort") {
        Some(Value::String(s)) if EFFORTS.contains(&s.as_str()) => s.clone(),
        Some(other) => return err(format!("error: invalid [inference.providers.{name}] effort: {} --- expected {}",
                                          repr(other), EFFORTS.join(" | "))),
        None => return err(no_effort(name, model)),
    };
    tuning_of(name, table)?;
    Ok(claude_code_binding(name, model, effort))
}

/// the ApiProvider that stands for a claude-code provider
pub fn claude_code_binding(name: &str, model: &str, effort: String) -> ApiProvider {
    ApiProvider { name: name.into(), protocol: CLAUDE_CODE.into(), auth: String::new(), api_url: String::new(), model: model.into(),
                  api_key: None, anthropic_max_tokens: None, openai_service_tier: None, headers: Vec::new(),
                  fireworks_session_affinity: false, anthropic_effort: Some(effort), anthropic_thinking: None,
                  openai_reasoning_effort: None, anthropic_cache_ttl: None }
}

fn lookup_credential(credentials: &Value, section: &str) -> Option<String> {
    let mut node = credentials;
    for part in section.split('.') {
        node = node.as_object()?.get(part)?;
    }
    match node.as_object()?.get("api-key")? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        v if crate::truthy(v) => Some(microprotocol_util::pyfmt::py_str(v)),
        _ => None,
    }
}

/// startup: the merged [inference] table's pick and restriction; refuse a
/// disallowed pick, bind PROVIDER
pub fn load(settings: &Map<String, Value>, credentials: &Value) -> Fallible<Inference> {
    let inference = parse(settings)?;
    bind(&inference.table, credentials, &inference.allowed, None)?;
    Ok(inference)
}

/// the merged [inference] table checked, with no provider bound: what
/// `--check-data` runs (it binds nothing and writes nothing)
pub fn parse(settings: &Map<String, Value>) -> Fallible<Inference> {
    let mut table = match settings.get("inference") {
        None => Map::new(),
        Some(Value::Object(t)) => t.clone(),
        Some(_) => return err(format!("error: [inference] in {} must be a table", config::tiers::file_of(&["inference"]))),
    };
    let defined: BTreeSet<String> = table.get("providers").and_then(Value::as_object)
        .map(|p| p.keys().cloned().collect()).unwrap_or_default();
    let allowed = match table.remove("allowed-providers") {
        None => None,
        Some(raw) => parse_allowed_providers(&raw, &defined)?,
    };
    let default_provider = table.get("provider").map(microprotocol_util::pyfmt::py_str).unwrap_or_else(|| "None".into());
    let default_model = chosen_model(&table).map(String::from);
    check_providers(&table)?;
    let default_tier = chain_tier(&table)?;
    let emergency_provider = chain_emergency_provider(&table)?;
    let emergency_tier = chain_tier_key(&table, "emergency-tier")?;
    Ok(Inference { table, allowed, default_provider, default_model, default_tier, emergency_provider, emergency_tier })
}

/// `[inference] emergency-provider`: the name of a provider table that is not a Claude Code one (it is what runs when Claude is
/// limited, so it cannot be Claude)
fn chain_emergency_provider(table: &Map<String, Value>) -> Fallible<Option<String>> {
    let Some(raw) = opt(table, "emergency-provider") else { return Ok(None) };
    let file = config::tiers::file_of(&["inference", "emergency-provider"]);
    let Some(name) = raw.as_str().filter(|n| !n.is_empty()) else {
        return err(format!("error: [inference] emergency-provider in {file} must be the name of a provider table (got {})", repr(raw)));
    };
    let defined: Vec<&String> = providers_of(table).map(|p| p.keys().collect()).unwrap_or_default();
    if !defined.iter().any(|d| d.as_str() == name) {
        return err(format!("error: [inference] emergency-provider in {file} is '{name}', which no [inference.providers.<name>] table \
                            defines{} --- providers: {}",
                           config::diagnose::did_you_mean(name, defined.iter().map(|d| d.as_str()).collect::<Vec<&str>>()),
                           defined.iter().map(|d| d.as_str()).collect::<Vec<&str>>().join(", ")));
    }
    if protocol_in(table, name).as_deref() == Some(CLAUDE_CODE) {
        return err(format!("error: [inference] emergency-provider in {file} is '{name}', a Claude Code provider: the emergency \
                            provider is what agents run on when Claude is limited, so it must be an API provider"));
    }
    Ok(Some(name.to_string()))
}

/// `[inference] tier`: a word that some provider maps
fn chain_tier(table: &Map<String, Value>) -> Fallible<Option<String>> {
    chain_tier_key(table, "tier")
}

/// `[inference] KEY` (`tier`, `emergency-tier`): a word that some provider maps
fn chain_tier_key(table: &Map<String, Value>, key: &str) -> Fallible<Option<String>> {
    let Some(raw) = opt(table, key) else { return Ok(None) };
    let file = config::tiers::file_of(&["inference", key]);
    let Some(tier) = raw.as_str().filter(|t| !t.is_empty() && !t.contains(char::is_whitespace)) else {
        return err(format!("error: [inference] {key} in {file} must be a tier name, a word such as large (got {})", repr(raw)));
    };
    let known = tier_names_in(table);
    if !known.contains(&tier.to_string()) {
        return err(format!("error: [inference] {key} in {file} is '{tier}', which no provider maps (a provider's `tiers` table \
                            names its model for each tier){} --- tiers: {}",
                           config::diagnose::did_you_mean(tier, known.iter().map(String::as_str).collect::<Vec<&str>>()), known.join(", ")));
    }
    Ok(Some(tier.to_string()))
}

/// rebind PROVIDER to the named table and model (None = the table's own
/// default, not the config's pick) --- the --provider and --model flags at
/// launch, and /provider and /model mid-session. the allowed-providers
/// restriction guards the rebind.
pub fn override_binding(name: &str, model: Option<&str>) -> Fallible<()> {
    override_binding_for(name, model, None)
}

/// as `override_binding`, for a model that came from `tier` (which the wire's `provider-changed` then carries)
pub fn override_binding_for(name: &str, model: Option<&str>, tier: Option<&str>) -> Fallible<()> {
    let inference = live::live();
    let mut table = inference.table.clone();
    table.insert("provider".into(), Value::String(name.into()));
    table.remove("tier"); // the caller has resolved the tier: the model is its answer
    match model {
        Some(model) => table.insert("model".into(), Value::String(model.into())),
        None => table.remove("model"),
    };
    bind(&table, &config::cfg().credentials, &inference.allowed, tier)
}

/// the binding a table name and model resolve to, without binding it
pub fn resolve_pair(name: &str, model: Option<&str>) -> Fallible<Binding> {
    resolve_binding(&live::live().table, name, model).map(|(binding, _)| binding)
}

/// the `[inference] tier` the config's files name, if any
pub fn default_tier() -> Option<String> {
    live::live().default_tier.clone()
}

/// the merged [inference] table as it stands (the providers, the pick, the tier)
pub fn live_table() -> Map<String, Value> {
    live::live().table.clone()
}

/// every tier name some provider maps, sorted
pub fn tier_names() -> Vec<String> {
    tier_names_in(&live::live().table)
}

/// the model of `provider` (a provider's name, or a shorthand's, which names its provider's) that `tier` maps to; None
/// when the provider maps no model for it, or the name is a shorthand
pub fn tier_model(provider: &str, tier: &str) -> Option<String> {
    tier_model_in(&live::live().table, provider, tier)
}

/// the effort `tier` gives on `provider` (a provider's name), when its `tiers` entry names one; the model's own
/// setting still wins over it
pub fn tier_effort(provider: &str, tier: &str) -> Option<String> {
    tier_effort_in(&live::live().table, provider, tier)
}

/// the model and tier the config's own `[inference] tier` picks on `provider`, when it does
pub fn chain_tier_model(provider: &str) -> Option<(String, String)> {
    let (model, tier) = chain_tier_pick(&live::live().table, provider);
    model.zip(tier)
}

/// rebind to the named table with its own default model
pub fn override_provider(name: &str) -> Fallible<()> {
    override_binding(name, None)
}

/// the [inference] state that stands now (the frozen one, or the last refresh's): what the start's resolution reads
pub fn live_inference() -> &'static Inference {
    live::live()
}

/// the [inference] model the config picks, if it picks one
pub fn default_model() -> Option<String> {
    live::live().default_model.clone()
}

/// the provider the config's tiers resolve (the most specific tier that sets one)
pub fn default_provider_name() -> String {
    live::live().default_provider.clone()
}

/// the [inference.providers.<name>] tables the config defines, sorted
pub fn provider_names() -> Vec<String> {
    let mut names: Vec<String> = live::live().table.get("providers").and_then(Value::as_object)
        .map(|p| p.keys().cloned().collect()).unwrap_or_default();
    names.sort();
    names
}

/// the real providers (tables with an endpoint, not shorthands), sorted
pub fn real_provider_names() -> Vec<String> {
    names_where(|t| !is_shorthand(t))
}

/// the `api-url` of each provider the session may use (an allowed real
/// provider that has one), sorted by provider name: the hosts the cores' proxy
/// listener must reach. A claude-code provider has none (Claude Code's host is fixed)
pub fn provider_api_urls() -> Vec<String> {
    let allowed = &live::live().allowed;
    let tables = providers_of(&live::live().table);
    real_provider_names().into_iter().filter(|n| allowed.as_ref().is_none_or(|a| a.contains(n)))
        .filter_map(|n| tables.and_then(|p| p.get(&n)).and_then(Value::as_object).and_then(|t| opt(t, "api-url")).and_then(Value::as_str)
            .filter(|u| !u.is_empty()).map(str::to_string))
        .collect()
}

/// the shorthands (tables naming a provider and a model), sorted
pub fn shorthand_names() -> Vec<String> {
    names_where(is_shorthand)
}

fn names_where(keep: impl Fn(&Map<String, Value>) -> bool) -> Vec<String> {
    names_where_in(&live::live().table, keep)
}

/// [`names_where`] in the [inference] table `api`
fn names_where_in(api: &Map<String, Value>, keep: impl Fn(&Map<String, Value>) -> bool) -> Vec<String> {
    let mut names: Vec<String> = providers_of(api).into_iter().flatten()
        .filter(|(_, t)| t.as_object().is_some_and(&keep)).map(|(n, _)| n.clone()).collect();
    names.sort();
    names
}

/// the provider a table name stands for: a shorthand's provider, else itself
pub fn provider_of(name: &str) -> String {
    provider_in(&live::live().table, name)
}

/// [`provider_of`] in the [inference] table `api`
fn provider_in(api: &Map<String, Value>, name: &str) -> String {
    providers_of(api).and_then(|p| p.get(name)).and_then(Value::as_object)
        .and_then(|t| opt(t, "provider").and_then(Value::as_str)).unwrap_or(name).to_string()
}

/// the models of a provider (or of a shorthand's provider), sorted by name
pub fn models_of(provider: &str) -> Vec<ModelInfo> {
    models_in(&live::live().table, provider)
}

/// [`models_of`] in the [inference] table `api`
fn models_in(api: &Map<String, Value>, provider: &str) -> Vec<ModelInfo> {
    let provider = provider_in(api, provider);
    let Some(table) = providers_of(api).and_then(|p| p.get(&provider)).and_then(Value::as_object) else { return Vec::new() };
    model_entries(&provider, table).unwrap_or_default().into_iter()
        .map(|(name, entry)| ModelInfo { id: entry.get("id").and_then(Value::as_str).unwrap_or(&name).to_string(), name })
        .collect()
}

/// the model a provider runs when nothing asks for another
pub fn default_model_of(provider: &str) -> Option<String> {
    let api = &live::live().table;
    let provider = provider_of(provider);
    let table = providers_of(api)?.get(&provider)?.as_object()?;
    default_model_name(table, &model_entries(&provider, table).ok()?)
}

/// whether the provider has a configured model of that name
pub fn has_model(provider: &str, model: &str) -> bool {
    models_of(provider).iter().any(|m| m.name == model)
}

pub fn allowed_providers() -> Option<BTreeSet<String>> {
    live::live().allowed.clone()
}

/// the one provider whose name matches `fragment` (case-insensitive): an exact
/// name wins; otherwise every whitespace-separated word must appear in the
/// name, and exactly one name may do it. zero or several matches is None.
pub fn resolve_provider_name_in(names: &[String], fragment: &str) -> Option<String> {
    let lowered = fragment.to_lowercase();
    if let Some(exact) = names.iter().find(|n| n.to_lowercase() == lowered) {
        return Some(exact.clone());
    }
    let words: Vec<&str> = lowered.split_whitespace().collect();
    if words.is_empty() {
        return None; // the empty fragment would match everything
    }
    let matches: Vec<&String> = names.iter().filter(|n| words.iter().all(|w| n.to_lowercase().contains(w))).collect();
    (matches.len() == 1).then(|| matches[0].clone())
}

pub fn resolve_provider_name(fragment: &str) -> Option<String> {
    resolve_provider_name_in(&provider_names(), fragment)
}

#[cfg(test)]
mod tests;
