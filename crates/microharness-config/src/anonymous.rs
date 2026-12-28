//! Anonymous sessions: `--anonymous` lets the harness run in a folder with
//! no `.microspace/`. Nothing is written into the folder: what its dotdir
//! would hold (conversations, the memory file, the transfer dir, the Claude
//! core's work dir) lives in the anonymous state dir instead,
//! `$(user-state)/anonymous/<slug>/` (`~/.local/state/fx-agents/...`), keyed by the folder's
//! path. Its config is the global config's alone: no microspace or local
//! config tier is read, every provider the global config defines is allowed,
//! and `TMPDIR` defaults to `$(microspace-config)/tmp/` when the global `[toolbox.env]` leaves
//! it unset. A folder that has a `.microspace/` is a microspace, flag or not.
//!
//! Where the state dir is, and its slug, are microprotocol's
//! (`find_microspace_dotdir`, `anonymous_state_dir`, `anonymous_slug`): the
//! toolbox and every other process resolve `$(microspace-config)/` the same way.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use microprotocol_sandbox::policy::SandboxRule;

/// `--anonymous` was given: a folder without `.microspace/` is accepted
static ALLOWED: AtomicBool = AtomicBool::new(false);

/// set by the launch flag (and by tests); a session never clears it, so a
/// config reload (a provider rebind) stays anonymous
pub fn allow(allowed: bool) {
    ALLOWED.store(allowed, Ordering::SeqCst);
}

pub fn allowed() -> bool {
    ALLOWED.load(Ordering::SeqCst)
}

/// whether the frozen root is a real microspace: its dotdir, as microprotocol
/// resolved it (once per root), is `$/.microspace/`. Not
/// `microspace_dotdir().is_dir()`: for a plain folder that is the anonymous
/// state dir, which exists once the folder has been opened
pub fn has_microspace() -> bool {
    microprotocol_util::microspace_dotdir() == Path::new(&microprotocol_util::microspace_root()).join(microprotocol_util::DEFAULT_DOTDIR)
}

/// whether this session is anonymous: the flag was given and the frozen root
/// has no `.microspace/`
pub fn active() -> bool {
    allowed() && !has_microspace()
}

/// the first rule that decides whether the sandbox may read what is inside
/// `root`, as the toolbox compiles the chain (first match wins): a files-read,
/// files-* or `*` rule whose path is `*`, or a directory (`/`-ended) holding
/// or naming the root. None: no rule matches, so it is denied
pub fn read_rule<'a>(rules: &'a [SandboxRule], root: &str) -> Option<&'a SandboxRule> {
    rules.iter().find(|rule| reads_inside(rule, root))
}

fn reads_inside(rule: &SandboxRule, root: &str) -> bool {
    match rule.op.as_str() {
        "*" => return true,
        "files-read" | "files-*" => {}
        _ => return false,
    }
    match rule.path.as_deref() {
        None | Some("*") => true,
        Some(path) if path.ends_with('/') => {
            let resolved = rule.resolved.as_deref().unwrap_or(path);
            let base = resolved.trim_end_matches('/');
            base.is_empty() || root == base || Path::new(root).starts_with(base)
        }
        Some(_) => false, // a file rule covers that node only
    }
}

/// the finding for an anonymous session whose rules do not let the sandbox
/// read its folder, or None when they do (or the session is not anonymous)
pub fn unreadable_finding(rules: &[SandboxRule]) -> Option<String> {
    if !active() {
        return None;
    }
    let root = microprotocol_util::microspace_root();
    let why = match read_rule(rules, &root) {
        Some(rule) if rule.action == "allow" => return None,
        Some(rule) => format!("the first rule to match is {} {} {}, in {}", rule.action, rule.op,
                              microprotocol_util::pyfmt::repr_str(rule.path.as_deref().unwrap_or("*")), microprotocol_sandbox::policy::where_label(&rule.source)),
        None => "no rule matches it".to_string(),
    };
    Some(format!("this anonymous agent's sandbox cannot read its folder {root} ({why}) --- its file tools and commands \
                  will be refused there; add {{ action = \"allow\", op = \"files-read\", path = \"$/\" }} to the global \
                  config's [toolbox] rules, ahead of any deny that covers it"))
}

#[cfg(any(test, feature = "test-support"))]
pub mod tests;
