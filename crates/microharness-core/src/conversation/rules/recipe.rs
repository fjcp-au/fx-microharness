//! The system prompt as a recipe: the narrowest `SYSTEM-PROMPT.md` is read line by line, and a line that is a directive
//! (`@include`, `@parent`, `@rules`...) brings in a file, a level's rules or the like. The user's shipped file holds the harness
//! text and then the include lines that say what the prompt is made of, so this code keeps no list of files or levels.
//! The design is docs/prompt-and-rules-design.md ("Includes").
//!
//! - **Reads** go through the [`Reader`] (no planted link followed, no hard-linked file), and only where the sandbox lets the
//!   agent read; a path under none of the level folders, `$/` or `$(macrospace)/` is refused. Text only, at most [`MAX_FILE`] a
//!   file and [`MAX_TOTAL`] in all, [`MAX_DEPTH`] levels deep
//! - **A file reached twice** loads once, at its first place; a code fence's lines and a line that starts `\@` are text
//! - **Where directives work:** all of them in `SYSTEM-PROMPT*.md`, `@include` alone in `AGENTS*.md`; any other file is text
//! - **A broken recipe** (a `critical` option, an unknown `@word`, a cycle, a cap passed) falls back to the binary's copy of
//!   the system prompt, with the error in a safe-mode note

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use microharness_config::config;
use microprotocol::entry::Instructions;
use microprotocol_sandbox::config_tiers::sha256_hex;
use microprotocol_sandbox::policy::SandboxRule;

use super::{anonymous_note, framed, glob_matches, overriding, parse_front_matter, resolved, rules_in_dir, skills_in_dir, Reader, Rule,
            Skill, Spot, MEMORY_PRUNE_LINES, ON_DEMAND_LEAD};

/// the most one file may hold
pub const MAX_FILE: usize = 256 * 1024;
/// the most all the files of one prompt may hold
pub const MAX_TOTAL: usize = 1024 * 1024;
/// how deep includes may nest
pub const MAX_DEPTH: usize = 8;

/// the system prompt every request starts with (113149): compiled in, never installed, so only a release that edits
/// `assets/SYSTEM-FROZEN.md` changes the start of a request. Everything the user's, the macrospace's and the microspace's
/// `SYSTEM-PROMPT*.md` say, and the session notes, ride as pieces in `<instructions>` blocks
pub const FROZEN: &str = include_str!("../../../assets/SYSTEM-FROZEN.md");

/// the session notes' piece keys (level `all`): a note that changes (an editor opens, the emergency provider starts) is a
/// changed block, never a new prompt
pub const NOTE_ANONYMOUS: &str = "session-note:anonymous";
pub const NOTE_FILE: &str = "session-note:file";
pub const NOTE_SAFE_MODE: &str = "session-note:safe-mode";
pub const NOTE_EMERGENCY: &str = "session-note:emergency";

/// the directives, as written after the `@`
const WORDS: [&str; 9] = ["include", "parent", "session-notes", "rules", "rules-on-demand", "skills", "skills-manifest", "memory", "cache-point"];

/// the most `@cache-point` lines a recipe may hold (a provider's `prompt-cache-points` is at most this too)
pub const MAX_CACHE_POINTS: usize = config::inference::CACHE_POINTS_MOST as usize;

/// what an option does with a file or root that is not there
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Policy {
    Ok,
    Warn,
    Critical,
}

#[derive(Clone, Copy, Debug)]
struct Opts {
    missing: Policy,
    undefined: Policy,
}

/// how a file's lines are read
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// every directive works
    Prompt,
    /// `@include` alone
    Agents,
    /// all text
    Plain,
}

fn kind_of(name: &str) -> Kind {
    if name.starts_with("SYSTEM-PROMPT") && name.ends_with(".md") {
        Kind::Prompt
    } else if name.starts_with("AGENTS") && name.ends_with(".md") {
        Kind::Agents
    } else {
        Kind::Plain
    }
}

/// the folder a file is read below, which says its level
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Root {
    User,
    MacroConfig,
    MicroConfig,
    Microspace,
    Macrospace,
    /// a package folder a level's `[level] packages` names (050101): read as part of its level
    Package,
    /// a folder a test or a generated recipe names outright
    Loose,
}

impl Root {
    fn tag(self) -> &'static str {
        match self {
            Root::User => "user",
            Root::MacroConfig => "macrospace",
            Root::MicroConfig => "microspace",
            Root::Microspace => "microspace root",
            Root::Macrospace => "macrospace root",
            Root::Package => "package",
            Root::Loose => "path",
        }
    }
}

/// the roots a prompt file may be read below
struct Levels {
    roots: Vec<(PathBuf, Root)>,
    /// the agent's role: the value of a path's `$(role)` segment, none when it has none (135630)
    role: Option<String>,
    /// each level's package folders (`[level] packages`), loaded before the level's own files
    packages: config::packages::LevelPackages,
}

impl Levels {
    /// the user's config folder, and (with `project`) the macrospace's, the microspace's config folder and `$/`: a macrospace level
    /// only where the microspace is in one, and not in an anonymous session
    fn current(project: bool) -> Levels {
        let mut roots = vec![(config::config_dir(), Root::User)];
        let role = crate::roles::current();
        if project && config::is_loaded() {
            if !microharness_config::anonymous::active() {
                if let Some(level) = microprotocol_util::macrospace_level_dir() {
                    if let Some(macrospace) = level.parent() {
                        roots.push((macrospace.to_path_buf(), Root::Macrospace));
                    }
                    roots.push((level, Root::MacroConfig));
                }
            }
            roots.push((PathBuf::from(&config::cfg().microspace), Root::Microspace));
            roots.push((config::cfg().microspace_dotdir.clone(), Root::MicroConfig));
        }
        let packages = if project && config::is_loaded() {
            config::packages::session_or_none(&config::cfg().microspace_dotdir, microharness_config::anonymous::active())
        } else {
            config::packages::LevelPackages::default()
        };
        let all = packages.user.iter().chain(&packages.macrospace).chain(&packages.microspace);
        roots.extend(all.map(|p| (p.clone(), Root::Package)));
        Levels { roots, role, packages }
    }

    /// the level (`user`, `macrospace` or `microspace`) whose package folder holds `path`
    fn package_level(&self, path: &Path) -> Option<&'static str> {
        [("user", &self.packages.user), ("macrospace", &self.packages.macrospace), ("microspace", &self.packages.microspace)]
            .into_iter()
            .find(|(_, folders)| folders.iter().any(|p| path.starts_with(p)))
            .map(|(level, _)| level)
    }

    /// [`Meta::of`], and for a package's file its own level and an id of its own, so that pieces of two package files
    /// (a package's `AGENTS.md` and a role's, or two packages') never fold into one block
    fn meta(&self, root: Root, names: &[String], path: &Path) -> Meta {
        let mut meta = Meta::of(root, names, path);
        if root == Root::Package {
            if let Some(level) = self.package_level(path) {
                meta.level = level;
                meta.id = format!("package:{level}:{}", path.display());
            }
        }
        meta
    }

    /// the folders a path under a level's config folder also has in that level's packages, in load order, as the path there:
    /// none for a path under no level, or a level with no packages
    fn in_packages(&self, path: &Path) -> Vec<PathBuf> {
        let level = self.roots.iter().filter(|(r, k)| matches!(k, Root::User | Root::MacroConfig | Root::MicroConfig) && path.starts_with(r))
            .max_by_key(|(r, _)| r.components().count());
        let Some((level, kind)) = level else { return Vec::new() };
        let Ok(rel) = path.strip_prefix(level) else { return Vec::new() };
        let packages = match kind {
            Root::User => &self.packages.user,
            Root::MacroConfig => &self.packages.macrospace,
            _ => &self.packages.microspace,
        };
        packages.iter().map(|p| p.join(rel)).collect()
    }

    fn level_dir(&self, root: Root) -> Option<&Path> {
        self.roots.iter().find(|(_, r)| *r == root).map(|(p, _)| p.as_path())
    }

    /// the nearest root that holds `path`, and the names below it
    fn locate(&self, path: &Path, allow_empty: bool) -> Option<(PathBuf, Root, Vec<String>)> {
        let (root, kind) = self.roots.iter().filter(|(r, _)| path.starts_with(r)).max_by_key(|(r, _)| r.components().count())?;
        let rel = path.strip_prefix(root).ok()?;
        let mut names = Vec::new();
        for c in rel.components() {
            match c {
                std::path::Component::Normal(n) => names.push(n.to_string_lossy().into_owned()),
                std::path::Component::CurDir => {}
                _ => return None,
            }
        }
        (allow_empty || !names.is_empty()).then(|| (root.clone(), *kind, names))
    }
}

/// does `rule` decide a read of `path` (a realpath), as the toolbox compiles the chain into the profile (`compile_sandbox_rules` in
/// fx-microtoolbox's `session.rs`; the first rule that matches wins): a read-capable op; a rule for every operation or with no path (or `*`) matches every path; a `/**/` path is a name
/// anywhere, ignoring case; any other path is its resolved folder or file, whatever it holds (a `*` is no glob); and a rule's
/// `pattern`, a regex on the path, narrows it
pub(crate) fn covers_read(rule: &SandboxRule, path: &Path) -> bool {
    if !matches!(rule.op.as_str(), "*" | "files-read" | "files-*") {
        return false;
    }
    let text = path.to_string_lossy();
    let pattern = || rule.pattern.as_deref().is_none_or(|p| regex::Regex::new(p).is_ok_and(|re| re.is_match(&text)));
    if rule.op == "*" {
        return true;
    }
    let Some(raw) = rule.path.as_deref().filter(|p| *p != "*") else { return pattern() };
    if let Some(tail) = microprotocol_sandbox::policy::anywhere_tail(raw) {
        return config::toolbox::anywhere_hit(path, tail) && pattern();
    }
    let Some(resolved) = rule.resolved.as_deref() else { return false };
    let base = match resolved.trim_end_matches('/') {
        "" => "/",
        trimmed => trimmed,
    };
    // a folder rule on `/` is the root node alone, as the toolbox compiles it (`session.rs`: `(literal "/")`), never what is below
    let below = base != "/" && text.strip_prefix(base).is_some_and(|rest| rest.starts_with('/'));
    (text == base || (raw.ends_with('/') && below)) && pattern()
}

/// does the sandbox let the agent read `path`: the first read rule that decides it, with its realpath as the kernel sees it, is
/// an allow; a path no rule decides is refused (the chain's own last rule allows every other read). Without a loaded config, or
/// with an empty chain (the shipped tier always makes one), nothing is known to be allowed: refused
fn sandbox_allows_read(path: &Path) -> bool {
    if !config::is_loaded() {
        return false;
    }
    let rules = &config::cfg().toolbox.rules;
    if rules.is_empty() {
        return false;
    }
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    rules.iter().find(|r| covers_read(r, &real)).is_some_and(|r| r.action == "allow")
}

/// why an include may not read `path`: it is, or leads to, one of the shipped secrets, whatever the allows say (the literal denies
/// and the `/**/` ones, ignoring case); else the sandbox's chain does not let the agent read it
fn read_refusal(reader: &Reader, path: &Path) -> Option<String> {
    if let Some(secret) = reader.secret_at(path) {
        return Some(format!("it is, or leads into, a secret ({}): no include reads one", secret.display()));
    }
    (!sandbox_allows_read(path)).then(|| "the sandbox does not let the agent read it".to_string())
}

/// one row of the tree `--check` shows: a line's file or directive, how deep, and what became of it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub depth: usize,
    pub text: String,
    pub note: String,
}

/// the prompt, how it was made, and what is wrong with it
#[derive(Debug, Clone, Default)]
pub struct Built {
    /// the stable prompt: `FROZEN`, the compiled-in text, the same bytes for every agent until it is edited by hand
    pub prompt: String,
    /// everything else, each for an `<instructions>` block: the recipe's own files (the user's `SYSTEM-PROMPT.md`), the
    /// session notes, and what the include lines bring in (instruction files, memory, rules, the lists)
    pub pieces: Vec<Instructions>,
    /// the old whole prompt: the stable text and the pieces framed in their order (tests and `--check`)
    pub whole: String,
    pub tree: Vec<Line>,
    /// what to tell the user at start-up: a missing file the line did not allow, a refused one, a legacy file
    pub warnings: Vec<String>,
    /// why the recipe is broken: the prompt is then the binary's copy
    pub error: Option<String>,
    /// prompt files no line reached
    pub unreached: Vec<PathBuf>,
    /// the files of a level that stand alone: no `@parent`, so they replace what is broader
    pub no_parent: Vec<PathBuf>,
}

impl Built {
    /// `--check`'s Prompt section: the tree, then what it leaves out
    pub fn report(&self) -> Vec<String> {
        let mut out: Vec<String> = self.tree.iter().map(|l| format!("{}{} --- {}", "  ".repeat(l.depth), l.text, l.note)).collect();
        out.extend(self.unreached.iter().map(|p| format!("not reached by any line: {}", p.display())));
        out.extend(self.no_parent.iter().map(|p| format!("{} has no @parent line: it replaces the harness text and every broader file", p.display())));
        if let Some(e) = &self.error {
            out.push(format!("broken recipe: {e}"));
        }
        out
    }
}

/// what to build from, besides the recipe: the directories a test names in place of the default ones, and whether the
/// instruction files, memory and levels' prompt files are read at all
pub struct Spec<'a> {
    pub rules_dirs: Option<&'a [PathBuf]>,
    pub skills_dirs: Option<&'a [PathBuf]>,
    pub agents: bool,
}

/// a directive line: its word and the rest; none for any other line
fn parse_directive(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_end().strip_prefix('@')?;
    let end = rest.find(|c: char| !(c.is_ascii_lowercase() || c == '-')).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let (word, tail) = rest.split_at(end);
    (tail.is_empty() || tail.starts_with(char::is_whitespace)).then(|| (word, tail.trim()))
}

/// the lines of `text` that are text, not code: every line outside a fence, with the fence lines themselves
fn outside_fences(text: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    text.lines().filter(move |line| {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            return false;
        }
        !fenced
    })
}

/// does `text` hold a directive the system prompt understands
pub fn has_directives(text: &str) -> bool {
    outside_fences(text).filter(|l| !l.starts_with("\\@")).filter_map(parse_directive).any(|(w, _)| WORDS.contains(&w))
}

/// the words of a directive's tail, a double-quoted one whole
fn tokens(rest: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut word = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some(c) => word.push(c),
                    None => return Err(format!("an unclosed quote in `{rest}`")),
                }
            }
            out.push(word);
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
            out.push(word);
        }
    }
    Ok(out)
}

/// the options and the paths of a directive's tail
fn split_options(rest: &str) -> Result<(Vec<String>, Opts), String> {
    let mut opts = Opts { missing: Policy::Warn, undefined: Policy::Warn };
    let mut paths = Vec::new();
    for token in tokens(rest)? {
        let option = token.strip_prefix("missing=").map(|v| (true, v)).or_else(|| token.strip_prefix("undefined=").map(|v| (false, v)));
        match option {
            Some((missing, value)) => {
                let policy = match value {
                    "ok" => Policy::Ok,
                    "warn" => Policy::Warn,
                    "critical" => Policy::Critical,
                    _ => return Err(format!("`{token}`: an option is ok, warn or critical")),
                };
                if missing { opts.missing = policy } else { opts.undefined = policy }
            }
            None => paths.push(token),
        }
    }
    Ok((paths, opts))
}

/// a path of a directive with the harness's roots filled in, and a relative one resolved from `dir`
enum Expanded {
    Path(PathBuf),
    /// a root with no value here (no macrospace), or a `$(role)` of an agent with no role
    Undefined(String),
}

fn expand(raw: &str, dir: Option<&Path>, levels: &Levels) -> Result<Expanded, String> {
    let text = if raw.contains('$') || raw.starts_with("~/") {
        let mut env = microprotocol_sandbox::toolbox_config::environ();
        env.insert(microprotocol_util::MICROSPACE_ENV_VAR.to_string(), microprotocol_util::microspace_root());
        match microprotocol_sandbox::policy::expand_recipe_path(raw, &env, levels.role.as_deref()) {
            Ok(text) => text,
            Err(microprotocol_util::roots::PlaceholderError::NoValue(m)) => return Ok(Expanded::Undefined(m)),
            Err(e) => return Err(format!("{raw}: {e}")),
        }
    } else {
        raw.to_string()
    };
    let path = PathBuf::from(&text);
    // the scratch macrospace holds no level, though its folder is named
    if levels.level_dir(Root::MacroConfig).is_none() && !levels.roots.iter().all(|(_, r)| matches!(r, Root::User | Root::Package)) {
        if let Some(config_dir) = microprotocol_util::macrospace_config_dir() {
            if path.starts_with(&config_dir) {
                return Ok(Expanded::Undefined(format!("{raw}: this session loads no macrospace level")));
            }
        }
    }
    if path.is_absolute() {
        return Ok(Expanded::Path(path));
    }
    match dir {
        Some(dir) => Ok(Expanded::Path(dir.join(path))),
        None => Err(format!("{raw}: a relative path needs the file that holds the line")),
    }
}

/// who a piece is for the record and the block it rides in (docs/instructions-pieces.md): its key, level and where it lives
#[derive(Clone, Debug)]
struct Meta {
    id: String,
    level: &'static str,
    path: String,
}

impl Meta {
    /// a file read below `root` at `names`
    fn of(root: Root, names: &[String], full: &Path) -> Meta {
        let (key, level, head) = match root {
            Root::User => ("user", "user", "$(user-config)/"),
            Root::MacroConfig => ("macro-config", "macrospace", "$(macrospace-config)/"),
            Root::MicroConfig => ("micro-config", "microspace", "$(microspace-config)/"),
            Root::Microspace => ("microspace", "microspace", "$/"),
            Root::Macrospace => ("macrospace", "macrospace", "$(macrospace)/"),
            Root::Loose => ("path", "microspace", ""),
            // a package folder is anywhere on disk: it is named by its full path, as a loose one is
            Root::Package => ("package", "microspace", ""),
        };
        let by_full_path = matches!(root, Root::Loose | Root::Package);
        let path = if by_full_path { full.display().to_string() } else { format!("{head}{}", names.join("/")) };
        let tail = if by_full_path { full.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { names.join(":") };
        Meta { id: format!("{key}:{tail}"), level, path }
    }

    /// a piece with no file: one list across the levels
    fn named(name: &str) -> Meta {
        Meta { id: name.to_string(), level: "all", path: name.to_string() }
    }
}

/// the id (and `path`) of a list piece: the first of its word keeps the bare name, a later one adds its place (`skills:2`)
fn list_id(name: &str, at: usize) -> String {
    if at == 0 { name.to_string() } else { format!("{name}:{}", at + 1) }
}

/// what reading one file came to
enum Got {
    Text { text: String, real: PathBuf, label: String, level: &'static str, meta: Meta },
    Missing,
    Refused(String),
}

/// one file of the chain of `SYSTEM-PROMPT.md`, broadest first
struct Link {
    label: String,
    text: String,
    path: PathBuf,
}

struct Engine<'a> {
    reader: &'a Reader,
    levels: Levels,
    loose: bool,
    seen: HashSet<PathBuf>,
    stack: Vec<PathBuf>,
    /// every part in order, as the old whole prompt had it: whether it is a piece, and its framed text
    parts: Vec<(bool, String)>,
    /// the pieces, a file's lines gathered under its id (a file with an include in the middle comes in two runs)
    pieces: Vec<Instructions>,
    scoped: Vec<Rule>,
    skills: Vec<Skill>,
    tree: Vec<Line>,
    warnings: Vec<String>,
    total: usize,
    error: Option<String>,
    chain: Vec<Link>,
    chain_at: usize,
    parent_hit: HashSet<usize>,
    no_parent: Vec<PathBuf>,
    /// the one row that stands for every `$(role)` line of an agent with no role has been shown
    no_role_shown: bool,
    /// how many `@cache-point` lines have run, and how many pieces there were at the last one that marked
    points: usize,
    marked_at: usize,
    /// how many `@rules-on-demand` and `@skills-manifest` lines have run (a later one's id carries its place)
    rule_lists: usize,
    skill_lists: usize,
    /// a skills list has been written, with the lead that says what to do with a skill
    skills_led: bool,
}

impl<'a> Engine<'a> {
    fn fail(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
    }

    fn apply(&mut self, policy: Policy, message: String) {
        match policy {
            Policy::Ok => {}
            Policy::Warn => self.warnings.push(message),
            Policy::Critical => self.fail(message),
        }
    }

    fn row(&mut self, depth: usize, text: impl Into<String>, note: impl Into<String>) {
        self.tree.push(Line { depth, text: text.into(), note: note.into() });
    }

    /// the row for a line whose path has no value: `undefined`, except that every `$(role)` line of an agent with no role
    /// shares one row, since that is the usual case and not a fault
    fn undefined_row(&mut self, depth: usize, shown: &str, raw: &str) {
        if self.levels.role.is_some() || !raw.contains("$(role)") {
            self.row(depth, shown, "undefined");
        } else if !self.no_role_shown {
            self.no_role_shown = true;
            self.row(depth, "$(role) lines", "no role (the agent has none)");
        }
    }

    /// the file at `path`, read below the nearest level root
    fn read_file(&self, path: &Path) -> Got {
        if std::fs::symlink_metadata(path).is_err() {
            return Got::Missing;
        }
        let Some((root, kind, names)) = self.levels.locate(path, false).or_else(|| {
            let parent = path.parent()?;
            let name = path.file_name()?.to_string_lossy().into_owned();
            self.loose.then(|| (parent.to_path_buf(), Root::Loose, vec![name]))
        }) else {
            return Got::Refused("it is under none of the level folders, `$/` or `$(macrospace)/`".into());
        };
        if let Some(why) = read_refusal(self.reader, path) {
            return Got::Refused(why);
        }
        let (name, dirs) = names.split_last().expect("a file has a name");
        let below: Vec<&str> = dirs.iter().map(String::as_str).collect();
        let before = (self.reader.refused().len(), self.reader.hard_linked().len(), self.reader.into_secrets().len());
        match self.reader.file_in(&Spot::under(&root, &below), name) {
            Some(text) => {
                let label = format!("{} [{}]", names.join("/"), kind.tag());
                let meta = if kind == Root::Loose { Meta::of(kind, &[], path) } else { self.levels.meta(kind, &names, path) };
                Got::Text { text, real: resolved(path.to_path_buf()), label, level: kind.tag(), meta }
            }
            None if before != (self.reader.refused().len(), self.reader.hard_linked().len(), self.reader.into_secrets().len()) => {
                Got::Refused("it is, or sits behind, a link or hard link that is not followed".into())
            }
            None => Got::Refused("it is not a text file this session may read".into()),
        }
    }

    /// a part of the stable prompt: the recipe's own text and the session notes
    fn stable(&mut self, label: &str, body: &str) {
        self.parts.push((false, framed(label, body)));
    }

    /// a piece: text that rides in an `<instructions>` block, not in the prompt
    fn piece(&mut self, meta: &Meta, label: &str, body: &str) {
        self.parts.push((true, framed(label, body)));
        let body = body.trim();
        match self.pieces.iter_mut().find(|p| p.id == meta.id) {
            Some(p) => {
                p.text.push_str("\n\n");
                p.text.push_str(body);
            }
            None => self.pieces.push(Instructions { id: meta.id.clone(), level: meta.level.into(), path: meta.path.clone(), text: body.to_string(), ..Default::default() }),
        }
    }

    /// the meta of a file found by its path (a rule's)
    fn meta_at(&self, path: &Path) -> Meta {
        match self.levels.locate(path, false) {
            Some((_, root, names)) => self.levels.meta(root, &names, path),
            None => Meta::of(Root::Loose, &[], path),
        }
    }

    /// emit the text gathered so far under its file's divider: stable for a prompt file, else a piece
    fn flush(&mut self, label: &str, pending: &mut String, kind: Kind, meta: Option<&Meta>) {
        let text = std::mem::take(pending);
        if text.trim().is_empty() {
            return;
        }
        let body = if kind == Kind::Agents { parse_front_matter(&text).1 } else { text };
        match meta {
            // every file is a piece, a prompt file too (113149): the stable prompt is the compiled-in `FROZEN`
            Some(meta) => self.piece(meta, label, &body),
            None => self.stable(label, &body),
        }
    }

    /// read a file's text: lines that are not directives gather under the file's divider, a directive acts where it stands
    fn run_text(&mut self, text: &str, label: &str, kind: Kind, dir: Option<&Path>, depth: usize, meta: Option<&Meta>) {
        if kind == Kind::Plain {
            match meta {
                Some(meta) => self.piece(meta, label, text),
                None => self.stable(label, text),
            }
            return;
        }
        let mut pending = String::new();
        let mut fenced = false;
        for line in text.split_inclusive('\n') {
            if self.error.is_some() {
                return;
            }
            let t = line.trim_start();
            if t.starts_with("```") || t.starts_with("~~~") {
                fenced = !fenced;
                pending.push_str(line);
                continue;
            }
            if fenced {
                pending.push_str(line);
                continue;
            }
            if let Some(rest) = line.strip_prefix("\\@") {
                pending.push('@');
                pending.push_str(rest);
                continue;
            }
            match parse_directive(line) {
                Some((word, rest)) if kind == Kind::Prompt || word == "include" => {
                    if !WORDS.contains(&word) {
                        self.fail(format!("{label}: `@{word}` is not a directive (a line of text that starts with @ is written \\@)"));
                        return;
                    }
                    self.flush(label, &mut pending, kind, meta);
                    if let Err(e) = self.directive(word, rest, dir, depth) {
                        self.fail(format!("{label}: `{}`: {e}", line.trim_end()));
                        return;
                    }
                }
                _ => pending.push_str(line),
            }
        }
        self.flush(label, &mut pending, kind, meta);
    }

    fn directive(&mut self, word: &str, rest: &str, dir: Option<&Path>, depth: usize) -> Result<(), String> {
        match word {
            "include" | "memory" => {
                let (paths, opts) = split_options(rest)?;
                let [path] = paths.as_slice() else { return Err(format!("@{word} takes one path")) };
                // a level's packages load before the level's own file; a role's memory stays the level's own
                if word == "include" {
                    if let Ok(Expanded::Path(p)) = expand(path, dir, &self.levels) {
                        for variant in self.levels.in_packages(&p) {
                            self.include_expr(&variant.to_string_lossy(), Opts { missing: Policy::Ok, ..opts }, false, dir, depth)?;
                        }
                    }
                }
                self.include_expr(path, opts, word == "memory", dir, depth)
            }
            "parent" => {
                self.parent_hit.insert(self.chain_at);
                if self.chain_at == 0 {
                    self.row(depth, "@parent", "this is the broadest file: no parent");
                } else {
                    self.run_chain(self.chain_at - 1, depth);
                }
                Ok(())
            }
            "session-notes" => {
                self.session_notes();
                Ok(())
            }
            "rules" | "skills" => {
                let (paths, opts) = split_options(rest)?;
                if paths.is_empty() || paths.len() > 2 {
                    return Err(format!("@{word} takes one folder, or two (the second replaces the first's entries by name)"));
                }
                // a level's packages load before the level's own folders
                let mut per_path: Vec<Vec<PathBuf>> = Vec::new();
                for raw in &paths {
                    if let Ok(Expanded::Path(p)) = expand(raw, dir, &self.levels) {
                        per_path.push(self.levels.in_packages(&p));
                    }
                }
                let count = per_path.iter().map(Vec::len).min().unwrap_or(0);
                for i in 0..count {
                    let variant: Vec<String> = per_path.iter().map(|v| v[i].to_string_lossy().into_owned()).collect();
                    self.gather(word == "rules", &variant, Opts { missing: Policy::Ok, ..opts }, dir, depth)?;
                }
                self.gather(word == "rules", &paths, opts, dir, depth)
            }
            "cache-point" => {
                self.points += 1;
                if self.points > MAX_CACHE_POINTS {
                    return Err(format!("a recipe holds at most {MAX_CACHE_POINTS} `@cache-point` lines"));
                }
                // marks the last piece since the previous point; with none, it marks nothing
                if self.pieces.len() > self.marked_at {
                    if let Some(last) = self.pieces.last_mut() {
                        last.cache_point = true;
                    }
                    self.marked_at = self.pieces.len();
                }
                Ok(())
            }
            "rules-on-demand" => {
                // only the rules the lines since the last of these gathered
                let scoped = std::mem::take(&mut self.scoped);
                let at = self.rule_lists;
                self.rule_lists += 1;
                if !scoped.is_empty() {
                    let mut body = String::from(ON_DEMAND_LEAD);
                    for rule in &scoped {
                        body.push_str(&format!("\n- **{}** {} --- {}", rule.name, rule.scope(), rule.path.display()));
                    }
                    self.piece(&Meta::named(&list_id("rules-on-demand", at)), "Rules on demand", &body);
                }
                Ok(())
            }
            "skills-manifest" => {
                let skills = std::mem::take(&mut self.skills);
                let at = self.skill_lists;
                self.skill_lists += 1;
                if !skills.is_empty() {
                    let mut body = String::new();
                    // the first list actually written leads, whatever its place (the shared list may be empty)
                    if !self.skills_led {
                        self.skills_led = true;
                        body.push_str("\nwhen a situation matches a skill, read its SKILL.md with read-file and follow it:\n");
                    }
                    // an agent with a role sees its own role's skills in full and the rest by name, grouped by folder (161915)
                    let scoped = self.levels.role.is_some();
                    if scoped && skills.iter().any(|s| !s.own) {
                        body.push_str("\nyour role's skills show their whole description; the others are named only, each at `FOLDER/NAME/SKILL.md`: read it when its name fits the situation\n");
                    }
                    let mut others: Vec<(PathBuf, Vec<&str>)> = Vec::new();
                    for skill in &skills {
                        if scoped && !skill.own {
                            let folder = skill.path.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
                            // the folder's own name, which the path uses (the front matter's `name:` may differ)
                            let dir_name = skill.path.parent().and_then(Path::file_name).and_then(|n| n.to_str()).unwrap_or(&skill.name);
                            match others.iter_mut().find(|(f, _)| *f == folder) {
                                Some((_, names)) => names.push(dir_name),
                                None => others.push((folder, vec![dir_name])),
                            }
                        } else {
                            body.push_str(&format!("\n\n- **{}** --- {}\n  full procedure: {}", skill.name, skill.description, skill.path.display()));
                        }
                    }
                    for (folder, names) in &others {
                        body.push_str(&format!("\n\nin {}: {}", folder.display(), names.join(", ")));
                    }
                    self.piece(&Meta::named(&list_id("skills", at)), "Skills", &body);
                }
                Ok(())
            }
            other => Err(format!("`@{other}` is not a directive")),
        }
    }

    fn session_notes(&mut self) {
        if microharness_config::anonymous::active() {
            self.piece(&Meta::named(NOTE_ANONYMOUS), "Anonymous session", &anonymous_note());
        }
        if let Some(note) = crate::file_mode::prompt_note() {
            self.piece(&Meta::named(NOTE_FILE), "File session", &note);
        }
        if let Some(safe) = config::is_loaded().then(|| config::cfg().safe_mode.as_ref()).flatten() {
            self.piece(&Meta::named(NOTE_SAFE_MODE), "Safe mode", &config::safe_mode::prompt_note(safe));
        }
        if let Some(note) = crate::emergency_provider::prompt_note() {
            self.piece(&Meta::named(NOTE_EMERGENCY), "Emergency mode", &note);
        }
    }

    /// `@include` and `@memory`: a path, or a glob of names in one folder
    fn include_expr(&mut self, raw: &str, opts: Opts, memory: bool, dir: Option<&Path>, depth: usize) -> Result<(), String> {
        let path = match expand(raw, dir, &self.levels)? {
            Expanded::Path(p) => p,
            Expanded::Undefined(why) => {
                self.undefined_row(depth, raw, raw);
                self.apply(opts.undefined, format!("{raw}: {why}"));
                return Ok(());
            }
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !name.contains(['*', '?', '[', '{']) {
            self.include_path(&path, raw, opts, memory, depth);
            return Ok(());
        }
        let Some(parent) = path.parent() else { return Err(format!("{raw}: no folder")) };
        let matches: Vec<PathBuf> = match self.levels.locate(parent, true).or_else(|| self.loose.then(|| (parent.to_path_buf(), Root::Loose, Vec::new()))) {
            Some((root, _, names)) => {
                let below: Vec<&str> = names.iter().map(String::as_str).collect();
                self.reader.open(&Spot::under(&root, &below)).and_then(|d| d.entries().ok()).unwrap_or_default().into_iter()
                    .map(|(n, _)| n.to_string_lossy().into_owned()).filter(|n| glob_matches(&name, n)).map(|n| parent.join(n)).collect()
            }
            None => Vec::new(),
        };
        if matches.is_empty() {
            self.row(depth, raw, "missing");
            self.apply(opts.missing, format!("{raw} matches no file"));
        }
        for m in matches {
            self.include_path(&m, &m.display().to_string(), opts, memory, depth);
        }
        Ok(())
    }

    fn include_path(&mut self, path: &Path, shown: &str, opts: Opts, memory: bool, depth: usize) {
        if depth > MAX_DEPTH {
            self.fail(format!("{shown}: includes nest more than {MAX_DEPTH} deep"));
            return;
        }
        match self.read_file(path) {
            Got::Missing => {
                self.row(depth, shown, "missing");
                self.apply(opts.missing, format!("{} is included but is not there", path.display()));
            }
            Got::Refused(why) => {
                self.row(depth, shown, format!("refused: {why}"));
                self.warnings.push(format!("{} is not included: {why}", path.display()));
            }
            Got::Text { text, real, label, level, meta } => {
                if self.stack.contains(&real) {
                    self.fail(format!("{shown} includes itself (a cycle through {})", real.display()));
                    return;
                }
                if !self.seen.insert(real.clone()) {
                    self.row(depth, shown, "repeat");
                    return;
                }
                if text.len() > MAX_FILE {
                    self.row(depth, shown, format!("refused: over {} KiB", MAX_FILE / 1024));
                    self.warnings.push(format!("{} is not included: it is over {} KiB", path.display(), MAX_FILE / 1024));
                    return;
                }
                self.total += text.len();
                if self.total > MAX_TOTAL {
                    self.fail(format!("{shown}: the prompt's files pass {} MiB in all", MAX_TOTAL / (1024 * 1024)));
                    return;
                }
                self.row(depth, shown, format!("{level}, sha {}, {} lines", &sha256_hex(&text)[..12], text.lines().count()));
                if memory {
                    let mut body = text.trim().to_string();
                    if text.lines().count() > MEMORY_PRUNE_LINES {
                        body.push_str(&format!("\n\n(this file is over {MEMORY_PRUNE_LINES} lines: prune it to about {MEMORY_PRUNE_LINES}, \
                                                keeping the dated entries that still hold and removing the stale ones)"));
                    }
                    self.piece(&meta, &label, &body);
                    return;
                }
                let kind = kind_of(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                self.stack.push(real);
                self.run_text(&text, &label, kind, path.parent(), depth + 1, Some(&meta));
                self.stack.pop();
            }
        }
    }

    /// `@rules` and `@skills`: one level's folders, the second replacing the first's entries by name
    fn gather(&mut self, rules: bool, paths: &[String], opts: Opts, dir: Option<&Path>, depth: usize) -> Result<(), String> {
        let shown = format!("@{} {}", if rules { "rules" } else { "skills" }, paths.join(" "));
        let mut group = Vec::new();
        for raw in paths {
            let path = match expand(raw, dir, &self.levels)? {
                Expanded::Path(p) => p,
                Expanded::Undefined(why) => {
                    self.undefined_row(depth, &shown, raw);
                    self.apply(opts.undefined, format!("{raw}: {why}"));
                    return Ok(());
                }
            };
            let spot = match self.levels.locate(&path, true) {
                Some((root, _, names)) => {
                    let below: Vec<&str> = names.iter().map(String::as_str).collect();
                    Spot::under(&root, &below)
                }
                None if self.loose => Spot::alone(&path),
                None => {
                    self.row(depth, &shown, "refused: under none of the level folders");
                    self.warnings.push(format!("{} is not read: it is under none of the level folders, `$/` or `$(macrospace)/`", path.display()));
                    return Ok(());
                }
            };
            if let Some(why) = std::fs::symlink_metadata(&path).ok().and_then(|_| read_refusal(self.reader, &path)) {
                self.row(depth, &shown, format!("refused: {why}"));
                self.warnings.push(format!("{} is not read: {why}", path.display()));
                return Ok(());
            }
            group.push(spot);
        }
        if group.iter().all(|s| self.reader.open(s).is_none()) {
            self.row(depth, &shown, "missing");
            self.apply(opts.missing, format!("{shown}: no such folder"));
            return Ok(());
        }
        let reader = self.reader;
        if rules {
            let found = overriding(reader, &group, |d| rules_in_dir(reader, d));
            self.row(depth, &shown, format!("{} rules", found.len()));
            for rule in found {
                if !self.seen.insert(rule.path.clone()) {
                    continue;
                }
                self.total += rule.body.len();
                if rule.scoped() {
                    self.scoped.push(rule);
                } else {
                    let meta = self.meta_at(&rule.path);
                    self.piece(&meta, &rule.name, &rule.body);
                }
            }
        } else {
            let found = overriding(reader, &group, |d| skills_in_dir(reader, d));
            self.row(depth, &shown, format!("{} skills", found.len()));
            // a folder named through `$(role)` holds the agent's own role's skills (075649)
            let own = self.levels.role.is_some() && paths.iter().any(|p| p.contains("$(role)"));
            for mut skill in found {
                if self.seen.insert(skill.path.clone()) {
                    skill.own = own;
                    self.skills.push(skill);
                }
            }
        }
        if self.total > MAX_TOTAL {
            return Err(format!("the prompt's files pass {} MiB in all", MAX_TOTAL / (1024 * 1024)));
        }
        Ok(())
    }

    /// the chain's file `idx`, whose lines run where `@parent` (or the entry) stands
    fn run_chain(&mut self, idx: usize, depth: usize) {
        if depth > MAX_DEPTH {
            self.fail(format!("includes nest more than {MAX_DEPTH} deep"));
            return;
        }
        let (label, text, path) = {
            let link = &self.chain[idx];
            (link.label.clone(), link.text.clone(), link.path.clone())
        };
        let real = resolved(path.clone());
        if self.stack.contains(&real) {
            self.fail(format!("{} includes itself (a cycle)", path.display()));
            return;
        }
        if !self.seen.insert(real.clone()) {
            self.row(depth, path.display().to_string(), "repeat");
            return;
        }
        self.row(depth, path.display().to_string(), format!("{}, sha {}, {} lines", label.rsplit(['[', ']']).nth(1).unwrap_or(""), &sha256_hex(&text)[..12], text.lines().count()));
        let before = self.chain_at;
        self.chain_at = idx;
        self.stack.push(real);
        let meta = self.meta_at(&path);
        self.run_text(&text, &label, Kind::Prompt, path.parent(), depth + 1, Some(&meta));
        self.stack.pop();
        self.chain_at = before;
        if idx > 0 && !self.parent_hit.contains(&idx) {
            self.no_parent.push(path);
        }
    }
}

/// the include lines of the shipped file, changed for what a test names: no instruction, memory or prompt files without
/// `agents`; a folder given for rules or skills in place of the default ones
fn block_for(spec: &Spec) -> String {
    let block = config::prompt_file::include_block();
    let quoted = |dirs: &[PathBuf], word: &str| dirs.iter().map(|d| format!("@{word} \"{}\" missing=ok\n", d.display())).collect::<String>();
    let mut out = String::new();
    let (mut rules_done, mut skills_done) = (false, false);
    for line in block.lines() {
        let word = parse_directive(line).map(|(w, _)| w);
        match word {
            Some("include" | "memory") if !spec.agents => {}
            Some("rules") => match spec.rules_dirs {
                Some(dirs) if !dirs.is_empty() => {
                    if !rules_done {
                        out.push_str(&quoted(dirs, "rules"));
                        rules_done = true;
                    }
                }
                _ => out.push_str(&format!("{line}\n")),
            },
            Some("skills") => match spec.skills_dirs {
                Some(dirs) if !dirs.is_empty() => {
                    if !skills_done {
                        out.push_str(&quoted(dirs, "skills"));
                        skills_done = true;
                    }
                }
                _ => out.push_str(&format!("{line}\n")),
            },
            _ => out.push_str(&format!("{line}\n")),
        }
    }
    out
}

/// the prompt for `base` (the user's `SYSTEM-PROMPT.md`, its body): from the narrowest level's file, if any level has one. A
/// broken recipe gives the binary's copy with the error in a safe-mode note
pub fn build(reader: &Reader, base: &str, spec: &Spec) -> Built {
    let built = attempt(reader, base, spec, false);
    let Some(error) = built.error.clone() else { return built };
    let mut fallback = attempt(reader, config::prompt_file::SHIPPED, &Spec { rules_dirs: None, skills_dirs: None, agents: spec.agents }, true);
    let note = format!("the prompt's recipe is broken, so this agent runs on the binary's copy of the system prompt, with no level's own \
                        prompt file: {error}\n\nfix the recipe (see `fx-microharness --check`, Prompt), then restart");
    fallback.whole = format!("{}\n\n{}", framed("Safe mode", &note), fallback.whole.trim_start());
    // the note leads the pieces (a piece, as the other session notes are), so the stable prompt stays the frozen text
    // (the safe-mode session note, when the config has one, is the same piece: this note goes ahead of its text)
    match fallback.pieces.iter().position(|p| p.id == NOTE_SAFE_MODE) {
        Some(at) => {
            let mut piece = fallback.pieces.remove(at);
            piece.text = format!("{note}\n\n{}", piece.text);
            fallback.pieces.insert(0, piece);
        }
        None => fallback.pieces.insert(0, Instructions { id: NOTE_SAFE_MODE.into(), level: "all".into(), path: NOTE_SAFE_MODE.into(), text: note.clone(), ..Default::default() }),
    }
    fallback.error = Some(error);
    fallback
}

fn attempt(reader: &Reader, base: &str, spec: &Spec, binary: bool) -> Built {
    let project = spec.agents || spec.rules_dirs.is_none_or(<[PathBuf]>::is_empty) || spec.skills_dirs.is_none_or(<[PathBuf]>::is_empty);
    let loose = spec.rules_dirs.is_some_and(|d| !d.is_empty()) || spec.skills_dirs.is_some_and(|d| !d.is_empty());
    let mut engine = Engine {
        reader,
        levels: Levels::current(project),
        loose,
        seen: HashSet::new(),
        stack: Vec::new(),
        parts: Vec::new(),
        pieces: Vec::new(),
        scoped: Vec::new(),
        skills: Vec::new(),
        tree: Vec::new(),
        warnings: Vec::new(),
        total: 0,
        error: None,
        chain: Vec::new(),
        chain_at: 0,
        no_role_shown: false,
        points: 0,
        marked_at: 0,
        rule_lists: 0,
        skill_lists: 0,
        skills_led: false,
        parent_hit: HashSet::new(),
        no_parent: Vec::new(),
    };
    // the user's file: the installed one (its body is `base`), or a legacy one with no directive, which gets the binary's lines
    let user_label = super::system_prompt_label();
    let text = if has_directives(base) {
        base.to_string()
    } else {
        engine.warnings.push(format!("{} has no include line (a file from before the includes): the binary's include lines are added to it \
                                      each start --- {} to get the shipped file, and move \
                                      your own text into {}", config::prompt_file::path().display(),
                                      microharness_config::install::reinstall_advice(microharness_config::install::root()), config::prompt_file::local_path().display()));
        format!("{}\n\n{}", base.trim_end(), config::prompt_file::include_block())
    };
    let shipped_block = config::prompt_file::include_block();
    let text = match text.trim_end().strip_suffix(shipped_block.trim_end()) {
        // a test's own folders, or no instruction files: swap the shipped lines for the ones it names
        Some(head) if spec.rules_dirs.is_some() || spec.skills_dirs.is_some() || !spec.agents => format!("{head}{}", block_for(spec)),
        _ => text,
    };
    engine.chain.push(Link { label: user_label, text, path: config::prompt_file::path() });
    if spec.agents && !binary && engine.levels.roots.iter().any(|(_, r)| !matches!(r, Root::User | Root::Package)) {
        for root in [Root::MacroConfig, Root::MicroConfig] {
            let Some(level) = engine.levels.level_dir(root).map(Path::to_path_buf) else { continue };
            match engine.read_file(&level.join(config::prompt_file::FILE_NAME)) {
                Got::Text { text, label, .. } => engine.chain.push(Link { label, text, path: level.join(config::prompt_file::FILE_NAME) }),
                Got::Missing => {}
                Got::Refused(why) => engine.warnings.push(format!("{} is not used: {why}", level.join(config::prompt_file::FILE_NAME).display())),
            }
        }
    }
    let entry = engine.chain.len() - 1;
    engine.chain_at = entry;
    engine.run_chain(entry, 0);
    let unreached = if spec.agents && !binary { unreached(&engine) } else { Vec::new() };
    let join = |keep: &dyn Fn(bool) -> bool| engine.parts.iter().filter(|(piece, _)| keep(*piece)).map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("\n\n");
    // the stable text is the frozen constant; the text in `engine.parts` that is not a piece (none, since every file and note is one)
    // would lead the whole prompt, as before
    let (prompt, whole) = (FROZEN.to_string(), join(&|_| true));
    Built { prompt, whole, pieces: engine.pieces, tree: engine.tree, warnings: engine.warnings, error: engine.error, unreached, no_parent: engine.no_parent }
}

/// the prompt files of the levels no line reached
fn unreached(engine: &Engine) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let names = ["SYSTEM-PROMPT.md", "SYSTEM-PROMPT.local.md", "AGENTS.md", "AGENTS.local.md", "MEMORY.md", "MEMORY.local.md"];
    for (dir, root) in &engine.levels.roots {
        for name in names {
            if *root == Root::Macrospace || *root == Root::Package || (*root == Root::Microspace && name != "AGENTS.md") {
                continue;
            }
            let path = dir.join(name);
            if path.is_file() && !engine.seen.contains(&resolved(path.clone())) {
                out.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;

