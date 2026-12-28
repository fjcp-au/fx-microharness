//! The [toolbox] table as the harness freezes it: shell-path, python-path,
//! TMPDIR, the transfer directory, and the exports. (The [toolbox.env] rows
//! and the pipeline are tested where they live: fx-microprotocol.)

use crate::config::tests::TierWrite;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use microprotocol_sandbox::policy::SandboxEnvEntry;
use serde_json::{json, Value};

use super::*;
use crate::config::tests::{fatal, micro, micro_unloaded, write};

fn entry(value: &str, override_policy: &str, kind: &str, source: &str) -> SandboxEnvEntry {
    SandboxEnvEntry { value: value.into(), override_policy: override_policy.into(), kind: kind.into(), source: source.into() }
}

// --- [toolbox.env] ----------------------------------------------------------------

#[test]
fn test_to_exports_quotes_values() {
    let env = vec![("NAME".to_string(), entry("two words", "warn", "string", "global"))];
    assert_eq!(to_exports(&env), ["export NAME='two words'"]);
    assert_eq!(shell_quote("plain-path/x.y"), "plain-path/x.y");
    assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
}

// --- [toolbox] shell-path ----------------------------------------------------------------

fn shell(raw: Value) -> Fallible<String> {
    parse_shell_config(Some(&raw))
}

fn executable_file(path: &Path, mode: u32) {
    write(path, "#!/bin/sh\n");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn test_parse_shell_accepts_absolute_executable_path() {
    let _m = micro();
    assert_eq!(shell(json!("/bin/sh")).unwrap(), "/bin/sh");
}

#[test]
fn test_parse_shell_is_mandatory() {
    assert!(fatal(parse_shell_config(None)).contains("shell-path is required"));
}

#[test]
fn test_parse_shell_rejects_non_absolute_paths() {
    let _m = micro();
    for bad in ["bash", "bin/bash", "./bash"] {
        assert!(fatal(shell(json!(bad))).contains("absolute path"), "{bad}");
    }
    // "" is its own message, still pointing at an absolute path
    assert!(fatal(shell(json!(""))).contains("is empty --- expected an absolute path"));
}

#[test]
fn test_parse_shell_rejects_metacharacters() {
    let _m = micro();
    let dir = tempfile::tempdir().unwrap();
    let sh = dir.path().join("bash");
    executable_file(&sh, 0o755);
    for bad in [format!("{}$SH", sh.display()), "/bin/*".into(), "/bin/sh -c 'x'".into(), "/bin/'quote".into()] {
        assert!(fatal(shell(json!(bad))).contains("shell-path"), "{bad}");
    }
    assert!(fatal(shell(json!("/bin/sh -c x"))).contains("must be a plain executable path (got '/bin/sh -c x')"));
}

#[test]
fn test_parse_shell_expands_refs_before_checks() {
    let m = micro();
    assert!(fatal(shell(json!("~/no-such-shell"))).contains(&format!("does not exist: {}/no-such-shell", m.env.home().display())));
    executable_file(&m.env.home().join("bash"), 0o755);
    assert_eq!(shell(json!("~/bash")).unwrap(), m.env.home().join("bash").display().to_string());
}

#[test]
fn test_parse_shell_rejects_missing_binary() {
    let _m = micro();
    let dir = tempfile::tempdir().unwrap();
    assert!(fatal(shell(json!(dir.path().join("no-such-shell").display().to_string()))).contains("does not exist"));
}

#[test]
fn test_parse_shell_rejects_non_executable_file() {
    let _m = micro();
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("shell");
    executable_file(&binary, 0o644);
    assert!(!executable(&binary)); // no x bit: refused even for root
    assert!(fatal(shell(json!(binary.display().to_string()))).contains("not an executable file"));
}

#[test]
fn test_parse_shell_rejects_directory() {
    let _m = micro();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("shell-dir")).unwrap();
    assert!(fatal(shell(json!(dir.path().join("shell-dir").display().to_string()))).contains("not an executable file"));
}

#[test]
fn test_shell_path_rejects_a_non_string() {
    assert!(fatal(shell(json!(7))).contains("shell-path in ") && fatal(shell(json!(7))).ends_with("must be a string"));
}

#[test]
fn shell_path_placeholder_errors_name_the_key() {
    let _m = micro();
    assert!(fatal(shell(json!("/bin/${NO_SUCH_SHELL_VAR}"))).starts_with("error: [toolbox] shell-path in "));
}

#[test]
fn test_toolbox_non_table_names_the_table_not_the_shell() {
    // the tier loader refuses it, naming the file
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.local.toml", "toolbox = \"oops\"\n");
    let e = fatal(m.reload());
    assert!(e.starts_with("error: [toolbox] in ") && e.contains("config.local.toml must be a table"), "{e}");
}

#[test]
fn a_tmpdir_is_required_outside_an_anonymous_session() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[toolbox.env]\nTMPDIR = { unset = true }\n");
    let e = fatal(m.reload());
    assert!(e.contains("[toolbox.env] must set TMPDIR") && e.contains("microspace.local.toml or "), "{e}");
}

#[test]
fn any_tier_may_set_shell_path_and_its_errors_name_that_file() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[toolbox]\nshell-path = \"relative/sh\"\n");
    let e = fatal(m.reload());
    assert!(e.contains(&format!("shell-path in {} must be an absolute path", m.dotdir().join("config.toml").display())), "{e}");
}

#[test]
fn rules_run_from_the_most_specific_tier_to_the_least() {
    let m = micro_unloaded();
    let rule = |path: &str| format!("[toolbox]\nrules = [{{ action = \"deny\", op = \"files-read\", path = \"{path}\", missing = \"ok\" }}]\n");
    m.env.write_tier("xdg/fx-agents/microspace.local.toml",
                &rule("/tier2/").replace("[toolbox]\n", &format!("[toolbox]\n{}", crate::config::tests::python_line(&m.env))));
    m.env.write_tier("ms/.microspace/config.toml", &format!("{}[toolbox.env]\nTMPDIR = {{ path = \"$/tmp/\", override = \"ok\" }}\n",
                                                        rule("/tier3/")));
    m.env.write_tier("ms/.microspace/config.local.toml", &rule("/tier4/"));
    m.reload().unwrap();
    // (past the write denies at the head, which come before every config rule)
    let sources: Vec<(&str, &str)> = crate::config::cfg().toolbox.rules.iter().skip(crate::config::cfg().toolbox.head_denies).take(3)
        .map(|r| (r.source.as_str(), r.path.as_deref().unwrap_or(""))).collect();
    assert_eq!(sources, [("local", "/tier4/"), ("microspace", "/tier3/"), ("global-local", "/tier2/")]);
    assert_eq!(crate::config::cfg().toolbox.rules.last().unwrap().source, "global");
}

#[test]
fn toolbox_load_freezes_rules_env_shell_and_transfer() {
    let m = micro();
    let t = &crate::config::cfg().toolbox;
    assert_eq!(t.shell, "/bin/bash");
    assert!(t.head_denies > 0);
    assert_eq!(t.rules.len() - t.head_denies, 4);
    // the built-in rules lead the head
    let builtin = builtin_rules(&m.dotdir());
    assert_eq!(t.rules[..builtin.len()], builtin[..]);
    assert_eq!(t.env, vec![("TMPDIR".to_string(), entry(&format!("{}/tmp/", m.root.display()), "ok", "path", "global"))]);
    assert_eq!(t.transfer_dir, m.dotdir().join("transfer"));
}

// --- python-path: the interpreter curated .py scripts run under

fn python(raw: Value) -> Fallible<String> {
    parse_python_config(Some(&raw))
}

#[test]
fn python_path_is_required_and_follows_symlinks() {
    let m = micro();
    // unset is no search of PATH: refused like a missing one, with the same ways out
    let unset = fatal(parse_python_config(None));
    assert!(unset.contains("python-path is not set") && unset.contains("no search of PATH"), "{unset}");
    assert!(unset.contains("uv python find --managed-python") && unset.contains("microspace.local.toml")
            && unset.contains("config.local.toml") && unset.contains("python-path"), "{unset}");
    let real = m.env.home().join("py/bin/python3.14");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    executable_file(&real, 0o755);
    std::os::unix::fs::symlink(&real, m.env.home().join("py/bin/python3")).unwrap();
    // ~ expands, and the symlink resolves: the toolbox's plumbing names the real home
    assert_eq!(python(json!("~/py/bin/python3")).unwrap(), real.display().to_string());
}

#[test]
fn python_path_gets_the_shell_path_checks() {
    let m = micro();
    assert!(fatal(python(json!("python3"))).contains("python-path in ") && fatal(python(json!("python3"))).contains("absolute path"));
    let empty = fatal(python(json!("")));
    assert!(empty.contains("python-path in ") && empty.contains("is empty"), "{empty}");
    // an empty python is no fallback to PATH: refused like a missing one, with the same ways out
    assert!(empty.contains("uv python find --managed-python") && empty.contains("microspace.local.toml"), "{empty}");
    assert!(!fatal(shell(json!(""))).contains("uv python"));
    assert!(fatal(python(json!(7))).ends_with(&format!("python-path in {} must be a string", config_tiers::global_local_config_file().display())));
    assert!(fatal(python(json!("/usr/bin/python3 -I"))).contains("must be a plain executable path"));
    let missing = fatal(python(json!("~/no-such-python")));
    assert!(missing.contains(&format!("does not exist: {}/no-such-python", m.env.home().display())));
    // a missing python says why MICA won't start, and the ways out
    assert!(missing.contains("uv python find --managed-python")
            && missing.contains("microspace.local.toml"), "{missing}");
    assert!(!fatal(shell(json!("~/no-such-shell"))).contains("uv python"));
    let plain = m.env.home().join("not-executable");
    executable_file(&plain, 0o644);
    assert!(fatal(python(json!(plain.display().to_string()))).contains("not an executable file"));
}

#[test]
fn python_path_inside_the_microspace_is_refused() {
    let m = micro();
    let planted = m.root.join("venv/bin/python3");
    std::fs::create_dir_all(planted.parent().unwrap()).unwrap();
    executable_file(&planted, 0o755);
    assert!(fatal(python(json!(planted.display().to_string()))).contains("is inside the microspace"));
    // a link from outside into the microspace too
    std::os::unix::fs::symlink(&planted, m.env.home().join("python3")).unwrap();
    assert!(fatal(python(json!("~/python3"))).contains("is inside the microspace"));
}

#[test]
fn python_path_reaches_the_frozen_config() {
    let m = micro_unloaded();
    // tier 1 names it: test_env's tier 2 python-path would win
    std::fs::remove_file(microprotocol_sandbox::config_tiers::global_local_config_file()).unwrap();
    let interpreter = m.env.home().join("python3");
    executable_file(&interpreter, 0o755);
    m.env.write_global_config(&m.env.default_global_config()
        .replace("shell-path = \"/bin/bash\"\n", &format!("shell-path = \"/bin/bash\"\npython-path = \"{}\"\n", interpreter.display())));
    m.reload().unwrap();
    assert_eq!(crate::config::cfg().toolbox.python, Some(interpreter.display().to_string()));
}

#[test]
fn toolbox_shell_path_is_required_at_load() {
    let m = micro_unloaded();
    m.env.write_global_config(&m.env.default_global_config().replace("shell-path = \"/bin/bash\"\n", ""));
    assert!(fatal(m.reload()).contains("shell-path is required"));
}

#[test]
fn rule_dropping_into_the_full_load_names_its_file() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox]\nrules = [{ action = \"allow\", op = \"nope\" }]\n");
    let msg = fatal(m.reload());
    assert!(msg.contains("config.local.toml") && msg.contains("unknown op 'nope'"), "{msg}");
}

#[test]
fn toolbox_tmpdir_is_required_at_load() {
    let m = micro_unloaded();
    let without = m.env.default_global_config().replace("TMPDIR = { path = \"$/tmp/\", override = \"ok\" }\n", "");
    m.env.write_global_config(&without);
    let msg = fatal(m.reload());
    assert!(msg.starts_with("error: [toolbox.env] must set TMPDIR") && msg.contains("config.toml"), "{msg}");
    // an empty value is no better than none
    m.env.write_global_config(&without.replace("[toolbox.env]\n", "[toolbox.env]\nTMPDIR = \"\"\n"));
    assert!(fatal(m.reload()).starts_with("error: [toolbox.env] must set TMPDIR"));
    // the microspace may supply it instead
    m.env.write_global_config(&without);
    m.env.write_tier("ms/.microspace/config.toml", "[inference]\nallowed-providers = \"all\"\n[toolbox.env]\nTMPDIR = { path = \"$/tmp/\" }\n");
    m.reload().unwrap();
}

// --- unit cases ------------------------------------------------------------

#[test]
fn quoting() {
    assert_eq!(shell_quote("/a/b-c"), "/a/b-c");
    assert_eq!(shell_quote("a b'c"), "'a b'\"'\"'c'");
    assert_eq!(to_exports(&vec![("X".into(), SandboxEnvEntry { value: "".into(), override_policy: "warn".into(),
                                                                   kind: "text".into(), source: "global".into() })]),
               ["export X=''"]);
}

// --- resolved once, at startup (item 13) -----------------------------------

#[test]
fn the_loaded_chain_carries_resolved_paths() {
    let _m = micro();
    let rules = &crate::config::cfg().toolbox.rules;
    assert!(rules.iter().all(|r| r.path.as_deref().is_none_or(|p| p == "*") == r.resolved.is_none()));
}


// --- the concept's domains, on the shipped rules ----------------------------------------

/// the chain's verdict on `op` at `path`, as the toolbox judges it: the first
/// rule naming the op and covering the path (a directory rule its subtree, a
/// file rule itself) decides; none, and it is denied
fn decide(rules: &[microprotocol_sandbox::policy::SandboxRule], op: &str, path: &Path) -> bool {
    let path = microprotocol_util::realpath(path).to_string_lossy().into_owned();
    for rule in rules {
        if rule.op != op && rule.op != "files-*" && rule.op != "*" {
            continue;
        }
        // a pattern rule: its regex must match the whole real path (unanchored, as seatbelt's does), within its path when it has one
        if let Some(pattern) = &rule.pattern {
            let within = match (&rule.path, &rule.resolved) {
                (Some(written), Some(resolved)) => covers(written, resolved, &path),
                _ => true,
            };
            if within && regex::Regex::new(pattern).unwrap().is_match(&path) {
                return rule.action == "allow";
            }
            continue;
        }
        let (Some(written), Some(resolved)) = (&rule.path, &rule.resolved) else { continue };
        if covers(written, resolved, &path) {
            return rule.action == "allow";
        }
    }
    false
}

/// whether a rule written as `written` and resolved to `resolved` covers `path` (a folder when it ends in `/`)
fn covers(written: &str, resolved: &str, path: &str) -> bool {
    let base = resolved.trim_end_matches('/');
    if written.ends_with('/') { path == base || path.starts_with(&format!("{base}/")) } else { path == base }
}

/// the chain of the shipped defaults (tier 1), and `microspace` as tier 3
fn shipped_chain(user: &Path, microspace: Option<(&Path, &str)>) -> Vec<microprotocol_sandbox::policy::SandboxRule> {
    use microprotocol_sandbox::config_tiers::{tiered_chain, Tier, TIER_GLOBAL, TIER_MICROSPACE};
    let parse = crate::config::tiers::parse_shipped;
    let mut tiers = vec![Tier::new(TIER_GLOBAL, user.join("microspace.toml"), parse(crate::config::tiers::DEFAULTS)).unwrap()];
    if let Some((dotdir, text)) = microspace {
        tiers.push(Tier::new(TIER_MICROSPACE, dotdir.join("config.toml"), parse(text)).unwrap());
    }
    tiered_chain(&tiers).unwrap().0
}

#[test]
fn the_shipped_rules_and_the_init_template_keep_the_concept_s_domains() {
    let m = micro_unloaded(); // the microspace, frozen: ms/, in the macrospace made next
    let top = microprotocol_util::realpath(&m.env.root);
    std::fs::create_dir_all(top.join(".macrospace")).unwrap();
    std::fs::create_dir_all(top.join("sibling/.microspace")).unwrap();
    std::fs::create_dir_all(top.join(".macrospace/secrets/sub")).unwrap();
    std::fs::write(top.join(".macrospace/secrets/credentials.json"), "x").unwrap();
    std::fs::write(top.join(".macrospace/AGENTS.md"), "x").unwrap();
    // (a link is judged at its target, as the kernel does: this one leads to a secret, the way a link in from elsewhere would)
    std::os::unix::fs::symlink(top.join(".macrospace/secrets/credentials.json"), top.join(".macrospace/secrets/link.md")).unwrap();
    std::os::unix::fs::symlink(top.join(".macrospace/secrets/credentials.json"), top.join(".macrospace/via-link.md")).unwrap();
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    let rules = shipped_chain(&user, Some((&ms.join(".microspace"), crate::assets::MICROSPACE_CONFIG)));
    let read = |p: &Path| decide(&rules, "files-read", p);
    let write = |p: &Path| decide(&rules, "files-write", p);
    // its own $/: read, and write only where the shipped defaults say (a fresh template adds none: the code is the
    // microspace's to open)
    assert!(read(&ms.join("src/main.rs")) && !write(&ms.join("src/main.rs")));
    assert!(read(&ms.join("docs/d.md")) && write(&ms.join("docs/d.md")));
    // a sibling microspace: read, never write
    assert!(read(&top.join("sibling/README.md")) && !write(&top.join("sibling/README.md")));
    assert!(read(&top.join("notes.md")) && !write(&top.join("notes.md")));
    // its own mailbox, but not the rest of its config folder
    assert!(write(&ms.join(".microspace/mail/inbox/x.md")));
    assert!(read(&ms.join(".microspace/config.toml")) && !write(&ms.join(".microspace/config.toml")));
    // the macrospace's secrets: nothing at all, a file, a folder or a link in it; the rest of its config folder is read
    // only, and the harness's local state is never written
    let secrets = top.join(".macrospace/secrets");
    for p in [secrets.join("credentials.json"), secrets.join("sub/new.json"), secrets.join("link.md"), top.join(".macrospace/via-link.md"), secrets.clone(), top.join(".macrospace/secrets/missing.json")] {
        assert!(!read(&p) && !write(&p), "{}", p.display());
    }
    // (its instruction and memory files are the one thing of the config folder that agents write; the config itself is not)
    std::fs::write(top.join(".macrospace/config.toml"), "x").unwrap();
    for file in ["AGENTS.md", "AGENTS.local.md", "MEMORY.md", "MEMORY.local.md"] {
        assert!(read(&top.join(".macrospace").join(file)) && write(&top.join(".macrospace").join(file)), "{file}");
    }
    assert!(read(&top.join(".macrospace/config.toml")) && !write(&top.join(".macrospace/config.toml")));
    assert!(read(&top.join(".macrospace/harness.local.json")) && !write(&top.join(".macrospace/harness.local.json")));
    // the secrets, the keys, a Claude account's config folder (its sign-in) and the rest of the disk: nothing at all
    for p in [user.join("secrets/apns/apns.toml"), m.env.home().join(".ssh/id_ed25519"), "/Users/someone-else/notes.txt".into(),
              "/Users/someone-else/.claude-work".into(), "/Users/someone-else/.claude-work/.credentials.json".into(),
              "/Users/someone-else/.claude-work/.claude.json".into()] {
        assert!(!read(&p) && !write(&p), "{}", p.display());
    }
}

/// `fx-microharness --emergency-on --agent DIR` writes the agent's `meta.json` and record directly, so the sandbox is
/// what keeps an agent's shell from switching another agent to the emergency provider (docs/emergency-provider.md)
#[test]
fn a_sandboxed_command_cannot_write_another_agents_meta_json_or_record() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    std::fs::create_dir_all(top.join(".macrospace")).unwrap();
    let rules = shipped_chain(&user, Some((&ms.join(".microspace"), crate::assets::MICROSPACE_CONFIG)));
    let write = |p: &Path| decide(&rules, "files-write", p);
    let read = |p: &Path| decide(&rules, "files-read", p);
    let old = ".microspace/agents/2026-11-28-100000+1100-x";
    // (an inside test never makes a `*.agent` folder: the package's paths are judged as written, under a real parent)
    let package = "x.agent/conversation";
    for base in [ms.clone(), top.join("sibling")] {
        std::fs::create_dir_all(base.join(old)).unwrap();
        for dir in [base.join(old), base.join(package)] {
            for file in ["meta.json", "segment-1.jsonl"] {
                let p = dir.join(file);
                assert!(read(&p) && !write(&p), "{}", p.display());
            }
            assert!(!write(&dir.join("new.jsonl")), "{}", dir.display());
        }
    }
}

/// the built-in rules (`builtin_rules`): nothing at or under a `*.agent` package is written, in any letter case, wherever
/// the package sits (`$/tmp/` included) and whatever a config tier allows there, while every plain file stays as the rules
/// say. No `*.agent` folder is made: each path is judged under a real parent
#[test]
fn nothing_in_a_package_is_ever_written_whatever_a_config_tier_allows() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let open = top.join("open");
    for dir in [open.clone(), ms.join("docs"), ms.join("tmp/deep"), top.join("closed")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // tier 2 opens a whole folder, and tier 3 a package's own folder, to writes: the narrower and later allows cannot shadow the head
    let user_local = format!("format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"{}/\", missing = \"ok\" }}]\n", open.display());
    let own = format!("format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"{}/docs/x.agent/conversation/\", missing = \"ok\" }}, \
                       {{ action = \"allow\", op = \"files-*\", path = \"{}/\", missing = \"ok\" }}]\n", ms.display(), ms.display());
    let toolbox = load_shipped(&user, &dotdir, Some(&user_local), Some(&own), false);
    let write = |p: &Path| decide(&toolbox.rules, "files-write", p);
    let read = |p: &Path| decide(&toolbox.rules, "files-read", p);
    for package in [ms.join("docs/x.agent"), ms.join("tmp/deep/y.agent"), open.join("z.agent")] {
        let conversation = package.join("conversation");
        for file in ["meta.json", "segment-1.jsonl", "new.jsonl", "deeper/f"] {
            let p = conversation.join(file);
            // a new file, an overwrite of meta.json, a rename onto or from a name in it: each is a write of a path inside
            assert!(!write(&p), "{}", p.display());
        }
        // the folder itself cannot be renamed or replaced
        assert!(!write(&conversation), "{}", conversation.display());
        assert!(read(&conversation.join("meta.json")), "reads stay allowed: {}", conversation.display());
        // nor are the package's other files (only the harness writes there), nor the folder's own path
        for file in ["agent.json", "notes.md", "conversations/f", "config/AGENTS.md"] {
            assert!(!write(&package.join(file)), "{}", package.join(file).display());
        }
        assert!(!write(&package), "{}", package.display());
    }
    // a forged package: a crafted folder or link renamed or made onto a `*.agent` name, a package that does not exist yet, and a
    // name in any letter case (the volume is case-insensitive): each is refused, in a folder that a tier allows
    for forged in ["docs/new.agent", "docs/new.AGENT", "docs/new.Agent", "docs/new.agent/conversation", "docs/new.agent/conversation/meta.json",
                   "docs/NEW.Agent/Conversation", "docs/NEW.AGENT/CONVERSATION/deeper/meta.json", "docs/x.agent/CONVERSATION/meta.json",
                   "docs/x.AGENT/agent.json", "docs/x.Agent/notes.md"] {
        assert!(!write(&ms.join(forged)), "{forged}");
    }
    assert!(!write(&open.join("w.agent")), "a name made in a folder a tier allows");
    // a link named `*.agent`: its own path is what is made, whatever it points at, and what it points at stays writable by itself
    let target = ms.join("docs/w.real");
    std::fs::create_dir_all(&target).unwrap();
    assert!(write(&target.join("f")));
    assert!(!write(&ms.join("docs/w.agent")));
    // a plain agent.json, and a folder that only looks like one, are unaffected: the test suffix's `.agent-test` among them,
    // which is how an inside test makes its packages
    for file in ["docs/agent.json", "docs/conversation/f", "docs/x.agent-conversation/f", "docs/x.agents/f", "docs/notes.agent.md",
                 "docs/xagent/conversation/f", "docs/x.agent-old/f", "docs/x.agent-test/conversation/meta.json"] {
        std::fs::create_dir_all(ms.join(file).parent().unwrap()).unwrap();
        assert!(write(&ms.join(file)), "{file}");
    }
    // the old store, though a tier allows the whole microspace: nothing in it is written (a new agent's folder, a file in an old one)
    let old = dotdir.join("agents/2026-11-28-100000+1100-x");
    std::fs::create_dir_all(&old).unwrap();
    for p in [old.join("meta.json"), old.join("segment-1.jsonl"), old.join("new.jsonl"), dotdir.join("agents/new-agent/meta.json"), dotdir.join("agents")] {
        assert!(!write(&p), "{}", p.display());
    }
    assert!(read(&old.join("meta.json")) && write(&ms.join("src/new.rs")) && write(&dotdir.join("config.toml")), "the rest of the microspace is the allow's");
    // the same where no tier allows a write: still no
    assert!(!write(&top.join("closed/q.agent/conversation/meta.json")));
}

/// the built-in rules' patterns (mitp's) are built in code, not parsed from a config, so nothing else holds them to the portable subset:
/// a later edit that the kernel rejects would fail every sandboxed command at launch
#[test]
fn every_builtin_pattern_is_in_the_portable_subset_and_each_rule_carries_one() {
    let patterns = head_patterns();
    assert!(!patterns.is_empty());
    for pattern in &patterns {
        assert_eq!(microprotocol_sandbox::policy::pattern_error(pattern), Ok(()), "{pattern}");
    }
    let m = micro_unloaded();
    let head = builtin_rules(&m.env.ms().join(".microspace"));
    for rule in &head {
        assert_eq!((rule.action.as_str(), rule.op.as_str()), ("deny", "files-write"));
        // a pattern rule carries no path; the patterns after the shared ones are the anchored any-case paths of the dotdir
        // and its ancestors, which the kernel must read too
        if let Some(p) = &rule.pattern {
            assert!(rule.path.is_none(), "{p}");
            assert_eq!(microprotocol_sandbox::policy::pattern_error(p), Ok(()), "{p}");
        }
    }
    let shared: Vec<_> = head.iter().filter_map(|r| r.pattern.clone()).take(patterns.len()).collect();
    assert_eq!(shared, patterns, "the shared patterns lead the head, in order");
    assert!(head.iter().filter(|r| r.pattern.is_some()).count() > patterns.len(), "the dotdir's own path is a pattern too");
    // in any letter case, with no group: nothing rests on how the kernel reads `$` inside one
    assert!(patterns.iter().all(|p| !p.contains('(') && !p.contains('|') && p.contains("[Aa][Gg][Ee][Nn][Tt]")));
}

#[test]
fn the_shipped_rules_hide_the_headless_harness_s_token_files_and_keep_the_logs_and_pacing_readable() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let rules = shipped_chain(&user, None);
    let maha = microprotocol_util::realpath(&m.env.xdg_state()).join("fx-agents/macroharness");
    let read = |p: &Path| decide(&rules, "files-read", p);
    let write = |p: &Path| decide(&rules, "files-write", p);
    // the headless folder: nothing at all, whether the file or folder exists or not
    for p in [maha.join("headless"), maha.join("headless/abc.json"), maha.join("headless/new/x.json")] {
        assert!(!read(&p) && !write(&p), "{}", p.display());
    }
    // the pacing files and every program's logs stay readable, and read-only
    let logs = maha.parent().unwrap().join("logs");
    for p in [maha.join("pacing/9494e790ef1f393c.json"), logs.join("fx-macroharness/current.log"), logs.join("fx-microharness/current.log")] {
        assert!(read(&p) && !write(&p), "{}", p.display());
    }
}

#[test]
fn the_shipped_rules_hide_the_emergency_save_s_folders_which_hold_the_api_key() {
    let m = micro_unloaded();
    let rules = shipped_chain(&m.env.xdg_config().join("fx-agents"), None);
    let state = microprotocol_util::realpath(&m.env.xdg_state()).join("fx-agents");
    for d in ["emergency", "emergency.prev", "emergency.new"] {
        for p in [state.join(d), state.join(d).join("config/fx-agents/secrets/credentials.toml")] {
            assert!(!decide(&rules, "files-read", &p) && !decide(&rules, "files-write", &p), "{}", p.display());
        }
    }
}

#[test]
fn the_shipped_rules_keep_the_red_alert_record_read_only_to_an_agent() {
    let m = micro_unloaded();
    let rules = shipped_chain(&m.env.xdg_config().join("fx-agents"), None);
    let dir = microprotocol_util::realpath(&m.env.xdg_state()).join("fx-agents");
    for p in [dir.join("red-alert.toml"), dir.join("red-alert.toml.tmp")] {
        assert!(decide(&rules, "files-read", &p) && !decide(&rules, "files-write", &p), "{}", p.display());
    }
}

#[test]
fn the_shipped_defaults_hide_every_claude_account_s_session_transcripts() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let rules = shipped_chain(&user, None);
    // every account's `projects/` (`~/.claude/`, `~/.claude-NAME/`): neither read nor written, under another user's home
    // and under the chain's own `~` (the test's sits under the microspace's tmp, which is writable, so only the explicit
    // deny refuses it there)
    let own = microprotocol_util::realpath(&m.env.home());
    for home in [std::path::PathBuf::from("/Users/someone"), own.clone()] {
        for account in [".claude", ".claude-work"] {
            for p in [home.join(account).join("projects"), home.join(account).join("projects/-Users-x/abc.jsonl")] {
                assert!(!decide(&rules, "files-read", &p) && !decide(&rules, "files-write", &p), "{}", p.display());
            }
        }
    }
    // look-alikes beside them stay as the rest of the home is: readable
    for p in [own.join(".claude/settings.json"), own.join(".claude-work/projects-old/x"), own.join("notes/projects/x")] {
        assert!(decide(&rules, "files-read", &p), "{}", p.display());
    }
}

#[test]
fn a_fresh_scratch_microspace_under_the_user_state_has_its_own_tree_and_the_web() {
    use microprotocol::scratch;
    let m = micro_unloaded();
    let macrospace = scratch::macrospace();
    assert!(macrospace.starts_with(m.env.home()) || macrospace.starts_with(&m.env.root),
            "the test's own state, never the human's: {}", macrospace.display());
    let folder = microprotocol_util::realpath(&scratch::ensure_microspace(&macrospace).unwrap());
    microprotocol_util::freeze_microspace(Some(&folder.display().to_string()));
    let rules = shipped_chain(&m.env.xdg_config().join("fx-agents"),
                              Some((&folder.join(".microspace"), scratch::MICROSPACE_CONFIG)));
    let read = |p: &Path| decide(&rules, "files-read", p);
    let write = |p: &Path| decide(&rules, "files-write", p);
    // all of $/, its TMPDIR among it, though the shipped tiers read $(user-state)/ only
    for p in [folder.join("notes.md"), folder.join("tmp/x.txt"), folder.join(".microspace/AGENTS.md"),
              folder.join(".microspace/transfer/a.png")] {
        assert!(read(&p) && write(&p), "{}", p.display());
    }
    assert!(folder.join("tmp").is_dir(), "TMPDIR is made");
    // its config, read only; another scratch microspace, read only; the rest of the state, read only
    assert!(read(&folder.join(".microspace/config.toml")) && !write(&folder.join(".microspace/config.toml")));
    let other = macrospace.join("2026-11-30-scratch-101500");
    std::fs::create_dir_all(&other).unwrap();
    let other = microprotocol_util::realpath(&other);
    assert!(!write(&other.join("notes.md")));
    assert!(!write(&microprotocol_util::realpath(&microprotocol_util::locations::state_dir()).join("usage-limits.json")));
    // the headless harness's token folder: nothing at all, though the state around it is read
    let maha = microprotocol_util::realpath(&microprotocol_util::locations::state_dir()).join("macroharness");
    for p in [maha.join("headless"), maha.join("headless/abc.json")] {
        assert!(!read(&p) && !write(&p), "{}", p.display());
    }
    assert!(read(&maha.join("pacing/9494e790ef1f393c.json")));
    // the account record is the account commands' alone, and an account's own figures MICA's alone
    for name in ["claude-accounts.json", "usage-limits-work.json", "usage-limits.lock"] {
        assert!(!write(&microprotocol_util::realpath(&microprotocol_util::locations::state_dir()).join(name)), "{name}");
    }
    // the web: the scratch config adds no network rules of its own, so the user's decide (here the shipped ones)
    assert!(rules.iter().any(|r| r.op == "network" && r.action == "allow" && r.host.as_deref() == Some("api.exa.ai")));
    assert!(!rules.iter().any(|r| r.op == "network" && r.action == "allow" && r.host.as_deref() == Some("*")));
}

#[test]
fn an_anonymous_session_in_a_macrospace_reads_it_and_writes_nothing_there() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    std::fs::create_dir_all(top.join(".macrospace")).unwrap();
    std::fs::create_dir_all(top.join("plain")).unwrap();
    microprotocol_util::freeze_microspace(Some(&top.join("plain").display().to_string()));
    let rules = shipped_chain(&m.env.xdg_config().join("fx-agents"), None);
    for p in [top.join("plain/a.md"), m.env.ms().join("README.md"), top.join("notes.md")] {
        assert!(decide(&rules, "files-read", &p) && !decide(&rules, "files-write", &p), "{}", p.display());
    }
}

#[test]
fn the_shipped_defaults_let_any_microspace_write_its_memory_files() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    // a microspace whose own config grants nothing: the defaults alone decide
    let bare = "format = \"fx-microspace-config\"\nversion = 2\n";
    let rules = shipped_chain(&user, Some((&ms.join(".microspace"), bare)));
    let write = |p: &Path| decide(&rules, "files-write", p);
    for file in ["MEMORY.md", "MEMORY.local.md"] {
        assert!(write(&ms.join(".microspace").join(file)), "{file}");
    }
    assert!(!write(&ms.join(".microspace/config.toml")) && !write(&ms.join(".microspace/config.local.toml")));
}

// --- the unix-sockets and pty ops ---------------------------------------------------------

/// the chain's verdict on a Unix socket at `path`: only the `unix-sockets` rules judge it (a file rule, `files-*`
/// included, never does)
fn socket_allowed(rules: &[microprotocol_sandbox::policy::SandboxRule], path: &Path) -> bool {
    let sockets: Vec<_> = rules.iter().filter(|r| r.op == "unix-sockets").cloned().collect();
    decide(&sockets, "unix-sockets", path)
}

#[test]
fn the_shipped_defaults_allow_unix_sockets_under_the_microspace_s_tmp_and_nothing_else_of_the_two_ops() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    let rules = shipped_chain(&user, Some((&ms.join(".microspace"), "format = \"fx-microspace-config\"\nversion = 2\n")));
    let sockets: Vec<_> = rules.iter().filter(|r| r.op == "unix-sockets").collect();
    assert_eq!(sockets.len(), 1, "{sockets:?}");
    let rule = sockets[0];
    // the path is expanded, as a file rule's is (`$/tmp/` is the microspace's tmp/), and `resolved` is canonical
    // with no trailing slash
    assert!(rule.action == "allow" && rule.path.as_deref().is_some_and(|p| p.ends_with("/ms/tmp/")), "{rule:?}");
    let want = microprotocol_util::realpath(&ms).join("tmp").to_string_lossy().into_owned();
    assert_eq!(rule.resolved.as_deref(), Some(want.as_str()));
    assert!(socket_allowed(&rules, &ms.join("tmp/s.sock")));
    assert!(!socket_allowed(&rules, &ms.join("src/s.sock")), "only under tmp/");
    assert!(!socket_allowed(&rules, Path::new("/private/tmp/s.sock")));
    // the pty op is denied, never allowed, and the wildcards of the shipped rules never reach either op
    assert!(!rules.iter().any(|r| r.op == "pty" && r.action == "allow"), "no pty allow is shipped");
    assert!(!rules.iter().any(|r| r.op == "*"));
}

#[test]
fn the_shipped_chain_denies_pty_first_and_a_tier_above_may_still_allow_it() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    let shipped = shipped_chain(&user, Some((&ms.join(".microspace"), "format = \"fx-microspace-config\"\nversion = 2\n")));
    // an explicit, pathless deny, ahead of every other rule, and the only pty rule
    let pty: Vec<_> = shipped.iter().enumerate().filter(|(_, r)| r.op == "pty").collect();
    assert_eq!(pty.len(), 1, "{pty:?}");
    let (at, rule) = pty[0];
    assert!(rule.action == "deny" && rule.path.is_none() && rule.resolved.is_none(), "{rule:?}");
    assert_eq!(at, 0, "first in the chain");
    // the first pty rule decides: the shipped one refuses, a microspace's own allow (a higher tier) comes first
    assert_eq!(shipped.iter().find(|r| r.op == "pty").map(|r| r.action.as_str()), Some("deny"));
    let own = "format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = [{ action = \"allow\", op = \"pty\" }]\n";
    let with_own = shipped_chain(&user, Some((&ms.join(".microspace"), own)));
    let order: Vec<_> = with_own.iter().filter(|r| r.op == "pty").map(|r| r.action.as_str()).collect();
    assert_eq!(order, ["allow", "deny"], "the repo's allow runs first; the shipped deny is behind it");
}

#[test]
fn a_deny_earlier_in_the_chain_shadows_the_unix_sockets_default_and_a_pty_rule_passes_through() {
    let m = micro_unloaded();
    let user = m.env.xdg_config().join("fx-agents");
    let ms = m.env.ms();
    let own = "format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = [\n\
               { action = \"deny\", op = \"unix-sockets\", path = \"$/tmp/private/\", missing = \"ok\" },\n\
               { action = \"allow\", op = \"pty\" },\n]\n";
    let rules = shipped_chain(&user, Some((&ms.join(".microspace"), own)));
    assert!(socket_allowed(&rules, &ms.join("tmp/s.sock")));
    assert!(!socket_allowed(&rules, &ms.join("tmp/private/s.sock")), "the deny comes first");
    // the microspace's pty allow is first, with the shipped deny behind it
    let pty: Vec<_> = rules.iter().filter(|r| r.op == "pty").collect();
    assert_eq!(pty.len(), 2);
    assert!(pty[0].action == "allow" && pty[0].path.is_none() && pty[0].resolved.is_none(), "{pty:?}");
    assert_eq!(pty[1].action, "deny");
}

#[test]
fn the_loaded_chain_carries_a_unix_sockets_rule_resolved_and_the_wire_gets_it() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml",
                     "[toolbox]\nrules = [{ action = \"allow\", op = \"unix-sockets\", path = \"$/tmp/socks/\", missing = \"ok\" }]\n");
    m.reload().unwrap();
    let rules = &crate::config::cfg().toolbox.rules;
    let rule = rules.iter().find(|r| r.op == "unix-sockets" && r.path.as_deref().is_some_and(|p| p.ends_with("/ms/tmp/socks/"))).expect("the rule");
    let want = microprotocol_util::realpath(&m.env.ms()).join("tmp/socks").to_string_lossy().into_owned();
    assert_eq!(rule.resolved.as_deref(), Some(want.as_str()));
    // the rule as the toolbox is sent it: the op, the expanded `path` and `resolved`
    let wire = serde_json::to_value(rule).unwrap();
    assert_eq!((wire["op"].as_str(), wire["path"].as_str(), wire["resolved"].as_str()), (Some("unix-sockets"), rule.path.as_deref(), Some(want.as_str())),
               "{wire}");
}

#[test]
fn a_tmp_that_is_a_symlink_loses_the_shipped_unix_sockets_rule_and_says_so() {
    use microprotocol_sandbox::config_tiers::{Tier, TIER_GLOBAL, TIER_MICROSPACE};
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    // the toolbox as `load` makes it from the shipped defaults and a microspace config `own` (an anonymous load, so no
    // TMPDIR row is asked for)
    let loaded = |own: &str| {
        let parse = crate::config::tiers::parse_shipped;
        let tiers = vec![Tier::new(TIER_GLOBAL, user.join("microspace.toml"), parse(crate::config::tiers::DEFAULTS)).unwrap(),
                         Tier::new(TIER_MICROSPACE, ms.join(".microspace/config.toml"), parse(own)).unwrap()];
        let settings = json!({"toolbox": {"shell-path": "/bin/sh"}});
        load(settings.as_object().unwrap(), &tiers, &ms.join(".microspace"), true).unwrap()
    };
    let bare = "format = \"fx-microspace-config\"\nversion = 2\n";
    let said = |t: &Toolbox| t.undefined.iter().filter(|u| u.contains("shipped unix-sockets rule")).count();
    let sockets = |t: &Toolbox| t.rules.iter().filter(|r| r.op == "unix-sockets").count();
    // a real tmp/: the default stands, with nothing said
    std::fs::create_dir_all(ms.join("tmp")).unwrap();
    let toolbox = loaded(bare);
    assert_eq!((sockets(&toolbox), said(&toolbox)), (1, 0), "{:?}", toolbox.undefined);
    // tmp/ moved aside and a link to somewhere else put in its place (what a sandboxed command could do): the
    // default is left out, with one warning naming it
    let elsewhere = ms.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(ms.join("tmp"), ms.join("tmp.x")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ms.join("tmp")).unwrap();
    let toolbox = loaded(bare);
    assert_eq!((sockets(&toolbox), said(&toolbox)), (0, 1), "{:?}", toolbox.undefined);
    assert!(toolbox.undefined.iter().any(|u| u.contains("planted")), "{:?}", toolbox.undefined);
    // a rule the microspace writes for itself with the retired `symlink = "ok"` goes the same way, and the `ok` is said
    let own = format!("{bare}[toolbox]\nrules = [{{ action = \"allow\", op = \"unix-sockets\", path = \"$/tmp/\", symlink = \"ok\" }}]\n");
    let toolbox = loaded(&own);
    assert_eq!((sockets(&toolbox), said(&toolbox)), (0, 1), "{:?}", toolbox.undefined);
    assert!(toolbox.undefined.iter().any(|u| u.contains("is retired")), "{:?}", toolbox.undefined);
}

#[test]
fn a_unix_sockets_rule_with_a_relative_or_file_path_or_none_is_a_config_error() {
    for (path, said) in [("tmp/", "takes an absolute directory"), ("$/tmp/x.sock", "takes a directory, ending in '/'"),
                         ("*", "takes a directory")] {
        let m = micro_unloaded();
        m.env.write_tier("ms/.microspace/config.toml",
                         &format!("[toolbox]\nrules = [{{ action = \"allow\", op = \"unix-sockets\", path = \"{path}\" }}]\n"));
        let e = fatal(m.reload());
        assert!(e.contains("unix-sockets") && e.contains(said), "{path}: {e}");
    }
    {
        let m = micro_unloaded();
        m.env.write_tier("ms/.microspace/config.toml", "[toolbox]\nrules = [{ action = \"allow\", op = \"unix-sockets\" }]\n");
        let e = fatal(m.reload());
        assert!(e.contains("unix-sockets rules require path"), "{e}");
    }
    // and a pty rule takes no path
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[toolbox]\nrules = [{ action = \"allow\", op = \"pty\", path = \"$/tmp/\" }]\n");
    let e = fatal(m.reload());
    assert!(e.contains("pty"), "{e}");
}

// --- [harness] rules: the cores' own network rules

#[test]
fn harness_rules_come_from_the_tiers_most_specific_first() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml",
                     "[harness]\nrules = [{ action = \"allow\", op = \"network\", host = \"models.lan\", port = 8080, private = true }]\n");
    m.env.write_tier("ms/.microspace/config.local.toml",
                     "[harness]\nrules = [{ action = \"deny\", op = \"network\", host = \"api.example.com\", port = \"*\" }]\n");
    m.reload().unwrap();
    let rules = &crate::config::cfg().toolbox.harness_rules;
    let seen: Vec<(&str, &str, &str, bool)> = rules.iter()
        .map(|r| (r.source.as_str(), r.action.as_str(), r.host.as_deref().unwrap_or(""), r.private)).collect();
    assert_eq!(seen, [("local", "deny", "api.example.com", false), ("microspace", "allow", "models.lan", true)]);
}

#[test]
fn harness_rules_are_empty_when_no_tier_sets_them_and_apart_from_the_toolbox_rules() {
    let _m = micro();
    assert!(crate::config::cfg().toolbox.harness_rules.is_empty());
}

#[test]
fn a_harness_rule_with_another_op_is_refused() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.toml", "[harness]\nrules = [{ action = \"allow\", op = \"files-read\", path = \"/x/\" }]\n");
    let e = fatal(m.reload());
    assert!(e.contains("[harness] rules take network rules only"), "{e}");
}

// --- [toolbox.chrome] enabled -------------------------------------------------------------

#[test]
fn chrome_is_off_unless_the_config_turns_it_on() {
    let m = micro();
    assert!(!crate::config::cfg().toolbox.chrome_enabled);
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nallow = [\"example.com\"]\n");
    m.reload().unwrap(); // the site lists are the toolbox's to read: no `enabled` is still off
    assert!(!crate::config::cfg().toolbox.chrome_enabled);
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nenabled = true\n");
    m.reload().unwrap();
    assert!(crate::config::cfg().toolbox.chrome_enabled);
}

#[test]
fn a_chrome_setting_that_is_not_true_or_false_is_refused() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nenabled = \"yes\"\n");
    assert!(fatal(m.reload()).contains("[toolbox.chrome] enabled must be true or false"));
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox]\nchrome = true\n");
    assert!(fatal(m.reload()).contains("[toolbox.chrome] must be a table"));
}

#[test]
fn a_bad_chrome_key_or_host_is_refused_naming_the_file() {
    let m = micro_unloaded();
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nenabeld = true\n");
    let e = fatal(m.reload());
    assert!(e.contains("[toolbox.chrome] has no key") && e.contains("enabeld") && e.contains("config.local.toml"), "{e}");
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\ndeny = [\"https://example.com\"]\n");
    let e = fatal(m.reload());
    assert!(e.contains("has a scheme") && e.contains("config.local.toml"), "{e}");
}

#[test]
fn the_most_specific_tier_that_sets_chrome_enabled_wins() {
    let m = micro();
    m.env.write_tier("ms/.microspace/config.toml", "[toolbox.chrome]\nenabled = true\n");
    m.reload().unwrap();
    assert!(crate::config::cfg().toolbox.chrome_enabled);
    m.env.write_tier("ms/.microspace/config.local.toml", "[toolbox.chrome]\nenabled = false\n");
    m.reload().unwrap();
    assert!(!crate::config::cfg().toolbox.chrome_enabled);
}

// --- the shipped write allows --------------------------------------------------------------

/// the toolbox as `load` makes it from the shipped defaults (tier 1), a user-local tier 2 and a microspace tier 3
/// (each only when given), for the frozen microspace and its `dotdir`
fn load_shipped(user: &Path, dotdir: &Path, user_local: Option<&str>, own: Option<&str>, anonymous: bool) -> Toolbox {
    try_load_shipped(user, dotdir, user_local, own, anonymous).unwrap()
}

fn try_load_shipped(user: &Path, dotdir: &Path, user_local: Option<&str>, own: Option<&str>, anonymous: bool) -> Fallible<Toolbox> {
    use microprotocol_sandbox::config_tiers::{Tier, TIER_GLOBAL, TIER_GLOBAL_LOCAL, TIER_MICROSPACE};
    let parse = crate::config::tiers::parse_shipped;
    let mut tiers = vec![Tier::new(TIER_GLOBAL, user.join("microspace.toml"), parse(crate::config::tiers::DEFAULTS)).unwrap()];
    if let Some(text) = user_local {
        tiers.push(Tier::new(TIER_GLOBAL_LOCAL, user.join("microspace.local.toml"), parse(text)).unwrap());
    }
    if let Some(text) = own {
        tiers.push(Tier::new(TIER_MICROSPACE, dotdir.join("config.toml"), parse(text)).unwrap());
    }
    let settings = json!({"toolbox": {"shell-path": "/bin/sh"}});
    load(settings.as_object().unwrap(), &tiers, dotdir, anonymous)
}

#[test]
fn the_shipped_defaults_let_a_bare_microspace_write_its_common_files_and_nothing_else() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let toolbox = load_shipped(&user, &dotdir, None, Some("format = \"fx-microspace-config\"\nversion = 2\n"), false);
    let write = |p: &Path| decide(&toolbox.rules, "files-write", p);
    let read = |p: &Path| decide(&toolbox.rules, "files-read", p);
    for file in ["AGENTS.md", "AGENTS.local.md", "rules/r.md", "skills/s/SKILL.md", "transfer/a.png", "mail/inbox/x.md", "MEMORY.md", "MEMORY.local.md"] {
        assert!(write(&dotdir.join(file)), "{file}");
    }
    for file in ["docs/d.md", "README.md", "tmp/x.txt", ".gitignore"] {
        assert!(write(&ms.join(file)), "{file}");
    }
    // the rest is read-only: the code, the manifest, and the config folder's other files
    for file in ["Cargo.toml", "src/main.rs", ".microspace/config.toml", ".microspace/config.local.toml", ".microspace/safe-scripts/s.py"] {
        assert!(read(&ms.join(file)) && !write(&ms.join(file)), "{file}");
    }
    // the TMPDIR row: the microspace's tmp/, from the shipped tier
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!((tmpdir.override_policy.as_str(), tmpdir.source.as_str()), ("ok", "global"));
    assert!(tmpdir.value.ends_with("/ms/tmp/"), "{}", tmpdir.value);
}

#[test]
fn the_shipped_defaults_let_a_worktree_be_written_but_not_its_config_its_git_file_or_its_folders() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let toolbox = load_shipped(&user, &dotdir, None, Some("format = \"fx-microspace-config\"\nversion = 2\n"), false);
    let write = |p: &str| decide(&toolbox.rules, "files-write", &ms.join(p));
    let read = |p: &str| decide(&toolbox.rules, "files-read", &ms.join(p));
    // a worktree's code is the extra engineer's to write, and its config is still read
    for p in ["worktrees/x/src/a.rs", "worktrees/x/Cargo.toml", "worktrees/x/copy/a.rs", "worktrees/x/.microspace-notes/a.md"] {
        assert!(write(p), "{p}");
    }
    assert!(read("worktrees/x/.microspace/config.toml") && read("worktrees/x/.git"));
    // its .microspace/ and .git file are not, in any case, nor with the long s that APFS folds to `s`
    for p in ["worktrees/x/.microspace/config.toml", "worktrees/x/.microspace/safe-scripts/a.py", "worktrees/x/.microspace", "worktrees/x/.git",
              "worktrees/x/.MICROSPACE/config.toml", "worktrees/x/.MicroSpace/rules/r.md", "worktrees/x/.GIT", "worktrees/x/.micro\u{17f}pace/config.toml"] {
        assert!(!write(p), "{p}");
    }
    // nor the folders a rename would swap: `worktrees` (into tmp/, say) and each worktree's own (a tree built at
    // worktrees/x/copy/, renamed onto worktrees/x)
    for p in ["worktrees", "worktrees/x", "worktrees/y"] {
        assert!(!write(p), "{p}");
    }
    // `worktrees` is spelt as the allow spells it: another case falls to the $/ write deny
    assert!(!write("WORKTREES/x/src/a.rs"));
    // the main checkout's config folder is as before
    assert!(write(".microspace/rules/a.md") && !write(".microspace/config.toml"));
    // the deny's pattern is in the kernel's portable subset, and a microspace with no worktrees/ loads with no warning about it
    let deny = toolbox.rules.iter().filter_map(|r| r.pattern.as_deref()).find(|p| p.starts_with("/worktrees(")).expect("the worktrees deny");
    assert_eq!(microprotocol_sandbox::policy::pattern_error(deny), Ok(()));
    assert!(!ms.join("worktrees").exists());
    let warnings = crate::config::warnings::load(&toolbox, &dotdir).unwrap();
    let named = |path: &str| path.contains("worktrees");
    assert!(!warnings.dead_paths.iter().any(|w| named(&w.path)) && !warnings.symlinks.iter().any(|w| named(&w.path))
            && !warnings.bare_dirs.iter().any(|w| named(&w.path)));
}

#[test]
fn an_anonymous_session_keeps_its_folder_unwritten_and_its_tmpdir_in_the_state_dir() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    std::fs::create_dir_all(top.join("plain")).unwrap();
    microprotocol_util::freeze_microspace(Some(&top.join("plain").display().to_string()));
    let (user, dotdir) = (m.env.xdg_config().join("fx-agents"), microprotocol_util::microspace_dotdir());
    let toolbox = load_shipped(&user, &dotdir, None, None, true);
    let write = |p: &Path| decide(&toolbox.rules, "files-write", p);
    for file in ["docs/d.md", "README.md", "tmp/x.txt", ".gitignore", "a.md", "worktrees/x/src/a.rs"] {
        assert!(!write(&top.join("plain").join(file)), "{file}");
    }
    // what its own state dir holds is the session's to write
    for file in ["AGENTS.md", "rules/r.md", "skills/s/SKILL.md", "transfer/a.png", "MEMORY.md"] {
        assert!(write(&dotdir.join(file)), "{file}");
    }
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!((tmpdir.value.as_str(), tmpdir.source.as_str()), (dotdir.join("tmp").to_str().unwrap(), "anonymous"));
    // a user's own TMPDIR (tier 2) and own write rule stand
    let own = format!("format = \"fx-microspace-config\"\nversion = 2\n[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"{}/notes/\", missing = \"ok\" }}]\n\
                       [toolbox.env]\nTMPDIR = {{ path = \"{}/mine/\", override = \"ok\" }}\n", top.join("plain").display(), top.display());
    let toolbox = load_shipped(&user, &dotdir, Some(&own), None, true);
    assert!(decide(&toolbox.rules, "files-write", &top.join("plain/notes/n.md")));
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!((tmpdir.value.as_str(), tmpdir.source.as_str()), (format!("{}/mine/", top.display()).as_str(), "global-local"));
}

#[test]
fn web_reads_ships_as_report_a_tier_may_change_it_and_an_unknown_mode_refuses_the_start() {
    let shipped = crate::config::tiers::parse_shipped(crate::config::tiers::DEFAULTS);
    assert_eq!(shipped["toolbox"]["web-reads"], json!("report"), "the shipped default");
    let m = micro();
    for (mode, want) in [("block", WebReads::Block), ("report", WebReads::Report), ("notify", WebReads::Notify)] {
        m.env.write_tier("ms/.microspace/config.toml", &format!("[toolbox]\nweb-reads = \"{mode}\"\n"));
        m.reload().unwrap();
        assert_eq!(crate::config::cfg().toolbox.web_reads, want, "{mode}");
        assert_eq!(want.as_str(), mode);
    }
    for bad in ["\"loud\"", "\"Report\"", "true", "1"] {
        m.env.write_tier("ms/.microspace/config.toml", &format!("[toolbox]\nweb-reads = {bad}\n"));
        let e = fatal(m.reload());
        assert!(e.contains("web-reads") && e.contains("\"block\", \"report\" or \"notify\"") && e.contains("config.toml"), "{bad}: {e}");
    }
    assert_eq!(parse_web_reads(None).unwrap(), WebReads::Block, "unset is block");
}

// --- planted links under the shipped write allows ------------------------------------------

/// the shipped write allows under the microspace, as paths relative to it, and whether each is a directory
const SHIPPED_WRITE_PATHS: [(&str, bool); 12] = [
    ("docs", true), ("tmp", true), ("README.md", false), (".gitignore", false),
    (".microspace/AGENTS.md", false), (".microspace/AGENTS.local.md", false), (".microspace/rules", true), (".microspace/skills", true), (".microspace/transfer", true),
    (".microspace/mail", true), (".microspace/MEMORY.md", false), (".microspace/MEMORY.local.md", false),
];

const BARE: &str = "format = \"fx-microspace-config\"\nversion = 2\n";

fn has_shipped_write_rule(t: &Toolbox, rel: &str) -> bool {
    let tail = format!("/ms/{rel}");
    t.rules.iter().any(|r| r.source == "global" && r.op == "files-*" && r.path.as_deref().is_some_and(|p| p.trim_end_matches('/').ends_with(&tail)))
}

fn planted_warnings(t: &Toolbox) -> Vec<&String> {
    t.undefined.iter().filter(|u| u.contains("shipped write rule for")).collect()
}

#[test]
fn a_planted_link_under_a_shipped_write_allow_drops_that_rule_with_one_warning() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let load = || load_shipped(&user, &dotdir, None, Some(BARE), false);
    // real paths, and absent ones: every rule stays, and nothing is said
    let toolbox = load();
    assert!(planted_warnings(&toolbox).is_empty(), "{:?}", toolbox.undefined);
    for (rel, is_dir) in SHIPPED_WRITE_PATHS {
        let path = ms.join(rel);
        if is_dir { std::fs::create_dir_all(&path).unwrap() } else { std::fs::write(&path, "x").unwrap() }
    }
    let toolbox = load();
    assert!(planted_warnings(&toolbox).is_empty(), "{:?}", toolbox.undefined);
    for (rel, _) in SHIPPED_WRITE_PATHS {
        assert!(has_shipped_write_rule(&toolbox, rel), "{rel}");
    }
    // each one in turn replaced by a link to somewhere else: that rule goes, with one warning naming it, the rest stay
    let elsewhere = ms.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("f"), "x").unwrap();
    for (rel, is_dir) in SHIPPED_WRITE_PATHS {
        let (path, aside) = (ms.join(rel), ms.join(format!("{rel}.aside")));
        std::fs::rename(&path, &aside).unwrap();
        std::os::unix::fs::symlink(if is_dir { elsewhere.clone() } else { elsewhere.join("f") }, &path).unwrap();
        let toolbox = load();
        let said = planted_warnings(&toolbox);
        assert!(said.len() == 1 && said[0].contains(&format!("/ms/{rel}")) && said[0].contains("planted"), "{rel}: {:?}", toolbox.undefined);
        for (other, _) in SHIPPED_WRITE_PATHS {
            assert_eq!(has_shipped_write_rule(&toolbox, other), other != rel, "{rel}, {other}");
        }
        // the chain no longer lets a write through the link
        assert!(!decide(&toolbox.rules, "files-write", &elsewhere.join("f")), "{rel}");
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&aside, &path).unwrap();
    }
    // a rule a microspace writes for itself with the retired `symlink = "ok"` is dropped as well
    let own = format!("{BARE}[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"$/docs/\", symlink = \"ok\" }}]\n");
    std::fs::rename(ms.join("docs"), ms.join("docs.aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ms.join("docs")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(!toolbox.rules.iter().any(|r| r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with("/ms/docs/"))));
    assert_eq!(planted_warnings(&toolbox).len(), 1, "the shipped one is still left out");
    assert!(toolbox.undefined.iter().any(|u| u.contains("is retired")), "{:?}", toolbox.undefined);
}

#[test]
fn a_planted_tmp_takes_the_shipped_tmpdir_with_it() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    std::fs::create_dir_all(ms.join("tmp")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!(tmpdir.source, "global");
    assert!(tmpdir.value.ends_with("/ms/tmp/"), "{}", tmpdir.value);
    // `tmp/` moved aside and a link to the home folder put in its place: the session still starts, and TMPDIR is the
    // fallback, not the link
    std::fs::rename(ms.join("tmp"), ms.join("tmp.x")).unwrap();
    std::os::unix::fs::symlink(m.env.home(), ms.join("tmp")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!((tmpdir.value.as_str(), tmpdir.source.as_str()), (dotdir.join("tmp").to_str().unwrap(), "fallback"));
    assert_eq!(planted_warnings(&toolbox).len(), 1, "{:?}", toolbox.undefined);
    // the warning says what is wrong and how to put it right
    let said = toolbox.undefined.iter().find(|u| u.starts_with("TMPDIR was")).expect("a TMPDIR warning");
    assert!(said.contains("write-file and edit-file fail until the link is removed and the real directory put back"), "{said}");
    assert!(toolbox.undefined.iter().any(|u| u.contains("remove the link and put the real file or directory back")), "{:?}", toolbox.undefined);
    // a TMPDIR the microspace sets for itself goes the same way: it points through the link as well
    let own = format!("{BARE}[toolbox.env]\nTMPDIR = {{ path = \"$/tmp/\", override = \"ok\" }}\n");
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert_eq!(env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR").source, "fallback");
    // with a real `tmp/` its own row stands, and a chain with no TMPDIR at all is still refused
    std::fs::remove_file(ms.join("tmp")).unwrap();
    std::fs::rename(ms.join("tmp.x"), ms.join("tmp")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert_eq!(env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR").source, "microspace");
    let unset = format!("{BARE}[toolbox.env]\nTMPDIR = {{ unset = true }}\n");
    match try_load_shipped(&user, &dotdir, None, Some(&unset), false) {
        Err(Fatal::Message(e)) => assert!(e.contains("[toolbox.env] must set TMPDIR"), "{e}"),
        other => panic!("expected a refusal, got {:?}", other.map(|t| t.undefined)),
    }
}

#[test]
fn a_planted_link_under_any_tier_s_write_allow_drops_it_whatever_the_rule_says() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let elsewhere = ms.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let tier2_dir = m.env.root.join("x");
    let rule = |path: &std::path::Path, extra: &str| format!("{{ action = \"allow\", op = \"files-*\", path = \"{}/\"{extra} }}", path.display());
    let loaded = |extra: &str| {
        let own = format!("{BARE}[toolbox]\nrules = [{}]\n", rule(&ms.join("src"), extra));
        let user_local = format!("{BARE}[toolbox]\nrules = [{}]\n", rule(&tier2_dir, &format!(", missing = \"ok\"{extra}")));
        load_shipped(&user, &dotdir, Some(&user_local), Some(&own), false)
    };
    let has = |t: &Toolbox, source: &str, dir: &std::path::Path| {
        t.rules.iter().any(|r| r.source == source && r.path.as_deref().is_some_and(|p| p.trim_end_matches('/') == dir.to_string_lossy()))
    };
    let said = |t: &Toolbox, label: &str, dir: &std::path::Path| {
        t.undefined.iter().filter(|u| u.starts_with(&format!("the {label} write rule for {}", dir.display()))).count()
    };
    let (src, x) = (microprotocol_util::realpath(&ms).join("src"), microprotocol_util::realpath(&m.env.root).join("x"));
    // `src/` is real and `x/` is missing (a missing path is no link): both rules stay, with nothing said
    std::fs::create_dir_all(ms.join("src")).unwrap();
    let toolbox = loaded("");
    assert!(has(&toolbox, "microspace", &src) && has(&toolbox, "global-local", &x));
    assert_eq!((said(&toolbox, "microspace", &src), said(&toolbox, "user local", &x)), (0, 0), "{:?}", toolbox.undefined);
    // both planted: each dropped, with one warning naming its tier
    std::fs::rename(ms.join("src"), ms.join("src.x")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ms.join("src")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &tier2_dir).unwrap();
    let toolbox = loaded("");
    assert!(!has(&toolbox, "microspace", &src) && !has(&toolbox, "global-local", &x), "{:?}", toolbox.rules);
    assert_eq!((said(&toolbox, "microspace", &src), said(&toolbox, "user local", &x)), (1, 1), "{:?}", toolbox.undefined);
    assert!(!decide(&toolbox.rules, "files-write", &elsewhere.join("f")));
    // the retired `symlink = "ok"` keeps nothing, and the explicit default is guarded like the implicit one
    let toolbox = loaded(", symlink = \"ok\"");
    assert!(!has(&toolbox, "microspace", &src) && !has(&toolbox, "global-local", &x));
    assert_eq!((said(&toolbox, "microspace", &src), said(&toolbox, "user local", &x)), (1, 1), "{:?}", toolbox.undefined);
    let toolbox = loaded(", symlink = \"warn\"");
    assert!(!has(&toolbox, "microspace", &src) && !has(&toolbox, "global-local", &x));
}

#[test]
fn a_link_anywhere_below_the_rule_s_root_drops_every_rule_under_it() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // `docs/` holds a real `sub/`, and the same `sub/` exists in the link's target
    let elsewhere = ms.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("sub")).unwrap();
    std::fs::create_dir_all(ms.join("docs/sub")).unwrap();
    let own = format!("{BARE}[toolbox]\nrules = [\n  {{ action = \"allow\", op = \"files-*\", path = \"$/docs/\" }},\n  {{ action = \"allow\", op = \"files-*\", path = \"$/docs/sub/\" }},\n]\n");
    let kept = |t: &Toolbox, tail: &str| t.rules.iter().any(|r| r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with(tail)));
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(kept(&toolbox, "/ms/docs/") && kept(&toolbox, "/ms/docs/sub/"), "{:?}", toolbox.undefined);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("planted")), "{:?}", toolbox.undefined);
    // `docs` replaced by a link: the rule for the link and the one below it both go, and so does the shipped one
    std::fs::rename(ms.join("docs"), ms.join("docs.aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ms.join("docs")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(!kept(&toolbox, "/ms/docs/") && !kept(&toolbox, "/ms/docs/sub/"), "{:?}", toolbox.rules);
    assert!(!has_shipped_write_rule(&toolbox, "docs/"));
    let said = |label: &str, tail: &str| {
        toolbox.undefined.iter().filter(|u| u.starts_with(&format!("the {label} write rule for ")) && u.contains(&format!("/ms/docs{tail} is left out"))).count()
    };
    assert_eq!((said("microspace", "/"), said("microspace", "/sub/"), said("shipped", "/")), (1, 1, 1), "{:?}", toolbox.undefined);
    assert!(!decide(&toolbox.rules, "files-write", &elsewhere.join("sub/f")));
    // a real folder with a link above the microspace (the test's own root may sit behind one) still stands
    std::fs::remove_file(ms.join("docs")).unwrap();
    std::fs::rename(ms.join("docs.aside"), ms.join("docs")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(kept(&toolbox, "/ms/docs/sub/"), "{:?}", toolbox.undefined);
}

#[test]
fn a_link_where_no_rule_lets_a_command_write_is_the_user_s_own_and_leaves_the_rule_alone() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // `lk` is a link on purpose, to a folder holding `dir/`; only `lk/dir/` is opened, so no command can swap `lk`
    let elsewhere = ms.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("dir")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ms.join("lk")).unwrap();
    let rules = |extra: &str| format!("{BARE}[toolbox]\nrules = [\n  {{ action = \"allow\", op = \"files-*\", path = \"$/lk/dir/\" }},\n{extra}]\n");
    let kept = |t: &Toolbox| t.rules.iter().any(|r| r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with("/ms/lk/dir/")));
    let toolbox = load_shipped(&user, &dotdir, None, Some(&rules("")), false);
    assert!(kept(&toolbox) && !toolbox.undefined.iter().any(|u| u.contains("planted")), "{:?}", toolbox.undefined);
    // a rule that does open `lk/` makes it one a command could have planted: both go (the one for `lk/` is itself a link)
    let toolbox = load_shipped(&user, &dotdir, None, Some(&rules("  { action = \"allow\", op = \"files-*\", path = \"$/lk/\" },\n")), false);
    assert!(!kept(&toolbox), "{:?}", toolbox.rules);
    assert_eq!(toolbox.undefined.iter().filter(|u| u.contains("planted") && u.contains("/ms/lk/")).count(), 2, "{:?}", toolbox.undefined);
}

#[test]
fn the_user_rules_and_skills_are_read_through_their_links_and_never_written() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // `rules/`, `skills/` and `AGENTS.md` of the user config are links into another tree (as on the user's Mac, into misk)
    let target = m.env.root.join("misk");
    std::fs::create_dir_all(target.join("rules")).unwrap();
    std::fs::create_dir_all(target.join("skills")).unwrap();
    std::fs::write(target.join("AGENTS.md"), "x").unwrap();
    for name in ["rules", "skills", "AGENTS.md"] {
        let _ = std::fs::remove_file(user.join(name));
        let _ = std::fs::remove_dir_all(user.join(name));
        std::os::unix::fs::symlink(target.join(name), user.join(name)).unwrap();
    }
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    let real = microprotocol_util::realpath(&target);
    // the folders are read through the links (rules of their own, `symlink = "ok"`), and nothing opens them to writes:
    // the shipped chain has no write allow for them, so nothing is left to be redirected, and nothing to warn of
    for name in ["rules", "skills"] {
        assert!(decide(&toolbox.rules, "files-read", &real.join(name).join("a.md")), "{name}");
        assert!(!decide(&toolbox.rules, "files-write", &real.join(name).join("a.md")), "{name}");
        let tail = format!("/fx-agents/{name}/");
        assert!(!toolbox.rules.iter().any(|r| r.path.as_deref().is_some_and(|p| p.ends_with(&tail)) && r.op != "files-read"), "{name}");
    }
}

/// a write allow of the user's own, for exactly this path
fn declare(paths: &[&Path]) -> String {
    let rules: Vec<String> = paths.iter().map(|p| format!("{{ action = \"allow\", op = \"files-*\", path = \"{}\" }}", p.display())).collect();
    format!("{BARE}[toolbox]\nrules = [{}]\n", rules.join(", "))
}

#[test]
fn an_instruction_file_link_is_kept_only_when_the_user_declares_its_target() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let (misk, other) = (m.env.root.join("misk"), m.env.root.join("other-repo"));
    for dir in [&misk, &other] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "x").unwrap();
    }
    std::fs::write(other.join("zshrc"), "x").unwrap();
    let link = |to: &Path| {
        let _ = std::fs::remove_file(user.join("AGENTS.md"));
        std::os::unix::fs::symlink(to, user.join("AGENTS.md")).unwrap();
    };
    let shipped = |t: &Toolbox| t.rules.iter().any(|r| r.source == "global" && r.path.as_deref().is_some_and(|p| p.ends_with("/fx-agents/AGENTS.md")));
    let said = |t: &Toolbox, label: &str, tail: &str| {
        t.undefined.iter().filter(|u| u.starts_with(&format!("the {label} write rule for ")) && u.contains(tail)).count()
    };
    let (real_misk, real_other) = (microprotocol_util::realpath(&misk), microprotocol_util::realpath(&other));
    let write = |t: &Toolbox, p: &Path| decide(&t.rules, "files-write", p);
    // as the user's is: AGENTS.md is a link to misk's; nobody has declared it, so the rule is left out, with how to declare
    link(&misk.join("AGENTS.md"));
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    assert!(!shipped(&toolbox) && said(&toolbox, "shipped", "/fx-agents/AGENTS.md") == 1, "{:?}", toolbox.undefined);
    assert!(toolbox.undefined.iter().any(|u| u.contains("declare its target") && u.contains(real_misk.join("AGENTS.md").to_str().unwrap())), "{:?}", toolbox.undefined);
    assert!(!write(&toolbox, &real_misk.join("AGENTS.md")));
    // declared with a write allow of the user's own (tier 2) for exactly the target: kept, quietly, and the write lands
    let declared = declare(&[&misk.join("AGENTS.md")]);
    let toolbox = load_shipped(&user, &dotdir, Some(&declared), Some(BARE), false);
    assert!(shipped(&toolbox), "{:?}", toolbox.undefined);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("left out")), "{:?}", toolbox.undefined);
    // (and it stands as an `ok` link, so the startup's symlink warning has nothing to say of it)
    assert!(toolbox.rules.iter().any(|r| r.source == "global" && r.symlink == "ok" && r.path.as_deref().is_some_and(|p| p.ends_with("/fx-agents/AGENTS.md"))));
    assert!(write(&toolbox, &real_misk.join("AGENTS.md")) && !write(&toolbox, &real_misk.join("other.md")));
    // another repo's file of the same name is no declared target: the link is left out, and no write lands there
    link(&other.join("AGENTS.md"));
    let toolbox = load_shipped(&user, &dotdir, Some(&declared), Some(BARE), false);
    assert!(!shipped(&toolbox) && said(&toolbox, "shipped", "/fx-agents/AGENTS.md") == 1, "{:?}", toolbox.undefined);
    assert!(!write(&toolbox, &real_other.join("AGENTS.md")));
    // the declared target replaced by a link to a file elsewhere: its own rule is a link now and goes, and the shipped one,
    // whose link no longer leads to the declared path, goes with it
    link(&misk.join("AGENTS.md"));
    std::fs::remove_file(misk.join("AGENTS.md")).unwrap();
    std::os::unix::fs::symlink(other.join("zshrc"), misk.join("AGENTS.md")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, Some(&declared), Some(BARE), false);
    assert!(!shipped(&toolbox), "{:?}", toolbox.undefined);
    assert_eq!((said(&toolbox, "shipped", "/fx-agents/AGENTS.md"), said(&toolbox, "user local", "/misk/AGENTS.md")), (1, 1), "{:?}", toolbox.undefined);
    assert!(!write(&toolbox, &real_other.join("zshrc")));
    // a file that does not exist yet keeps its rule; made as a link before the next start, it loses it
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    assert!(toolbox.rules.iter().any(|r| r.source == "global" && r.path.as_deref().is_some_and(|p| p.ends_with("/fx-agents/MEMORY.md"))));
    assert_eq!(said(&toolbox, "shipped", "/fx-agents/MEMORY.md"), 0, "{:?}", toolbox.undefined);
    std::os::unix::fs::symlink(other.join("zshrc"), user.join("MEMORY.md")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    assert!(!toolbox.rules.iter().any(|r| r.source == "global" && r.path.as_deref().is_some_and(|p| p.ends_with("/fx-agents/MEMORY.md"))));
    assert_eq!(said(&toolbox, "shipped", "/fx-agents/MEMORY.md"), 1, "{:?}", toolbox.undefined);
    assert!(!write(&toolbox, &real_other.join("zshrc")));
}

#[test]
fn a_link_above_a_declared_target_is_never_kept_by_it() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // a declared directory `d/` and a rule for `$/docs/` linked into it: the link leads inside the declared place, but a
    // link at a directory above the leaf is never a declared one
    let d = m.env.root.join("d");
    std::fs::create_dir_all(d.join("sub")).unwrap();
    std::os::unix::fs::symlink(&d, ms.join("docs")).unwrap();
    let own = format!("{BARE}[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"$/docs/sub/\" }}]\n");
    let toolbox = load_shipped(&user, &dotdir, Some(&declare(&[&d.join("sub")])), Some(&own), false);
    assert!(!toolbox.rules.iter().any(|r| r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with("/ms/docs/sub/"))), "{:?}", toolbox.undefined);
}

#[test]
fn the_shipped_uv_cache_follows_tmp_the_way_tmpdir_does() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    std::fs::create_dir_all(ms.join("tmp")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    let cache = env_get(&toolbox.env, "UV_CACHE_DIR").expect("a UV_CACHE_DIR");
    assert_eq!(cache.source, "global");
    assert!(cache.value.ends_with("/ms/tmp/uv-cache/"), "{}", cache.value);
    assert!(decide(&toolbox.rules, "files-write", &ms.join("tmp/uv-cache/archive-v0/x")));
    // a repo's own keeps its own
    let own = format!("{BARE}[toolbox.env]\nUV_CACHE_DIR = {{ path = \"$/tmp/uv/\", override = \"ok\" }}\n");
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    let cache = env_get(&toolbox.env, "UV_CACHE_DIR").unwrap();
    assert_eq!(cache.source, "microspace");
    assert!(cache.value.ends_with("/ms/tmp/uv/"), "{}", cache.value);
    // an anonymous session sets none (nothing goes into its folder)
    let toolbox = load_shipped(&user, &dotdir, None, None, true);
    assert!(env_get(&toolbox.env, "UV_CACHE_DIR").is_none());
    // a planted link in `tmp/` takes it away with the rule for `tmp/`
    std::fs::rename(ms.join("tmp"), ms.join("tmp.x")).unwrap();
    std::os::unix::fs::symlink(m.env.home(), ms.join("tmp")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    assert!(env_get(&toolbox.env, "UV_CACHE_DIR").is_none(), "{:?}", toolbox.env);
}

#[test]
fn an_anonymous_session_in_a_macrospace_leaves_out_its_instruction_files() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    std::fs::create_dir_all(top.join(".macrospace")).unwrap();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // a named microspace writes the macrospace's instruction and memory files, and its config not
    let toolbox = load_shipped(&user, &dotdir, None, Some(BARE), false);
    for file in ["AGENTS.md", "AGENTS.local.md", "MEMORY.md", "MEMORY.local.md"] {
        assert!(decide(&toolbox.rules, "files-write", &top.join(".macrospace").join(file)), "{file}");
    }
    assert!(!decide(&toolbox.rules, "files-write", &top.join(".macrospace/config.toml")));
    // an anonymous one writes nothing there
    let toolbox = load_shipped(&user, &dotdir, None, None, true);
    for file in ["AGENTS.md", "MEMORY.md"] {
        assert!(!decide(&toolbox.rules, "files-write", &top.join(".macrospace").join(file)), "{file}");
    }
}

#[test]
fn an_anonymous_session_at_the_home_folder_keeps_the_user_config_and_state_allows() {
    let m = micro_unloaded();
    let top = microprotocol_util::realpath(&m.env.root);
    // the folder holds the user's config dir and state dir, as `~` does
    microprotocol_util::freeze_microspace(Some(&top.display().to_string()));
    let (user, dotdir) = (m.env.xdg_config().join("fx-agents"), microprotocol_util::microspace_dotdir());
    assert!(user.starts_with(&top), "{} is under {}", user.display(), top.display());
    let toolbox = load_shipped(&user, &dotdir, None, None, true);
    let write = |p: &Path| decide(&toolbox.rules, "files-write", p);
    // (the user-config rules stay in the chain; a folder holding `~` makes its own `deny files-write $/` come first,
    // as it did before the shipped write allows, so the chain's verdict on those paths is not what is tested here)
    for file in ["AGENTS.md", "AGENTS.local.md", "MEMORY.md", "MEMORY.local.md"] {
        let tail = format!("/fx-agents/{file}");
        assert!(toolbox.rules.iter().any(|r| r.source == "global" && r.op == "files-*" && r.path.as_deref().is_some_and(|p| p.ends_with(&tail))), "{file}");
    }
    for file in ["AGENTS.md", "transfer/a.png", "MEMORY.md", "mail/inbox/x.md"] {
        assert!(write(&dotdir.join(file)), "{file}");
    }
    // the folder's own are still left out
    for file in ["docs/d.md", "README.md", "tmp/x.txt", ".gitignore"] {
        assert!(!write(&top.join(file)), "{file}");
    }
    let tmpdir = env_get(&toolbox.env, "TMPDIR").expect("a TMPDIR");
    assert_eq!((tmpdir.value.as_str(), tmpdir.source.as_str()), (dotdir.join("tmp").to_str().unwrap(), "anonymous"));
}

#[test]
fn a_write_allow_under_a_missing_parent_is_no_planted_link() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    let gone = microprotocol_util::realpath(&m.env.root).join("nope/sub");
    let user_local = format!("{BARE}[toolbox]\nrules = [{{ action = \"allow\", op = \"files-*\", path = \"{}/\", missing = \"ok\" }}]\n", gone.display());
    let toolbox = load_shipped(&user, &dotdir, Some(&user_local), None, false);
    assert!(toolbox.rules.iter().any(|r| r.source == "global-local" && r.path.as_deref().is_some_and(|p| p.trim_end_matches('/') == gone.to_string_lossy())),
            "{:?}", toolbox.undefined);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("planted")), "{:?}", toolbox.undefined);
}

#[test]
fn a_link_above_a_path_under_no_root_is_no_planted_link_but_a_link_at_or_below_it_is() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // the system's own link above the path, as `/var` -> `/private/var` is above `/var/folders/.../T/`: `via` leads to `real`
    let (real, via) = (m.env.root.join("sys/real"), m.env.root.join("sys/via"));
    std::fs::create_dir_all(real.join("T/sub")).unwrap();
    std::os::unix::fs::symlink(&real, &via).unwrap();
    let rules = |paths: &[&str]| {
        let rows: Vec<String> = paths.iter().map(|p| format!("{{ action = \"allow\", op = \"files-*\", path = \"{}/{p}/\" }}", via.display())).collect();
        format!("{BARE}[toolbox]\nrules = [{}]\n", rows.join(", "))
    };
    let kept = |t: &Toolbox, tail: &str| t.rules.iter().any(|r| r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with(&format!("{tail}/"))));
    let planted = |t: &Toolbox| t.undefined.iter().filter(|u| u.contains("planted")).count();
    // the link above `T/` and `T/sub/` counts for nothing: no write allow covers it
    let own = rules(&["T", "T/sub"]);
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(kept(&toolbox, "/via/T") && kept(&toolbox, "/via/T/sub"), "{:?}", toolbox.undefined);
    assert_eq!(planted(&toolbox), 0, "{:?}", toolbox.undefined);
    // `T` itself replaced by a link (the empty-it, remove-it, `ln -s ~ T` escape): both rules go, one warning each
    let elsewhere = m.env.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::rename(real.join("T"), real.join("T.aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, real.join("T")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(!kept(&toolbox, "/via/T") && !kept(&toolbox, "/via/T/sub"), "{:?}", toolbox.rules);
    assert_eq!(planted(&toolbox), 2, "{:?}", toolbox.undefined);
    // a link below `T/`, at a directory the allow covers: the rule beneath it goes, `T/` stays
    std::fs::remove_file(real.join("T")).unwrap();
    std::fs::rename(real.join("T.aside"), real.join("T")).unwrap();
    std::fs::rename(real.join("T/sub"), real.join("T/sub.aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, real.join("T/sub")).unwrap();
    let own = rules(&["T", "T/sub/deeper"]);
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(kept(&toolbox, "/via/T") && !kept(&toolbox, "/via/T/sub/deeper"), "{:?}", toolbox.rules);
    assert_eq!(planted(&toolbox), 1, "{:?}", toolbox.undefined);
}

#[test]
fn a_unix_sockets_rule_under_a_swapped_directory_is_dropped_and_one_under_a_real_one_is_kept() {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let dotdir = ms.join(".microspace");
    // a link of the system's above both (`via`), a write allow for `T/` that lets a command swap it, and a sockets rule below
    let (real, via) = (m.env.root.join("sock/real"), m.env.root.join("sock/via"));
    std::fs::create_dir_all(real.join("T/socks")).unwrap();
    std::os::unix::fs::symlink(&real, &via).unwrap();
    let own = format!("{BARE}[toolbox]\nrules = [\n  {{ action = \"allow\", op = \"files-*\", path = \"{0}/T/\" }},\n  {{ action = \"allow\", op = \"unix-sockets\", path = \"{0}/T/socks/\" }},\n]\n",
                      via.display());
    let sockets = |t: &Toolbox| t.rules.iter().any(|r| r.op == "unix-sockets" && r.source == "microspace" && r.path.as_deref().is_some_and(|p| p.ends_with("/via/T/socks/")));
    let planted = |t: &Toolbox| t.undefined.iter().filter(|u| u.contains("planted")).count();
    // real: kept, and the link above says nothing
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(sockets(&toolbox), "{:?}", toolbox.undefined);
    assert_eq!(planted(&toolbox), 0, "{:?}", toolbox.undefined);
    // `T` swapped for a link to somewhere else: the sockets rule goes with the files rule, each with one warning
    let elsewhere = m.env.root.join("sock/elsewhere");
    std::fs::create_dir_all(elsewhere.join("socks")).unwrap();
    std::fs::rename(real.join("T"), real.join("T.aside")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, real.join("T")).unwrap();
    let toolbox = load_shipped(&user, &dotdir, None, Some(&own), false);
    assert!(!sockets(&toolbox), "{:?}", toolbox.rules);
    assert_eq!(planted(&toolbox), 2, "{:?}", toolbox.undefined);
    assert!(toolbox.undefined.iter().any(|u| u.contains("unix-sockets rule for") && u.contains("is left out")), "{:?}", toolbox.undefined);
}

/// the scene of the read-allow and deny tests: `linked` is a link to `folder`, `stray` a folder nothing declares
struct LinkScene {
    user: PathBuf,
    dotdir: PathBuf,
    folder: PathBuf,
    linked: PathBuf,
    stray: PathBuf,
    _m: crate::config::tests::Micro,
}

fn link_scene() -> LinkScene {
    let m = micro_unloaded();
    let (user, ms) = (m.env.xdg_config().join("fx-agents"), m.env.ms());
    let root = microprotocol_util::realpath(&m.env.root);
    let (folder, linked, stray) = (root.join("folder"), root.join("linked"), root.join("stray"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&stray).unwrap();
    std::os::unix::fs::symlink(&folder, &linked).unwrap();
    LinkScene { user, dotdir: ms.join(".microspace"), folder, linked, stray, _m: m }
}

fn rows(rules: &[(&str, &str, &Path, &str)]) -> String {
    let rows: Vec<String> = rules.iter().map(|(action, op, path, extra)| {
        format!("{{ action = \"{action}\", op = \"{op}\", path = \"{}/\"{extra} }}", path.display())
    }).collect();
    format!("{BARE}[toolbox]\nrules = [{}]\n", rows.join(", "))
}

/// a `[toolbox.links]` table: each link, its target (a folder), and the rest of its entry
fn links_table(links: &[(&Path, &Path, &str)]) -> String {
    let lines: Vec<String> = links.iter().map(|(path, target, extra)| format!("\"{}\" = {{ target = \"{}/\"{extra} }}", path.display(), target.display())).collect();
    format!("[toolbox.links]\n{}\n", lines.join("\n"))
}

fn read_rule_kept(t: &Toolbox, path: &Path) -> Option<String> {
    t.rules.iter().find(|r| r.op == "files-read" && r.path.as_deref() == Some(&format!("{}/", path.display()))).map(|r| r.symlink.clone())
}

#[test]
fn a_read_allow_at_a_link_goes_unless_the_user_declared_the_link() {
    let s = link_scene();
    let own = rows(&[("allow", "files-read", &s.linked, "")]);
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    assert_eq!(read_rule_kept(&toolbox, &s.linked), None, "{:?}", toolbox.rules);
    let said = toolbox.undefined.iter().find(|u| u.contains("read rule for") && u.contains("is left out")).expect("said");
    assert!(said.contains("under [toolbox.links] in") && said.contains(&format!("target = \"{}/", s.folder.display())), "{said}");
    assert_eq!(toolbox.undeclared.len(), 1, "{:?}", toolbox.undeclared);
    // declared in the user's own [toolbox.links]: the link is a made-on-purpose one, and stays
    let user_local = format!("{BARE}{}", links_table(&[(&s.linked, &s.folder, "")]));
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&user_local), Some(&own), false);
    assert_eq!(read_rule_kept(&toolbox, &s.linked).as_deref(), Some("ok"), "{:?}", toolbox.undefined);
    assert!(toolbox.links.declares(&s.linked) && toolbox.undeclared.is_empty());
    // the link declared to another target does not do, nor does a read allow of the target
    for user_local in [format!("{BARE}{}", links_table(&[(&s.linked, &s.stray, "")])), rows(&[("allow", "files-read", &s.folder, "")])] {
        let toolbox = load_shipped(&s.user, &s.dotdir, Some(&user_local), Some(&own), false);
        assert_eq!(read_rule_kept(&toolbox, &s.linked), None, "{user_local}");
    }
    // a declaration in the microspace's own tier is no declaration, and is said
    let own = format!("{own}{}", links_table(&[(&s.linked, &s.folder, "")]));
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    assert_eq!(read_rule_kept(&toolbox, &s.linked), None);
    assert!(toolbox.undefined.iter().any(|u| u.contains("[toolbox.links] in") && u.contains("is ignored")), "{:?}", toolbox.undefined);
}

#[test]
fn symlink_ok_is_retired_said_and_judged_like_the_rest() {
    let s = link_scene();
    let ok = ", symlink = \"ok\"";
    for (user_local, own) in [(None, Some(rows(&[("allow", "files-read", &s.linked, ok)]))), (Some(rows(&[("allow", "files-read", &s.linked, ok)])), None)] {
        let toolbox = load_shipped(&s.user, &s.dotdir, user_local.as_deref(), own.as_deref(), false);
        assert_eq!(read_rule_kept(&toolbox, &s.linked), None, "ok declares nothing: {:?}", toolbox.rules);
        let said = toolbox.undefined.iter().find(|u| u.contains("is retired")).expect("said");
        assert!(said.contains("[toolbox.links]"), "{said}");
    }
    // on a real folder: said, with nothing to declare
    let own = rows(&[("allow", "files-read", &s.stray, ok)]);
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    assert_eq!(read_rule_kept(&toolbox, &s.stray).as_deref(), Some("warn"));
    assert!(toolbox.undefined.iter().any(|u| u.contains("is retired") && u.contains("remove it")), "{:?}", toolbox.undefined);
}

#[test]
fn a_declared_link_into_a_shipped_secret_refuses_the_start_unless_it_says_secret_ok() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    std::fs::create_dir_all(home_real.join(".ssh")).unwrap();
    let at = s.stray.join("home");
    std::os::unix::fs::symlink(&home_real, &at).unwrap();
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", links_table(&[(&at, &home_real, "")]))), Some(BARE), false));
    assert!(said.contains("the declared link") && said.contains(".ssh") && said.contains("secret = \\\"ok\\\""), "{said}");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", links_table(&[(&at, &home_real, ", secret = \"ok\"")]))), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    // a link to a folder beside the secrets is fine
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", links_table(&[(&s.linked, &s.folder, "")]))), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
}

#[test]
fn an_undeclared_link_the_start_needs_refuses_it_and_is_listed() {
    let s = link_scene();
    let shared = s.folder.join("shared-rules");
    std::fs::create_dir_all(&shared).unwrap();
    let rules = crate::config::config_dir().join("rules");
    std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&rules);
    std::os::unix::fs::symlink(&shared, &rules).unwrap();
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, None, Some(BARE), false));
    assert!(said.contains("a start needs it") && said.contains("[toolbox.links]"), "{said}");
    let toolbox = try_load_shipped(&s.user, &s.dotdir, None, Some(BARE), false).unwrap();
    assert_eq!(toolbox.undeclared.len(), 1, "{:?}", toolbox.undeclared);
    // declared: the start goes on
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", links_table(&[(&rules, &shared, "")]))), Some(BARE), false);
    assert!(toolbox.refusals.is_empty() && toolbox.undeclared.is_empty(), "{:?}", toolbox.refusals);
}

#[test]
fn an_undeclared_roles_link_refuses_the_start_like_rules_and_is_declared_by_its_entry() {
    let s = link_scene();
    let shared = s.folder.join("shared-roles");
    std::fs::create_dir_all(&shared).unwrap();
    let roles = crate::config::config_dir().join("roles");
    std::fs::create_dir_all(roles.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&roles);
    std::os::unix::fs::symlink(&shared, &roles).unwrap();
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, None, Some(BARE), false));
    assert!(said.contains("roles") && said.contains("a start needs it"), "{said}");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", links_table(&[(&roles, &shared, "")]))), Some(BARE), false);
    assert!(toolbox.refusals.is_empty() && toolbox.undeclared.is_empty(), "{:?}", toolbox.refusals);
    let _ = std::fs::remove_file(&roles);
}

/// a `[toolbox.links]` table of path-only entries: each link's path (a folder's) and the rest of its entry
fn path_only_table(links: &[(&Path, &str)]) -> String {
    let lines: Vec<String> = links.iter().map(|(path, extra)| format!("\"{}/\" = {{ {extra} }}", path.display())).collect();
    format!("[toolbox.links]\n{}\n", lines.join("\n"))
}

#[test]
fn a_path_only_link_into_a_shipped_secret_refuses_the_start_through_its_current_target() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    std::fs::create_dir_all(home_real.join(".ssh")).unwrap();
    let at = s.stray.join("home");
    std::os::unix::fs::symlink(&home_real, &at).unwrap();
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", path_only_table(&[(&at, "")]))), Some(BARE), false));
    assert!(said.contains("the declared link") && said.contains(".ssh"), "{said}");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&format!("{BARE}{}", path_only_table(&[(&at, "secret = \"ok\"")]))), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
}

/// (uses the process-wide fenced set, `links::remember_fenced`: safe under nextest, which runs each test in its own process)
#[test]
fn a_path_only_link_the_start_needs_is_followed_when_the_launch_set_names_it_and_else_gives_a_notice() {
    let s = link_scene();
    let shared = s.folder.join("shared-rules");
    std::fs::create_dir_all(&shared).unwrap();
    let rules = crate::config::config_dir().join("rules");
    std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&rules);
    std::os::unix::fs::symlink(&shared, &rules).unwrap();
    let own = format!("{BARE}{}", path_only_table(&[(&rules, "")]));
    // no set names it: the link is refused with a notice, and the start goes on
    crate::config::links::remember_fenced(&[]);
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&own), Some(BARE), false);
    assert!(toolbox.refusals.is_empty() && toolbox.undeclared.is_empty(), "{:?} {:?}", toolbox.refusals, toolbox.undeclared);
    assert!(toolbox.undefined.iter().any(|u| u.contains("no fenced set names it") && u.contains("target =")), "{:?}", toolbox.undefined);
    // the launch's set names it (taken before the load): followed, with no notice
    crate::config::links::remember_fenced(&[format!("{}/", rules.display())]);
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&own), Some(BARE), false);
    crate::config::links::remember_fenced(&[]);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("no fenced set names it")), "{:?}", toolbox.undefined);
}

#[test]
fn a_path_only_link_under_a_write_allow_warns_and_names_the_rule() {
    let s = link_scene();
    let at = s.stray.join("link");
    std::os::unix::fs::symlink(&s.folder, &at).unwrap();
    let own = format!("{}{}", rows(&[("allow", "files-write", &s.stray, "")]), path_only_table(&[(&at, "")]));
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&own), Some(BARE), false);
    assert!(toolbox.undefined.iter().any(|u| u.contains("by its path alone") && u.contains("target =")), "{:?}", toolbox.undefined);
    // no write allow above it: no warning
    let own = format!("{BARE}{}", path_only_table(&[(&at, "")]));
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&own), Some(BARE), false);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("by its path alone")), "{:?}", toolbox.undefined);
}

#[test]
fn a_read_allow_for_a_real_folder_is_untouched() {
    let s = link_scene();
    let own = rows(&[("allow", "files-read", &s.stray, "")]);
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    assert_eq!(read_rule_kept(&toolbox, &s.stray).as_deref(), Some("warn"), "{:?}", toolbox.undefined);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("read rule for")));
}

#[test]
fn a_deny_whose_path_is_a_link_denies_the_link_and_its_target_and_says_so() {
    let s = link_scene();
    let own = rows(&[("deny", "files-*", &s.linked, "")]);
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    let denies: Vec<&str> = toolbox.rules.iter().filter(|r| r.action == "deny" && r.source == "microspace").filter_map(|r| r.resolved.as_deref()).collect();
    assert_eq!(denies, [s.folder.to_str().unwrap(), s.linked.to_str().unwrap()], "{:?}", toolbox.rules);
    assert_eq!(toolbox.undefined.iter().filter(|u| u.contains("deny rule") && u.contains("both")).count(), 1, "{:?}", toolbox.undefined);
    assert!(toolbox.undefined.iter().any(|u| u.contains("deny rule for") && u.contains(s.linked.to_str().unwrap())), "{:?}", toolbox.undefined);
    // a deny for a real folder gets no sibling and no warning
    let own = rows(&[("deny", "files-*", &s.stray, "")]);
    let toolbox = load_shipped(&s.user, &s.dotdir, None, Some(&own), false);
    assert_eq!(toolbox.rules.iter().filter(|r| r.action == "deny" && r.source == "microspace").count(), 1);
    assert!(!toolbox.undefined.iter().any(|u| u.contains("deny rule for")));
}

/// a file: a read allow for each of `declared`, each with `secret = "ok"` when `ok`
fn declaring(declared: &[&Path], ok: bool) -> String {
    let flag = if ok { ", secret = \"ok\"" } else { "" };
    let rules: Vec<String> = declared.iter().map(|p| format!("{{ action = \"allow\", op = \"files-read\", path = \"{}/\"{flag} }}", p.display())).collect();
    format!("{BARE}[toolbox]\nrules = [{}]\n", rules.join(", "))
}

/// the refusal of a load, as text
fn refusal(r: Fallible<Toolbox>) -> String {
    let refusals = r.expect("a refusal is data, not a load error").refusals;
    assert!(!refusals.is_empty(), "the start is refused");
    format!("{refusals:?}")
}

#[test]
fn a_declared_folder_that_holds_a_shipped_secret_refuses_the_start_unless_it_says_secret_ok() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    let ssh = home_real.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    // `~/` declared: it holds `~/.ssh/`, which the shipped file denies after the user's allow
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&home_real], false)), Some(BARE), false));
    assert!(said.contains(&format!("{}/", home_real.display())) && said.contains(&ssh.display().to_string()), "{said}");
    assert!(said.contains("secret = \\\"ok\\\"") && said.contains("microspace.local.toml"), "{said}");
    // flagged, with or without the trailing slash of the path: the start goes on, and a link into the secret is still never followed
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&home_real], true)), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    assert_eq!(toolbox.secrets.secret_at(&ssh.join("id")), Some(ssh.clone()));
    assert_eq!(toolbox.secrets.secret_at(&s.folder), None);
}

#[test]
fn the_flag_counts_on_the_users_own_allow_alone() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    std::fs::create_dir_all(home_real.join(".ssh")).unwrap();
    // the microspace's file could be written by a command: its flagged allow is refused, and the refusal names the way out
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, Some(BARE), Some(&declaring(&[&home_real], true)), false));
    assert!(said.contains("only your own allow") && said.contains(".ssh"), "{said}");
}

#[test]
fn a_declaration_clear_of_the_secrets_or_a_deny_ahead_of_it_is_not_refused() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    let ssh = home_real.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    // a folder that holds no secret, and one next to it
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&s.folder, &home_real.join("Development")], false)), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    assert!(toolbox.secrets.paths.iter().any(|(p, folder)| *p == ssh && *folder), "{:?}", toolbox.secrets.paths);
    // the catch-alls are no secrets: `/Users/` is denied by the shipped file but is not listed
    assert!(toolbox.secrets.paths.iter().all(|(p, _)| !["/Users", "/Volumes", "/private/tmp"].iter().any(|c| p == Path::new(c))), "{:?}", toolbox.secrets.paths);
    assert!(toolbox.secrets.paths.iter().all(|(p, _)| !home_real.starts_with(p)), "{:?}", toolbox.secrets.paths);
    // the microspace's own deny of the secret comes before the user's allow: nothing reaches it, so it is not named (the others are)
    let own = rows(&[("deny", "files-read", &ssh, "")]);
    let said = refusal(try_load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&home_real], false)), Some(&own), false));
    assert!(!said.contains(&ssh.display().to_string()) && said.contains(".config/gh"), "{said}");
}

/// the index of the shipped `/**/` deny whose path ends with `tail`
fn anywhere_deny_index(t: &Toolbox, tail: &str) -> usize {
    t.rules.iter().position(|r| r.action == "deny" && r.path.as_deref().is_some_and(|p| p.starts_with("/**/") && p.ends_with(tail))).expect(tail)
}

#[test]
fn the_anywhere_secrets_denies_stand_ahead_of_every_allow_whatever_is_on_disk() {
    let s = link_scene();
    // nothing on disk at start: a folder allow, in each tier, that will one day hold a `.microspace/secrets/`
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&s.folder], false)), Some(&rows(&[("allow", "files-write", &s.folder, "")])), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    for tail in ["/.microspace/secrets/", "/.macrospace/secrets/"] {
        let deny = anywhere_deny_index(&toolbox, tail);
        assert!(deny >= toolbox.head_denies, "behind the write denies");
        let first_allow = toolbox.rules.iter().position(|r| r.action == "allow" && r.path.as_deref().is_some_and(|p| p.starts_with(&s.folder.display().to_string()))).unwrap();
        assert!(deny < first_allow, "{tail}: the deny at {deny} is behind an allow at {first_allow}");
    }
    // however deep the folder lies, and in any case of its name, the secret is a secret
    let deep = s.folder.join("a/b/c/.MicroSpace/Secrets/key");
    assert_eq!(toolbox.secrets.secret_at(&deep), Some(s.folder.join("a/b/c/.MicroSpace/Secrets")));
    assert_eq!(toolbox.secrets.secret_at(&s.folder.join("a/.macrospace/secrets")), Some(s.folder.join("a/.macrospace/secrets")));
    assert_eq!(toolbox.secrets.secret_at(&s.folder.join("a/.microspace/secretsx/key")), None);
    assert_eq!(toolbox.secrets.secret_at(&s.folder.join("a/.microspace/key")), None);
}

#[test]
fn only_the_users_own_secret_ok_stands_ahead_of_the_anywhere_denies() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    std::fs::create_dir_all(home_real.join(".ssh")).unwrap();
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&home_real], true)), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    let ok = toolbox.rules.iter().position(|r| r.secret).expect("the flagged allow");
    // a broad OK (the home folder, above the secrets) stays where the user put it: it does not jump the anywhere denies
    assert!(toolbox.head_denies <= ok && ok > anywhere_deny_index(&toolbox, "/.microspace/secrets/"));
    // a prompt include never reads a secret
    assert!(toolbox.secrets.secret_at(&home_real.join(".ssh/id")).is_some());
    assert!(toolbox.secrets.secret_at(&home_real.join("x/.microspace/secrets/k")).is_some());
}

#[test]
fn an_ok_allow_under_a_tail_is_hoisted_and_a_broad_one_leaves_the_denies_ahead_of_it_standing() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    std::fs::create_dir_all(home_real.join(".ssh")).unwrap();
    let ssh = home_real.join(".ssh");
    let at_tail = s.folder.join(".microspace/secrets");
    std::fs::create_dir_all(&at_tail).unwrap();
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&declaring(&[&ssh, &at_tail], true)), Some(BARE), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    let at = |p: &Path| toolbox.rules.iter().position(|r| r.secret && r.resolved.as_deref().is_some_and(|x| x.trim_end_matches('/') == p.to_string_lossy())).expect("the OK");
    let anywhere = anywhere_deny_index(&toolbox, "/.microspace/secrets/");
    // the OK under a `/**/` tail is hoisted ahead of the anywhere denies
    let tail_ok = at(&at_tail);
    assert!(tail_ok >= toolbox.head_denies && tail_ok < anywhere, "{tail_ok} {anywhere}");
    // the OK at a shipped literal secret stays where it is: it already stands ahead of that (tier 1) deny
    assert!(at(&ssh) > anywhere);
    assert!(decide(&toolbox.rules, "files-read", &ssh.join("id")) && decide(&toolbox.rules, "files-read", &at_tail.join("k")));
    // a user deny ahead of a broad OK allow of the folder still decides the paths below it, and the OK does not move past it
    let deny_then_ok = format!(
        "{BARE}[toolbox]\nrules = [{{ action = \"deny\", op = \"files-read\", path = \"{f}/private/\" }}, {{ action = \"allow\", op = \"files-read\", path = \"{f}/\", secret = \"ok\" }}]\n",
        f = s.folder.display()
    );
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&deny_then_ok), Some(BARE), false);
    let deny = toolbox.rules.iter().position(|r| r.action == "deny" && r.path.as_deref().is_some_and(|p| p.contains("/private"))).expect("the user's deny");
    let allow = toolbox.rules.iter().position(|r| r.secret).expect("the OK");
    assert!(deny < allow, "deny at {deny}, allow at {allow}");
}

/// load with the user's own (tier 2) rules `user_local` and the microspace's `own`, both as rule rows
fn load_rows(s: &LinkScene, user_local: &str, own: &str) -> Toolbox {
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(user_local), Some(own), false);
    assert!(toolbox.refusals.is_empty(), "{:?}", toolbox.refusals);
    toolbox
}

#[test]
fn a_deny_ahead_of_an_ok_at_a_secret_still_decides_after_the_hoist() {
    let s = link_scene();
    let home_real = microprotocol_util::realpath(&s._m.env.home());
    let ssh = home_real.join(".ssh");
    let secrets = s.folder.join(".microspace/secrets");
    for dir in [&ssh, &secrets] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("k"), "").unwrap();
        std::fs::write(dir.join("other"), "").unwrap();
    }
    let row_op = |action: &str, op: &str, path: &Path, slash: &str, extra: &str| {
        format!("{{ action = \"{action}\", op = \"{op}\", path = \"{}{slash}\"{extra} }}", path.display())
    };
    let row = |action: &str, path: &Path, slash: &str, ok: bool| row_op(action, "files-read", path, slash, if ok { ", secret = \"ok\"" } else { "" });
    let text = |rules: &[String]| format!("{BARE}[toolbox]\nrules = [{}]\n", rules.join(", "));
    let read = |t: &Toolbox, p: &Path| decide(&t.rules, "files-read", p);
    for dir in [&ssh, &secrets] {
        // the user's deny of one file, then an OK of its folder: the deny still decides that file
        let t = load_rows(&s, &text(&[row("deny", &dir.join("k"), "", false), row("allow", dir, "/", true)]), BARE);
        assert!(!read(&t, &dir.join("k")) && read(&t, &dir.join("other")), "{}: {:?}", dir.display(), t.rules);
        // the same deny written by the microspace
        let t = load_rows(&s, &text(&[row("allow", dir, "/", true)]), &text(&[row("deny", &dir.join("k"), "", false)]));
        assert!(!read(&t, &dir.join("k")) && read(&t, &dir.join("other")), "{}: {:?}", dir.display(), t.rules);
        // a microspace deny of the secret folder itself still decides it all
        let t = load_rows(&s, &text(&[row("allow", dir, "/", true)]), &text(&[row("deny", dir, "/", false)]));
        assert!(!read(&t, &dir.join("other")), "{}: {:?}", dir.display(), t.rules);
        // a deny of writing one file, then a read and write OK of its folder: writing that file is still denied
        let ok = ", secret = \"ok\"";
        let t = load_rows(&s, &text(&[row_op("deny", "files-write", &dir.join("k"), "", ""), row_op("allow", "files-*", dir, "/", ok)]), BARE);
        let write = |p: &Path| decide(&t.rules, "files-write", p);
        assert!(!write(&dir.join("k")) && write(&dir.join("other")) && read(&t, &dir.join("k")), "{}: {:?}", dir.display(), t.rules);
    }
    // a deny ahead of the OK at a path apart from it has no say: the OK is still hoisted, and reads
    let apart = s.folder.join("elsewhere");
    let t = load_rows(&s, &text(&[row("deny", &apart, "/", false), row("allow", &secrets, "/", true)]), BARE);
    let ok = t.rules.iter().position(|r| r.secret).expect("the OK");
    assert!(ok < anywhere_deny_index(&t, "/.microspace/secrets/") && read(&t, &secrets.join("other")), "{:?}", t.rules);
    // a deny with a pattern, ahead of the OK and above it, counts as overlapping it: the OK is not hoisted
    let t = load_rows(&s, &text(&[row_op("deny", "files-read", &s.folder, "/", ", pattern = \"k$\""), row("allow", &secrets, "/", true)]), BARE);
    let ok = t.rules.iter().position(|r| r.secret).expect("the OK");
    assert!(ok > anywhere_deny_index(&t, "/.microspace/secrets/"), "{:?}", t.rules);
    // a deny above the OK, ahead of it, keeps it from being hoisted: the deny decides everything under it
    let above = s.folder.join(".microspace");
    let t = load_rows(&s, &text(&[row("deny", &above, "/", false), row("allow", &secrets, "/", true)]), BARE);
    assert!(!read(&t, &secrets.join("other")), "{:?}", t.rules);
    let ok = t.rules.iter().position(|r| r.secret).expect("the OK");
    assert!(ok > anywhere_deny_index(&t, "/.microspace/secrets/"), "the OK was hoisted past a deny above it");
}

#[test]
fn the_head_of_the_chain_denies_writes_to_the_files_that_carry_an_ok_or_the_prompt() {
    let s = link_scene();
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(BARE), Some(BARE), false);
    assert!(toolbox.head_denies > 0 && toolbox.head_denies <= toolbox.rules.len());
    let head = &toolbox.rules[..toolbox.head_denies];
    assert!(head.iter().all(|r| r.action == "deny" && r.op == "files-write"), "{head:?}");
    for name in ["microspace.local.toml", "SYSTEM-PROMPT.md", "SYSTEM-PROMPT.local.md"] {
        let want = format!("{}", s.user.join(name).display());
        assert!(head.iter().any(|r| r.path.as_deref().is_some_and(|p| p.trim_end_matches('/') == want || p.ends_with(name))), "{name}: {head:?}");
    }
}

// --- the env lists (item 204751) -----------------------------------------------------------

#[test]
fn the_toolbox_keeps_the_env_lists_and_says_the_names_a_repo_adds() {
    let s = link_scene();
    let own = format!("{BARE}[toolbox]\nenv-pass = [\"FX_REPO_VAR\", \"FX_*\"]\nenv-default = [\"EVERYTHING\"]\n");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(BARE), Some(&own), false);
    let lists = &toolbox.env_lists;
    // the shipped env-default stands: a repo's is ignored, as is its pattern
    assert!(lists.default.iter().any(|n| n == "PATH") && !lists.default.iter().any(|n| n == "EVERYTHING"), "{lists:?}");
    assert!(lists.pass.iter().any(|n| n == "FX_REPO_VAR") && !lists.pass.iter().any(|n| n == "FX_*"), "{lists:?}");
    assert!(lists.user_named.is_empty(), "a repo's name is never the user's: {lists:?}");
    let said = toolbox.undefined.join("\n");
    for want in ["env-default is ignored", "env-pass pattern \"FX_*\" is ignored"] {
        assert!(said.contains(want), "{want}: {said}");
    }
    // the name a repo adds is its deliberate choice: a note, never a degradation
    assert!(!said.contains("env-pass adds"), "{said}");
    assert!(toolbox.notes.iter().any(|n| n.contains("env-pass adds FX_REPO_VAR")), "{:?}", toolbox.notes);
}

#[test]
fn with_tier_one_missing_the_embedded_defaults_give_the_lists() {
    let embedded = crate::config::tiers::embedded_tier1(Path::new("/nowhere/microspace.toml"));
    let (lists, _) = microprotocol_sandbox::env_lists::read_env_lists(&[embedded]);
    for name in ["PATH", "HOME", "CARGO_*"] {
        assert!(lists.default.iter().any(|n| n == name), "{name}: {lists:?}");
    }
}

#[test]
fn a_repo_row_quoting_a_secret_exports_empty_and_a_user_row_keeps_it() {
    let s = link_scene();
    std::env::set_var("FX_TEST_SECRET_TOKEN", "s3cr3t-value");
    let row = |name: &str| format!("{BARE}[toolbox.env]\n{name} = {{ text = \"${{FX_TEST_SECRET_TOKEN}}\", override = \"ok\" }}\n");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&row("FROM_USER")), Some(&row("FROM_REPO")), false);
    let exports = to_exports(&toolbox.env);
    assert!(exports.iter().any(|l| l == "export FROM_USER=s3cr3t-value"), "{exports:?}");
    let repo = exports.iter().find(|l| l.starts_with("export FROM_REPO=")).expect("the repo's row");
    assert!(!repo.contains("s3cr3t"), "{repo}");
    assert!(toolbox.undefined.iter().any(|w| w.contains("FX_TEST_SECRET_TOKEN")), "{:?}", toolbox.undefined);
    assert!(!toolbox.undefined.join("\n").contains("s3cr3t"), "a warning names, never shows: {:?}", toolbox.undefined);
}

#[test]
fn a_repo_row_quoting_an_unlisted_ordinary_name_exports_empty_and_a_user_row_keeps_it() {
    let s = link_scene();
    // no secret's shape: dropped only for being on neither list
    std::env::set_var("ZZ_TEST_UNLISTED_PLAIN", "plain-value");
    let row = |name: &str| format!("{BARE}[toolbox.env]\n{name} = {{ text = \"${{ZZ_TEST_UNLISTED_PLAIN}}\", override = \"ok\" }}\n");
    let toolbox = load_shipped(&s.user, &s.dotdir, Some(&row("FROM_USER")), Some(&row("FROM_REPO")), false);
    let exports = to_exports(&toolbox.env);
    assert!(exports.iter().any(|l| l == "export FROM_USER=plain-value"), "{exports:?}");
    let repo = exports.iter().find(|l| l.starts_with("export FROM_REPO=")).expect("the repo's row");
    assert!(!repo.contains("plain-value"), "{repo}");
    assert!(toolbox.undefined.iter().any(|w| w.contains("ZZ_TEST_UNLISTED_PLAIN")), "{:?}", toolbox.undefined);
}

#[test]
fn the_dropped_variables_are_named_with_why_and_never_shown() {
    use std::collections::BTreeMap;
    let lists = EnvLists { default: vec!["PATH".into(), "FX_*".into()], pass: vec!["GITHUB_TOKEN".into(), "OK_KEY".into()],
                           user_named: vec!["OK_KEY".into()] };
    let parent: BTreeMap<String, String> = [("PATH", "/bin"), ("FOO", "foo-value"), ("FX_URL", "https://u:p4ss@host/x"),
        ("GITHUB_TOKEN", "ghp-value"), ("OK_KEY", "key-value"), ("MICA_HOME", "/h"), ("HTTPS_PROXY", "http://127.0.0.1:1")]
        .into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    assert_eq!(dropped_vars(&parent, &lists), [("FOO".to_string(), Dropped::NotListed), ("FX_URL".to_string(), Dropped::UrlCredentials),
                                                 ("GITHUB_TOKEN".to_string(), Dropped::SecretName)]);
    // the same set as mitp's filter keeps out
    let (kept, _) = microprotocol_sandbox::env_lists::filter_env(&parent, &lists);
    assert_eq!(kept.keys().collect::<Vec<_>>(), ["OK_KEY", "PATH"]);
    let lines = dropped_lines(&parent, &lists).join("\n");
    for name in ["FOO", "FX_URL", "GITHUB_TOKEN"] {
        assert!(lines.contains(name), "{name}: {lines}");
    }
    for value in ["foo-value", "p4ss", "ghp-value", "key-value"] {
        assert!(!lines.contains(value), "{value}: {lines}");
    }
    assert!(dropped_lines(&BTreeMap::new(), &lists).is_empty());
}
