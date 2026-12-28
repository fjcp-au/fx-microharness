//! The [tools] settings: which tools the model sees in full and which it finds by name (tool search; see
//! docs/tool-search-design.md). The lists name tools or `*` globs; the tiers merge key by key, so a later tier's list
//! replaces an earlier one's. Each refusal names the file that sets the key.

use microprotocol_util::mcp_policy::glob_matches;
use microprotocol_util::pyfmt::repr;
use serde_json::{Map, Value};

use crate::config::{self, Fallible, Fatal};

/// when the model sees every tool in full, and when only the core set and what it has loaded
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferMode {
    /// defer the tools outside the core only when their definitions are large enough to be worth it
    Auto,
    /// defer every tool outside the core
    Always,
    /// defer nothing: every tool in full, as before tool search
    Never,
}

/// the largest the deferred tools' definitions may total, in characters, before `auto` defers them
pub const DEFAULT_MIN_CHARS: usize = 8000;

/// the shipped core: the tools that stay in full (names, or globs with `*`)
const CORE_ASSET: &str = include_str!("../../assets/core-tools.json");

/// the names and globs of the shipped core
pub fn core_asset() -> Vec<String> {
    serde_json::from_str(CORE_ASSET).expect("core-tools.json is a JSON list of strings")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tools {
    /// tools (or globs) always deferred, even if the core or a script's `always` would load them
    pub defer: Vec<String>,
    /// tools (or globs) always loaded, even if they would be deferred
    pub always: Vec<String>,
    pub mode: DeferMode,
    /// `auto` defers only when the deferred tools' definitions total more than this many characters
    pub min_chars: usize,
}

impl Default for Tools {
    fn default() -> Self {
        Tools { defer: Vec::new(), always: Vec::new(), mode: DeferMode::Auto, min_chars: DEFAULT_MIN_CHARS }
    }
}

fn any_matches(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| glob_matches(p, name))
}

impl Tools {
    /// `[tools] defer` names this tool
    pub fn forced_deferred(&self, name: &str) -> bool {
        any_matches(&self.defer, name)
    }

    /// `[tools] always` names this tool
    pub fn forced_loaded(&self, name: &str) -> bool {
        any_matches(&self.always, name)
    }

    /// the shipped core names this tool
    pub fn in_core(&self, name: &str) -> bool {
        static CORE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        any_matches(CORE.get_or_init(core_asset), name)
    }
}

/// the file that sets [tools]'s `keys`
fn where_(keys: &[&str]) -> String {
    let mut path = vec!["tools"];
    path.extend_from_slice(keys);
    config::tiers::file_of(&path)
}

fn err<T>(m: String) -> Fallible<T> {
    Err(Fatal::Message(m))
}

fn names(table: &Map<String, Value>, key: &str) -> Fallible<Vec<String>> {
    match table.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter()
            .map(|item| match item {
                Value::String(s) if !s.is_empty() => Ok(s.clone()),
                other => err(format!("error: invalid [tools] {key} in {}: {} --- expected a tool name (a `*` glob is allowed)",
                                     where_(&[key]), repr(other))),
            })
            .collect(),
        Some(other) => err(format!("error: invalid [tools] {key} in {}: {} --- expected a list of tool names",
                                   where_(&[key]), repr(other))),
    }
}

pub fn load(global: &Map<String, Value>) -> Fallible<Tools> {
    let table = match global.get("tools") {
        None => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return err(format!("error: [tools] in {} must be a table", where_(&[]))),
    };
    let mode = match table.get("defer-mode") {
        None => DeferMode::Auto,
        Some(Value::String(s)) if s == "auto" => DeferMode::Auto,
        Some(Value::String(s)) if s == "always" => DeferMode::Always,
        Some(Value::String(s)) if s == "never" => DeferMode::Never,
        Some(other) => return err(format!("error: invalid [tools] defer-mode in {}: {} --- expected \"auto\", \"always\" or \"never\"",
                                          where_(&["defer-mode"]), repr(other))),
    };
    let min_chars = match table.get("defer-min-chars") {
        None => DEFAULT_MIN_CHARS,
        Some(Value::Number(n)) if n.as_u64().is_some() => n.as_u64().unwrap_or(0) as usize,
        Some(other) => return err(format!("error: invalid [tools] defer-min-chars in {}: {} --- expected a whole number of characters",
                                          where_(&["defer-min-chars"]), repr(other))),
    };
    Ok(Tools { defer: names(&table, "defer")?, always: names(&table, "always")?, mode, min_chars })
}

#[cfg(test)]
mod tests;
