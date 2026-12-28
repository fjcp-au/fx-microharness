//! The [toolbox] table, frozen: the sandbox rules and the sandbox env, then
//! what only the harness needs --- shell-path, python-path, the TMPDIR
//! requirement and the transfer directory.
//!
//! The rules and the env come from fx-microprotocol's `config_tiers` (the
//! four tiers' chain: rules from the most specific file to the least, env rows
//! in tier order), the one loader every process that reads a microspace's
//! rules shares; its refusals are this session's, as `Fatal::Message`. The
//! rest of [toolbox] is the merged settings', and any tier may set it.
//!
//! The env lists (`env-default`, `env-pass`) come from the same loader: they
//! filter the environment a repo's rows expand against, travel to the toolbox
//! as `--env-lists`, and name what `--check` reports as not passed.

use std::path::{Path, PathBuf};

use microprotocol_sandbox::chrome_config;
use microprotocol_sandbox::config_tiers::{self, Tier};
use microprotocol_util::pyfmt::repr_str;
// the built-in rules of every chain (no write at or under any `*.agent`, the old store, the dotdir and the folders above it)
// are mitp's, so that the macro harness's shells, which build the chain there, carry them too; `load` puts them at the
// head of the chain it builds
pub use microprotocol_sandbox::toolbox_config::{builtin_rules, head_patterns};
use microprotocol_sandbox::toolbox_config::env_merge;
use microprotocol_sandbox::policy::{SandboxEnvEntry, SandboxRule};
use serde_json::{Map, Value};

use crate::config::{self, Fallible, Fatal};
use crate::config::links::Links;

pub use microprotocol_sandbox::toolbox_config::{env_get, SandboxEnv};
pub use microprotocol_sandbox::env_lists::EnvLists;
use microprotocol_sandbox::env_lists;

#[derive(Clone)]
pub struct Toolbox {
    pub rules: Vec<SandboxRule>,
    /// the `[harness] rules` of the chain (network rules only, tier 4 first):
    /// the extras beside the providers' hosts on the cores' proxy listener
    pub harness_rules: Vec<SandboxRule>,
    pub env: SandboxEnv,
    /// `[toolbox] env-default` and `env-pass` of the chain (mitp's `read_env_lists`): which of the parent's variables a
    /// sandboxed child inherits; sent as `--env-lists` to a toolbox that reports `env-lists`
    pub env_lists: EnvLists,
    pub shell: String,
    /// `python-path`: the interpreter for curated `.py` scripts; none when the
    /// key is unset or names a file that is not there (see `python_problem`)
    pub python: Option<String>,
    /// why `python` is none: the whole message (the key, the files it can go
    /// in, how to get a value), said once at startup when a `.py` script is present
    pub python_problem: Option<String>,
    /// where names in the transfer dir resolve: under `transfer_anchor`, never resolved through a link below it
    pub transfer_dir: PathBuf,
    /// the realpath of the root the transfer dir hangs from (the config folder, or the microspace root, which agents can't
    /// write); `transfer_dir` is this and the unresolved rest
    pub transfer_anchor: PathBuf,
    /// the transfer dir is outside the microspace (`MICA_TRANSFER_DIR`): its anchor is its parent, resolved at load, so it is
    /// safe only if agents cannot write that parent (a start-up warning says so)
    pub transfer_outside: bool,
    /// `[toolbox.chrome] enabled`: the `chrome-…` tools are offered only where it is true (off by default);
    /// the typed section is checked per file by mitp's tier loader and merged by `chrome_config::resolve`
    /// (its `allow` and `deny` lists are the toolbox's: miha asks for every call whatever they say)
    pub chrome_enabled: bool,
    /// the rules and env rows left out for naming a root with no value here
    /// (`$(macrospace)` outside a macrospace), and a write allow or `unix-sockets` rule of any tier left out
    /// because its path is a planted symlink (`drop_planted_rules`), and what mitp's `sandbox_session` warns of (a repo's
    /// ignored `env-default` or `env-pass` pattern, a row quoting a variable the lists drop): startup warnings, and
    /// `--check`'s degradations (exit 2)
    pub undefined: Vec<String>,
    /// what the start says without calling it a problem: each name a repo's file adds to `env-pass` (`repo_pass_notes`);
    /// startup notes, and plain lines in `--check`, which leave its exit code alone
    pub notes: Vec<String>,
    /// the links the user declared (`[toolbox.links]`) and the suite's own: the only links the suite's code follows
    pub links: Links,
    /// the shipped denies of secrets: no prompt file is read from one, whatever is declared
    pub secrets: ShippedSecrets,
    /// the table line for each undeclared link met at load (a rule's path, a file the start needs): `--check` lists them
    pub undeclared: Vec<String>,
    /// the write denies at the head of `rules` (the built-in rules, then `head_write_denies`), ahead of every config rule: the writable checks look past them
    pub head_denies: usize,
    /// what stops the start (`secret_refusals`): kept as data so `--check` can list it without refusing
    pub refusals: Vec<String>,
    /// `web-reads`: what a sandboxed request to a host no network rule names does (`block` when unset)
    pub web_reads: WebReads,
}

/// `[toolbox] web-reads`: what the session proxy does with a request to a host that no network rule names
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WebReads {
    /// refused, as before the setting
    #[default]
    Block,
    /// let through within the proxy's caps, and recorded as a `sandbox` `reported` entry
    Report,
    /// as `Report`, and the entry carries `notify`, so the macro harness pushes it to the phones
    Notify,
}

impl WebReads {
    /// the value as the config writes it
    pub fn as_str(self) -> &'static str {
        match self {
            WebReads::Block => "block",
            WebReads::Report => "report",
            WebReads::Notify => "notify",
        }
    }
}

/// `[toolbox] web-reads`: `block` when unset; any other value than the three refuses the start
pub fn parse_web_reads(raw: Option<&Value>) -> Fallible<WebReads> {
    match raw {
        None => Ok(WebReads::Block),
        Some(Value::String(s)) if s == "block" => Ok(WebReads::Block),
        Some(Value::String(s)) if s == "report" => Ok(WebReads::Report),
        Some(Value::String(s)) if s == "notify" => Ok(WebReads::Notify),
        Some(other) => err(format!("error: [toolbox] web-reads in {} must be \"block\", \"report\" or \"notify\" (got {})",
                                   config::tiers::file_of(&["toolbox", "web-reads"]), microprotocol_util::pyfmt::py_str(other))),
    }
}

/// The shipped (tier 1) denies of secrets: a declared link is never followed into one for the prompt, and leads into one only
/// with the entry's `secret = "ok"`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShippedSecrets {
    /// the literal ones (`~/.ssh/`, `$(user-config)/secrets/` and the like: a path written from `~/` or a `$(...)` root, never a
    /// catch-all above the home folder), as real paths with whether each is a folder
    pub paths: Vec<(PathBuf, bool)>,
    /// the tails of the shipped `/**/` denies (`.microspace/secrets/`): a folder of that name anywhere is a secret too
    pub tails: Vec<String>,
}

/// the lower-cased names of a path, to compare as the file system does (the sandbox's denies are case-insensitive)
fn folded(path: &Path) -> Vec<String> {
    path.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect()
}

/// `path` is `base` or lies under it, ignoring case
fn under_fold(path: &Path, base: &Path) -> bool {
    folded(path).starts_with(&folded(base))
}

/// the part of `path` up to the end of the first place it holds `tail` (a relative path of plain names, as a `/**/` deny
/// writes it), ignoring case: the secret folder it is, or lies under
fn anywhere_part(path: &Path, tail: &str) -> Option<PathBuf> {
    let names = folded(path);
    let want: Vec<String> = tail.trim_end_matches('/').split('/').map(str::to_lowercase).collect();
    let at = names.windows(want.len()).position(|w| w == want.as_slice())?;
    Some(path.components().take(at + want.len()).collect())
}

/// does a `/**/` rule's `tail` name something in `path`, as the sandbox reads it: a folder tail (a trailing `/`) is a run of names
/// anywhere in the path, a file tail the path's last names; case is ignored
pub fn anywhere_hit(path: &Path, tail: &str) -> bool {
    if tail.ends_with('/') {
        return anywhere_part(path, tail).is_some();
    }
    let (names, want) = (folded(path), tail.split('/').map(str::to_lowercase).collect::<Vec<_>>());
    names.ends_with(&want)
}

impl ShippedSecrets {
    /// the shipped secret that `real` is, or lies under: a prompt file's link is never followed into one, whatever the user
    /// declared or accepted (`secret = "ok"` admits tool reads, never a read into the prompt)
    pub fn secret_at(&self, real: &Path) -> Option<PathBuf> {
        let literal = self.paths.iter().find(|(s, folder)| if *folder { under_fold(real, s) } else { folded(real) == folded(s) });
        literal.map(|(s, _)| s.clone()).or_else(|| self.tails.iter().find_map(|t| anywhere_part(real, t)))
    }
}

/// The files that carry an OK or the prompt, which no command may write whatever a config rule says: in the user's and the
/// macrospace's config folder, `microspace.local.toml` and `SYSTEM-PROMPT.md` and `.local.md`. A deny of each, as written
/// and (when a link) at its target, for writes, placed at the head of the chain
pub fn guarded_files() -> Vec<PathBuf> {
    let mut dirs = vec![config::config_dir()];
    dirs.extend(microprotocol_util::macrospace_config_dir());
    dirs.iter().flat_map(|d| ["microspace.local.toml", "SYSTEM-PROMPT.md", "SYSTEM-PROMPT.local.md"].map(|n| d.join(n))).collect()
}

fn head_write_denies() -> Vec<SandboxRule> {
    let mut out: Vec<SandboxRule> = Vec::new();
    for file in guarded_files() {
        let real = microprotocol_util::realpath(&file);
        let mut paths = vec![file.to_string_lossy().into_owned()];
        if real != file {
            paths.push(real.to_string_lossy().into_owned());
        }
        for path in paths {
            let mut rule = SandboxRule::new("deny", "files-write").with_path(&path).with_resolved(&real.to_string_lossy());
            rule.missing = "ok".into();
            if !out.contains(&rule) {
                out.push(rule);
            }
        }
    }
    out
}

/// Is `rule` one of the shipped `/**/` denies (`/**/.microspace/secrets/`, `/**/.macrospace/secrets/`): a tier 1 deny of a path
/// that names a folder anywhere
fn is_anywhere_deny(rule: &SandboxRule) -> bool {
    rule.action == "deny" && rule.source == config_tiers::TIER_GLOBAL
        && rule.path.as_deref().is_some_and(|p| microprotocol_sandbox::policy::anywhere_tail(p).is_some())
}

/// The rules that come first after the write denies, so that no other allow can beat a `/**/` secrets deny, whatever is on disk:
/// the user's own (tier 2) allows that carry `secret = "ok"` and whose path is at or under a `/**/` tail, each with the denies
/// that stood ahead of it at or under its path (in their order), then the shipped `/**/` denies. Taken out of `rules`, where they
/// stood.
/// - An OK at a shipped literal secret (`~/.ssh/`) is not hoisted: that deny is tier 1, the chain's last, so the OK beats it
///   where it stands
/// - An OK with a deny ahead of it above its path, or of a path unknown, or with a `pattern` not under it, is not hoisted:
///   hoisting that deny would change paths that are not secrets, and the deny already decides the OK's paths (and if the OK
///   then cannot reach its secret, `secret_refusals` says so: it fails closed)
/// - A deny ahead of it at a path apart from the OK's (neither under the other) has no say, and stays where it is
/// - Every other allow keeps its place behind the denies, so a folder allow that merely holds a `secrets/` folder never reaches
///   it, at any depth and in any case of the dot folder's name (the sandbox matches the denies without regard to case)
fn secrets_ahead(rules: &mut Vec<SandboxRule>, tails: &[String]) -> Vec<SandboxRule> {
    let real = |r: &SandboxRule| r.resolved.as_deref().filter(|p| !p.starts_with("/**/")).map(PathBuf::from);
    let mut hoist = vec![false; rules.len()];
    for (i, ok) in rules.iter().enumerate() {
        let under_a_tail = real(ok).is_some_and(|p| tails.iter().any(|t| anywhere_part(&p, t).is_some()));
        if !(ok.secret && ok.source == config_tiers::TIER_GLOBAL_LOCAL && (is_a_read_allow(ok) || is_a_write_allow(ok)) && under_a_tail) {
            continue;
        }
        let at = real(ok).expect("an OK under a tail has a path");
        let overlaps = |d: &SandboxRule| {
            d.pattern.is_some() || real(d).is_none_or(|p| under_fold(&p, &at) || under_fold(&at, &p))
        };
        let denies: Vec<usize> = (0..i)
            .filter(|&j| rules[j].action == "deny" && !is_anywhere_deny(&rules[j]) && ops_overlap(&rules[j].op, &ok.op) && overlaps(&rules[j]))
            .collect();
        // a deny whose path is unknown, or above the OK's, keeps the OK where it is
        if denies.iter().any(|&j| real(&rules[j]).is_none_or(|d| !under_fold(&d, &at))) {
            continue;
        }
        hoist[i] = true;
        denies.into_iter().for_each(|j| hoist[j] = true);
    }
    let (mut ahead, mut rest) = (Vec::new(), Vec::new());
    for (rule, up) in std::mem::take(rules).into_iter().zip(hoist) {
        if up { ahead.push(rule) } else { rest.push(rule) }
    }
    let (denies, rest): (Vec<_>, Vec<_>) = rest.into_iter().partition(is_anywhere_deny);
    *rules = rest;
    ahead.into_iter().chain(denies).collect()
}

/// do rules of ops `a` and `b` decide some of the same operations
fn ops_overlap(a: &str, b: &str) -> bool {
    let files = |o: &str| o.starts_with("files-");
    a == b || a == "*" || b == "*" || (a == "files-*" && files(b)) || (b == "files-*" && files(a))
}

/// One refusal for each allow that reaches a shipped secret (`~/.ssh/` and the like: the allow is, holds or lies under it) with no
/// deny of it ahead of the allow in the chain, unless the allow is the user's own (tier 2) and carries `secret = "ok"`. The
/// refusal names the file and the line to add. The shipped tier's own allows are the chain's last and never reach one. The
/// `/**/` secrets denies need no refusal: `secrets_ahead` puts them ahead of every allow but the user's `secret = "ok"` ones
/// at a secret.
/// `rules` is the chain as `load` has it (the most specific first), `tiers` give the files' paths
pub fn secret_refusals(rules: &[SandboxRule], tiers: &[Tier], secrets: &[(PathBuf, bool)]) -> Vec<String> {
    let mine = config_tiers::global_local_config_file();
    let mut out = Vec::new();
    for (i, rule) in rules.iter().enumerate() {
        if !(is_a_read_allow(rule) || is_a_write_allow(rule)) || rule.source == config_tiers::TIER_GLOBAL {
            continue;
        }
        let Some(real) = rule.resolved.as_deref().map(Path::new) else { continue };
        let folder = rule.path.as_deref().is_some_and(|p| p.ends_with('/'));
        let shadowed = |part: &Path| rules[..i].iter().any(|d| {
            d.action == "deny" && matches!(d.op.as_str(), "files-read" | "files-*" | "*")
                && d.resolved.as_deref().is_some_and(|dr| !dr.starts_with("/**/") && part.starts_with(dr))
        });
        let mut reached: Vec<PathBuf> = Vec::new();
        for (secret, sf) in secrets {
            let part = if real == secret || (*sf && real.starts_with(secret)) {
                real.to_path_buf()
            } else if folder && secret.starts_with(real) {
                secret.clone()
            } else {
                continue;
            };
            if !shadowed(&part) && !reached.contains(&part) {
                reached.push(part);
            }
        }
        if reached.is_empty() || (rule.source == config_tiers::TIER_GLOBAL_LOCAL && rule.secret) {
            continue;
        }
        let file = tiers.iter().find(|t| t.source == rule.source).map_or_else(|| rule.source.clone(), |t| t.path.display().to_string());
        let shown: Vec<String> = reached.iter().map(|p| p.display().to_string()).collect();
        let line = format!("{} {} {}", rule.action, rule.op, rule.path.as_deref().unwrap_or(""));
        let fix = if rule.source == config_tiers::TIER_GLOBAL_LOCAL {
            format!("if you mean it, add secret = \"ok\" to that rule in {file}")
        } else {
            format!("only your own allow in {} may reach a secret: remove it from {file}, or write it there with secret = \"ok\"", mine.display())
        };
        out.push(format!("error: the allow `{line}` in {file} reaches {}, a secrets folder (a rule that comes first allows it); {fix}", shown.join(", ")));
    }
    out
}

const SHELL_METACHARACTERS: &str = " \t\n|&;<>()$`\\\"'*?[]{}#~%";

fn err<T>(m: String) -> Fallible<T> {
    Err(Fatal::Message(m))
}

/// the shell run-shell spawns for every command: mandatory, parsed through the
/// path grammar, absolute, metacharacter-free, an existing executable file.
pub fn parse_shell_config(raw: Option<&Value>) -> Fallible<String> {
    match raw {
        None => err(format!("error: [toolbox] shell-path is required --- the shell run-shell spawns, e.g. shell-path = \
                             \"/bin/zsh\" in {}", config_tiers::global_local_config_file().display())),
        Some(raw) => executable_path("shell-path", raw, "/bin/zsh"),
    }
}

/// the interpreter for curated `.py` scripts: mandatory, an explicit
/// executable (no PATH search: unset or empty refuses the start, with the ways
/// out), the same checks as shell-path, and never inside the microspace --- a
/// model-writable interpreter would run safe scripts unsandboxed, whichever
/// tier names it. Symlinks are followed, so the toolbox's sandbox plumbing
/// names the interpreter's real home.
pub fn parse_python_config(raw: Option<&Value>) -> Fallible<String> {
    let Some(raw) = raw else {
        return err(format!("error: [toolbox] python-path is not set --- it must name an explicit Python executable \
                            (there is no search of PATH){}", missing_hint("python-path")));
    };
    let path = executable_path("python-path", raw, "${HOME}/.local/share/uv/python/cpython-3.14.7-macos-aarch64-none/bin/python3.14")?;
    let real = std::fs::canonicalize(&path).unwrap_or_else(|_| PathBuf::from(&path));
    if real.starts_with(microprotocol_util::microspace_root()) {
        return err(format!("error: [toolbox] python-path in {} is inside the microspace: {} --- the interpreter must \
                            live outside the model-writable tree", config::tiers::file_of(&["toolbox", "python-path"]),
                           real.display()));
    }
    Ok(real.to_string_lossy().into_owned())
}

/// a configured executable: a string, through the path grammar, absolute,
/// metacharacter-free, an existing executable file
fn executable_path(key: &str, raw: &Value, example: &str) -> Fallible<String> {
    let where_ = config::tiers::file_of(&["toolbox", key]);
    match raw {
        Value::String(s) if s.is_empty() => err(format!("error: [toolbox] {key} in {where_} is empty --- \
                                                         expected an absolute path, e.g. '{example}'{}", missing_hint(key))),
        Value::String(raw) => {
            let path = microprotocol_sandbox::policy::expand_placeholders(raw, &config::environ())
                .map_err(|e| Fatal::Message(format!("error: [toolbox] {key} in {where_}: {e}")))?;
            if !path.starts_with('/') {
                return err(format!("error: [toolbox] {key} in {where_} must be an absolute path (got {})", repr_str(&path)));
            }
            if path.chars().any(|c| SHELL_METACHARACTERS.contains(c)) {
                return err(format!("error: [toolbox] {key} in {where_} must be a plain executable path (got {}) --- \
                                    it is exec'd directly, so metacharacters have no meaning here", repr_str(&path)));
            }
            let binary = Path::new(&path);
            if !binary.exists() {
                return err(format!("error: [toolbox] {key} in {where_} does not exist: {path}{}", missing_hint(key)));
            }
            if !(binary.is_file() && executable(binary)) {
                return err(format!("error: [toolbox] {key} in {where_} is not an executable file: {path}"));
            }
            Ok(path)
        }
        _ => err(format!("error: [toolbox] {key} in {where_} must be a string")),
    }
}

/// a python-path that names no interpreter: unset, empty, or an absolute path with nothing there
fn python_absent(raw: Option<&Value>) -> bool {
    match raw {
        None => true,
        Some(Value::String(s)) if s.is_empty() => true,
        Some(Value::String(s)) => microprotocol_sandbox::policy::expand_placeholders(s, &config::environ())
            .is_ok_and(|p| p.starts_with('/') && !Path::new(&p).exists()),
        Some(_) => false,
    }
}

/// what to do about a configured executable that isn't there: for the python,
/// the usual fixes
fn missing_hint(key: &str) -> String {
    if key != "python-path" {
        return String::new();
    }
    format!("\n  curated .py scripts cannot run without it (the built-in tools are unaffected); set python-path to a \
             Python that exists, in {} or in the microspace's config.local.toml, under [toolbox]; \
             `uv python find --managed-python` prints one",
            config_tiers::global_local_config_file().display())
}

pub fn executable(path: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else { return false };
    // SAFETY: access(2) on a NUL-terminated path
    unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 }
}

/// `settings` is the tiers' merged settings (its [toolbox] without the rules
/// and env), `tiers` the tiers themselves, for the chain. An anonymous
/// session (tiers 1 and 2 alone) whose rows set no TMPDIR gets `$(microspace-config)/tmp/`.
/// a python-path that is unset or not there leaves `python` none, with the reason in `python_problem`
pub fn load(settings: &Map<String, Value>, tiers: &[Tier], dotdir: &Path, anonymous: bool) -> Fallible<Toolbox> {
    let table = match settings.get("toolbox") {
        Some(Value::Object(m)) => m.clone(),
        // (a [toolbox] that is not a table is the tier loader's refusal)
        _ => Map::new(),
    };
    // a repo's rows expand against the filtered environment (mitp): a variable the lists drop expands to nothing, with a warning
    let mut outside = microprotocol_sandbox::toolbox_config::environ();
    let (rules, mut env, env_lists, mut undefined) = config_tiers::sandbox_session(tiers, &mut outside)?;
    let mut rules = microprotocol_sandbox::toolbox_config::resolve_rules(rules)?;
    let notes = repo_pass_notes(tiers);
    if anonymous {
        keep_the_folder_unwritten(&mut rules, &mut env, &shipped_folder_writes(tiers));
    }
    let (links, ignored) = super::links::load(tiers);
    undefined.extend(ignored);
    undefined.extend(retire_symlink_ok(&mut rules));
    let (said, dropped, mut undeclared) = drop_planted_rules(&mut rules, &placeholder_roots(), &links);
    undefined.extend(said);
    undefined.extend(super::links::write_check(&links, &rules));
    undefined.extend(super::links::install_write_check(&microprotocol_util::home_dir(), &rules));
    let secrets = ShippedSecrets {
        paths: shipped_secrets(tiers),
        tails: rules.iter().filter(|r| is_anywhere_deny(r))
            .filter_map(|r| microprotocol_sandbox::policy::anywhere_tail(r.path.as_deref()?).map(str::to_string)).collect(),
    };
    let mut refusals = secret_refusals(&rules, tiers, &secrets.paths);
    refusals.extend(link_secret_refusals(&links, &secrets));
    refusals.extend(start_link_refusals(&links, &rules, &mut undeclared, &mut undefined));
    // a TMPDIR that points through a planted link goes with the write rule of that directory
    let tmpdir_before = env_get(&env, "TMPDIR").is_some();
    // (so does a UV_CACHE_DIR, which the shipped file also keeps in `$/tmp/`)
    let under = |value: &str, dir: &str| {
        let (value, dir) = (value.trim_end_matches('/'), dir.trim_end_matches('/'));
        value == dir || value.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
    };
    env.retain(|(key, entry)| !(matches!(key.as_str(), "TMPDIR" | "UV_CACHE_DIR") && dropped.iter().any(|d| under(&entry.value, d))));
    let tmpdir_dropped = tmpdir_before && env_get(&env, "TMPDIR").is_none();
    // write-file and edit-file stage every write in TMPDIR, and the seatbelt
    // denies the system temp dirs: the row is required, not a nicety
    if env_get(&env, "TMPDIR").is_none_or(|e| e.value.is_empty()) {
        if !anonymous && !tmpdir_dropped {
            return err(format!("error: [toolbox.env] must set TMPDIR to a directory the sandbox can write --- write-file and \
                                edit-file stage every write there; add TMPDIR = {{ path = \"$/tmp/\", override = \"ok\" }} \
                                to {} or {}", config_tiers::global_local_config_file().display(),
                               dotdir.join("config.toml").display()));
        }
        // an anonymous session has no microspace tier to set it in: its own dotdir. So does a session whose `tmp/` was
        // a planted link, though that dir is no more writable than a named microspace's config folder: it fails closed
        let tmp = dotdir.join("tmp");
        if tmpdir_dropped {
            undefined.push(format!("TMPDIR was a directory a planted link stands in for, so it is {} for now, which the tools of a named \
                                    microspace cannot write: write-file and edit-file fail until the link is removed and the real \
                                    directory put back", tmp.display()));
        }
        let source = if anonymous { "anonymous" } else { "fallback" };
        env_merge(&mut env, vec![("TMPDIR".into(), SandboxEnvEntry { value: tmp.to_string_lossy().into_owned(),
            override_policy: "ok".into(), kind: "path".into(), source: source.into() })]);
    }
    // the built-in rules first, then the guarded files' denies: no hoisted OK stands ahead of either
    let head: Vec<SandboxRule> = builtin_rules(dotdir).into_iter().chain(head_write_denies()).collect();
    let head_denies = head.len();
    let ahead = secrets_ahead(&mut rules, &secrets.tails);
    rules.splice(0..0, head.into_iter().chain(ahead));
    refusals.extend(guard_refusals(&rules[head_denies..], dotdir));
    let chrome_enabled = chrome_config::resolve(tiers)?.enabled;
    let mut toolbox = finish(env, rules, &table, dotdir, chrome_enabled)?;
    toolbox.env_lists = env_lists;
    toolbox.head_denies = head_denies;
    toolbox.refusals = refusals;
    toolbox.undefined = undefined;
    toolbox.notes = notes;
    toolbox.links = links;
    toolbox.secrets = secrets;
    // a link a rule names and a start needs is listed once
    let mut seen = std::collections::HashSet::new();
    undeclared.retain(|line| seen.insert(line.clone()));
    toolbox.undeclared = undeclared;
    toolbox.harness_rules = config_tiers::harness_tiers(tiers)?;
    Ok(toolbox)
}

/// the refusals of the ancestor guard (`warnings::guard_ancestor_refusals`) for every file that may hold an OK or the prompt: the
/// guarded files, and the config group of each level (the microspace's own judged from above its root). `rules` is the chain past
/// the head denies
fn guard_refusals(rules: &[SandboxRule], dotdir: &Path) -> Vec<String> {
    use microprotocol_sandbox::mcp_config::McpLevel;
    let mut outside = guarded_files();
    outside.extend([McpLevel::User, McpLevel::Macrospace].into_iter().flat_map(|l| super::warnings::level_group_files(l, dotdir)));
    outside.sort();
    outside.dedup();
    let mut out = super::warnings::guard_ancestor_refusals(rules, &outside, None);
    out.extend(super::warnings::guard_ancestor_refusals(rules, &super::warnings::level_group_files(McpLevel::Microspace, dotdir), dotdir.parent()));
    out
}

/// The shipped (tier 1) denies of secrets that a link must not be followed into unawares: each deny of reading whose path is
/// written from `~/` or a `$(...)` root (`~/.ssh/`, `$(user-config)/secrets/`), as a real path with whether it is a folder. The
/// catch-alls written as absolute paths (`/Users/`, `/Volumes/`) are not secrets, and nothing at or above the home folder is
fn shipped_secrets(tiers: &[Tier]) -> Vec<(PathBuf, bool)> {
    let env = microprotocol_sandbox::toolbox_config::environ();
    let expand = |raw: &str| microprotocol_sandbox::policy::expand_placeholders(raw, &env).ok();
    let home = expand("~/").map(|h| microprotocol_util::realpath(Path::new(&h)));
    let rules = tiers.iter().filter(|t| t.source == config_tiers::TIER_GLOBAL)
        .filter_map(|t| t.table.get("toolbox")?.get("rules")?.as_array())
        .flatten();
    rules.filter_map(|rule| {
        let text = |key: &str| rule.get(key).and_then(Value::as_str);
        let (Some("deny"), Some("files-read" | "files-*"), Some(raw)) = (text("action"), text("op"), text("path")) else { return None };
        if !(raw.starts_with("~/") || raw.starts_with("$(")) {
            return None;
        }
        let real = microprotocol_util::realpath(Path::new(&expand(raw)?));
        (real.parent().is_some() && home.as_ref().is_none_or(|h| !h.starts_with(&real))).then(|| (real, raw.ends_with('/')))
    }).collect()
}

fn is_a_write_allow(rule: &SandboxRule) -> bool {
    rule.action == "allow" && matches!(rule.op.as_str(), "files-write" | "files-*")
}

fn is_a_read_allow(rule: &SandboxRule) -> bool {
    rule.action == "allow" && matches!(rule.op.as_str(), "files-read" | "files-*")
}

/// A rule that `drop_planted_rules` judges when its `symlink` is the default `warn`: a write allow or a `unix-sockets` rule.
/// One that is still in the chain passed that judgement (any link in its path is none a command could plant), so the
/// startup's own symlink warning, which sees every link in a path, has nothing to add for it
pub(crate) fn is_guarded_for_links(rule: &SandboxRule) -> bool {
    rule.symlink == "warn" && (rule.op == "unix-sockets" || is_a_write_allow(rule))
}

/// A read allow that `drop_planted_rules` judges for a link at its path (one with the default `warn`): it is kept only when
/// that link is declared in `[toolbox.links]`. One that is kept still draws the startup's symlink warning for a link above its
/// root, as it always did
fn is_judged_as_a_read(rule: &SandboxRule) -> bool {
    is_a_read_allow(rule) && !is_a_write_allow(rule) && rule.symlink == "warn"
}

/// `symlink = "ok"` on a rule is retired: each one is said, with the `[toolbox.links]` entry to add when its path is a link,
/// and judged as the default `warn` from here on
fn retire_symlink_ok(rules: &mut [SandboxRule]) -> Vec<String> {
    let mut said = Vec::new();
    for rule in rules.iter_mut().filter(|r| r.symlink == "ok") {
        let label = crate::config::tiers::tier_label(&rule.source).unwrap_or("shipped");
        let path = rule.path.clone().unwrap_or_default();
        let fix = match super::links::entry_for(Path::new(path.trim_end_matches('/'))) {
            Some(line) => format!("declare the link instead: {}", super::links::declare_hint(&line)),
            None => "remove it".to_string(),
        };
        said.push(format!("symlink = \"ok\" on the {label} rule for {path} is retired and has no effect; {fix}"));
        rule.symlink = "warn".into();
    }
    said
}

/// a declared link whose target is, lies under or (a folder) holds a shipped secret refuses the start, unless its entry says
/// `secret = "ok"`
fn link_secret_refusals(links: &Links, secrets: &ShippedSecrets) -> Vec<String> {
    let mine = config_tiers::global_local_config_file();
    links.entries.iter().filter(|l| !l.own && !l.secret).filter_map(|l| {
        // a path-only entry is judged by where the link leads now (the fence keeps it there)
        let real = microprotocol_util::realpath(l.target.as_deref().unwrap_or(&l.path));
        let held = || secrets.paths.iter().find(|(s, _)| (l.folder || real.is_dir()) && s.starts_with(&real)).map(|(s, _)| s.clone());
        let secret = secrets.secret_at(&real).or_else(held)?;
        Some(format!("error: the declared link {} leads to {}, which reaches {}, a secrets folder the shipped rules deny; if you mean it, \
                      add secret = \"ok\" to its entry under [toolbox.links] in {}", l.path.display(), real.display(), secret.display(), mine.display()))
    }).collect()
}

/// the files a start needs, each refusing the start when it is an undeclared link (leaving it out would start an agent with no
/// rules, skills or scripts): the user config's `AGENTS.md`, `rules/`, `skills/`, `roles/` and script folders, and the macrospace's
/// `config.toml` and `AGENTS.md`. Each one's table line goes in `undeclared` (`hint_for` picks its form by `rules`).
/// One a path-only entry declares, which no fenced set names yet, is refused as a link with a notice in `notices`: the
/// start goes on (the links design, "Without FXMacroscope")
fn start_link_refusals(links: &Links, rules: &[SandboxRule], undeclared: &mut Vec<String>, notices: &mut Vec<String>) -> Vec<String> {
    let user = config::config_dir();
    let mut needed: Vec<PathBuf> = ["AGENTS.md", "rules", "skills", "roles", "safe-scripts", "unsafe-scripts", "reported-scripts"]
        .iter().map(|n| user.join(n)).collect();
    if let Some(macro_config) = microprotocol_util::macrospace_config_dir() {
        needed.extend([macro_config.join("config.toml"), macro_config.join("AGENTS.md")]);
    }
    let mut out = Vec::new();
    for path in needed {
        if links.declares(&path) {
            continue;
        }
        let Some(line) = super::links::hint_for(&path, rules) else { continue };
        let target = std::fs::read_link(&path).map(|t| t.display().to_string()).unwrap_or_default();
        // a path-only entry for it that no fenced set names: the link is refused, the start is not
        if let Some(entry) = links.path_only().find(|l| l.path == path) {
            notices.push(format!("{} is a link to {target}, declared by its path alone, and no fenced set names it yet, so it is not \
                followed and this agent starts without it; to follow it now, use the target form in {}: {}", path.display(),
                config_tiers::global_local_config_file().display(), super::links::target_line(&entry.path, entry.folder)));
            continue;
        }
        out.push(format!("error: {} is a link to {target}, which is not declared, and a start needs it; {}", path.display(),
                         super::links::declare_hint(&line)));
        undeclared.push(line);
    }
    out
}

/// The shipped (tier 1) write allows the shipped file writes as `$/...` (the folder's `docs/`, `README.md`, `tmp/`,
/// `.gitignore`, `worktrees/`) or `$(macrospace-config)/...` (the macrospace's instruction and memory files), by their expanded paths
fn shipped_folder_writes(tiers: &[Tier]) -> Vec<String> {
    let env = microprotocol_sandbox::toolbox_config::environ();
    let rules = tiers.iter().filter(|t| t.source == config_tiers::TIER_GLOBAL)
        .filter_map(|t| t.table.get("toolbox")?.get("rules")?.as_array())
        .flatten();
    rules.filter_map(|rule| {
        let text = |key: &str| rule.get(key).and_then(Value::as_str);
        let (Some("allow"), Some("files-write" | "files-*"), Some(raw)) = (text("action"), text("op"), text("path")) else { return None };
        (raw.starts_with("$/") || raw.starts_with("$(macrospace-config)/"))
            .then(|| microprotocol_sandbox::policy::expand_placeholders(raw, &env).ok()).flatten()
    }).collect()
}

/// An anonymous session's folder is a plain one of the user's, and nothing is written into it, nor into the macrospace
/// around it: leave out the shipped (tier 1) rules written as `$/...` that open a path to writes (`docs/`, `README.md`,
/// `tmp/`, `.gitignore`, `worktrees/`: a microspace's own defaults) and as `$(macrospace-config)/...` (the instruction and memory
/// files), and the shipped `TMPDIR` and `UV_CACHE_DIR`, so the session's own fallback (`$(microspace-config)/tmp/`)
/// stands. They are found by what the shipped file wrote, not by where they expand to: a session opened at `~` or
/// above it keeps the allows for `$(user-config)/` and its state dir. A rule or a `TMPDIR` of the user's own (tier 2) stays
fn keep_the_folder_unwritten(rules: &mut Vec<SandboxRule>, env: &mut SandboxEnv, shipped_folder: &[String]) {
    env.retain(|(key, entry)| !(matches!(key.as_str(), "TMPDIR" | "UV_CACHE_DIR") && entry.source == config_tiers::TIER_GLOBAL));
    rules.retain(|rule| {
        !(rule.source == config_tiers::TIER_GLOBAL && is_a_write_allow(rule)
          && rule.path.as_deref().is_some_and(|p| shipped_folder.iter().any(|f| f == p)))
    });
}

/// The roots a rule's path can be written from (`$/`, `$(microspace-config)/`, `~/`, `$(user-config)/` and the like), as
/// they expand here, without a trailing `/`; one with no value here (`$(macrospace)/` outside a macrospace) is left out
fn placeholder_roots() -> Vec<String> {
    let env = microprotocol_sandbox::toolbox_config::environ();
    ["$/", "$(microspace-config)/", "~/", "$(user-config)/", "$(user-state)/", "$(user-cache)/", "$(macrospace)/", "$(macrospace-config)/",
     "$(microagent-config)/"]
        .iter().filter_map(|root| microprotocol_sandbox::policy::expand_placeholders(root, &env).ok())
        .map(|root| root.trim_end_matches('/').to_string()).filter(|root| !root.is_empty()).collect()
}

/// The root a path is written from (the longest of `roots` it is or lies under) and what follows it, `/`-trimmed
fn anchored<'a>(trimmed: &'a str, roots: &'a [String]) -> Option<(&'a str, &'a str)> {
    roots.iter().filter_map(|r| trimmed.strip_prefix(r.as_str()).filter(|rest| rest.is_empty() || rest.starts_with('/')).map(|rest| (r.as_str(), rest.trim_start_matches('/'))))
        .max_by_key(|(r, _)| r.len())
}

/// Where a path stands once the links above its root are followed: the real path of its root, then the rest as written
fn real_place(root: &str, rest: &str) -> PathBuf {
    let real = microprotocol_util::realpath(Path::new(root));
    if rest.is_empty() { real } else { real.join(rest) }
}

/// Leave out each write allow and `unix-sockets` rule, of any tier, with a symlink at its path, or at a directory above
/// it that a write allow of any tier covers, anywhere below the root it is written from (`roots`: the longest one it
/// starts with); a link above the root (`/var` -> `/private/var`), or at a directory no rule lets a command write
/// (`~/Development` on a volume of its own), is none of a sandboxed command's doing. So `$/docs/sub/` goes when `docs` is
/// replaced by a link, since `$/docs/` lets a command do that, though `sub` is a real name in the link's target. A path
/// under no root (`/var/folders/.../T/`) is walked from `/` the same way, so `/var` -> `/private/var` above it counts for nothing, and a link at `T` itself, or below it, does. One warning each. A sandboxed command can write in `$/` and in the
/// config folder's `AGENTS.md`, `rules/` and the like, so it could `mv tmp tmp.x; ln -s ~ tmp`: at the next start the
/// rule for `$/tmp/` would resolve to the home folder and open it (every Unix socket there, Docker's among them, for
/// the sockets rule). A file is no different from a directory. `symlink = "critical"` is no cure: it compares the whole
/// path, so a link anywhere above the microspace (`/var` -> `/private/var`) would stop every start. A rule with a stricter
/// policy of its own is kept (only the default `warn` is guarded). A link at the path itself that leads to exactly the real
/// path of a write allow of the user's own tier (`microspace.local.toml`, which no sandboxed command can write) that stands
/// as written is a link made on purpose, and the rule is kept (it is the user's declaration that grants the write); a link
/// above the path is never so kept. A read allow with a link at its path is kept only when that link is declared in
/// `[toolbox.links]` (`links`). A TMPDIR through a dropped directory goes too (the caller). Returns the warnings, the paths
/// dropped, and the table line of each undeclared link at a read allow's path
fn drop_planted_rules(rules: &mut Vec<SandboxRule>, roots: &[String], links: &Links) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut undeclared = Vec::new();
    let (mut said, mut dropped) = (Vec::new(), Vec::new());
    // where a command may write, by every write allow as it stands (the ones about to go count too: they let it plant);
    // only directories: a file allow covers its own node, which `judge` takes as the leaf, and nothing lies under a file
    let writable: Vec<PathBuf> = rules.iter().filter(|r| is_a_write_allow(r) && r.path.as_deref().is_some_and(|p| p.ends_with('/')))
        .filter_map(|r| r.path.as_deref()).map(|p| {
            // where the directory's own node stands (its parent as it really is, then its name, itself not followed: a
            // link planted at it must still be covered by its own allow)
            let t = p.trim_end_matches('/');
            match (anchored(t, roots), Path::new(t).parent(), Path::new(t).file_name()) {
                (Some((root, "")), _, _) => real_place(root, ""),
                (_, Some(parent), Some(name)) => microprotocol_util::realpath(parent).join(name),
                _ => PathBuf::from(t),
            }
        }).collect();
    let is_link = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink());
    let pathed = |rule: &SandboxRule| -> Option<String> {
        rule.path.clone().filter(|p| p != "*" && !p.trim_end_matches('/').is_empty())
    };
    let guarded_path = |rule: &SandboxRule| -> Option<String> {
        pathed(rule).filter(|_| is_guarded_for_links(rule) || is_judged_as_a_read(rule))
    };
    // what a rule's path stands as, guarded or not: the declared reads need it of the read allows too
    let judge = |rule: &SandboxRule| -> Planted {
        let Some(path) = pathed(rule) else { return Planted::No };
        let trimmed = path.trim_end_matches('/');
        // a path under no root (`/var/folders/.../T/`, say) is walked from `/`
        let (root, rest) = match anchored(trimmed, roots) {
            Some(found) => found,
            None => ("/", trimmed.trim_start_matches('/')),
        };
        // the root itself is where it is, whatever it is reached through
        if rest.is_empty() {
            return Planted::No;
        }
        let (mut at, mut leaf, mut above) = (PathBuf::from(root), false, false);
        let parts: Vec<&str> = rest.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            at.push(part);
            if !is_link(&at) {
                continue;
            }
            if i + 1 == parts.len() {
                leaf = true;
            } else {
                // where the link itself stands: its directory as it really is (links above it followed), then its name
                let own = at.parent().map_or_else(|| PathBuf::from("/"), microprotocol_util::realpath).join(part);
                above |= writable.iter().any(|w| own.starts_with(w));
            }
        }
        if above { Planted::Above } else if leaf { Planted::Leaf } else { Planted::No }
    };
    let verdicts: Vec<Planted> = rules.iter().map(judge).collect();
    // the targets the user has declared for writing: the real paths of the user's own (tier 2) write allows that stand as written
    let declared: Vec<String> = rules.iter().zip(&verdicts)
        .filter(|(r, v)| **v == Planted::No && r.source == config_tiers::TIER_GLOBAL_LOCAL && is_a_write_allow(r))
        .filter_map(|(r, _)| r.resolved.clone()).collect();
    let mut verdicts = verdicts.into_iter();
    rules.retain_mut(|rule| {
        let verdict = verdicts.next().unwrap_or(Planted::No);
        let Some(path) = guarded_path(rule).filter(|_| verdict != Planted::No) else { return true };
        // a link made on purpose is kept when it is declared: a rule that writes needs a declared write of its target (the declared
        // rule is what grants the write); a read allow, the link's own entry in [toolbox.links]
        let writes = rule.op == "unix-sockets" || is_a_write_allow(rule);
        let at = Path::new(path.trim_end_matches('/'));
        let declares = if writes { rule.resolved.as_ref().is_some_and(|real| declared.contains(real)) } else { links.declares(at) };
        if verdict == Planted::Leaf && declares {
            // (it stands as an `ok` link from here on, so the startup's symlink warning has nothing to say of it)
            rule.symlink = "ok".into();
            return true;
        }
        let what = if rule.op == "unix-sockets" { "unix-sockets" } else if writes { "write" } else { "read" };
        let label = crate::config::tiers::tier_label(&rule.source).unwrap_or("shipped");
        let effect = match what {
            "unix-sockets" => "no Unix socket is allowed under it",
            "write" => "no write is allowed there",
            _ => "no read is allowed there by this rule",
        };
        let target = rule.resolved.as_deref().unwrap_or("nothing");
        let declare = match (verdict, what) {
            (Planted::Leaf, "write") => format!("; to keep a link made on purpose, declare its target with a write allow of your own for exactly {target} in {}",
                                               config_tiers::global_local_config_file().display()),
            // a link declared by its path alone that no fenced set names yet: the start's notice says so (`start_link_refusals`),
            // so it is not listed as undeclared
            (Planted::Leaf, "read") if links.path_only().any(|l| l.path == at) => String::new(),
            (Planted::Leaf, "read") => match super::links::entry_for(at) {
                Some(line) => {
                    let hint = super::links::declare_hint(&line);
                    undeclared.push(line);
                    format!("; {hint}")
                }
                None => String::new(),
            },
            _ => String::new(),
        };
        said.push(format!("the {label} {what} rule for {path} is left out: it is a symlink, or lies under one, and resolves to {target} \
                           (a sandboxed command may have planted it); {effect}. To restore it, remove the link and put the real \
                           file or directory back{declare}"));
        dropped.push(path);
        false
    });
    // a deny whose path is a link, or lies under one, denies both forms: the link's own place as written and the target it
    // resolves to (a rule is read as one or the other, and a link swapped in later must not move a deny off what it guards)
    let (mut i, mut doubled) = (0, Vec::new());
    while i < rules.len() {
        i += 1;
        let rule = &rules[i - 1];
        if rule.action != "deny" || !matches!(rule.op.as_str(), "files-read" | "files-write" | "files-*") || judge(rule) == Planted::No {
            continue;
        }
        let Some(path) = pathed(rule) else { continue };
        let trimmed = path.trim_end_matches('/');
        let (root, rest) = anchored(trimmed, roots).unwrap_or(("/", trimmed.trim_start_matches('/')));
        let own = real_place(root, rest).to_string_lossy().into_owned();
        if rule.resolved.as_deref() == Some(own.as_str()) {
            continue;
        }
        let mut sibling = rule.clone();
        let label = crate::config::tiers::tier_label(&rule.source).unwrap_or("shipped");
        doubled.push(format!("the {label} deny rule for {path} (the link's own place {own}, its target {})", rule.resolved.as_deref().unwrap_or("nothing")));
        sibling.resolved = Some(own);
        rules.insert(i, sibling);
        i += 1;
    }
    // one line for them all, since each is said at every start
    if !doubled.is_empty() {
        said.push(format!("a deny rule whose path is a symlink, or lies under one, denies both the link's own place and its target: {}", doubled.join("; ")));
    }
    (said, dropped, undeclared)
}

/// what `drop_planted_rules` found of one rule's path: no link a command could have planted, a link at the path itself,
/// or a link above it
#[derive(PartialEq, Clone, Copy)]
enum Planted {
    No,
    Leaf,
    Above,
}

/// the rest of the [toolbox] table, once the rules and env are settled
fn finish(env: SandboxEnv, rules: Vec<SandboxRule>, table: &Map<String, Value>, dotdir: &Path, chrome_enabled: bool) -> Fallible<Toolbox> {
    let shell = parse_shell_config(table.get("shell-path"))?;
    let web_reads = parse_web_reads(table.get("web-reads"))?;
    let (python, python_problem) = match parse_python_config(table.get("python-path")) {
        Ok(path) => (Some(path), None),
        // unset, empty or not there: only the curated .py scripts suffer, so the session starts and says so once
        Err(Fatal::Message(m)) if python_absent(table.get("python-path")) => (None, Some(m)),
        Err(e) => return Err(e),
    };
    // the transfer dir is [toolbox.env] policy: the harness reads the SAME row
    // the scripts see, so a transfer name resolves identically on both sides
    let transfer = env_get(&env, "MICA_TRANSFER_DIR").map(|e| PathBuf::from(&e.value)).unwrap_or_else(|| dotdir.join("transfer"));
    let (transfer_anchor, transfer_dir, transfer_outside) = transfer_anchored(&transfer, dotdir);
    Ok(Toolbox { rules, harness_rules: Vec::new(), env, env_lists: EnvLists::default(), shell, python, python_problem, transfer_dir, transfer_anchor, transfer_outside,
                 chrome_enabled, undefined: Vec::new(), notes: Vec::new(), links: Links::default(), secrets: ShippedSecrets::default(),
                 undeclared: Vec::new(), head_denies: 0, refusals: Vec::new(), web_reads })
}

/// the transfer dir as the harness opens it, as (anchor, dir, outside the microspace): the anchor is the realpath of the nearest root agents can't
/// write (the config folder, then the microspace root; a dir elsewhere has its parent), and the dir is the anchor with the
/// rest of the path joined on as written. The rest is never resolved here: a link planted at or below it is found when it is
/// opened, one component at a time with no link followed (`microharness_convos::confined`), not followed at load.
fn transfer_anchored(transfer: &Path, dotdir: &Path) -> (PathBuf, PathBuf, bool) {
    let transfer = microprotocol_util::absolute(transfer);
    let dotdir = microprotocol_util::absolute(dotdir);
    for root in [Some(dotdir.as_path()), dotdir.parent()].into_iter().flatten() {
        if let Ok(rest) = transfer.strip_prefix(root) {
            let anchor = microprotocol_util::realpath(root);
            return (anchor.clone(), anchor.join(rest), false);
        }
    }
    match (transfer.parent(), transfer.file_name()) {
        (Some(parent), Some(name)) => {
            let anchor = microprotocol_util::realpath(parent);
            (anchor.clone(), anchor.join(name), true)
        }
        _ => (transfer.clone(), transfer, true),
    }
}

/// `shlex.quote`
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// a note for each exact name a repo's file adds to `env-pass` (mitp ignores a repo's pattern, with its own warning): the
/// repo passes that variable to every sandboxed child, so the start says so
fn repo_pass_notes(tiers: &[Tier]) -> Vec<String> {
    let mut notes = Vec::new();
    for tier in tiers.iter().filter(|t| !env_lists::is_lists_tier(&t.source)) {
        let Some(Value::Array(items)) = tier.toolbox().get("env-pass").cloned() else { continue };
        for name in items.iter().filter_map(Value::as_str).filter(|n| !n.is_empty() && !n.ends_with('*')) {
            notes.push(format!("{}: [toolbox] env-pass adds {name}: every sandboxed child inherits it", tier.path.display()));
        }
    }
    notes
}

/// why a variable of the parent is not passed to a sandboxed child
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// neither `env-default` nor `env-pass` names it
    NotListed,
    /// its name looks like a secret's, and no user's file names it in `env-pass`
    SecretName,
    /// its value holds a URL with credentials
    UrlCredentials,
}

/// whether `name` is on `list` (exact, or a trailing `*`), as mitp's filter reads it
fn listed(name: &str, list: &[String]) -> bool {
    list.iter().any(|entry| entry.strip_suffix('*').map_or(entry == name, |prefix| name.starts_with(prefix)))
}

/// the variables of `parent` a sandboxed child does not inherit under `lists`, by name (never a value), with why, in name
/// order; the reserved names and the proxy variables, which the toolbox sets itself, are left out
///
/// this copies the rules of mitp's `env_lists::filter_env`, which returns the kept variables but not the dropped ones'
/// reasons; a change to that filter must be made here too (a test checks both drop the same set); a later mitp change
/// could return each dropped name with its reason, and this copy would go
pub fn dropped_vars(parent: &std::collections::BTreeMap<String, String>, lists: &EnvLists) -> Vec<(String, Dropped)> {
    let proxy = |name: &str| { let upper = name.to_uppercase(); upper == "PROXY" || upper.ends_with("_PROXY") };
    let mut out = Vec::new();
    for (name, value) in parent {
        if env_lists::RESERVED.contains(&name.as_str()) || proxy(name) {
            continue;
        }
        let why = if !(listed(name, &lists.default) || listed(name, &lists.pass)) {
            Dropped::NotListed
        } else if env_lists::secret_name(name) && !lists.user_named.contains(name) {
            Dropped::SecretName
        } else if env_lists::has_url_credentials(value) {
            Dropped::UrlCredentials
        } else {
            continue;
        };
        out.push((name.clone(), why));
    }
    out
}

/// `--check`'s lines for `dropped_vars`: one per reason that has names, the names alone
pub fn dropped_lines(parent: &std::collections::BTreeMap<String, String>, lists: &EnvLists) -> Vec<String> {
    let dropped = dropped_vars(parent, lists);
    [(Dropped::NotListed, "not on env-default or env-pass"),
     (Dropped::SecretName, "a secret's name no user file gives in env-pass"),
     (Dropped::UrlCredentials, "a value holding a URL with credentials")]
        .into_iter().filter_map(|(reason, why)| {
            let names: Vec<&str> = dropped.iter().filter(|(_, r)| *r == reason).map(|(n, _)| n.as_str()).collect();
            (!names.is_empty()).then(|| format!("env not passed to sandboxed children ({why}): {}", names.join(", ")))
        }).collect()
}

/// [toolbox.env] as shell lines --- what `--export-env` prints for a .envrc
pub fn to_exports(env: &SandboxEnv) -> Vec<String> {
    env.iter().map(|(key, entry)| format!("export {key}={}", shell_quote(&entry.value))).collect()
}

#[cfg(test)]
mod tests;
