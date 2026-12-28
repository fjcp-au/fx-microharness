//! A release check (114647): `fx-microharness --prompt-hashes [PATH]` prints the hashes of what every request begins with
//! (the frozen system prompt and the core tool list, the same `hash_preamble` the cold-resume gate uses), and
//! `fx-microharness --prompt-change OLD [PATH]` compares them with OLD, a file the last release's `--prompt-hashes` wrote.
//! When either differs, an install sends every warm agent cold: the report says how many agents and about how many
//! tokens they write again. The MCP servers' tools are not in the tools hash (no toolbox runs).

use std::path::Path;

use microharness_config::config::{Fallible, Fatal};
use serde_json::Value;

use crate::cores::cold;

const USAGE: &str = "usage: fx-microharness --prompt-hashes [PATH] | --prompt-change OLD-FILE [PATH]";

/// the two hashes: the frozen system prompt, and the core tool list
#[derive(Debug, Clone, PartialEq)]
pub struct Hashes {
    pub system: String,
    pub tools: String,
}

pub fn hashes(system_body: &str, tools: &[Value]) -> Hashes {
    Hashes { system: cold::hash_preamble(system_body, &[]), tools: cold::hash_preamble("", tools) }
}

/// this build's own hashes: the frozen system prompt (113149: what every request begins with, whatever the prompt files say)
/// and the core tool list, as `--prompt-hashes` prints them
pub fn running() -> Hashes {
    running_with(&crate::tools::dispatch::model_tools())
}

fn running_with(tools: &[Value]) -> Hashes {
    hashes(crate::conversation::rules::recipe::FROZEN, tools)
}

/// the hashes as `prepare-cold` carries them (133819): a map of name to hash, the names being the file's
pub fn as_map(h: &Hashes) -> std::collections::BTreeMap<String, String> {
    [("system".to_string(), h.system.clone()), ("tools".to_string(), h.tools.clone())].into()
}

/// the file `--prompt-hashes` prints
pub fn render(h: &Hashes) -> String {
    format!("system: {}\ntools: {}\n", h.system, h.tools)
}

pub fn parse(text: &str) -> Option<Hashes> {
    let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(": ")).map(|v| v.trim().to_string());
    Some(Hashes { system: field("system")?, tools: field("tools")? })
}

/// the agents whose cache is warm (a request within `ttl_ms`) under `macrospace`, and the tokens of their last requests: what a
/// cold start would write again. A package is `<microspace>/<name><suffix>/conversation/cache.json`
pub fn cold_cost(macrospace: &Path, now_ms: i64, ttl_ms: i64) -> (usize, i64) {
    let suffix = microprotocol_util::locations::package_suffix();
    let (mut agents, mut tokens) = (0, 0);
    let Ok(microspaces) = std::fs::read_dir(macrospace) else { return (0, 0) };
    for microspace in microspaces.flatten() {
        let Ok(packages) = std::fs::read_dir(microspace.path()) else { continue };
        for package in packages.flatten() {
            if !package.file_name().to_string_lossy().ends_with(&suffix) {
                continue;
            }
            if let Some(last) = cold::read(&package.path().join("conversation")) {
                if now_ms - last.at_ms < ttl_ms {
                    agents += 1;
                    tokens += last.input;
                }
            }
        }
    }
    (agents, tokens)
}

/// the report: each hash, same or changed, and when one changed the cold cost
pub fn report(old: &Hashes, new: &Hashes, cost: (usize, i64)) -> String {
    let line = |name: &str, old: &str, new: &str| {
        if old == new { format!("{name}: same ({new})\n") } else { format!("{name}: CHANGED ({old} -> {new})\n") }
    };
    let mut out = line("system prompt", &old.system, &new.system) + &line("core tools", &old.tools, &new.tools);
    if old == new {
        out.push_str("an install keeps every agent's prompt cache\n");
    } else {
        out.push_str(&format!("an install sends every warm agent cold: {} agents, about {} tokens written again (their last requests)\n", cost.0, cost.1));
    }
    out
}

/// the command: `args` begin with the flag
pub fn main(args: &[String]) -> Fallible<i32> {
    let (check, rest) = match args {
        [flag, rest @ ..] if flag == "--prompt-hashes" => (None, rest),
        [flag, old, rest @ ..] if flag == "--prompt-change" => (Some(old), rest),
        _ => return Err(Fatal::Message(USAGE.into())),
    };
    match rest {
        [] => {}
        [path] if !path.starts_with('-') => {
            std::env::set_current_dir(path).map_err(|e| Fatal::Message(format!("error: {path}: {e}")))?;
        }
        _ => return Err(Fatal::Message(USAGE.into())),
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::load_config()?;
    let new = running();
    let Some(old_file) = check else {
        print!("{}", render(&new));
        return Ok(0);
    };
    let text = std::fs::read_to_string(old_file).map_err(|e| Fatal::Message(format!("error: {old_file}: {e}")))?;
    let old = parse(&text).ok_or_else(|| Fatal::Message(format!("error: {old_file} has no `system:` and `tools:` lines")))?;
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let cost = microprotocol_util::locations::macrospace_root().map_or((0, 0), |m| cold_cost(&m, now_ms, 3_600_000));
    print!("{}", report(&old, &new, cost));
    Ok(0)
}

#[cfg(test)]
mod tests;
