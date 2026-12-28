//! `fx-microharness --tool-budget [PATH]`: what the tool list costs a session in the microspace at PATH (the current
//! directory's by default), in tokens. It only reports: the core (the tools the model sees in full, their definitions
//! as sent) and the catalogue (one line per deferred tool: its name and its `when`). The tokens are estimated at four
//! characters each; the MCP servers' tools are not counted (no toolbox runs).

use microharness_config::config::{Fallible, Fatal};
use serde_json::Value;

const USAGE: &str = "usage: fx-microharness --tool-budget [PATH]";

/// the estimate: four characters to a token, rounded up
fn tokens(chars: usize) -> usize {
    chars.div_ceil(4)
}

/// (core tools, core chars, deferred tools, catalogue chars) of a marked tool list
pub fn measure(list: &[Value]) -> (usize, usize, usize, usize) {
    let (mut core, mut core_chars, mut deferred, mut catalogue_chars) = (0, 0, 0, 0);
    for definition in list {
        let function = &definition["function"];
        let (defer, when) = microprotocol::mcp::search_fields_of(definition);
        if defer {
            deferred += 1;
            let line = format!("{}: {when}\n", function["name"].as_str().unwrap_or(""));
            catalogue_chars += line.chars().count();
        } else {
            core += 1;
            core_chars += serde_json::to_string(function).map(|s| s.chars().count()).unwrap_or(0);
        }
    }
    (core, core_chars, deferred, catalogue_chars)
}

/// each tool a marked tool list shows in full, with its definition's characters, the largest first (075649: which tools
/// to defer is a matter of what they cost)
pub fn core_sizes(list: &[Value]) -> Vec<(String, usize)> {
    let mut sizes: Vec<(String, usize)> = list.iter().filter(|d| !microprotocol::mcp::search_fields_of(d).0).map(|d| {
        let function = &d["function"];
        (function["name"].as_str().unwrap_or("").to_string(), serde_json::to_string(function).map(|s| s.chars().count()).unwrap_or(0))
    }).collect();
    sizes.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    sizes
}

/// the hash (`instructions_diff::text_hash`) of the core tool definitions as sent, in the list's order: two agents with the same
/// hash have the same tool block (233631)
pub fn core_hash(list: &[Value]) -> String {
    let text: String = list.iter().filter(|d| !microprotocol::mcp::search_fields_of(d).0).map(|d| serde_json::to_string(&d["function"]).unwrap_or_default()).collect::<Vec<_>>().join("\n");
    microprotocol::instructions_diff::text_hash(&text)
}

/// the command: `args` follow `--tool-budget`
pub fn main(args: &[String]) -> Fallible<i32> {
    match args {
        [] => {}
        [path] if !path.starts_with('-') => {
            std::env::set_current_dir(path).map_err(|e| Fatal::Message(format!("error: --tool-budget {path}: {e}")))?;
        }
        _ => return Err(Fatal::Message(USAGE.into())),
    }
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::load_config()?;
    let list = crate::tools::dispatch::model_tools();
    let (core, core_chars, deferred, catalogue_chars) = measure(&list);
    println!("core:      {core} tools, {core_chars} chars, about {} tokens", tokens(core_chars));
    println!("catalogue: {deferred} tools, {catalogue_chars} chars, about {} tokens", tokens(catalogue_chars));
    println!("total:     about {} tokens per request (four chars to a token; MCP servers' tools not counted)", tokens(core_chars + catalogue_chars));
    println!("core tools, largest first:");
    for (name, chars) in core_sizes(&list) {
        println!("  {name}: {chars} chars, about {} tokens", tokens(chars));
    }
    Ok(0)
}

#[cfg(test)]
mod tests;
