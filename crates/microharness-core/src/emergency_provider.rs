//! The emergency provider (docs/emergency-provider.md; the design is fx-agents-arch's
//! `docs/2026-11-28-accounts-and-limits-design.md`): `/emergency-on` and `/emergency-off` move an agent to the provider
//! `[inference] emergency-provider` names, and back.
//!
//! - **The bare form** (this agent) is run here: `change`, in the order the record's truth needs (the binding, then the
//!   mark in the segment, then the override in `meta.json`); so is a form that names this agent, and `all` switches this
//!   agent here first, so its own switch never waits on the harness
//! - **The forms with names of others, or `all`** are the macro harness's to do for the others (`remote`), under a
//!   harness offering `emergency`; without one, nothing is switched
//! - **As a model's tools:** `emergency-on` asks the human's y/N, and `emergency-off` is safe (no y/N); a guarded file's
//!   `[tools]` lists can change either (docs/slash-commands-design.md); when a model may use them is a way of working
//! - **An agent no session runs** is switched by `--emergency-on|--emergency-off --agent DIR` (`offline`)
//! - **Nothing switches by itself:** the next turn runs on the new provider, its core restarted for the context it sends

use std::sync::atomic::{AtomicBool, Ordering};

use microharness_config::config::inference;
use microprotocol::emergency_provider::{AgentResult, Mark, ModelChange, Outcome, Override, ALL_AGENTS};
use microprotocol::limits::Limit;
use microprotocol_util::clock::LocalTime;

use crate::conversation::meta::Meta;
use crate::conversation::{self, providers, system_prompt};
use crate::cores::{self, limited, Core, Session};
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_events::record;

pub mod offline;
pub mod remote;

/// who a switch is for in the record when no agent asked: the human's own typing, or the macro harness's line
pub const HUMAN: &str = microprotocol::agents::STARTER_FELIX;

/// set while a command the model asked for (its slash tool) runs, so the record says the agent did it
static ASKED_BY_AGENT: AtomicBool = AtomicBool::new(false);

/// the guard of `ASKED_BY_AGENT`
pub struct AskedByAgent;

impl AskedByAgent {
    pub fn begin() -> AskedByAgent {
        ASKED_BY_AGENT.store(true, Ordering::SeqCst);
        AskedByAgent
    }
}

impl Drop for AskedByAgent {
    fn drop(&mut self) {
        ASKED_BY_AGENT.store(false, Ordering::SeqCst);
    }
}

/// the `by` of a switch made now: this agent's address when it asked, else the human
fn by_now() -> String {
    if ASKED_BY_AGENT.load(Ordering::SeqCst) {
        crate::audit::current_address(&conversation::current_path()).unwrap_or_else(|| HUMAN.to_string())
    } else {
        HUMAN.to_string()
    }
}

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

/// `/emergency-on` or `/emergency-off` (`on` says which) with its arguments: none is this agent, names or `all` are for
/// the macro harness, except that this agent switches itself here, whatever the form: asking the harness would make the
/// command wait on a harness line that is queued behind the command itself. Naming others needs the harness: without
/// one the command says so and switches nothing
pub fn slash(on: bool, args: &[&str], session: &mut Session) {
    let mine = crate::audit::current_address(&conversation::current_path());
    let (myself, others) = split_self(args, mine.as_deref());
    if !others.is_empty() && !remote::offered() {
        remote::slash(on, &others); // the notice that it needs FXMacroscope
        return;
    }
    if args.is_empty() || myself {
        let result = change(on, &by_now());
        say(on, &result);
        if result.outcome == Outcome::Switched {
            cores::link::reconfigure(session);
        }
    }
    if !others.is_empty() {
        remote::slash(on, &others);
    }
}

/// whether the arguments name this agent (by its address, or its name beside the caller's microspace), and the arguments
/// that name others: `all` is for the macro harness, which holds the other agents (this one is switched here, first)
pub(crate) fn split_self<'a>(args: &[&'a str], mine: Option<&str>) -> (bool, Vec<&'a str>) {
    let name = mine.and_then(|m| m.split_once('/').map(|(_, n)| n));
    let is_me = |a: &str| mine.is_some_and(|m| a.eq_ignore_ascii_case(m)) || name.is_some_and(|n| a.eq_ignore_ascii_case(n));
    if args.iter().any(|a| a.eq_ignore_ascii_case(ALL_AGENTS)) {
        // `all` stands alone: any other word is the harness's error to tell, with nothing switched here
        return (args.len() == 1, args.to_vec());
    }
    (args.iter().any(|a| is_me(a)), args.iter().copied().filter(|a| !is_me(a)).collect())
}

/// the system prompt's `Emergency mode` section while the agent runs on the emergency provider; None otherwise. Stable
/// between turns (the prompt heads every request): the provider, who switched, when
pub fn prompt_note() -> Option<String> {
    let provider = inference::emergency_active()?;
    let over = Meta::read(&conversation::current_path()).emergency();
    let (since, by) = over.map(|o| (o.since, o.by)).unwrap_or_default();
    let who = if by.is_empty() { String::new() } else { format!(" by {by}") };
    let when = if since.is_empty() { String::new() } else { format!(" at {since}") };
    Some(format!("\nThis agent runs on the emergency provider '{provider}', switched{who}{when}: the usual provider's usage \
                  limit stopped it, or the human chose this.\n\n\
                  - **Your model is not the one that wrote the earlier part of this conversation:** the emergency provider's, \
                  mapped from your tier\n\
                  - **Your context here starts at the switch:** what came before is in the conversation's record, not in what \
                  you are sent, so ask or read the record when you need it\n\
                  - **Nothing here is lost:** `/emergency-off` returns the agent to its own provider, and the work done here is \
                  in its record then\n\
                  - **`/model` (a name or `default`) is refused** while this lasts; `/tier` works, and `/provider` or \
                  `/emergency-off` ends it"))
}

/// make `meta.json`'s override agree with the record, whose marks are the truth: a crash between the mark and the
/// override (or a hand edit) leaves them apart. Run when an agent is opened, before its provider is resolved. True when
/// it moved the override
pub fn reconcile() -> bool {
    if record::segment_path().is_none() {
        return false; // no record open: nothing to be the truth
    }
    let path = conversation::current_path();
    let meta = Meta::read(&path);
    let held = meta.emergency();
    let wanted = match record::latest_emergency_mark() {
        Some((true, provider, by)) => Some((provider, by)),
        _ => None,
    };
    match (&held, &wanted) {
        (None, None) => return false,
        (Some(o), Some((provider, _))) if &o.provider == provider => return false,
        _ => {}
    }
    let keep = held.as_ref().and_then(|o| o.limit.clone());
    let over = wanted.map(|(provider, by)| override_of(&provider, &by, keep));
    Meta::update(&path, |m| m.set_emergency(over.as_ref())).is_ok()
}

/// `/provider NAME` and `/provider default` end the override first (the agent chose its own provider), then go on from the
/// binding it leaves. False when the switch back was refused, so the command stops
pub fn end_for_pin() -> bool {
    if Meta::read(&conversation::current_path()).emergency().is_none() {
        return true;
    }
    let result = change(false, &by_now());
    if result.outcome == Outcome::Switched {
        notice("[emergency provider off: the provider command takes this agent's provider into its own hands]".to_string(), Severity::Info);
        return true;
    }
    say(false, &result);
    false
}

/// `/model NAME` and `/clear-model` while the override stands: the model is the emergency provider's tier mapping, so
/// they are refused (`/tier` still works, `/provider` or `/emergency-off` ends the override). True when refused
pub fn refuses_model_pin() -> bool {
    let Some(over) = Meta::read(&conversation::current_path()).emergency() else {
        return false;
    };
    notice(format!("[ERROR: this agent is on the emergency provider '{}', which maps its model from the tier: /tier changes it, \
                    /emergency-off or /provider ends the override]", over.provider), Severity::Error);
    true
}

/// what a command says of one agent's result, to the human and the model
fn say(on: bool, result: &AgentResult) {
    let (text, severity) = match (result.outcome, on) {
        (Outcome::Switched, true) => (format!("[emergency provider: {}; the next turn runs there, /emergency-off returns this agent]",
                                              model_words(result)), Severity::Warning),
        (Outcome::Switched, false) => (format!("[emergency provider off: {}; the next turn runs there]", model_words(result)),
                                       Severity::Info),
        (Outcome::Already, true) => ("[emergency provider: this agent is already switched]".to_string(), Severity::Info),
        (Outcome::Already, false) => ("[emergency provider: this agent is not switched, so there is nothing to switch back]".to_string(),
                                      Severity::Info),
        _ => (format!("[ERROR: not switched: {}]", result.detail), Severity::Error),
    };
    notice(text, severity);
}

fn model_words(result: &AgentResult) -> String {
    match &result.model {
        Some(ModelChange { from, to }) => format!("{from} -> {to}"),
        None => "switched".to_string(),
    }
}

/// what the conversation runs on, as `provider (model)`
fn running_now() -> String {
    format!("{} ({})", providers::label(), microharness_config::config::inference::provider().model)
}

/// the override a switch to `provider` makes now, by `by`, over the limit the agent is held by (if any)
pub fn override_of(provider: &str, by: &str, limit: Option<Limit>) -> Override {
    Override { provider: provider.to_string(), since: LocalTime::now().ymd_hms_offset(), by: by.to_string(), limit }
}

/// switch this agent on (`on`) or back, by `by`. The order is the record's truth: the binding is moved first (a refusal
/// leaves everything as it was), then the mark in the segment, then `meta.json`, then the limit's hold. A mark that
/// can't be written moves the binding back
pub fn change(on: bool, by: &str) -> AgentResult {
    let path = conversation::current_path();
    let mut result = AgentResult { agent: crate::audit::current_address(&path).unwrap_or_default(), ..Default::default() };
    let meta = Meta::read(&path);
    let current = meta.emergency();
    if current.is_some() == on {
        result.outcome = Outcome::Already;
        return result;
    }
    let live = inference::live_inference();
    let (over, provider) = if on {
        let Some(provider) = live.emergency_provider.clone() else {
            result.outcome = Outcome::NotSwitched;
            result.detail = "no emergency provider is set: [inference] emergency-provider names one".into();
            return result;
        };
        (Some(override_of(&provider, by, limited::current().map(|s| s.limit))), provider)
    } else {
        let over = current.expect("checked above");
        (None, over.provider)
    };
    let mut target = meta.clone();
    target.set_emergency(over.as_ref());
    if on && live.emergency_in(&target).is_none() {
        result.outcome = Outcome::Refused;
        result.detail = format!("'{provider}' is not a provider table this config can run (a Claude Code provider can't be the emergency one)");
        return result;
    }
    let providers::Resolved { provider: bound, pick } = providers::resolved_from(&target);
    let before = running_now();
    let (snapshot, flag, from_core) = (inference::snapshot(), inference::emergency_active(), cores::current());
    inference::set_emergency_active(over.as_ref().map(|o| o.provider.clone()));
    if !providers::switch(&bound, pick.model.as_deref(), pick.tier.as_deref()) {
        inference::set_emergency_active(flag);
        result.outcome = Outcome::Refused;
        result.detail = format!("cannot switch to '{bound}' (the reason is above)");
        return result;
    }
    let mark = if on { Mark::On } else { Mark::Off };
    if record::emergency_mark(mark, &provider, by).is_none() {
        inference::restore(snapshot);
        inference::set_emergency_active(flag);
        result.outcome = Outcome::Refused;
        result.detail = "the conversation's record could not be written".into();
        return result;
    }
    cores::moved(from_core);
    let _ = Meta::update(&path, |m| m.set_emergency(over.as_ref()));
    if cores::current() == Core::Micro {
        system_prompt::rebuild();
    }
    result.outcome = Outcome::Switched;
    result.model = Some(ModelChange { from: before, to: running_now() });
    if on {
        // the override keeps the limit: the switch lifts it from the agent
        if let Some(limit) = limited::lifted_by_switch() {
            result.resets_at = limit.resets_at;
        }
    } else if let Some(limit) = current_limit(&meta) {
        if limited::hold_again(&limit) {
            result.detail = "held again: the limit it was switched under still lasts".into();
        }
    }
    result
}

/// the limit an override recorded
fn current_limit(meta: &Meta) -> Option<Limit> {
    meta.emergency().and_then(|o| o.limit)
}

#[cfg(test)]
mod tests;
