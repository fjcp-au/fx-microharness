//! Tool search, the harness's side: which tools of the list the model sees in full and which it finds by name
//! (docs/tool-search-design.md). The harness decides; the cores do no policy. A deferred tool carries `defer: true`
//! and `when` (one line saying when to want it) at the top level of its definition, and `mcp_tool` turns those into
//! `_meta` keys. A tool that stays loaded carries neither, so a list with nothing deferred is byte-identical to the
//! list from before tool search.

use microprotocol::mcp::{put_search_fields, ToolSource};
use microprotocol_sandbox::scripts::WHEN_MAX_CHARS;
use microharness_config::config::tools::{DeferMode, Tools};
use serde_json::Value;

/// the first sentence of a description, clipped to `WHEN_MAX_CHARS`: the default `when`
pub fn first_sentence(description: &str) -> String {
    let text = description.trim();
    let end = [". ", ".\n", "\n"].iter().filter_map(|stop| text.find(stop)).min().unwrap_or(text.len());
    let sentence = text[..end].trim_end_matches('.').trim();
    if sentence.chars().count() <= WHEN_MAX_CHARS {
        return sentence.to_string();
    }
    let clipped: String = sentence.chars().take(WHEN_MAX_CHARS - 1).collect();
    format!("{}…", clipped.trim_end())
}

/// what a script's own definition says before the harness decides: its `always: true` and its front-matter `when`
fn take_script_flags(definition: &mut Value) -> (bool, String) {
    let Some(map) = definition.as_object_mut() else { return (false, String::new()) };
    let always = map.remove("always").and_then(|v| v.as_bool()).unwrap_or(false);
    let when = map.remove("when").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    (always, when)
}

/// a definition's size on the wire, in characters: what deferring it saves
fn size(definition: &Value) -> usize {
    serde_json::to_string(definition).map(|s| s.chars().count()).unwrap_or(0)
}

/// `definitions` with the deferred ones marked. A tool is loaded when the first of these holds, otherwise deferred:
/// `[tools] defer` names it (forced deferred), `[tools] always` names it, its script says `always: true` or its MCP
/// server is `always` (`server_always`), the shipped core names it. `auto` marks only when the deferred tools'
/// definitions total more than `defer-min-chars`; `never` marks none; `always` marks every one
pub fn mark(definitions: Vec<Value>, tools: &Tools, server_always: &dyn Fn(&str) -> bool) -> Vec<Value> {
    let mut entries: Vec<(Value, bool, String)> = definitions
        .into_iter()
        .map(|mut definition| {
            let (script_always, script_when) = take_script_flags(&mut definition);
            let name = definition["function"]["name"].as_str().unwrap_or("").to_string();
            let from_always_server = matches!(ToolSource::of_tool(&definition), Some(ToolSource::Mcp { server }) if server_always(&server));
            let deferred = if tools.forced_deferred(&name) {
                true
            } else if tools.forced_loaded(&name) || script_always || from_always_server {
                false
            } else {
                !tools.in_core(&name)
            };
            let when = if script_when.is_empty() { first_sentence(definition["function"]["description"].as_str().unwrap_or("")) } else { script_when };
            (definition, deferred, when)
        })
        .collect();
    let apply = match tools.mode {
        DeferMode::Never => false,
        DeferMode::Always => true,
        DeferMode::Auto => entries.iter().filter(|(_, deferred, _)| *deferred).map(|(d, _, _)| size(d)).sum::<usize>() > tools.min_chars,
    };
    if apply {
        for (definition, deferred, when) in &mut entries {
            if *deferred {
                put_search_fields(definition, true, when);
            }
        }
    }
    entries.into_iter().map(|(definition, _, _)| definition).collect()
}

#[cfg(test)]
mod tests;
