//! Keys no loader reads: a mistyped `compact-at-token`, a table nothing in
//! fx-microharness knows. Each tier file is walked against the known keys of
//! every table the harness reads; an unknown one is a startup warning and a
//! `--check` finding (never a refusal), naming the file, the table and the
//! key, with the nearest known key when one is close.
//!
//! The top level is `tiers::check_tables`' (an unknown table refuses), the
//! [toolbox] rule rows and [toolbox.env] entries are microprotocol's (an
//! unknown field refuses), and the bound provider's own table refuses an
//! unknown key at load (`inference`); this covers the rest, in every tier.

use microprotocol_sandbox::config_tiers::Tier;
use microprotocol_sandbox::toolbox_config::did_you_mean;
use serde_json::{Map, Value};

use crate::config::inference::{MODEL_KEYS, PROVIDER_KEYS};

/// what a table may hold
enum Known {
    /// these keys, each with what lies under it
    Keys(&'static [(&'static str, Known)]),
    /// a provider table: PROVIDER_KEYS (`headers` and `anthropic-thinking`
    /// tables taken whole)
    Provider,
    /// any name, each a provider table ([inference.providers])
    Providers,
    /// any name, each a model table (a provider's `models`)
    Models,
    /// a model table: MODEL_KEYS
    Model,
    /// anything: a scalar, or a value the loader takes whole or checks itself
    Any,
}

use Known::{Any, Keys, Model, Models, Provider, Providers};

/// the harness's tables, as the loaders read them
const SCHEMA: Known = Keys(&[
    ("inference", Keys(&[("provider", Any), ("model", Any), ("tier", Any), ("allowed-providers", Any), ("emergency-provider", Any), ("emergency-tier", Any), ("providers", Providers)])),
    ("agent", Keys(&[
        ("alert-sound-path", Any), ("prompt", Any), ("replay-entries", Any), ("replay-field-bytes", Any),
        ("end-of-turn-mail-check", Any), ("place", Any),
        ("tab-title", Keys(&[("template", Any)])),
        ("context", Keys(&[("compact-at-tokens", Any), ("keep-recent-messages", Any), ("idle-compact-min-tokens", Any),
                           ("idle-compact", Any), ("cold-resume-min-tokens", Any), ("cold-resume-unattended", Any), ("context-max-tokens", Any),
                           ("instructions-diff-cap", Any), ("instructions-diff-max-ratio", Any),
                           ("compact-instructions", Any)])),
    ])),
    ("usage", Keys(&[("start-window", Any), ("start-window-hours", Any)])),
    ("tools", Keys(&[("defer", Any), ("always", Any), ("defer-mode", Any), ("defer-min-chars", Any),
                     // ask and allow: `tool_gates` checks them, and the files they count in
                     ("ask", Any), ("allow", Any)])),
    // rules and env: microprotocol checks every row
    // chrome: microprotocol checks the table (enabled, allow, deny) as each file loads
    // links: `config::links` checks every entry
    ("toolbox", Keys(&[("rules", Any), ("env", Any), ("shell-path", Any), ("python-path", Any), ("chrome", Any), ("links", Any), ("web-reads", Any), ("env-default", Any), ("env-pass", Any)])),
    // rules: microprotocol checks every row
    ("harness", Keys(&[("rules", Any), ("return-home", Any), ("log-level", Any)])),
    // packages: `config::packages` reads and checks the list, per level
    ("level", Keys(&[("packages", Any)])),
    // fx-macromail's: its keys are its own to check
    ("mail", Any),
    // fx-microscope's (its log-level): its keys are its own to check
    ("microscope", Any),
    // microprotocol checks every key of [mcp] per file (mcp_config::check_mcp)
    ("mcp", Any),
]);

/// one warning per unknown key in `tiers`, in tier order then table order
pub fn find(tiers: &[Tier]) -> Vec<String> {
    let mut out = Vec::new();
    for tier in tiers {
        walk(&SCHEMA, &tier.table, &mut Vec::new(), &mut |table, key, hint| {
            out.push(format!("unknown key in {}: [{table}] {key}{hint} --- nothing reads it, so it has no effect",
                             tier.path.display()));
        });
    }
    out
}

/// report each key of `table` (at `path`) that `known` doesn't name; a value
/// that isn't the table the schema expects is the loader's to refuse
fn walk(known: &Known, table: &Map<String, Value>, path: &mut Vec<String>, report: &mut dyn FnMut(&str, &str, &str)) {
    for (key, value) in table {
        let below: Option<&Known> = match known {
            Keys(keys) => match keys.iter().find(|(k, _)| k == key) {
                Some((_, k)) => Some(k),
                None => {
                    // (the top level is check_tables'; an unknown table there never loads)
                    if !path.is_empty() {
                        let names: Vec<&str> = keys.iter().map(|(k, _)| *k).collect();
                        report(&path.join("."), key, &did_you_mean(key, names));
                    }
                    continue;
                }
            },
            Providers => Some(&Provider),
            Models => Some(&Model),
            Model if MODEL_KEYS.contains(&key.as_str()) => Some(&Any),
            Model => {
                report(&path.join("."), key, &did_you_mean(key, MODEL_KEYS));
                continue;
            }
            Provider if key == "models" => Some(&Models),
            Provider if PROVIDER_KEYS.contains(&key.as_str()) => Some(&Any),
            Provider => {
                report(&path.join("."), key, &did_you_mean(key, PROVIDER_KEYS));
                continue;
            }
            Any => None,
        };
        if let (Some(k @ (Keys(_) | Provider | Providers | Models | Model)), Some(inner)) = (below, value.as_object()) {
            path.push(key.clone());
            walk(k, inner, path, report);
            path.pop();
        }
    }
}

#[cfg(test)]
mod tests;
