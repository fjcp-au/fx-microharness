//! `[toolbox.links]`: the symbolic links the user has declared, each by its path and its target, or by its path alone, in
//! their own `microspace.local.toml` (tier 2, which no sandboxed command can write). The suite's own code follows no other
//! link (fx-agents-arch's `2026-11-29-no-symlinks-by-default-design.md`).
//!
//! - **An entry:** `"PATH" = { target = "TARGET" }`, with `secret = "ok"` when the target may lie over a shipped secrets deny
//! - **A path-only entry:** `"PATH" = {}` (or `{ secret = "ok" }`), for a link no sandboxed command can re-point once the
//!   toolbox fences it (fx-agents-arch's `2026-12-02-hand-declared-path-only-links-design.md`); it leads wherever it leads
//! - **Paths** expand as rule paths do (`~`, `${NAME}`, the `$(...)` roots); a trailing `/` on the target, or on a path-only
//!   entry's path, means a folder
//! - **The kind must match:** an entry whose target (a path-only entry: the link's current target) is a folder without the
//!   `/`, or is no folder with it, is warned of at start, and ignored, so a file's entry never opens a folder, nor a folder's
//!   a file (a target missing at start is kept)
//! - **Only tier 2 counts:** the table in any other file is warned of at start, and ignored
//! - **The loader is mitp's** (`microprotocol_sandbox::links::load`, since fx-microprotocol 8.10.0), so the harness and every
//!   toolbox profile load the same links; this side keeps the write check, the hints and the `--check` listing
//! - **The suite's own links** count as declared in the loader: each `~/.claude-NAME/projects`, which `--add-claude-account` links to
//!   the default account's `projects`; and the installer's (fx-agents-arch's `2026-12-02-links-by-path-design.md`):
//!   - each user config entry it links into `~/.local/share/fx-microskills/current/`, by its target
//!   - `current` itself, by the `within` form: it may lead to any folder directly inside `~/.local/share/fx-microskills/`,
//!     since each install moves it to the new version's folder
//!   - wow's `current` the same way, directly inside `~/.local/share/fx-agents/wow/` (`install::WOW_SHARE`)
//! - **Unused entries** (`unused`): `--check` names each of the user's target-form entries whose link no longer leads to its
//!   target, such as a checkout's lines once the installer has relinked the user config (fx-agents-arch 083017)
//! - **Where they go:** the no-follow walk (`confined::set_declared`), and the toolbox (`--links`, behind the `declared-links`
//!   gate; a `within` entry only to a toolbox that also reports `within-links`; a path-only entry only to one that reports
//!   `path-only-links`, and only once fenced)
//! - **A path-only entry is followed only once fenced Mac-wide:** when the latest `harness` line's `fenced_links` names it
//!   (`set_fenced`); until then the walk, `declares` and `--links` leave it out, so the link is refused as undeclared, and
//!   without FXMacroscope (no `harness` line) it never is
//! - **What this process fences** (`self_fenced`): every path-only entry it loaded, once `path_only_verdict` finds a toolbox
//!   that reports both `path-only-links` and `self-loaded-links`; `hello` names them, and so does the record a MICA run alone
//!   writes
//! - **The write check on a path-only entry** (`write_check`): a write allow that could cover the link is warned of at start,
//!   since the fence would make a write that replaces it fail; the entry still counts
//! - **The write check** (`within_verdict`, once the toolbox's features are known): for each `within` entry alone, a write allow
//!   that could cover its share folder is named at start; with a toolbox that fences that `current` it is a warning, and with
//!   one that does not, the walk stops following that `current` too, since a sandboxed command could re-point it
//! - **Wow's `current` is fenced** only by a toolbox that reports `installer-links-fenced` as well as `within-links`

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use microharness_convos::confined::{Declared, Leads};
use microprotocol_sandbox::config_tiers::{self, Tier};
use microprotocol_sandbox::links::DeclaredLink;
use microprotocol_sandbox::policy::SandboxRule;

/// one declared link
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// where the link is: expanded and absolute
    pub path: PathBuf,
    /// where it leads: expanded and absolute, with no trailing `/`; with `within`, the folder it may lead into; none for a
    /// path-only entry
    pub target: Option<PathBuf>,
    /// the `within` form: the link may lead to any folder directly inside `target` (the installer's `current`)
    pub within: bool,
    /// the target (a path-only entry: the path) was written with a trailing `/`
    pub folder: bool,
    /// `secret = "ok"`: the target may lie over a shipped secrets deny
    pub secret: bool,
    /// one of the suite's own links, declared in code
    pub own: bool,
}

impl Link {
    /// declared by its path alone: it may lead anywhere
    pub fn path_only(&self) -> bool {
        self.target.is_none()
    }
}

/// the declared links, the user's in the order written, then the suite's own
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Links {
    pub entries: Vec<Link>,
}

impl Links {
    /// the declarations as the no-follow walk takes them, every entry (`walked` leaves out what is not followed)
    pub fn declared(&self) -> Declared {
        Declared::with_leads(self.entries.iter().map(|l| {
            let leads = match &l.target {
                None => Leads::Anywhere,
                Some(target) if l.within => Leads::Within(target.clone()),
                Some(target) => Leads::To(target.clone()),
            };
            (l.path.clone(), leads)
        }))
    }

    /// the declarations as the toolbox's `--links` takes them; a `within` entry goes only when `within` (the toolbox reports
    /// `within-links`): an older one would take it for a path-only entry, so it is left out, and the tools refuse that link.
    /// A path-only entry goes only when `path_only` (the toolbox reports `path-only-links`) and the latest `fenced_links`
    /// names it (`set_fenced`), read per call: only once every process that could re-point it fences it
    pub fn to_wire(&self, within: bool, path_only: bool) -> Vec<DeclaredLink> {
        self.entries.iter().filter(|l| (within || !l.within) && (!l.path_only() || (path_only && fenced(&l.path)))).map(|l| {
            let target = l.target.as_ref().map(|t| t.to_string_lossy().into_owned());
            let (target, within) = if l.within { (None, target) } else { (target, None) };
            DeclaredLink { path: l.path.to_string_lossy().into_owned(), target, within, secret: l.secret.then(|| "ok".to_string()) }
        }).collect()
    }

    /// the path-only entries
    pub fn path_only(&self) -> impl Iterator<Item = &Link> {
        self.entries.iter().filter(|l| l.path_only())
    }

    /// the `within` entries (the installer's `current` links: fx-microskills' and wow's)
    pub fn within(&self) -> impl Iterator<Item = &Link> {
        self.entries.iter().filter(|l| l.within)
    }

    /// these links with no `within` entry: what the walk takes when `current` is not followed (`within_verdict`)
    pub fn without_within(&self) -> Links {
        Links { entries: self.entries.iter().filter(|l| !l.within).cloned().collect() }
    }

    /// the declarations the walk takes: without each `within` entry `stop_following_within` has named, and a path-only
    /// entry only while the latest `fenced_links` names it (`set_fenced`)
    pub fn walked(&self) -> Declared {
        let stopped = UNFOLLOWED.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Links { entries: self.entries.iter().filter(|l| !(l.within && stopped.contains(&l.path)) && (!l.path_only() || fenced(&l.path))).cloned().collect() }.declared()
    }

    /// the link at `at` is declared, and leads where its entry says: the place compared with its folder resolved, a relative
    /// target taken from the link's folder (as the walk judges it); a `within` entry's target is a folder directly inside its
    /// own; a path-only entry matches on the place alone, while the latest `fenced_links` names it (`set_fenced`)
    pub fn declares(&self, at: &Path) -> bool {
        let Some((here, target)) = link_at(at) else { return false };
        self.entries.iter().any(|l| own_place(&l.path) == here && match &l.target {
            None => fenced(&l.path),
            Some(own) if l.within => {
                target.parent().map(microprotocol_util::realpath) == Some(microprotocol_util::realpath(own))
                    && std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir())
            }
            Some(own) => normalize(own) == target,
        })
    }
}

/// the `within` entries (by their path) `within_verdict` says the walk must not follow, set at start; a later config load
/// (a live reload) keeps to them
static UNFOLLOWED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// set at start when `path_only_verdict` says this process's toolbox fences every path-only entry it loads
static SELF_FENCED: AtomicBool = AtomicBool::new(false);

/// the latest `harness` line's `fenced_links`, each a declared path as the loader gives it; empty until a line names any
static FENCED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// the latest `fenced_links` names `path`
fn fenced(path: &Path) -> bool {
    FENCED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p == path)
}

/// take the latest `harness` line's `fenced_links` (an older line without the field gives none), and hand the walk what it
/// now follows; `--links` reads it per call
pub fn set_fenced(links: &Links, paths: &[String]) {
    remember_fenced(paths);
    microharness_convos::confined::set_declared(links.walked());
}

/// take the `fenced_links` of a `harness` line heard with no config loaded (a test): the load hands the walk what it
/// follows (`tiers`)
pub fn remember_fenced(paths: &[String]) {
    *FENCED.lock().unwrap_or_else(|e| e.into_inner()) = paths.iter().map(PathBuf::from).collect();
}

/// record that this process's toolbox fences every path-only entry it loads (`path_only_verdict`): `self_fenced` names them
pub fn toolbox_fences_path_only() {
    SELF_FENCED.store(true, Ordering::SeqCst);
}

/// the path-only entries this process's own sandboxed processes fence, as declared paths: every one it loaded, once its
/// toolbox fences them (`toolbox_fences_path_only`), else none; what `hello` and a lone MICA's record name
pub fn self_fenced(links: &Links) -> Vec<String> {
    if !SELF_FENCED.load(Ordering::SeqCst) {
        return Vec::new();
    }
    links.path_only().map(|l| l.path.to_string_lossy().into_owned()).collect()
}

/// the notice at start for a MICA with no `harness` line: its hand-declared path-only entries are not followed, since
/// another MICA run alone may have started before them, with processes that do not fence them; none when there are none
pub fn alone_notice(links: &Links) -> Option<String> {
    let lines: Vec<String> = links.path_only().filter(|l| !l.own).map(|l| target_line(&l.path, l.folder)).collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!("the path-only entries under [toolbox.links] are not followed without FXMacroscope: nothing tells this MICA that \
        every process that could re-point them fences them, so the harness and the toolbox refuse those links; to follow them here, \
        use the target form in {}: {}", config_tiers::global_local_config_file().display(), lines.join("; ")))
}

/// the feature name a toolbox reports once every profile it builds loads the links itself, and so fences each path-only one
/// whatever its launcher passed (fx-microtoolbox's mito-2)
pub use microprotocol_sandbox::links::TOOLBOX_FEATURE_SELF_LOADED_LINKS;

/// what becomes of the path-only entries once the toolbox's features (`listed`) are known: followed only when it reports
/// both `path-only-links` and `self-loaded-links`, so that it fences them; otherwise start-up names them, with the
/// target-form lines that declare them today
pub fn path_only_verdict(links: &Links, listed: &[String]) -> LinkVerdict {
    use microprotocol_sandbox::links::TOOLBOX_FEATURE_PATH_ONLY_LINKS;
    let entries: Vec<&Link> = links.path_only().collect();
    let has = |name: &str| listed.iter().any(|f| f == name);
    if entries.is_empty() || (has(TOOLBOX_FEATURE_PATH_ONLY_LINKS) && has(TOOLBOX_FEATURE_SELF_LOADED_LINKS)) {
        return LinkVerdict { follow: true, notice: None };
    }
    let lines: Vec<String> = entries.iter().map(|l| target_line(&l.path, l.folder)).collect();
    let notice = format!("the path-only entries under [toolbox.links] are not followed: this fx-microtoolbox does not report both \
        `{TOOLBOX_FEATURE_PATH_ONLY_LINKS}` and `{TOOLBOX_FEATURE_SELF_LOADED_LINKS}`, so nothing fences them, and the harness and the \
        toolbox refuse those links; to declare them now, use the target form in {}: {}",
        config_tiers::global_local_config_file().display(), lines.join("; "));
    LinkVerdict { follow: false, notice: Some(notice) }
}

/// a warning for each path-only entry a write allow of `rules` could cover (`could_allow_write`, conservative): the fence
/// would make a write that replaces the link fail, so a link meant to be written keeps the target form; the entry still counts
pub fn write_check(links: &Links, rules: &[SandboxRule]) -> Vec<String> {
    links.path_only().filter_map(|l| {
        let rule = microprotocol_sandbox::policy::could_allow_write(rules, &own_place(&l.path).to_string_lossy())?;
        Some(format!("{} lets a sandboxed command write {}, which [toolbox.links] declares by its path alone: once fenced, a write \
            that replaces the link fails; if it is meant to be written, declare it with its target instead: {}",
            rule_name(rule), tilde(&l.path), target_line(&l.path, l.folder)))
    }).collect()
}

/// the folder of last known good's install, which production's installer writes (unsandboxed) and no sandboxed command may
pub const INSTALL_SHARE: &str = ".local/share/fx-agents";

/// a warning when a write allow of `rules` could change last known good's folder, `~/.local/share/fx-agents/`: a sandboxed
/// command could then change last known good, which is meant to stay as it was the last time it worked
///
/// - **A rule at or above the folder** (`could_allow_write`, conservative)
/// - **A rule below it** (its path, or its resolved path, inside the folder): such as one on `defaults/microspace.toml`,
///   which holds last known good's own sandbox rules
pub fn install_write_check(home: &Path, rules: &[SandboxRule]) -> Option<String> {
    let folder = home.join(INSTALL_SHARE);
    let below = || rules.iter().find(|r| {
        r.action == "allow" && matches!(r.op.as_str(), "files-write" | "files-*" | "*")
            && [r.path.as_deref(), r.resolved.as_deref()].into_iter().flatten().any(|p| {
                let p = p.trim_end_matches('/');
                Path::new(p).starts_with(&folder) || p.strip_prefix("~/").is_some_and(|rest| Path::new(rest).starts_with(INSTALL_SHARE))
            })
    });
    let rule = microprotocol_sandbox::policy::could_allow_write(rules, &folder.to_string_lossy()).or_else(below)?;
    Some(format!("{} lets a sandboxed command write in {}, where last known good lives: nothing sandboxed should be able to change it; \
        narrow the rule", rule_name(rule), tilde(&folder)))
}

/// the target-form line for the link at `path`, its target as it stands (`...` when it is no link now)
pub fn target_line(path: &Path, folder: bool) -> String {
    match link_at(path) {
        Some((_, target)) => entry_line(path, &target, folder || target.is_dir()),
        None => format!("\"{}\" = {{ target = \"...{}\" }}", tilde(path).escape_debug(), if folder { "/" } else { "" }),
    }
}

/// stop the no-follow walk following the `within` entries at `paths` (each one alone), now and at every later config load of
/// this process
pub fn stop_following_within(links: &Links, paths: &[PathBuf]) {
    UNFOLLOWED.lock().unwrap_or_else(|e| e.into_inner()).extend(paths.iter().cloned());
    microharness_convos::confined::set_declared(links.walked());
}

/// the first fx-microtoolbox release known to report `within-links` (and so to fence `current`)
pub const WITHIN_LINKS_TOOLBOX_VERSION: &str = "1.143.0";

/// what becomes of the path-only entries once the toolbox's features are known (the `within` entries have `WithinVerdict`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkVerdict {
    /// the harness's own walk follows them
    pub follow: bool,
    /// what start-up says about it
    pub notice: Option<String>,
}

/// the feature name a toolbox reports once it fences the installer's `current` of wow's release too, not only fx-microskills'
/// (fx-microtoolbox, 014536). It is fx-microprotocol's constant (`installer-links-fenced`)
pub use microprotocol_sandbox::links::TOOLBOX_FEATURE_INSTALLER_LINKS_FENCED;

/// the `within` entry is wow's `current`: it leads into wow's release folder (`install::WOW_SHARE`)
fn is_wow(link: &Link) -> bool {
    link.target.as_deref().is_some_and(|t| t.ends_with(crate::install::WOW_SHARE))
}

/// what becomes of the `within` entries (the installer's `current` of fx-microskills and of wow), start-up's say
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WithinVerdict {
    /// the `within` entries (by their path) the walk must not follow
    pub unfollow: Vec<PathBuf>,
    /// what start-up says, one notice per entry that has one
    pub notices: Vec<String>,
}

/// the verdict on each `within` entry; `fenced` when the toolbox reports `within-links` (it is passed `current`, and its
/// fence keeps a sandboxed command from re-pointing it), and `installer_fenced` when it also reports
/// `installer-links-fenced`, which wow's `current` needs too. A write allow of `rules` that could cover an entry's share
/// folder (`could_allow_write`, conservative) is named. For each entry alone:
/// - **fenced:** the walk follows `current`; such a rule is warned of
/// - **not fenced, with such a rule:** a command could make a folder there and re-point `current`, so the walk stops
///   following it too, and start-up says which rule, and that what `current` leads to is not loaded
/// - **not fenced, no such rule:** the walk follows it; start-up says the toolbox's tools refuse it, or (wow's `current`,
///   with `within-links` but not `installer-links-fenced`) that the toolbox follows it without fencing it
pub fn within_verdict(links: &Links, rules: &[SandboxRule], fenced: bool, installer_fenced: bool) -> WithinVerdict {
    let mut verdict = WithinVerdict::default();
    for (link, target) in links.within().filter_map(|l| Some((l, l.target.as_deref()?))) {
        let (current, share) = (tilde(&link.path), tilde(target));
        let wow = is_wow(link);
        let fence = fenced && (installer_fenced || !wow);
        let (feature, install) = if wow && fenced {
            (TOOLBOX_FEATURE_INSTALLER_LINKS_FENCED, "an fx-microtoolbox that reports it".to_string())
        } else {
            (microprotocol_sandbox::links::TOOLBOX_FEATURE_WITHIN_LINKS, format!("fx-microtoolbox {WITHIN_LINKS_TOOLBOX_VERSION} or later"))
        };
        let rule = microprotocol_sandbox::policy::could_allow_write(rules, &own_place(target).to_string_lossy()).map(rule_name);
        let notice = match (rule, fence) {
            (Some(rule), true) => Some(format!("{rule} lets a sandboxed command write in {share}, where the installer keeps its \
                releases; the toolbox's fence keeps it from re-pointing {current}")),
            (Some(rule), false) => {
                verdict.unfollow.push(link.path.clone());
                Some(format!("{rule} lets a sandboxed command write in {share}, and this fx-microtoolbox does not report \
                    `{feature}`, so nothing stops a command re-pointing {current}: the harness does not follow {current}, and \
                    what it leads to is not loaded until {install} is installed or the rule is narrowed"))
            }
            (None, true) => None,
            (None, false) if wow && fenced => Some(format!("this fx-microtoolbox reports `{}` but not `{feature}`: it follows \
                wow's link {current} without fencing it (the harness's own reads follow it too). Install {install}",
                microprotocol_sandbox::links::TOOLBOX_FEATURE_WITHIN_LINKS)),
            (None, false) => Some(format!("this fx-microtoolbox does not report `{feature}`: its tools refuse the installer's \
                link {current} (the harness's own reads still follow it). Install {install}")),
        };
        verdict.notices.extend(notice);
    }
    verdict
}

/// a rule as a notice names it: its file, its op and its scope (a pattern rule by its pattern)
fn rule_name(rule: &SandboxRule) -> String {
    let label = crate::config::tiers::tier_label(&rule.source).unwrap_or("shipped");
    let scope = match (rule.path.as_deref(), rule.pattern.as_deref()) {
        (Some(path), Some(pattern)) => format!("{path} (pattern {pattern})"),
        (Some(path), None) => path.to_string(),
        (None, Some(pattern)) => format!("the pattern {pattern}"),
        (None, None) => "every path".to_string(),
    };
    format!("the {label} {} rule for {scope}", rule.op)
}

/// the link at `at`, as its own place (its folder resolved) and its target made absolute; none when it is not a link
pub fn link_at(at: &Path) -> Option<(PathBuf, PathBuf)> {
    let target = std::fs::read_link(at).ok()?;
    let here = own_place(at);
    let target = normalize(&here.parent().unwrap_or(Path::new("/")).join(target));
    Some((here, target))
}

/// `path` with its folder resolved and its own name kept: where a link stands, however it is written
fn own_place(path: &Path) -> PathBuf {
    let path = normalize(path);
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => microprotocol_util::realpath(parent).join(name),
        _ => path,
    }
}

/// `path` with `.` dropped and `..` taken lexically; `path` is absolute
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for c in path.components() {
        match c {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

/// `path` with the home folder written `~`
fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// the `[toolbox.links]` line that declares the link at `path` leading to `target` (a folder gets its trailing `/`)
pub fn entry_line(path: &Path, target: &Path, folder: bool) -> String {
    let slash = if folder { "/" } else { "" };
    format!("\"{}\" = {{ target = \"{}{slash}\" }}", tilde(path).escape_debug(), tilde(target).escape_debug())
}

/// the path-only line that declares the link at `path` (a folder gets its trailing `/` on the path)
pub fn path_only_line(path: &Path, folder: bool) -> String {
    format!("\"{}{}\" = {{}}", tilde(path).escape_debug(), if folder { "/" } else { "" })
}

/// the line for the link at `at`, as it stands (its target as read, a folder when it leads to one); none when it is not a link
pub fn entry_for(at: &Path) -> Option<String> {
    let (_, target) = link_at(at)?;
    Some(entry_line(&normalize(&microprotocol_util::absolute(at)), &target, target.is_dir()))
}

/// the line to suggest for the link at `at`: the path-only line once the toolbox fences path-only entries
/// (`toolbox_fences_path_only`) and no write allow of `rules` could cover the link (`write_check`), else the target form
/// (`entry_for`); none when it is not a link
pub fn hint_for(at: &Path, rules: &[SandboxRule]) -> Option<String> {
    let (here, target) = link_at(at)?;
    if SELF_FENCED.load(Ordering::SeqCst) && microprotocol_sandbox::policy::could_allow_write(rules, &here.to_string_lossy()).is_none() {
        return Some(path_only_line(&normalize(&microprotocol_util::absolute(at)), target.is_dir()));
    }
    entry_for(at)
}

/// the user's target-form entries whose link no longer leads to their target (or is no link now), each as its line: they
/// declare nothing, since an entry counts only while its link leads there, so they are harmless, and the user may delete them
/// (a checkout's lines once the installer has relinked the user config into its release); `--check` names them. A
/// path-only or `within` entry, and the suite's own, are left out
pub fn unused(links: &Links) -> Vec<String> {
    links.entries.iter().filter(|l| !l.own && !l.within).filter_map(|l| {
        let target = l.target.as_deref()?;
        let leads = link_at(&l.path).is_some_and(|(_, now)| now == normalize(target));
        (!leads).then(|| entry_line(&l.path, target, l.folder))
    }).collect()
}

/// what to do about an undeclared link: the line to add, and where
pub fn declare_hint(line: &str) -> String {
    format!("if you made it on purpose, add {line} under [toolbox.links] in {}", config_tiers::global_local_config_file().display())
}

/// the declared links of `tiers`, and a warning for each table or entry ignored: mitp's loader (`microprotocol_sandbox::links::load`,
/// since fx-microprotocol 8.10.0), so the harness and every toolbox profile load the same links; this side marks the suite's
/// own and each entry's kind, for the write check, the hints and the `--check` listing
pub fn load(tiers: &[Tier]) -> (Links, Vec<String>) {
    load_with(tiers, &microprotocol_sandbox::toolbox_config::environ())
}

/// [`load`] with the environment given
pub fn load_with(tiers: &[Tier], env: &std::collections::BTreeMap<String, String>) -> (Links, Vec<String>) {
    use microprotocol_sandbox::links::load_with as shared;
    let (loaded, warnings) = shared(tiers, env);
    // the suite's own links are what the loader gives with no table at all
    let own = shared(&[], env).0;
    let written = kinds(tiers, env);
    let entries = loaded.into_iter().map(|l| {
        let own = own.contains(&l);
        let folder = written.get(Path::new(&l.path)).copied();
        link_of(l, own, folder)
    }).collect();
    (Links { entries }, warnings)
}

/// the suite's own links alone: each `~/.claude-NAME/projects`, then the installer's (the tests' view of them)
#[cfg(test)]
fn own_links(env: &std::collections::BTreeMap<String, String>) -> Vec<Link> {
    microprotocol_sandbox::links::load_with(&[], env).0.into_iter().map(|l| link_of(l, true, None)).collect()
}

/// the kind each entry of the user's table was written as (a trailing `/` on its target, or on a path-only entry's path),
/// by its path expanded as the loader expands it: the wire form drops the `/`, and a target missing at start has no kind on
/// disk
fn kinds(tiers: &[Tier], env: &std::collections::BTreeMap<String, String>) -> std::collections::BTreeMap<PathBuf, bool> {
    let mut out = std::collections::BTreeMap::new();
    for tier in tiers.iter().filter(|t| t.source == config_tiers::TIER_GLOBAL_LOCAL) {
        let Some(table) = tier.table.get("toolbox").and_then(|t| t.get("links")).and_then(|t| t.as_object()) else { continue };
        for (raw, entry) in table {
            let Ok(path) = microprotocol_sandbox::policy::expand_placeholders(raw, env) else { continue };
            let folder = match entry.get("target").and_then(|t| t.as_str()) {
                Some(target) => target.ends_with('/'),
                None => raw.ends_with('/'),
            };
            out.insert(normalize(Path::new(&path)), folder);
        }
    }
    out
}

/// one loaded entry as a [`Link`], with its kind as written (`folder`); with none, the suite's own kind (the installer's
/// table says it, and the rest lead to folders), else where it leads now
fn link_of(link: DeclaredLink, own: bool, folder: Option<bool>) -> Link {
    let path = PathBuf::from(&link.path);
    let secret = link.secret.as_deref() == Some("ok");
    let folder = folder.unwrap_or_else(|| match own {
        true => {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            INSTALLER_LINKS.iter().find(|(n, _)| *n == name).is_none_or(|&(_, folder)| folder)
        }
        false => link.target.as_deref().map_or_else(|| path.is_dir(), |t| Path::new(t).is_dir()),
    });
    match (link.target, link.within) {
        (_, Some(within)) => Link { path, target: Some(PathBuf::from(within)), within: true, folder: true, secret, own },
        (Some(target), None) => Link { path, target: Some(PathBuf::from(target)), within: false, folder, secret, own },
        (None, None) => Link { path, target: None, within: false, folder, secret, own },
    }
}

/// the suite's own names, from the shared loader: Claude Code's folder of an account's sessions, the installer's share
/// folder, and the user config entries it links into `current`
pub use microprotocol_sandbox::links::{CLAUDE_SESSIONS, INSTALLER_LINKS, SKILLS_SHARE};

#[cfg(test)]
mod tests;
