//! The session's system prompt: built from the assets, rebuilt when the
//! provider rebinds (a rebind reloads the config chain). Never stored --- a
//! resumed conversation gets the freshly assembled prompt. It names no
//! provider and no version: those ride on the session line.

use std::sync::RwLock;

use serde_json::{json, Value};

use microharness_config::config;
use crate::conversation::rules;

static SYSTEM: RwLock<Option<String>> = RwLock::new(None);

/// the current system prompt (built on first use)
pub fn system() -> String {
    if let Some(s) = SYSTEM.read().expect("system lock").clone() {
        return s;
    }
    rebuild();
    SYSTEM.read().expect("system lock").clone().unwrap_or_default()
}

pub fn reset() {
    *SYSTEM.write().expect("system lock") = None;
}

/// assemble it again from the assets
pub fn rebuild() {
    *SYSTEM.write().expect("system lock") = Some(rules::stable_prompt(&config::cfg().system_prompt));
}

/// keep the live conversation's system message on the rebuilt prompt
pub fn restamp(messages: &mut [Value]) {
    if let Some(first) = messages.first_mut() {
        if first.get("role").and_then(Value::as_str) == Some("system") {
            *first = json!({"role": "system", "content": system()});
        }
    }
}
