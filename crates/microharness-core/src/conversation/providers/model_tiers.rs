//! Tiers in a conversation (docs/model-tiers.md): `/tier` and `/tier default`, which pin and unpin the tier the agent runs;
//! `--set-default-provider`, which moves every agent that follows the config; the one-time move of an old shorthand pin to a
//! tier pin; and the notices for a tier a provider doesn't map.
//!
//! The pin is `meta.json`'s `tier`. An agent that pins only a tier runs whichever provider the config says (so one
//! switch moves it, at its next turn); a provider pin opts it out; a model pin wins over the tier.

use microharness_config::config::inference;
use microharness_events::events::Severity;
use microharness_events::outline;

use super::{notice, resolved_from, switch, takes_over, Pick};
use crate::conversation::meta::Meta;
use crate::conversation::{self, system_prompt};
use crate::cores::{self, Core};

/// the shorthands the config has shipped for an old pin, each with the tier it stood for: an agent pinned to one
/// is moved to that tier, once
const SHIPPED_SHORTHANDS: [(&str, &str); 5] = [
    ("claude-code-opus", "large"),
    ("claude-code-sonnet", "medium"),
    ("anthropic-opus", "large"),
    ("anthropic-sonnet", "medium"),
    ("anthropic-haiku", "small"),
];

/// whether the tier pin would run exactly what the `shorthand` pin runs for this agent: the same provider and the same
/// model, through the agent's own chain (as `/tier` resolves it). Not when the user remapped the tier or the shorthand, or
/// when the chain's provider is another (an API provider, say, where the pin was Claude Code): the migration never changes
/// the model or the cost of an agent
fn same_as_the_pin(shorthand: &str, tier: &str, meta: &Meta) -> bool {
    let Ok(old) = inference::resolve_pair(shorthand, None) else { return false };
    let mut hypothetical = meta.clone();
    hypothetical.provider = None;
    hypothetical.tier = Some(tier.to_string());
    let new = resolved_from(&hypothetical);
    new.provider == old.provider && new.pick.model.as_deref() == Some(old.model.as_str())
}

/// the one-time rename of a tier pin, at the agent's first start on a MICA whose tiers are `large`, `medium` and `small`
/// (Opus, Sonnet, Haiku): the tiers were `large`, `small` and `tiny`, so a pin to `small` (Sonnet) becomes `medium` and a
/// pin to `tiny` (Haiku) becomes `small`, and each agent runs the model it ran before. The agent is marked
/// (`tier-renamed`), so a `small` pinned after the rename (Haiku) is never renamed, and a second start does nothing. A
/// conversation with no meta.json is left alone (a pin written later is written with the mark), and so is one whose
/// meta.json won't read
pub fn migrate_tier_names() {
    let path = conversation::current_path();
    let Ok(Some(meta)) = Meta::load(&path) else { return };
    if meta.tier_renamed() {
        return;
    }
    let renamed = meta.tier.as_deref().and_then(microharness_config::config::tier_names::renamed);
    if Meta::update(&path, |m| {
        if let Some(new) = renamed {
            m.tier = Some(new.to_string());
        }
        m.set_tier_renamed();
    }).is_err() {
        return;
    }
    if let (Some(old), Some(new)) = (meta.tier.as_deref(), renamed) {
        notice(format!("[tier: the tiers are renamed (large, medium, small: Opus, Sonnet, Haiku); this agent's tier {old} is now {new}, the same model]"), Severity::Info);
    }
}

/// the one-time move of an old pin to a tier pin, at the agent's first start on a MICA that knows tiers: a pin that is
/// one of the shipped shorthands (and no model or tier pin beside it) becomes a tier pin and the provider pin goes, so
/// the agent follows the default provider, when that runs the very same provider and model now; every other pin stays as it is. Either way the agent is marked
/// (`pin-migrated`), so a later `/provider claude-code-opus` by hand is never undone. A conversation whose meta.json
/// won't read is left alone
pub fn migrate_pin() {
    let path = conversation::current_path();
    let Ok(Some(meta)) = Meta::load(&path) else { return };
    if meta.pin_migrated() {
        return;
    }
    let moved = match (&meta.provider, &meta.model, &meta.tier) {
        (Some(pin), None, None) => SHIPPED_SHORTHANDS.iter().find(|(name, _)| name == pin)
            .filter(|(name, tier)| same_as_the_pin(name, tier, &meta)).map(|(name, tier)| (*name, *tier)),
        _ => None,
    };
    if Meta::update(&path, |m| {
        if let Some((_, tier)) = moved {
            m.provider = None;
            m.tier = Some(tier.to_string());
        }
        m.set_pin_migrated();
        m.set_tier_renamed();
    }).is_err() {
        return;
    }
    if let Some((old, tier)) = moved {
        notice(format!("[pin: {old} is now tier {tier} on the default provider; /provider {old} pins it again]"), Severity::Info);
    }
}

/// the notice for an agent on a tier its provider maps no model for (it runs the provider's default model), or that no
/// provider maps now; None when it maps one, the agent pins no tier, or a model pin or a shorthand decides
pub(super) fn unmapped_tier_notice(provider: &str, meta: &Meta) -> Option<String> {
    let tier = meta.tier.as_deref().filter(|_| meta.model.is_none())?;
    if inference::shorthand_names().iter().any(|s| s == provider) || inference::tier_model(provider, tier).is_some() {
        return None;
    }
    let default = inference::default_model_of(provider).unwrap_or_else(|| "its only model".into());
    let why = if inference::tier_names().iter().any(|t| t == tier) { format!("{provider} maps no model for it") } else { "no provider maps it now".into() };
    Some(format!("[this agent is on tier '{tier}', and {why} --- it runs {provider}'s default model ({default}); /tier NAME picks another tier]"))
}

/// the notice for a config whose default provider is a shorthand (an old `microspace.local.toml` saying
/// `claude-code-sonnet`): a shorthand names its provider and model, so no tier applies to the agents that follow the config
pub(super) fn shorthand_default_notice() -> Option<String> {
    let default = inference::default_provider_name();
    if !inference::shorthand_names().contains(&default) {
        return None;
    }
    let provider = inference::resolve_pair(&default, None).map(|b| b.provider).unwrap_or_default();
    Some(format!("[the default provider '{default}' is a shorthand, one provider and model: tiers do not apply to the agents that follow \
                  the config; `fx-microharness --set-default-provider {provider}` names the provider]"))
}

/// what `tier` runs on `provider`: the model, with the effort the tier gives when it names one (`opus, effort high`)
pub(super) fn tier_runs(provider: &str, tier: &str) -> Option<String> {
    let model = inference::tier_model(provider, tier)?;
    Some(match inference::tier_effort(provider, tier) {
        Some(effort) => format!("{model}, effort {effort}"),
        None => model,
    })
}

/// what a `/provider` reply adds for an agent that follows a tier
pub(super) fn tier_note(target: &str, tier: Option<&str>) -> String {
    let Some(tier) = tier else { return String::new() };
    match tier_runs(target, tier) {
        Some(runs) => format!("; tier '{tier}' runs {runs} here"),
        None => format!("; {target} maps no model for tier '{tier}', so it runs its default"),
    }
}

/// a tier by its full name or a unique fragment
pub(super) fn resolve(arg: &str) -> Option<String> {
    let names = inference::tier_names();
    if names.iter().any(|n| n == arg) {
        return Some(arg.to_string());
    }
    inference::resolve_provider_name_in(&names, arg)
}

/// `/tier [name]`: bare lists the tiers with the active provider's model for each; with a name, pins the tier and
/// removes a model pin, so the agent runs that tier on whichever provider resolves
pub fn handle(arg: &str) {
    if arg.is_empty() {
        list();
        return;
    }
    let Some(tier) = resolve(arg) else {
        notice(format!("[ERROR: no tier matches '{arg}' (unknown or ambiguous) --- /tier alone lists them]"), Severity::Error);
        return;
    };
    let path = conversation::current_path();
    let mut hypothetical = Meta::read(&path);
    hypothetical.tier = Some(tier.clone());
    hypothetical.model = None;
    let resolved = resolved_from(&hypothetical);
    let from = cores::current();
    if !switch(&resolved.provider, resolved.pick.model.as_deref(), resolved.pick.tier.as_deref()) {
        return;
    }
    let moved = cores::moved(from);
    let _ = Meta::update(&path, |m| {
        m.tier = Some(tier.clone());
        m.model = None;
        m.set_tier_renamed();
    });
    let now = cores::current();
    if now == Core::Micro {
        system_prompt::rebuild();
    }
    let bound = inference::binding();
    let effect = effect_of(&resolved.pick, &resolved.provider, &bound);
    outline!("[tier: {tier} ({effect}) --- {}pinned to this agent; /tier default returns to the config's tier]", takes_over(moved, now));
}

/// what the tier came to on the provider that resolved
fn effect_of(pick: &Pick, provider: &str, bound: &inference::Binding) -> String {
    if pick.tier.is_some() {
        format!("{} on {}", bound.model, bound.provider)
    } else if inference::shorthand_names().iter().any(|s| s == provider) {
        format!("{provider} names its pair, so it runs {} until /provider default", bound.label)
    } else {
        format!("{provider} maps no model for it, so it runs its default, {}", bound.model)
    }
}

/// the bare `/tier` listing
fn list() {
    let provider = inference::binding().provider;
    let active = inference::active_tier();
    let pinned = Meta::read(&conversation::current_path()).tier;
    let default = inference::default_tier();
    let tiers = inference::tier_names();
    if tiers.is_empty() {
        outline!("  (no provider maps a tier in the config)");
        return;
    }
    outline!("tiers on {provider}:");
    for tier in tiers {
        let model = tier_runs(&provider, &tier).unwrap_or_else(|| "(no model on this provider)".to_string());
        let marks: Vec<&str> = [(active.as_deref() == Some(tier.as_str()), "active"), (pinned.as_deref() == Some(tier.as_str()), "pinned to this agent"),
                                (default.as_deref() == Some(tier.as_str()), "the config's tier")]
            .into_iter().filter(|(on, _)| *on).map(|(_, mark)| mark).collect();
        let marks = if marks.is_empty() { String::new() } else { format!("  <- {}", marks.join(", ")) };
        outline!("  {tier}  {model}{marks}");
    }
}

/// `/clear-tier`: remove the tier pin; the config's tier applies
pub fn clear() {
    let path = conversation::current_path();
    let mut hypothetical = Meta::read(&path);
    if hypothetical.tier.is_none() {
        notice("[no tier is pinned to this agent]".into(), Severity::Info);
        return;
    }
    hypothetical.tier = None;
    let resolved = resolved_from(&hypothetical);
    let from = cores::current();
    if !switch(&resolved.provider, resolved.pick.model.as_deref(), resolved.pick.tier.as_deref()) {
        return;
    }
    let moved = cores::moved(from);
    let _ = Meta::update(&path, |m| m.tier = None);
    let now = cores::current();
    if now == Core::Micro {
        system_prompt::rebuild();
    }
    let when = if moved { format!("the {} core takes over from the next message", now.name()) } else { "from the next request".into() };
    outline!("[tier pin removed: {} ({}) --- the config's tier {when}]", inference::binding().model, inference::provider().model);
}
