//! The start-up semantic warnings about the frozen sandbox config: env
//! overrides, symlinked, dead, bare-directory and root-node rule paths, writable
//! curated-script dirs, a writable `$/.git/`, a higher tier's file wildcard
//! shadowing the shipped defaults' denies, and keys no loader reads. Each
//! per-rule policy can promote its warning to a refusal to start (`critical`)
//! or silence it (`ok`).

use std::path::{Path, PathBuf};

use microprotocol_util::pyfmt::repr_str;
use microprotocol_sandbox::policy::SandboxRule;

use microprotocol_sandbox::config_tiers;

use crate::config::{self, Fallible, Fatal};
use crate::config::toolbox::{SandboxEnv, Toolbox};

pub struct SymlinkWarning {
    pub op: String,
    /// verbatim from the config
    pub path: String,
    pub source: String,
}

pub struct DeadPathWarning {
    pub path: String,
    pub source: String,
}

pub struct BareDirWarning {
    pub op: String,
    pub path: String,
    pub source: String,
}

pub struct OverrideWarning {
    pub key: String,
    /// what the outside environment had
    pub host_value: String,
    pub source: String,
}

/// an allow wildcard in tier 2, 3 or 4 that decides its verbs ahead of tier
/// 1's denies (fx-microtoolbox 1.75.0: a wildcard decides where it stands),
/// so those paths are open
pub struct ShadowWarning {
    /// the rule, e.g. `allow files-read *`
    pub rule: String,
    pub source: String,
    /// the file the rule is in
    pub file: PathBuf,
    /// the tier 1 denies' paths it shadows, verbatim and in chain order
    pub shadowed: Vec<String>,
}

pub struct Warnings {
    pub overrides: Vec<OverrideWarning>,
    pub symlinks: Vec<SymlinkWarning>,
    pub dead_paths: Vec<DeadPathWarning>,
    pub bare_dirs: Vec<BareDirWarning>,
    /// file rules whose path resolves to `/` itself: the root node alone
    pub root_nodes: Vec<BareDirWarning>,
    /// (directory, source, trust class 'safe' | 'unsafe')
    pub trusted_script_writable: Vec<(PathBuf, String, String)>,
    /// the microspace's `.git/`, when a write grant reaches its hooks or config
    pub git_writable: Option<PathBuf>,
    /// (file, the rule) for each config file, `SYSTEM-PROMPT*.md` and OK-carrying file of the three levels a declared rule
    /// would let a command write, were the head denies not there
    pub config_writable: Vec<(PathBuf, String)>,
    /// (folder, the rule) for each other microspace's dotdir, or its folder, a declared rule lets a command write
    pub foreign_writable: Vec<(PathBuf, String)>,
    pub shadowing_wildcards: Vec<ShadowWarning>,
    /// keys no loader reads, one message each (`unknown_keys::find`)
    pub unknown_keys: Vec<String>,
    /// what a tier said about an MCP server that was left out
    /// (`McpLoad::warnings`)
    pub mcp: Vec<String>,
}

/// a variable's value as a warning or `--check` may show it: hidden when the name looks like a secret's or the value holds
/// a URL with credentials (mitp's `env_lists` tests), so no secret reaches the screen or a log
pub fn shown_value(key: &str, value: &str) -> String {
    use microprotocol_sandbox::env_lists::{has_url_credentials, secret_name};
    if secret_name(key) || has_url_credentials(value) { "(hidden)".to_string() } else { repr_str(value) }
}

/// [toolbox.env] entries clobbering a variable the outside environment has;
/// restating the environment's own value is not a clobber.
fn override_warnings(env: &SandboxEnv) -> Fallible<Vec<OverrideWarning>> {
    let mut out = Vec::new();
    for (key, entry) in env {
        let Ok(host_value) = std::env::var(key) else { continue };
        if host_value == entry.value || entry.override_policy == "ok" {
            continue;
        }
        if entry.override_policy == "critical" {
            return Err(Fatal::Message(format!(
                "error: {key} = {} in [toolbox.env] in {} overrides the environment's {key}={} (override = \"critical\")",
                shown_value(key, &entry.value), microprotocol_sandbox::policy::where_label(&entry.source), shown_value(key, &host_value))));
        }
        out.push(OverrideWarning { key: key.clone(), host_value, source: entry.source.clone() });
    }
    Ok(out)
}

fn path_rules(rules: &[SandboxRule]) -> impl Iterator<Item = (&SandboxRule, &str)> {
    rules.iter().filter_map(|r| r.path.as_deref().filter(|p| *p != "*").map(|p| (r, p)))
}

/// rules whose resolved-for-enforcement path differs from the configured one; not a write allow or a `unix-sockets` rule
/// with the default `symlink`, which `toolbox::load` has judged already (it left one out, with its own warning, when a
/// command could have planted a link in its path; one still here has none, whatever links lie above it, `/var` -> `/private/var`)
fn symlink_warnings(rules: &[SandboxRule]) -> Fallible<Vec<SymlinkWarning>> {
    let mut out = Vec::new();
    for (rule, path) in path_rules(rules) {
        let (expanded, resolved) = microprotocol_sandbox::policy::resolve_rule_path(path);
        if resolved == expanded || rule.symlink == "ok" || super::toolbox::is_guarded_for_links(rule) {
            continue;
        }
        if rule.symlink == "critical" {
            return Err(Fatal::Message(format!("error: symlink = \"critical\" rule in {} resolves elsewhere: {} -> {resolved}",
                                              microprotocol_sandbox::policy::where_label(&rule.source), repr_str(path))));
        }
        out.push(SymlinkWarning { op: rule.op.clone(), path: path.into(), source: rule.source.clone() });
    }
    Ok(out)
}

/// rules whose path matches nothing on this machine (a dangling link exists)
fn dead_path_warnings(rules: &[SandboxRule]) -> Fallible<Vec<DeadPathWarning>> {
    let mut out = Vec::new();
    for (rule, path) in path_rules(rules) {
        // a `/**/` pattern matches below any directory: no path of it exists to be missing
        if microprotocol_sandbox::policy::anywhere_tail(path).is_some() {
            continue;
        }
        let (semi, resolved) = microprotocol_sandbox::policy::resolve_rule_path(path);
        let p = Path::new(&semi);
        if p.exists() || p.symlink_metadata().is_ok() || rule.missing == "ok" {
            continue;
        }
        if rule.missing == "critical" {
            return Err(Fatal::Message(format!("error: missing = \"critical\" rule in {} matches nothing: {} (-> {resolved})",
                                              microprotocol_sandbox::policy::where_label(&rule.source), repr_str(path))));
        }
        out.push(DeadPathWarning { path: path.into(), source: rule.source.clone() });
    }
    Ok(out)
}

/// file rules naming an existing directory with no trailing slash --- the
/// classic silent no-op (node-only otherwise)
fn bare_dir_warnings(rules: &[SandboxRule]) -> Vec<BareDirWarning> {
    path_rules(rules)
        .filter(|(r, p)| ["files-read", "files-write", "files-*"].contains(&r.op.as_str()) && !p.ends_with('/'))
        .filter(|(_, p)| Path::new(&microprotocol_sandbox::policy::resolve_rule_path(p).0).is_dir())
        .map(|(r, p)| BareDirWarning { op: r.op.clone(), path: p.into(), source: r.source.clone() })
        .collect()
}

/// a trailing-slash rule whose path resolves to `/`: the toolbox compiles
/// it to the root node alone, never its contents (`*` is any path), so
/// `path = "/"` is almost always a mistake for `*`
fn is_root_rule(path: &str) -> bool {
    path.ends_with('/') && microprotocol_sandbox::policy::resolve_rule_path(path).1 == "/"
}

fn root_node_warnings(rules: &[SandboxRule]) -> Vec<BareDirWarning> {
    path_rules(rules)
        .filter(|(r, p)| ["files-read", "files-write", "files-*"].contains(&r.op.as_str()) && is_root_rule(p))
        .map(|(r, p)| BareDirWarning { op: r.op.clone(), path: p.into(), source: r.source.clone() })
        .collect()
}

fn write_rules(rules: &[SandboxRule]) -> Vec<&SandboxRule> {
    rules.iter().filter(|r| ["files-write", "files-*", "*"].contains(&r.op.as_str())).collect()
}

/// does `rule` govern a write at `target`? op "*" and path "*" cover everywhere;
/// a trailing-slash rule covers its subtree (but `/` only the root node, as
/// the toolbox compiles it); a bare node rule its own path. A rule's `pattern` narrows what it matches in the sandbox,
/// and no more is known here (the kernel reads it as an ERE, over the paths a command will use): so an allow with one is taken
/// to cover all its path (a command may write some file there) and a deny with one covers nothing (it may leave a file open),
/// which errs toward "writable" both ways
fn rule_covers(rule: &SandboxRule, target: &Path) -> bool {
    if rule.pattern.is_some() && rule.action == "deny" {
        return false;
    }
    let path = rule.path.as_deref().unwrap_or("");
    if rule.op == "*" || path == "*" {
        return true;
    }
    let base = PathBuf::from(microprotocol_sandbox::policy::resolve_rule_path(path).1);
    if !path.ends_with('/') || is_root_rule(path) {
        return base == target;
    }
    base == target || target.starts_with(&base) && base != target
}

fn first_write_rule_allows(rules: &[SandboxRule], target: &Path) -> bool {
    write_rules(rules).into_iter().find(|r| rule_covers(r, target)).is_some_and(|r| r.action == "allow")
}

/// the curated-script directories a write grant reaches, with each directory's
/// trust class (the tier's word: `safe`, `unsafe` or `reported`): a
/// model-writable safe-scripts/ or reported-scripts/ is a sandbox escape (its
/// scripts run on the host with no approval); a writable unsafe-scripts/ risks a
/// tampered script spoofing a result, but it still runs sandboxed. Each tier's
/// `.local` sibling is checked too, at both levels.
fn trusted_script_dirs_writable(rules: &[SandboxRule], dotdir: &Path) -> Vec<(PathBuf, String, String)> {
    let mut writable = Vec::new();
    let tiers = [("safe", "safe-scripts"), ("unsafe", "unsafe-scripts"), ("reported", microprotocol_sandbox::scripts::REPORTED_SUBDIR)];
    let subdirs = tiers.iter().flat_map(|(trust, subdir)| [(*trust, subdir.to_string()), (*trust, microprotocol_sandbox::scripts::local_subdir(subdir))]);
    for (trust, subdir) in subdirs {
        let macrospace = (microprotocol_util::microspace_frozen() && !crate::anonymous::active()).then(microprotocol_util::macrospace_level_dir).flatten().map(|d| (d.join(&subdir), "macrospace"));
        for (directory, source) in [(config::config_dir().join(&subdir), "global"), (dotdir.join(&subdir), "microspace")].into_iter().chain(macrospace) {
            let target = microprotocol_util::realpath(&directory);
            let mut candidates = vec![target.join("<new-file>")];
            for rule in write_rules(rules) {
                let Some(path) = rule.path.as_deref() else { continue };
                if rule.action != "allow" || path.ends_with('/') || path == "*" {
                    continue;
                }
                let resolved = PathBuf::from(microprotocol_sandbox::policy::resolve_rule_path(path).1);
                if resolved.starts_with(&target) && resolved != target {
                    candidates.push(resolved);
                }
            }
            if candidates.iter().any(|c| first_write_rule_allows(rules, c)) {
                writable.push((directory, source.to_string(), trust.to_string()));
            }
        }
    }
    writable
}

/// a model-writable `.git/` is a sandbox escape: git runs on the host (the
/// human's own git, the git-* safe scripts) and executes hooks, and
/// `.git/config` can name commands (`core.fsmonitor`, `core.hooksPath`, aliases).
/// only a microspace that is a repo is checked.
fn git_dir_writable(rules: &[SandboxRule], microspace: &Path) -> Option<PathBuf> {
    let git = microspace.join(".git");
    if !git.is_dir() {
        return None;
    }
    let real = microprotocol_util::realpath(&git);
    let probes = [real.join("hooks").join("<new-file>"), real.join("config"), real.join("<new-file>")];
    probes.iter().any(|p| first_write_rule_allows(rules, p)).then_some(git)
}

/// the declared rule that lets a command write at `target`: the first write rule that covers it, when it allows. `rules`
/// is the chain past the head denies, which the check looks beneath
fn writable_by(rules: &[SandboxRule], target: &Path) -> Option<String> {
    let rule = write_rules(rules).into_iter().find(|r| rule_covers(r, target))?;
    (rule.action == "allow").then(|| format!("allow {} {} in {}", rule.op, rule.path.as_deref().unwrap_or("*"), microprotocol_sandbox::policy::where_label(&rule.source)))
}

/// the files of a level's config group: what an OK or a server's definition may sit in
pub fn level_group_files(level: microprotocol_sandbox::mcp_config::McpLevel, dotdir: &Path) -> Vec<PathBuf> {
    use microprotocol_sandbox::mcp_config::McpLevel;
    match level {
        McpLevel::User => vec![config::global_config_file(), config_tiers::global_local_config_file()],
        McpLevel::Macrospace => microprotocol_util::macrospace_config_dir()
            .map(|d| ["microspace.toml", "microspace.local.toml", "config.toml", "config.local.toml"].map(|n| d.join(n)).into())
            .unwrap_or_default(),
        McpLevel::Microspace => vec![dotdir.join("config.toml"), dotdir.join("config.local.toml")],
    }
}

/// each file of the three levels' config groups, and the user's and macrospace's `SYSTEM-PROMPT*.md`, with the declared rule
/// that would let a command write it
fn config_files_writable(rules: &[SandboxRule], dotdir: &Path) -> Vec<(PathBuf, String)> {
    use microprotocol_sandbox::mcp_config::McpLevel;
    let mut files: Vec<PathBuf> = [McpLevel::User, McpLevel::Macrospace, McpLevel::Microspace].into_iter().flat_map(|l| level_group_files(l, dotdir)).collect();
    files.extend(super::toolbox::guarded_files());
    files.sort();
    files.dedup();
    files.into_iter().filter_map(|f| writable_by(rules, &microprotocol_util::realpath(&f)).map(|rule| (f, rule))).collect()
}

/// `file`'s real path, also when it is not there: the nearest folder above it that exists, resolved, with the missing names put back
fn realpath_through_missing(file: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut at = file;
    while std::fs::symlink_metadata(at).is_err() {
        let (Some(name), Some(parent)) = (at.file_name(), at.parent()) else { break };
        missing.push(name.to_owned());
        at = parent;
    }
    let mut real = microprotocol_util::realpath(at);
    real.extend(missing.iter().rev());
    real
}

/// the folders above `file` (all but `/`), as it is written and as it resolves, whether or not it is there yet. With `own_root`
/// (a microspace's root, whose tree a command always works in), the folders at or below it are left out
fn folders_above(file: &Path, own_root: Option<&Path>) -> Vec<PathBuf> {
    let real = realpath_through_missing(file);
    let own: Vec<PathBuf> = own_root.map(|r| vec![r.to_path_buf(), microprotocol_util::realpath(r)]).unwrap_or_default();
    let mut out: Vec<PathBuf> = Vec::new();
    for path in [file, real.as_path()] {
        for dir in path.ancestors().skip(1).take_while(|a| a.parent().is_some()) {
            if !own.iter().any(|r| dir.starts_with(r)) && !out.iter().any(|d| d == dir) {
                out.push(dir.to_path_buf());
            }
        }
    }
    out
}

/// one refusal for each of `files` (the OK and prompt files, `toolbox::guarded_files`, and the files of a level's config group,
/// where an OK or a server's definition may sit), there or not, that has a folder above it, as written or as its link resolves, that
/// a declared rule lets a command write: a command could rename that folder (a checkout the config folder is linked into, say),
/// write the file beneath its new name, and plant a link of its own where the folder was. The head denies guard a file's two
/// literal paths and no more. `rules` is the chain past the head denies. `own_root` is a microspace's root for its own level's
/// files: its tree is the command's to write by design, so only the folders above it count
pub fn guard_ancestor_refusals(rules: &[SandboxRule], files: &[PathBuf], own_root: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    for file in files {
        let found = folders_above(file, own_root).into_iter().find_map(|dir| writable_by(rules, &dir).map(|rule| (dir, rule)));
        if let Some((dir, rule)) = found {
            out.push(format!("error: {} carries an OK or the prompt, but a command could rename a folder above it, {} (the rule {rule}), and \
                              plant a link there; close that rule, or keep the config folder out of every writable folder", file.display(), dir.display()));
        }
    }
    out
}

/// each other microspace of this one's macrospace whose dotdir, or whose folder (where the dotdir could be replaced), a
/// declared rule lets a command write: another microspace's config is its own to hold
fn foreign_dotdirs_writable(rules: &[SandboxRule], dotdir: &Path) -> Vec<(PathBuf, String)> {
    let Some(macrospace) = (microprotocol_util::microspace_frozen() && !crate::anonymous::active()).then(microprotocol_util::macrospace_root).flatten() else {
        return Vec::new();
    };
    let own = microprotocol_util::realpath(dotdir);
    let Ok(entries) = std::fs::read_dir(&macrospace) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let other = entry.path().join(microprotocol_util::dotdir_name());
        if !other.is_dir() || microprotocol_util::realpath(&other) == own {
            continue;
        }
        let real = microprotocol_util::realpath(&other);
        let probes = [(real.join("<new-file>"), other.clone()), (real.clone(), other.clone()), (real.parent().map(Path::to_path_buf).unwrap_or_default(), entry.path())];
        if let Some((folder, rule)) = probes.iter().find_map(|(probe, shown)| writable_by(rules, probe).map(|r| (shown.clone(), r))) {
            out.push((folder, rule));
        }
    }
    out.sort();
    out
}

/// one refusal for each OK'd MCP server of the macrospace's or the microspace's whose defining file (any of its level's
/// group) a declared rule lets a command write: a command could redefine the server and run as it
pub fn writable_server_refusals(toolbox: &Toolbox, mcp: &microprotocol_sandbox::mcp_config::McpLoad, dotdir: &Path) -> Vec<String> {
    writable_servers(toolbox, mcp, dotdir).into_iter().map(|(_, message)| message).collect()
}

/// the same, with each server's name: safe mode leaves these servers out
pub fn writable_servers(toolbox: &Toolbox, mcp: &microprotocol_sandbox::mcp_config::McpLoad, dotdir: &Path) -> Vec<(String, String)> {
    use microprotocol_sandbox::mcp_config::McpLevel;
    let rules = &toolbox.rules[toolbox.head_denies.min(toolbox.rules.len())..];
    let mut out = Vec::new();
    for server in mcp.servers.values() {
        let level = McpLevel::of(&server.defined_in);
        if level == McpLevel::User {
            continue;
        }
        for file in level_group_files(level, dotdir) {
            if let Some(rule) = writable_by(rules, &microprotocol_util::realpath(&file)) {
                out.push((server.name.clone(), format!("error: MCP server {} is OK'd, but a command could rewrite its defining file {} (the rule {rule}); close \
                                  that rule, or take the OK back", server.name, file.display())));
                break;
            }
        }
    }
    out
}

/// the file verbs a rule governs
fn file_verbs(op: &str) -> &'static [&'static str] {
    match op {
        "files-read" => &["files-read"],
        "files-write" => &["files-write"],
        "files-*" | "*" => &["files-read", "files-write"],
        _ => &[],
    }
}

/// a file rule with no path to filter on: `op = "*"`, or `path = "*"`
fn is_file_wildcard(rule: &SandboxRule) -> bool {
    rule.op == "*" || (rule.op.starts_with("files-") && rule.path.as_deref() == Some("*"))
}

/// the file a rule's tier reads
fn tier_file(source: &str, dotdir: &Path) -> PathBuf {
    match source {
        config_tiers::TIER_GLOBAL => config::global_config_file(),
        config_tiers::TIER_GLOBAL_LOCAL => config_tiers::global_local_config_file(),
        config_tiers::TIER_LOCAL => dotdir.join("config.local.toml"),
        config_tiers::TIER_MACROSPACE_MICROSPACE | config_tiers::TIER_MACROSPACE_MICROSPACE_LOCAL => {
            let name = if source == config_tiers::TIER_MACROSPACE_MICROSPACE { "microspace.toml" } else { "microspace.local.toml" };
            microprotocol_util::macrospace_config_dir().unwrap_or_else(|| dotdir.to_path_buf()).join(name)
        }
        _ => dotdir.join("config.toml"),
    }
}

/// each allow wildcard of a higher tier that is the first wildcard of a verb,
/// with the tier 1 denies of that verb after it: from fx-microtoolbox 1.75.0
/// a wildcard decides where it stands, so those denies never apply. A deny
/// wildcard only closes more, and a later wildcard is shadowed by the first
fn shadowing_wildcards(rules: &[SandboxRule], dotdir: &Path) -> Vec<ShadowWarning> {
    let mut decided: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (i, rule) in rules.iter().enumerate() {
        if !is_file_wildcard(rule) {
            continue;
        }
        let fresh: Vec<&str> = file_verbs(&rule.op).iter().copied().filter(|v| !decided.contains(v)).collect();
        decided.extend(&fresh);
        if rule.source == config_tiers::TIER_GLOBAL || rule.action != "allow" || fresh.is_empty() {
            continue;
        }
        let mut shadowed: Vec<String> = Vec::new();
        for deny in &rules[i + 1..] {
            let path = deny.path.as_deref().unwrap_or("*");
            if deny.source == config_tiers::TIER_GLOBAL && deny.action == "deny" && !is_file_wildcard(deny)
                && file_verbs(&deny.op).iter().any(|v| fresh.contains(v)) && !shadowed.iter().any(|s| s == path) {
                shadowed.push(path.to_string());
            }
        }
        if !shadowed.is_empty() {
            out.push(ShadowWarning { rule: format!("{} {} {}", rule.action, rule.op, rule.path.as_deref().unwrap_or("*")),
                                     source: rule.source.clone(), file: tier_file(&rule.source, dotdir), shadowed });
        }
    }
    out
}

pub fn load(toolbox: &Toolbox, dotdir: &Path) -> Fallible<Warnings> {
    // the config's own rules: the head (the built-in rules, the guarded files' denies) is the harness's, so the lints skip it
    let config = &toolbox.rules[toolbox.head_denies.min(toolbox.rules.len())..];
    Ok(Warnings {
        overrides: override_warnings(&toolbox.env)?,
        symlinks: symlink_warnings(config)?,
        dead_paths: dead_path_warnings(config)?,
        bare_dirs: bare_dir_warnings(config),
        root_nodes: root_node_warnings(config),
        trusted_script_writable: trusted_script_dirs_writable(&toolbox.rules, dotdir),
        git_writable: dotdir.parent().and_then(|ms| git_dir_writable(&toolbox.rules, ms)),
        config_writable: config_files_writable(config, dotdir),
        foreign_writable: foreign_dotdirs_writable(config, dotdir),
        shadowing_wildcards: shadowing_wildcards(&toolbox.rules, dotdir),
        unknown_keys: Vec::new(), // the tiers', filled in by config::build
        mcp: Vec::new(),          // likewise
    })
}

#[cfg(test)]
mod tests;
