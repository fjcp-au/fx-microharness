//! What a start resolves to: the provider, the model, the tier and the Claude account the flags, a conversation's pins and
//! the config chain make of a start (docs/starts-with.md).
//!
//! The resolution is pure: it reads an `Inference`, a `Meta` and, for the account, a record file, and touches no process-wide
//! state. MICA's own start (`conversation::providers`) runs it on the live `Inference` and the launch's flags; `starts_with`
//! runs it for a microspace that is not running, on the chain read from its own files, with no flags, so the line a front
//! end shows before an agent starts is the one the start will make.

use std::path::Path;

use microharness_convos::meta::Meta;
use microprotocol::agents::StartsWith;
use microprotocol_util::claude_accounts;
use microprotocol_util::locations::DEFAULT_DOTDIR;
use microprotocol_sandbox::config_tiers;

use crate::config::roles;

use super::{account_on, chain_tier_pick, ensure_binding_allowed, models_in, names_where_in, parse, protocol_in, providers_of,
            resolve_binding_for, resolve_provider_name_in, tier_model_in, tuning_of, Inference, CLAUDE_CODE};
use crate::config::tiers;

/// the model that applies on a provider, and the tier it came from when it came from one
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartPick {
    /// None: the provider's own default model
    pub model: Option<String>,
    pub tier: Option<String>,
}

/// what the flags, the pins and the config chain make of a conversation: the provider (a table name) and the model asked
/// of it (None: its own default), with the tier it came from
pub struct Resolved {
    pub provider: String,
    pub pick: StartPick,
}

impl Inference {
    /// the model that applies on `provider`, most specific first: the flag's, the pin's, the tier the agent pins (mapped by
    /// this provider: one it has no model for falls to its default model, and the config's pick is not asked), the config's
    /// own pick of a model when the provider is the config's, the config's tier mapped. A shorthand names its pair, so
    /// no tier moves it
    pub fn pick_for(&self, provider: &str, flag: Option<String>, pin: Option<String>, tier: Option<&str>) -> StartPick {
        let model = |model: Option<String>| StartPick { model, tier: None };
        if let Some(flagged) = flag {
            return model(Some(self.resolve_model(provider, &flagged).unwrap_or(flagged)));
        }
        if pin.is_some() {
            return model(pin);
        }
        let is_default = provider == self.default_provider;
        let shorthand = names_where_in(&self.table, super::is_shorthand).iter().any(|s| s == provider);
        if shorthand {
            return model(is_default.then(|| self.default_model.clone()).flatten());
        }
        if let Some(tier) = tier {
            let mapped = tier_model_in(&self.table, provider, tier);
            return StartPick { tier: mapped.as_ref().map(|_| tier.to_string()), model: mapped };
        }
        if let Some(picked) = is_default.then(|| self.default_model.clone()).flatten() {
            return model(Some(picked));
        }
        match chain_tier_pick(&self.table, provider) {
            (Some(model), Some(tier)) => StartPick { model: Some(model), tier: Some(tier) },
            _ => StartPick::default(),
        }
    }

    /// the provider `meta`'s emergency override names, when it is one this config can run: a table, not a Claude Code one
    pub fn emergency_in(&self, meta: &Meta) -> Option<String> {
        let provider = meta.emergency()?.provider;
        let known = providers_of(&self.table).is_some_and(|p| p.contains_key(&provider));
        (known && protocol_in(&self.table, &provider).as_deref() != Some(CLAUDE_CODE)).then_some(provider)
    }

    /// a configured model of `provider`: by name or id, else by a unique fragment of the name
    pub fn resolve_model(&self, provider: &str, arg: &str) -> Option<String> {
        let models = models_in(&self.table, provider);
        if let Some(m) = models.iter().find(|m| m.name == arg || m.id == arg) {
            return Some(m.name.clone());
        }
        let names: Vec<String> = models.into_iter().map(|m| m.name).collect();
        resolve_provider_name_in(&names, arg)
    }

    /// the flags over `meta`'s pins over the config chain; a start that is not a launch has no flags
    ///
    /// An emergency override in `meta` (docs/emergency-provider.md) comes before all of them, the flags too: the provider it
    /// names, on the config's `emergency-tier` when it sets one (over the agent's model pin, tier pin and role tier), else on the
    /// model the agent pinned when that provider has it, else on the agent's tier (or the config's) as that provider maps it.
    /// Switching back reads the agent's own pins, which the override never touched. One that names no table, or a Claude Code one, is stale and read as none
    pub fn resolve(&self, meta: &Meta, flag_provider: Option<String>, flag_model: Option<String>) -> Resolved {
        if let Some(provider) = self.emergency_in(meta) {
            // the emergency tier, when the config sets one, beats the agent's model pin, tier pin and role tier
            let pinned = meta.model.clone().filter(|_| self.emergency_tier.is_none())
                .filter(|m| models_in(&self.table, &provider).iter().any(|x| &x.name == m || &x.id == m));
            let tier = self.emergency_tier.clone().or_else(|| meta.tier.clone()).or_else(|| self.default_tier.clone());
            let pick = self.pick_for(&provider, None, pinned, tier.as_deref());
            return Resolved { provider, pick };
        }
        let known = |n: &String| providers_of(&self.table).is_some_and(|p| p.contains_key(n));
        let pin = meta.provider.clone().filter(known);
        // a model pin applies to the provider that pinned it, or to any when no provider is pinned
        let pin_model = meta.model.clone().filter(|_| match (&flag_provider, &pin) {
            (Some(f), Some(p)) => f == p,
            (Some(_), None) => false,
            _ => true,
        });
        let provider = flag_provider.or(pin).unwrap_or_else(|| self.default_provider.clone());
        let pick = self.pick_for(&provider, flag_model, pin_model, meta.tier.as_deref());
        Resolved { provider, pick }
    }

    /// what a start on `meta` resolves to with no flags, the account from the record at `accounts_file`; None when the
    /// config does not bind it (no provider, no table, one the allowed-providers refuse)
    pub fn starts_with(&self, meta: &Meta, accounts_file: &Path) -> Option<StartsWith> {
        let Resolved { provider, pick } = self.resolve(meta, None, None);
        let model = pick.model.as_deref();
        let (binding, flat) = resolve_binding_for(&self.table, &provider, model, pick.tier.as_deref()).ok()?;
        ensure_binding_allowed(&self.table, &provider, model, &binding, &self.allowed).ok()?;
        tuning_of(&binding.provider, &flat).ok()?; // the settings the bind would refuse
        let claude_code = protocol_in(&self.table, &binding.provider).as_deref() == Some(CLAUDE_CODE);
        let account = claude_accounts::try_read_from(accounts_file).ok().flatten().and_then(|record| account_on(claude_code, &record));
        Some(StartsWith { provider: binding.provider, model: binding.model, tier: pick.tier, account })
    }
}

/// what an agent of the microspace at `root` with these pins and `role` (its `agent.json`'s) will start with, by the config
/// chain read from that microspace's own files and the active Claude account: the resolution MICA's start makes, with no
/// provider started, no file written, no network and no effect on this process. None when it cannot be resolved (a config
/// file that does not load, no provider the config binds), never the defaults in its place
pub fn starts_with(root: &Path, meta: &Meta, role: Option<&str>) -> Option<StartsWith> {
    starts_with_at(root, &with_role_tier(root, meta, role), &claude_accounts::path())
}

/// `meta` with `role`'s tier (read from the levels of the microspace at `root`) in place of a tier pin it lacks: the
/// role's tier sits below the agent's own pin, as at a start (`conversation::providers::resolved_from`)
pub fn with_role_tier(root: &Path, meta: &Meta, role: Option<&str>) -> Meta {
    let tier = match (&meta.tier, role) {
        (None, Some(role)) => roles::config_in(&roles::levels_of(root), role).tier,
        _ => None,
    };
    match tier {
        Some(tier) => Meta { tier: Some(tier), ..meta.clone() },
        None => meta.clone(),
    }
}

/// the emergency provider of the microspace at `root` (`[inference] emergency-provider`, by the chain read from its own
/// files); None when none is set, or the config does not load. Pure, as `starts_with` is: the macro harness asks it per
/// microspace
pub fn emergency_provider(root: &Path) -> Option<String> {
    let tiers = tiers::read_chain(&root.join(DEFAULT_DOTDIR)).ok()?;
    parse(&config_tiers::merge_settings(&tiers)).ok()?.emergency_provider
}

/// [`starts_with`], the accounts record at `accounts_file`
pub(crate) fn starts_with_at(root: &Path, meta: &Meta, accounts_file: &Path) -> Option<StartsWith> {
    let tiers = tiers::read_chain(&root.join(DEFAULT_DOTDIR)).ok()?;
    parse(&config_tiers::merge_settings(&tiers)).ok()?.starts_with(meta, accounts_file)
}

#[cfg(test)]
mod tests;
