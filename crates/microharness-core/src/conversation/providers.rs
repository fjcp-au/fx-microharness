//! The conversation's provider and model pins and the /provider, /model,
//! /clear-provider and /clear-model commands: precedence is the --provider
//! and --model flags, then the pins, then the config chain.
//!
//! A conversation runs on a provider (an endpoint and its credentials) and a
//! model of it (docs/providers-and-models.md). `/provider` picks the provider
//! (a shorthand name picks a provider and model together), `/model` a model of
//! the provider it runs on, and each pins its choice to the conversation
//! (meta.json); the pins are both cleared by `/clear-provider`, the model
//! alone by `/clear-model`.
//!
//! A conversation may pin a tier instead (docs/model-tiers.md; `model_tiers`): a name each provider maps to one of its
//! models, so the agent follows the config's provider; a provider pin keeps it where it is, and a model pin wins over a tier.
//!
//! A `protocol = "claude-code"` provider is picked by its own name: the core
//! follows the provider, so picking one moves the conversation onto the claude
//! core (with its model), and picking an API provider moves it back onto the
//! micro core (`cores::moved`); a model change on the claude core restarts it.

use microharness_config::config::inference::{self, is_claude_code_table};
use crate::conversation::meta::Meta;
use microprotocol::agents::StartRefusal;
use crate::cores::{self, Core};
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::outline;
use microharness_config::config;
use crate::conversation::{self, system_prompt};

pub(crate) mod model_tiers;

/// one harness-voice line, separated from what came before it --- the /provider
/// replies and errors share the shape
fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity, });
}

/// every name /provider takes: the config's provider tables, sorted
pub fn names() -> Vec<String> {
    config::inference::provider_names()
}

/// what the conversation runs on now, as the front ends show it
pub(crate) fn label() -> String {
    config::inference::provider().name
}

/// a full name or a unique fragment, among every name /provider takes
fn resolve(arg: &str) -> Option<String> {
    let names = names();
    if names.iter().any(|n| n == arg) {
        return Some(arg.to_string());
    }
    config::inference::resolve_provider_name_in(&names, arg)
}

/// the model that applies on a provider, and the tier it came from when it came from one: the config crate's pure
/// resolution (`Inference::pick_for`), which `starts_with` runs for an agent that is not running
pub(crate) use inference::StartPick as Pick;

/// a configured model of `provider`, by name, id or a unique fragment of the name, on the config that stands now
fn resolve_model(provider: &str, arg: &str) -> Option<String> {
    inference::live_inference().resolve_model(provider, arg)
}

/// `Inference::pick_for` on the config that stands now
pub(crate) fn pick_for(provider: &str, flag: Option<String>, pin: Option<String>, tier: Option<&str>) -> Pick {
    inference::live_inference().pick_for(provider, flag, pin, tier)
}

/// `pick_for`'s model, for a caller that has no tier to give
fn model_for(provider: &str, flag: Option<String>, pin: Option<String>) -> Option<String> {
    pick_for(provider, flag, pin, None).model
}

/// `/provider [name]`: bare lists (active, pin, disallowed marked); with a name
/// (a full name or a unique fragment) rebinds the session and pins it. A
/// provider keeps the model the conversation runs on when it has one of that
/// name, else runs its default; a shorthand names its own model.
pub fn handle(arg: &str) {
    if arg.is_empty() {
        list();
        return;
    }
    let Some(target) = resolve(arg) else {
        notice(format!("[ERROR: no provider matches '{arg}' (unknown or ambiguous) --- /provider alone \
                                   lists the known names]"), Severity::Error);
        return;
    };
    if !crate::emergency_provider::end_for_pin() {
        return;
    }
    let before = inference::binding();
    let from = cores::current();
    let shorthand = inference::shorthand_names().contains(&target);
    let pins = Meta::read(&conversation::current_path());
    // an agent that follows a tier carries the tier, not the model it runs: pinning that model would leave the tier
    let follows_tier = pins.tier.is_some() && pins.model.is_none();
    let carried = (!shorthand && !follows_tier).then(|| before.model.clone()).filter(|m| inference::has_model(&target, m));
    let pick = pick_for(&target, carried.clone(), None, pins.tier.as_deref());
    if !switch(&target, pick.model.as_deref(), pick.tier.as_deref()) {
        return;
    }
    let moved = cores::moved(from);
    let _ = Meta::update(&conversation::current_path(), |m| {
        m.provider = Some(target.clone());
        m.model = carried.clone();
        if shorthand {
            m.tier = None; // the shorthand names the pair: a tier pin would only mislead
        }
    });
    let now = cores::current();
    if now == Core::Micro {
        system_prompt::rebuild();
    }
    let note = match &carried {
        Some(m) => format!("; model '{m}' carried over"),
        None if follows_tier => model_tiers::tier_note(&target, pins.tier.as_deref()),
        None if !shorthand && !before.model.is_empty() => format!("; '{}' is not a model of {target}, so it runs {}", before.model,
                                                                  inference::binding().model),
        None => String::new(),
    };
    outline!("[provider: {} ({}) --- {}pinned to this agent; /provider default returns to the config default{note}]",
             label(), config::inference::provider().model, takes_over(moved, now));
}

/// the bare /provider listing
fn list() {
    let active = inference::binding();
    let pinned = Meta::read(&conversation::current_path()).provider;
    let allowed = config::inference::allowed_providers();
    let shorthands = inference::shorthand_names();
    for name in names() {
        let blocked = allowed.as_ref().is_some_and(|a| !a.contains(&name));
        let is_active = if shorthands.contains(&name) { active.label == name } else { active.provider == name };
        let mut marks = if is_active && pinned.as_deref() == Some(name.as_str()) {
            "  <- active, pinned to this agent"
        } else if is_active {
            "  <- active"
        } else if pinned.as_deref() == Some(name.as_str()) {
            "  <- pinned to this agent"
        } else {
            ""
        }.to_string();
        if is_claude_code_table(&name) {
            marks.push_str(if cores::installed(Core::Claude) { "  (claude-code)" } else { "  (claude-code: not installed)" });
        }
        if blocked {
            marks.push_str("  (not in [inference] allowed-providers)");
        }
        outline!("  {name}{marks}");
    }
    if names().is_empty() {
        outline!("  (no [inference.providers.<name>] tables in the config)");
    }
}

/// what a move across cores adds to the reply
fn takes_over(moved: bool, core: Core) -> String {
    if moved { format!("the {} core takes over from the next message; ", core.name()) } else { String::new() }
}

/// /clear-provider: remove both pins --- the config chain applies again, core
/// included (the core follows the config's provider)
pub fn clear() {
    if !crate::emergency_provider::end_for_pin() {
        return;
    }
    let from = cores::current();
    let default = config::inference::default_provider_name();
    let pick = pick_for(&default, None, None, Meta::read(&conversation::current_path()).tier.as_deref());
    if !switch(&default, pick.model.as_deref(), pick.tier.as_deref()) {
        return;
    }
    let moved = cores::moved(from);
    write_pins(None, None);
    let now = cores::current();
    if now == Core::Micro {
        system_prompt::rebuild();
    }
    let when = if moved { format!("the {} core takes over from the next message", now.name()) } else { "from the next request".into() };
    outline!("[provider pin removed: {} (the config default) {when}]", label());
}

/// `/model [name]`: bare lists the active provider's models; with a name (a
/// full name, an id or a unique fragment of a configured model's name, else
/// the raw id of a model the config doesn't list) rebinds the session to that
/// model of the same provider and pins it.
pub fn handle_model(arg: &str) {
    let provider = inference::binding().provider;
    if arg.is_empty() {
        list_models(&provider);
        return;
    }
    if crate::emergency_provider::refuses_model_pin() {
        return;
    }
    let configured = resolve_model(&provider, arg);
    if configured.is_none() && arg.split_whitespace().count() != 1 {
        notice(format!("[ERROR: no model of '{provider}' matches '{arg}' (unknown or ambiguous), and it is not a model id --- \
                        /model alone lists the models]"), Severity::Error);
        return;
    }
    let model = configured.clone().unwrap_or_else(|| arg.to_string());
    let from = cores::current();
    if !switch(&provider, Some(&model), None) {
        return;
    }
    let moved = cores::moved(from);
    write_pins(Some(&provider), Some(&model));
    let now = cores::current();
    if now == Core::Micro {
        system_prompt::rebuild();
    }
    let id = config::inference::provider().model;
    let shown = if id == model { model.clone() } else { format!("{model} ({id})") };
    let unlisted = if configured.is_some() { String::new() } else {
        format!("not in the config for {provider}: sent to the endpoint as given, on the provider's own settings; ")
    };
    outline!("[model: {shown} --- {unlisted}{}pinned to this agent; /model default returns to the provider's default]",
             takes_over(moved, now));
}

/// the bare /model listing
fn list_models(provider: &str) {
    let active = inference::binding();
    let pinned = Meta::read(&conversation::current_path()).model;
    let default = model_for(provider, None, None).or_else(|| inference::default_model_of(provider));
    let models = inference::models_of(provider);
    outline!("models of {provider}:");
    for m in &models {
        let mut marks = Vec::new();
        if active.configured && active.model == m.name {
            marks.push("active");
        }
        if pinned.as_deref().is_some_and(|p| p == m.name || p == m.id) {
            marks.push("pinned to this agent");
        }
        if default.as_deref().is_some_and(|d| d == m.name || d == m.id) {
            marks.push("default");
        }
        let id = if m.id == m.name { String::new() } else { format!(" ({})", m.id) };
        let marks = if marks.is_empty() { String::new() } else { format!("  <- {}", marks.join(", ")) };
        outline!("  {}{id}{marks}", m.name);
    }
    if !active.configured && !active.model.is_empty() {
        outline!("  {}  <- active (not in the config: sent to the endpoint as given)", active.model);
    }
    if models.is_empty() && active.configured {
        outline!("  (no models configured for {provider})");
    }
}

/// /clear-model: remove the model pin --- the provider's default (or the
/// config's pick, for the config's provider) applies again
pub fn clear_model() {
    if crate::emergency_provider::refuses_model_pin() {
        return;
    }
    if Meta::read(&conversation::current_path()).model.is_none() {
        notice("[no model is pinned to this agent]".into(), Severity::Info);
        return;
    }
    let provider = inference::binding().provider;
    let from = cores::current();
    let pick = pick_for(&provider, None, None, Meta::read(&conversation::current_path()).tier.as_deref());
    if !switch(&provider, pick.model.as_deref(), pick.tier.as_deref()) {
        return;
    }
    let moved = cores::moved(from);
    let _ = Meta::update(&conversation::current_path(), |m| m.model = None);
    if cores::current() == Core::Micro {
        system_prompt::rebuild();
    }
    let when = if moved { format!("the {} core takes over from the next message", cores::current().name()) } else { "from the next request".into() };
    outline!("[model pin removed: {} ({}) --- the provider's default {when}]", inference::binding().model,
             config::inference::provider().model);
}

/// a /provider or /model (a name, or `default`) that would change the
/// core the conversation runs on, or the claude-code provider's model (its
/// model and effort start with the core): run by the model's slash tool
/// mid-turn it would swap the core under its own turn, so it waits for the
/// turn's end (as a conversation switch does)
pub fn crosses_cores(command: &str, arg: &str) -> bool {
    let active = inference::binding();
    let on_claude = cores::current() == Core::Claude;
    let crosses = |target: &str| {
        let to_claude = is_claude_code_table(target);
        (to_claude != on_claude) || (to_claude && target != active.provider && target != active.label)
    };
    match command {
        "provider" if arg.eq_ignore_ascii_case("default") => crosses(&config::inference::default_provider_name()),
        "provider" if !arg.is_empty() => resolve(arg).is_some_and(|t| crosses(&t)),
        "model" | "tier" if !arg.is_empty() => on_claude,
        _ => false,
    }
}

/// rebind only if the table parses, its API key is present (a claude-code
/// provider has none: Claude Code brings its own login) and, for one, the
/// claude core is installed; mid-session a refusal is reported and the session
/// stays on the provider it had.
pub fn switch(name: &str, model: Option<&str>, tier: Option<&str>) -> bool {
    let previous = inference::snapshot();
    let outcome = if is_claude_code_table(name) && !cores::installed(Core::Claude) {
        Err(microharness_config::config::Fatal::Message(format!("error: {} is not installed beside {} --- install the claude core",
                                                  Core::Claude.bin(), microprotocol::AGENT_BIN)))
    } else {
        config::inference::override_binding_for(name, model, tier).and_then(|_| config::inference::api_key().map(|_| ()))
    };
    if let Err(e) = outcome {
        let wanted = model.map(|m| format!("model '{m}' of provider '{name}'")).unwrap_or_else(|| format!("provider '{name}'"));
        inference::restore(previous);
        let message = e.to_string();
        notice(format!("[ERROR: cannot switch to {wanted}, staying on '{}': {}]", label(),
                       message.strip_prefix("error: ").unwrap_or(&message)), Severity::Error);
        return false;
    }
    true
}

/// the provider this conversation pins (meta.json), if it names a table
/// that exists
pub fn conversation_pin() -> Option<String> {
    let name = Meta::read(&conversation::current_path()).provider?;
    config::inference::provider_names().contains(&name).then_some(name)
}

/// the notice for a conversation whose pin names no table (a provider since
/// removed from the config): it runs on the config's provider instead
fn stale_pin_notice() -> Option<String> {
    let meta = Meta::read(&conversation::current_path());
    let was = match &meta.provider {
        Some(name) if !config::inference::provider_names().contains(name) => format!("provider '{name}'"),
        _ => return None,
    };
    let claude = config::inference::claude_code_names();
    let hint = if claude.is_empty() { String::new() } else { format!("; /provider {} puts it back on Claude Code", claude[0]) };
    Some(format!("[this agent was pinned to {was}, which no [inference.providers.<name>] table names now --- it runs on \
                  the config's provider ({}){hint}]", resolved().provider))
}

/// pin (name) or clear (None) the provider --- best-effort: a failed write costs the pin
pub fn write_pin(name: Option<&str>) {
    let _ = Meta::update(&conversation::current_path(), |m| m.provider = name.map(str::to_string));
}

/// `--pin-provider P` and `--pin-model M` of a launch, resolved as `/provider` and `/model` resolve them: the provider
/// a full name or a unique fragment, the model of that provider (or of the provider the launch runs on, when only a
/// model is pinned) a name, an id or a unique fragment, else a single word sent as the raw id. What the pins will
/// be, or the reason (`bad-provider` or `bad-model`) and the text for why the launch can't go on
pub fn resolve_launch_pins(provider: Option<&str>, model: Option<&str>) -> Result<(Option<String>, Option<String>), (StartRefusal, String)> {
    let provider = match provider {
        Some(arg) => Some(resolve(arg).ok_or_else(|| (StartRefusal::BadProvider, format!("no provider matches '{arg}' (unknown or ambiguous)")))?),
        None => None,
    };
    let model = match model {
        Some(arg) => {
            let on = provider.clone().or_else(inference::flag_provider).unwrap_or_else(inference::default_provider_name);
            match resolve_model(&on, arg) {
                Some(name) => Some(name),
                None if arg.split_whitespace().count() == 1 => Some(arg.to_string()),
                None => return Err((StartRefusal::BadModel,
                                    format!("no model of '{on}' matches '{arg}' (unknown or ambiguous), and it is not a model id"))),
            }
        }
        None => None,
    };
    Ok((provider, model))
}

/// write a launch's resolved pins (`resolve_launch_pins`) into the conversation's meta.json; one given alone leaves
/// the other as it was, except that a model pinned alone is kept beside the provider it was resolved on, as `/model` does
pub fn write_launch_pins(provider: Option<&str>, model: Option<&str>) {
    if provider.is_none() && model.is_none() {
        return;
    }
    let on = provider.map(str::to_string).or_else(|| model.map(|_| inference::flag_provider().unwrap_or_else(inference::default_provider_name)));
    let _ = Meta::update(&conversation::current_path(), |m| {
        if on.is_some() {
            m.provider = on;
        }
        if model.is_some() {
            m.model = model.map(str::to_string);
        }
    });
}

/// pin or clear both: the provider and its model
pub fn write_pins(provider: Option<&str>, model: Option<&str>) {
    let _ = Meta::update(&conversation::current_path(), |m| {
        m.provider = provider.map(str::to_string);
        m.model = model.map(str::to_string);
    });
}

/// what the flags, the pins and the config chain make of a conversation: the provider (a table name) and the model asked
/// of it (None: its own default), with the tier it came from
pub(crate) use inference::Resolved;

/// the launch's flags over `meta`'s pins over the config chain: `Inference::resolve` on the config that stands now. The
/// agent's role's tier comes right after its own tier pin (135630): it stands in for a tier pin the agent has not got
pub(crate) fn resolved_from(meta: &Meta) -> Resolved {
    let role_tier = if meta.tier.is_none() { crate::roles::config().tier } else { None };
    let with_role;
    let meta = match role_tier {
        Some(tier) => {
            with_role = Meta { tier: Some(tier), ..meta.clone() };
            &with_role
        }
        None => meta,
    };
    inference::live_inference().resolve(meta, config::inference::flag_provider(), config::inference::flag_model())
}

fn resolved() -> Resolved {
    resolved_from(&Meta::read(&conversation::current_path()))
}

/// the launch's flag: rebind to --provider's table, on --model's model (or
/// the table's own; the conversation's pins come after, in `apply`)
pub fn bind_flag(provider: &str) -> microharness_config::config::Fallible<()> {
    let pick = pick_for(provider, config::inference::flag_model(), None, None);
    config::inference::override_binding_for(provider, pick.model.as_deref(), pick.tier.as_deref())
}

/// startup: rebind to the precedence's pick (fatal if refused, like the launch). A tier pin in the old names is renamed
/// first (`model_tiers::migrate_tier_names`), then an old shorthand pin becomes a tier pin (`model_tiers::migrate_pin`),
/// each once
pub fn apply() -> microharness_config::config::Fallible<()> {
    model_tiers::migrate_tier_names();
    model_tiers::migrate_pin();
    if let Some(text) = stale_pin_notice() {
        notice(text, Severity::Warning);
    }
    crate::emergency_provider::reconcile();
    let meta = Meta::read(&conversation::current_path());
    // an agent switched to the emergency provider starts on it: the binding below is that provider's
    inference::set_emergency_active(inference::live_inference().emergency_in(&meta));
    let Resolved { provider, pick } = resolved_from(&meta);
    if let Some(text) = model_tiers::unmapped_tier_notice(&provider, &meta) {
        notice(text, Severity::Warning);
    }
    if let Some(text) = model_tiers::shorthand_default_notice() {
        notice(text, Severity::Warning);
    }
    config::inference::override_binding_for(&provider, pick.model.as_deref(), pick.tier.as_deref())
}

/// the providers table changed on disk (`refresh_at_turn_start`): re-resolve per the precedence; a pin
/// that cannot apply is reported and skipped --- mid-session is never fatal
pub fn reapply() {
    if config::inference::provider().name == inference::SAFE_MODE_CLAUDE_NAME {
        return; // safe mode's claude fallback has no table to resolve
    }
    if let Some(text) = stale_pin_notice() {
        notice(text, Severity::Warning);
    }
    crate::emergency_provider::reconcile();
    let meta = Meta::read(&conversation::current_path());
    let emergency = inference::live_inference().emergency_in(&meta);
    let Resolved { provider: target, pick } = resolved_from(&meta);
    let unchanged = config::inference::resolve_pair(&target, pick.model.as_deref()).is_ok_and(|b| b == config::inference::binding())
        && inference::active_tier() == pick.tier
        && inference::emergency_active() == emergency;
    if unchanged {
        return;
    }
    let was = inference::emergency_active();
    inference::set_emergency_active(emergency.clone());
    if !switch(&target, pick.model.as_deref(), pick.tier.as_deref()) {
        inference::set_emergency_active(was);
        return;
    }
    system_prompt::rebuild();
    let source = if emergency.is_some() {
        "the emergency provider"
    } else if config::inference::flag_provider().as_ref() == Some(&target) {
        "the --provider flag"
    } else if conversation_pin().as_ref() == Some(&target) {
        "this agent's pin"
    } else if Meta::read(&conversation::current_path()).tier.is_some() {
        "this agent's tier, on the config default provider"
    } else if crate::roles::config().tier.is_some() {
        "this agent's role's tier, on the config default provider"
    } else {
        "the config default"
    };
    notice(format!("[provider: {} ({}) --- {source}]", label(), config::inference::provider().model), Severity::Info);
    if let Some(text) = model_tiers::unmapped_tier_notice(&target, &Meta::read(&conversation::current_path())) {
        notice(text, Severity::Warning);
    }
}

/// a turn is about to start: when a config file moved since the last look it is read again, and when [inference] changed
/// this agent is resolved again (a default provider or a tier's models moved); a file that doesn't load is reported once
/// and the session keeps what it had. Returns whether the binding moved
pub fn refresh_at_turn_start() -> bool {
    match inference::refresh() {
        inference::Refresh::Unchanged => false,
        inference::Refresh::Changed => {
            let before = (config::inference::provider().name, config::inference::binding());
            reapply();
            before != (config::inference::provider().name, config::inference::binding())
        }
        inference::Refresh::Failed(why) => {
            notice(format!("[config: {why} --- keeping the settings this session has]"), Severity::Warning);
            false
        }
    }
}

/// a tier by its full name or a unique fragment, among the tiers some provider maps; the text for why a launch can't go on
pub fn resolve_launch_tier(arg: &str) -> Result<String, String> {
    model_tiers::resolve(arg).ok_or_else(|| format!("no tier matches '{arg}' (unknown or ambiguous) --- tiers: {}", inference::tier_names().join(", ")))
}

/// write a launch's tier (`resolve_launch_tier`) into the conversation's meta.json as its pin: an agent started with a tier
/// follows the config's provider, and has no old pin to migrate and no old tier name to rename
pub fn write_launch_tier(tier: &str) {
    let _ = Meta::update(&conversation::current_path(), |m| {
        m.tier = Some(tier.to_string());
        m.set_pin_migrated();
        m.set_tier_renamed();
    });
}

#[cfg(test)]
mod tests;
