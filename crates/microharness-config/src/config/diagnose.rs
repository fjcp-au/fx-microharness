//! Config errors made easier to act on: the nearest known name for a typo
//! (fx-microprotocol's hints, shared with its `[toolbox]` rules loader), and
//! the file and line a `[table] key` error points at (the policy parsers work
//! over values that no longer know their place in the file).

use std::path::Path;

use regex::Regex;

pub use microprotocol_sandbox::toolbox_config::{did_you_mean, with_hints};

/// the 1-based line of `[table]`'s header in `text`, and of `key =` under it
/// (before the next header), if they are there. `[a.b]` matches a dotted or
/// quoted header (`[a."b"]`)
pub fn locate(text: &str, table: &str, key: Option<&str>) -> Option<usize> {
    let wanted = table.replace('"', "");
    let header = Regex::new(r"^\s*\[\s*([^\[\]]+?)\s*\]\s*(#.*)?$").expect("header regex");
    let mut in_table = false;
    let mut header_line = None;
    for (i, line) in text.lines().enumerate() {
        if let Some(c) = header.captures(line) {
            if in_table && key.is_some() {
                break; // the key is not in its table
            }
            in_table = c[1].replace(['"', ' '], "") == wanted;
            if in_table {
                header_line = Some(i + 1);
                if key.is_none() {
                    return header_line;
                }
            }
            continue;
        }
        if let (true, Some(key)) = (in_table, key) {
            let k = line.trim_start();
            let k = k.strip_prefix(key).or_else(|| k.strip_prefix(&format!("\"{key}\""))).map(str::trim_start);
            if k.is_some_and(|rest| rest.starts_with('=')) {
                return Some(i + 1);
            }
        }
    }
    header_line
}

/// a config error that names `[table] key` (or just `[table]`) gets the file
/// and line it points at, from the first of `files` that has the table
pub fn annotate(message: &str, files: &[&Path]) -> String {
    let named = Regex::new(r"\[([A-Za-z0-9_.\x22-]+)\](?:\s+([A-Za-z][A-Za-z0-9_-]*))?").expect("named regex");
    let Some(c) = named.captures(message) else { return message.to_string() };
    let table = c[1].to_string();
    let key = c.get(2).map(|m| m.as_str()).filter(|k| !["in", "is", "has", "may", "must", "requires", "only"].contains(k));
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        if let Some(line) = locate(&text, &table, key).or_else(|| key.and_then(|_| locate(&text, &table, None))) {
            return format!("{message}\n  at {} line {line}", file.display());
        }
    }
    message.to_string()
}

#[cfg(test)]
mod tests;
