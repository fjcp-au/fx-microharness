//! `fx-microharness --emergency-on|--emergency-off --agent TARGET [--by WHO] [--json]`: switch one agent that no
//! session runs, with no provider and no network, for the macro harness (or a person) to call; an active agent is switched
//! by its own session, through the `/emergency-on` line. The same steps as the session's `change`, in the same order: the
//! mark in the segment, then `meta.json`, then the limit's file.
//!
//! It writes the agent's `meta.json` and record directly, with no check of who runs it, and that is deliberate: the
//! control that keeps an agent from switching another to the emergency provider (which spends money, so is the human's
//! to turn on) is the sandbox, under which an agent's shell cannot write another agent's folder. Nothing here tests
//! `MICA_AGENT` or the like: an agent can unset it, so a check on it would be a message, not a control.
//!
//! Output: one line on stdout, the agent's result (words, or an `AgentResult` object with `--json`). Exit 0 when it is
//! switched or already as asked; 1 when left as it was; 2 a usage error; 5 a live session holds the agent.

use std::path::{Path, PathBuf};

use microharness_config::config::inference;
use microharness_config::config::Fallible;
use microprotocol::emergency_provider::{AgentResult, Mark, ModelChange, Outcome};

use super::{override_of, HUMAN};
use crate::conversation::meta::Meta;
use crate::conversation::{self, Unresolved};
use crate::cores::limited;
use microharness_convos::lock::{Acquired, Lock};
use microharness_events::record;

pub const USAGE: &str = "usage: fx-microharness --emergency-on|--emergency-off --agent TARGET [--by WHO] [--json]";

pub const EXIT_LEFT: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_LOCKED: i32 = 5;

/// what a run came to
#[derive(Debug, PartialEq)]
pub struct Run {
    pub code: i32,
    pub result: AgentResult,
}

fn left(agent: &str, outcome: Outcome, detail: String) -> Run {
    Run { code: EXIT_LEFT, result: AgentResult { agent: agent.to_string(), outcome, detail, ..Default::default() } }
}

/// the role the agent at `dir` keeps in its `agent.json`, when it is a role's name
fn role_of(dir: &Path) -> Option<String> {
    microharness_convos::store::agent_field(dir, microharness_convos::meta::ROLE_KEY).filter(|r| crate::roles::valid(r))
}

/// what the agent at `dir` runs on, by the config of the microspace at `root` and its role: `provider (model)`
fn running(root: &Path, meta: &Meta, role: Option<&str>) -> String {
    match inference::starts_with(root, meta, role) {
        Some(found) => format!("{} ({})", found.provider, found.model),
        None => "no provider the config binds".into(),
    }
}

/// switch the agent at `dir` (of the microspace at `root`) on or back, by `by`
pub fn switch(on: bool, root: &Path, dir: &Path, by: &str) -> Run {
    let agent = conversation::file_name(dir);
    let label = crate::audit::agent_address(None, dir, Meta::read(dir).name.as_deref()).unwrap_or_else(|| agent.clone());
    let lock = match Lock::acquire(dir) {
        Ok(Acquired::Held(lock)) => lock,
        Ok(Acquired::Busy) => {
            let mut run = left(&label, Outcome::Refused, "a session runs this agent: it is switched through that session".into());
            run.code = EXIT_LOCKED;
            return run;
        }
        Err(e) => return left(&label, Outcome::NotSwitched, format!("cannot lock the agent: {}", microprotocol_util::pyfmt::oserror(&e, None))),
    };
    let run = switch_locked(on, root, dir, by, &label);
    lock.release();
    run
}

fn switch_locked(on: bool, root: &Path, dir: &Path, by: &str, label: &str) -> Run {
    let meta = Meta::read(dir);
    let role = role_of(dir);
    // the record's marks are the truth, not meta.json: a crash between the mark and the override leaves them apart
    if record::open(dir).is_err() {
        return left(label, Outcome::Refused, "its record cannot be opened".into());
    }
    let marked = match record::latest_emergency_mark() {
        Some((true, provider, by)) => Some((provider, by)),
        _ => None,
    };
    record::close();
    let current = meta.emergency().or_else(|| marked.as_ref().map(|(p, b)| override_of(p, b, None)));
    if marked.is_some() == on {
        if meta.emergency().is_some() != on {
            let want = marked.map(|(p, b)| override_of(&p, &b, None));
            let _ = Meta::update(dir, |m| m.set_emergency(want.as_ref()));
        }
        return Run { code: 0, result: AgentResult { agent: label.into(), outcome: Outcome::Already, ..Default::default() } };
    }
    let (over, provider) = if on {
        let Some(provider) = inference::emergency_provider(root) else {
            return left(label, Outcome::NotSwitched, "no emergency provider is set: [inference] emergency-provider names one".into());
        };
        let limit = limited::read(dir).map(|s| s.limit);
        (Some(override_of(&provider, by, limit)), provider)
    } else {
        let provider = current.as_ref().map(|o| o.provider.clone()).unwrap_or_default();
        (None, provider)
    };
    let mut target = meta.clone();
    target.set_emergency(over.as_ref());
    let Some(after) = inference::starts_with(root, &target, role.as_deref()) else {
        return left(label, Outcome::Refused, "the config binds no provider for it".into());
    };
    if on && after.provider != provider {
        return left(label, Outcome::Refused, format!("'{provider}' is not a provider table this config can run"));
    }
    let before = running(root, &meta, role.as_deref());
    if let Err(refusal) = record::open(dir) {
        return left(label, Outcome::Refused, format!("its record cannot be opened: {refusal}"));
    }
    let mark = record::emergency_mark(if on { Mark::On } else { Mark::Off }, &provider, by);
    record::close();
    if mark.is_none() {
        return left(label, Outcome::Refused, "its record could not be written".into());
    }
    let _ = Meta::update(dir, |m| m.set_emergency(over.as_ref()));
    let mut result = AgentResult { agent: label.into(), outcome: Outcome::Switched, ..Default::default() };
    result.model = Some(ModelChange { from: before, to: format!("{} ({})", after.provider, after.model) });
    if on {
        if let Some(limit) = limited::lift_in(dir) {
            result.resets_at = limit.resets_at;
        }
    } else if let Some(limit) = current.and_then(|o| o.limit) {
        if limited::hold_again_in(dir, &limit) {
            result.detail = "held again: the limit it was switched under still lasts".into();
        }
    }
    Run { code: 0, result }
}

/// the flags: the target, who asked, and whether to print an object
fn parse(args: &[String]) -> Option<(String, String, bool)> {
    let (mut agent, mut by, mut json) = (None, None, false);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--agent" => agent = Some(it.next()?.clone()),
            "--by" => by = Some(it.next()?.clone()),
            "--json" => json = true,
            _ => return None,
        }
    }
    let agent = agent.filter(|a| !a.is_empty() && !a.starts_with('-'))?;
    Some((agent, by.filter(|b| !b.is_empty()).unwrap_or_else(|| HUMAN.to_string()), json))
}

/// the words for a run, as the command prints them
pub fn words(on: bool, run: &Run) -> String {
    let r = &run.result;
    match r.outcome {
        Outcome::Switched => {
            let to = r.model.as_ref().map(|m| format!(" ({} -> {})", m.from, m.to)).unwrap_or_default();
            let what = if on { "switched to the emergency provider" } else { "switched back" };
            format!("{}: {what}{to}", r.agent)
        }
        Outcome::Already if on => format!("{}: already on the emergency provider", r.agent),
        Outcome::Already => format!("{}: was not switched", r.agent),
        _ => format!("{}: left as it was: {}", r.agent, r.detail),
    }
}

/// the command: `args` follow `--emergency-on` or `--emergency-off`
pub fn main(on: bool, args: &[String]) -> Fallible<i32> {
    let Some((target, by, json)) = parse(args) else {
        eprintln!("{USAGE}");
        return Ok(EXIT_USAGE);
    };
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    let dir: PathBuf = match conversation::resolve(&target) {
        Ok(dir) => dir,
        Err(Unresolved::NotFound { .. }) => {
            eprintln!("fx-microharness: error: no agent matching '{target}'");
            return Ok(EXIT_LEFT);
        }
        Err(Unresolved::Ambiguous { listed }) => {
            eprintln!("fx-microharness: error: '{target}' matches {} agents: {}", listed.len(), listed.join(", "));
            return Ok(EXIT_LEFT);
        }
    };
    let root = PathBuf::from(microprotocol_util::freeze_microspace(None));
    let run = switch(on, &root, &dir, &by);
    if json {
        println!("{}", microprotocol_util::pyfmt::dumps(&serde_json::to_value(&run.result).unwrap_or_default()));
    } else {
        println!("{}", words(on, &run));
    }
    Ok(run.code)
}

#[cfg(test)]
mod tests;
