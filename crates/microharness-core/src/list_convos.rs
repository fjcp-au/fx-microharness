//! `fx-microharness --list-agents [--json]`: list the agents of the
//! microspace the command runs in, with no session, no config, no provider and
//! no network, for a program that does not link the Rust crate (macromail, the
//! macro harness) to call. The Rust way is `microharness-convos`'s
//! `Store::list`, which this prints.
//!
//! Output, most recently active first: one line per agent, or with
//! `--json` one JSON array of items (see docs/functional-design.md for the
//! fields and which of them are stable). An archived agent (`z_archive/`) is never
//! listed. Exit codes: 0 listed (an empty list is not an error); 2 a usage
//! error.

use microharness_convos::Entry;
use serde_json::Value;

use microharness_config::config::Fallible;
use crate::conversation;

pub const USAGE: &str = "usage: fx-microharness --list-agents [--json]";

/// the JSON array for `entries`, one item each, most recently active first
pub fn to_json(entries: &[Entry]) -> Value {
    Value::Array(entries.iter().map(Entry::to_json).collect())
}

/// one conversation as a text line: the short name, when it was last active,
/// the directory name, and who holds it
pub fn line(entry: &Entry) -> String {
    let held = entry.holder.as_deref().map(|who| format!("  [in use: {who}]")).unwrap_or_default();
    format!("{:<24} {}  {}{held}", entry.short, entry.last_active, entry.id)
}

/// the command: `args` follow `--list-agents`
pub fn main(args: &[String]) -> Fallible<i32> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => {
            eprintln!("{USAGE}");
            return Ok(2);
        }
    };
    microharness_config::anonymous::allow(false);
    crate::startup::require_microspace()?;
    crate::startup::require_current_store()?;
    let entries = conversation::store().list(true); // a fresh scan: a listing is what a mail's delivery and a client ask the packages of
    if json {
        println!("{}", microprotocol_util::pyfmt::dumps(&to_json(&entries)));
    } else if entries.is_empty() {
        println!("no agents");
    } else {
        for entry in &entries {
            println!("{}", line(entry));
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(short: &str, holder: Option<&str>) -> Entry {
        Entry { path: "/c/x".into(), stamp: "2026-01-03-140509+0100".into(), id: "2026-01-03-140509+0100".into(),
                slug: None, short: short.into(), last_active: "2026-01-03T14:05:09+01:00".into(),
                last_human: None, held: holder.is_some(), holder: holder.map(str::to_string), about: None, name: None, starred: false,
                package: None, lost: false, copy: false, clash: false }
    }

    #[test]
    fn the_json_is_a_plain_array_of_items() {
        let json = to_json(&[entry("140509", None)]);
        assert_eq!(json[0]["short"], "140509");
        assert_eq!(to_json(&[]), json!([]));
    }

    #[test]
    fn a_line_names_the_holder() {
        assert!(line(&entry("140509", None)).starts_with("140509"));
        assert!(line(&entry("140509", Some("pid 1, started x"))).ends_with("[in use: pid 1, started x]"));
    }
}
