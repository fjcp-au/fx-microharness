//! The `config` `rules` entry (fx-microprotocol 6.9.0, docs/audit-log.md "The `config` entries"): when a
//! session starts and the effective `[toolbox]` rules differ from those of the last start in this
//! microspace, the chain gets the sha256 of the merged rules, the last one and the config files that hold
//! rules. The chain holds the hash, never the rules (the files are in git or on disk); the last hash of each
//! microspace is kept in `$(user-state)/microharness/rules-seen.json`, an object of microspace root to sha.
//! `[toolbox] web-reads` counts as part of the rules: a mode other than `block` is in the hash, and the
//! entry names the mode the session runs as `web_reads`, and the configured one as `web_reads_configured` when
//! they differ (a proxy too old to report falls back to `block`).

use std::path::{Path, PathBuf};

use microprotocol_sandbox::policy::SandboxRule;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use microharness_config::config;
use microharness_config::config::toolbox::WebReads;

const FILE_NAME: &str = "rules-seen.json";

/// where the last hash of each microspace is kept
pub fn seen_path() -> PathBuf {
    microprotocol_util::locations::state_dir().join("microharness").join(FILE_NAME)
}

/// the merged rules as text, in their order: one JSON object a line
pub fn text(rules: &[SandboxRule]) -> String {
    rules.iter().filter_map(|rule| serde_json::to_string(rule).ok()).collect::<Vec<_>>().join("\n")
}

/// the sha256 of the rules' text, in hex, with the `web-reads` mode after them unless it is `block` (so a `block`
/// session's hash is the rules' alone, as before the setting)
pub fn sha(rules: &[SandboxRule], web_reads: WebReads) -> String {
    let mut text = text(rules);
    if web_reads != WebReads::Block {
        text.push_str(&format!("\nweb-reads = {}", web_reads.as_str()));
    }
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// the config files that hold the rules, as paths: one for each tier a rule came from, nearest first
pub fn files(rules: &[SandboxRule], user_config: &Path, microspace_file: &Path, microspace_local_file: &Path) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for (source, path) in [("local", microspace_local_file.to_path_buf()), ("microspace", microspace_file.to_path_buf()),
                           ("global-local", user_config.join("microspace.local.toml")), ("global", user_config.join("microspace.toml"))] {
        if rules.iter().any(|r| r.source == source) {
            files.push(path.display().to_string());
        }
    }
    files
}

/// the hash last seen for `microspace` in the file at `seen`, if any
fn last(seen: &Path, microspace: &str) -> Option<String> {
    let entries: Value = serde_json::from_str(&std::fs::read_to_string(seen).ok()?).ok()?;
    entries.get(microspace)?.as_str().map(str::to_string)
}

/// keep `sha` as `microspace`'s last hash in the file at `seen`, replacing the file atomically
fn keep(seen: &Path, microspace: &str, sha: &str) -> std::io::Result<()> {
    let mut entries: Map<String, Value> = std::fs::read_to_string(seen).ok()
        .and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    entries.insert(microspace.to_string(), json!(sha));
    if let Some(dir) = seen.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = seen.with_file_name(format!(".{FILE_NAME}.{}.tmp", std::process::id()));
    let body = serde_json::to_string_pretty(&Value::Object(entries)).map_err(std::io::Error::other)? + "\n";
    std::fs::write(&temporary, body).and_then(|()| std::fs::rename(&temporary, seen)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })
}

/// the entry's fields when the rules of `microspace` differ from the last seen in the file at `seen`
/// (every first start counts as a change), and the new hash is kept; None when they are the same. When
/// the file cannot be written the entry is still returned, and written again at the next start: a repeat
/// in an audit log is better than a gap. `web_reads` is the mode the session runs, which the hash holds;
/// `configured` is named too when it differs
pub fn changed(seen: &Path, microspace: &str, rules: &[SandboxRule], web_reads: WebReads, configured: WebReads,
               files: Vec<String>) -> Option<Map<String, Value>> {
    let now = sha(rules, web_reads);
    let previous = last(seen, microspace);
    if previous.as_deref() == Some(now.as_str()) {
        return None;
    }
    let _ = keep(seen, microspace, &now);
    let mut fields = Map::new();
    fields.insert("event".into(), json!("rules"));
    fields.insert("sha".into(), json!(now));
    if let Some(previous) = previous {
        fields.insert("previous".into(), json!(previous));
    }
    fields.insert("files".into(), json!(files));
    fields.insert("web_reads".into(), json!(web_reads.as_str()));
    if configured != web_reads {
        fields.insert("web_reads_configured".into(), json!(configured.as_str()));
    }
    Some(fields)
}

/// at a session's start: write the `config` `rules` entry when this microspace's effective rules changed
pub fn record() {
    if !config::is_loaded() {
        return;
    }
    let cfg = config::cfg();
    let files = files(&cfg.toolbox.rules, &microprotocol_util::locations::config_dir(), &cfg.microspace_config_file,
                      &cfg.microspace_local_config_file);
    let running = crate::tools::netproxy::web_reads();
    if let Some(fields) = changed(&seen_path(), &cfg.microspace, &cfg.toolbox.rules, running, cfg.toolbox.web_reads, files) {
        microharness_events::audit::write("config", fields);
    }
}
