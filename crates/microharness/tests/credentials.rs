//! A curated script's injected credential, end to end: the real harness and
//! toolbox in one session, the fake model calling the script. The value
//! reaches the script on its stdin's first line, and nothing the session
//! leaves behind --- the conversation record, the session log, the requests
//! the model saw, stdout and stderr --- ever holds it.

use std::path::{Path, PathBuf};

mod common;

use serde_json::json;

const BIN: &str = env!("CARGO_BIN_EXE_fx-microharness");

const SENTINEL: &str = "SENTINEL-c0ffee-never-shown";

/// reads the credential line, and says only how long the value was
const PROBE: &str = "# ---\n# description: probes its credential\n# args: []\n# injected:\n#   - name: api_key\n\
                     #     source: credentials/probe\n# ---\nimport json, sys\n\
                     creds = json.loads(sys.stdin.readline())\nprint(f\"credential of {len(creds['api_key'])} chars\")\n";

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn an_injected_credential_reaches_only_the_scripts_stdin() {
    for (name, repo) in [("fx-microtoolbox", "../fx-microtoolbox"), ("fx-microproxy", "../fx-microproxy")] {
        assert!(PathBuf::from(BIN).with_file_name(name).exists(), "{name} missing: build {repo} into tmp/target");
    }
    let env = common::env();
    env.write("ms/.microspace/safe-scripts/probe.py", PROBE);
    let credentials = env.xdg_config().join(microprotocol_util::APP_DIR).join("secrets/credentials.toml");
    let provider_keys = std::fs::read_to_string(&credentials).unwrap_or_default(); // the fake provider's, kept
    std::fs::write(&credentials, format!("{provider_keys}\n[probe]\napi-key = \"{SENTINEL}\"\n")).unwrap();
    env.model.script(json!([{"tools": [{"id": "c1", "name": "probe", "args": {}}]}, {"text": "done"}]));
    let run = microprotocol_testkit::run_one_shot(&env, &[], "probe it");
    let requests = env.requests_stripped();
    let result = requests.last().and_then(|r| r["messages"].as_array().cloned()).unwrap_or_default().into_iter()
        .find(|m| m["role"] == "tool").map(|m| m["content"].as_str().unwrap_or("").to_string()).unwrap_or_default();
    assert!(result.contains(&format!("credential of {} chars", SENTINEL.len())), "the script got it:\n{result}\n{}\n{}\nexit {}", run.stdout, run.stderr, run.code);
    let mut leaks: Vec<String> = files_under(&env.root).into_iter().filter(|p| *p != credentials)
        .filter(|p| std::fs::read(p).is_ok_and(|b| String::from_utf8_lossy(&b).contains(SENTINEL)))
        .map(|p| p.display().to_string()).collect();
    for (what, text) in [("stdout", &run.stdout), ("stderr", &run.stderr), ("requests", &serde_json::to_string(&requests).unwrap())] {
        if text.contains(SENTINEL) {
            leaks.push(what.to_string());
        }
    }
    assert!(leaks.is_empty(), "the credential leaked into: {leaks:?}");
}
