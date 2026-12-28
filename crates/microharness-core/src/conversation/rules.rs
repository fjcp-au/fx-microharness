//! Rules and skills: user-authored markdown, assembled into the system prompt
//! at startup.
//!
//! Rules are instruction files, optionally scoped by front-matter `paths:`
//! globs: an unscoped rule goes into the prompt in full, a scoped one only as
//! a listing (name, globs, path), its text arriving with the file-tool results
//! it applies to (`conversation::in_context`). Skills are on-demand
//! procedures --- only their manifest (name, description, SKILL.md path) is
//! injected, and the model reads the body via read-file when triggered.
//! Sources, in order: the global config dir, then the microspace.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use microharness_config::config;
use microharness_convos::confined::Dir;

mod prompt_files;
pub mod recipe;

pub use prompt_files::{Reader, Refused, Spot};

pub struct Rule {
    pub name: String,
    /// empty = always applies
    pub globs: Vec<String>,
    pub body: String,
    /// the file it came from, resolved (an AGENTS.md too)
    pub path: PathBuf,
}

impl Rule {
    /// a rule scoped to paths: on demand, not in the prompt
    pub fn scoped(&self) -> bool {
        !self.globs.is_empty()
    }

    /// its globs, as its prompt row and its attachment show them
    pub fn scope(&self) -> String {
        format!("(applies to: {})", self.globs.join(", "))
    }

    /// does `path` (relative to the microspace root when inside it, else
    /// absolute) fall under one of its globs
    pub fn applies_to(&self, path: &str) -> bool {
        self.globs.iter().any(|g| glob_matches(g, path))
    }
}

/// a `paths:` glob against a `/`-separated path: `**` spans directories (`**/`
/// also none), `*` and `?` stay within one, `{a,b}` is either, and a trailing
/// `/` means everything under the directory. An absolute path outside the
/// microspace is matched whole, so `**/*.py` still finds it
pub fn glob_matches(glob: &str, path: &str) -> bool {
    let glob = match glob.strip_suffix('/') {
        Some(dir) => format!("{dir}/**"),
        None => glob.to_string(),
    };
    let mut re = String::from("^");
    let mut braces = 0;
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    chars.next();
                    re.push_str("(?:.*/)?");
                } else {
                    re.push_str(".*");
                }
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            '{' => {
                braces += 1;
                re.push_str("(?:");
            }
            '}' if braces > 0 => {
                braces -= 1;
                re.push(')');
            }
            ',' if braces > 0 => re.push('|'),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    regex::Regex::new(&re).is_ok_and(|r| r.is_match(path))
}

pub struct Skill {
    pub name: String,
    pub description: String,
    /// resolved SKILL.md path: the model fetches the body on demand
    pub path: PathBuf,
    /// from the agent's own role's `skills/` folders (075649): listed in full, where the others are named only, grouped by folder
    pub own: bool,
}

/// a front-matter value: `['a', b]` -> list, a quoted string -> string
#[derive(Debug, Clone, PartialEq)]
pub enum Meta {
    Text(String),
    List(Vec<String>),
}

fn parse_value(value: &str) -> Meta {
    if value.starts_with('[') && value.ends_with(']') && value.len() >= 2 {
        let inner = value[1..value.len() - 1].trim();
        if inner.is_empty() {
            return Meta::List(Vec::new());
        }
        return Meta::List(inner.split(',').map(|i| i.trim().trim_matches(['\'', '"']).to_string()).collect());
    }
    Meta::Text(value.trim().trim_matches(['\'', '"']).to_string())
}

/// split leading '---' front matter from a markdown body (lenient: no front
/// matter or an unterminated block -> the whole text is the body)
pub fn parse_front_matter(text: &str) -> (Vec<(String, Meta)>, String) {
    let lines = microprotocol_util::pyfmt::splitlines_keepends(text);
    if lines.first().is_none_or(|l| l.trim() != "---") {
        return (Vec::new(), text.to_string());
    }
    for i in 1..lines.len() {
        if lines[i].trim() != "---" {
            continue;
        }
        let mut meta = Vec::new();
        for line in &lines[1..i] {
            if let Some((key, value)) = line.split_once(':') {
                let key = key.trim().to_string();
                let value = parse_value(value.trim());
                match meta.iter_mut().find(|(k, _)| *k == key) {
                    Some(slot) => slot.1 = value,
                    None => meta.push((key, value)),
                }
            }
        }
        return (meta, lines[i + 1..].concat().trim_start_matches('\n').to_string());
    }
    (Vec::new(), text.to_string())
}

fn meta_get<'a>(meta: &'a [(String, Meta)], key: &str) -> Option<&'a Meta> {
    meta.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn meta_str(meta: &[(String, Meta)], key: &str, fallback: &str) -> String {
    match meta_get(meta, key) {
        Some(Meta::Text(s)) => s.clone(),
        Some(Meta::List(items)) => items.join(", "),
        None => fallback.to_string(),
    }
}

/// the directories of one level's `subdir`: the shared one, then its `.local`
/// twin (gitignored, this machine's), which replaces a same-named entry of the shared one
fn level_dirs(base: &Path, subdir: &str) -> Vec<Spot> {
    vec![Spot::under(base, &[subdir]), Spot::under(base, &[&format!("{subdir}.local")])]
}

/// the default `subdir` directories, a group per level in injection order, the user's, the macrospace's (when there is one)
/// then the microspace's, each level's shared directory then its `.local` one
fn rule_dirs(subdir: &str) -> Vec<Vec<Spot>> {
    let anonymous = microharness_config::anonymous::active();
    let dotdir = config::cfg().microspace_dotdir.clone();
    let packages = config::packages::session_or_none(&dotdir, anonymous);
    // a level's packages come before the level's own folders
    let mut dirs = config::packages::with_packages(&packages, "user", &config::config_dir());
    if !anonymous {
        if let Some(dir) = microprotocol_util::macrospace_level_dir() {
            dirs.extend(config::packages::with_packages(&packages, "macrospace", &dir));
        }
    }
    dirs.extend(config::packages::with_packages(&packages, "microspace", &dotdir));
    dirs.iter().map(|dir| level_dirs(dir, subdir)).collect()
}

/// the instructions files in injection order, broadest first, so the
/// narrower read last: the user level (`$(user-config)/`), the macrospace's
/// (`$(macrospace-config)/`, when the microspace is in one), then the
/// microspace's (`$(microspace-config)/`, with the repo's own `$/AGENTS.md`
/// before its `.local`); each level's `AGENTS.md`, then its gitignored
/// `AGENTS.local.md`. Each with the label its divider shows
pub fn agents_md_sources() -> Vec<Source> {
    let pair = |dir: &Path, level: &str| [Source::new(dir, "AGENTS.md", format!("AGENTS.md [{level}]")),
                                          Source::new(dir, "AGENTS.local.md", format!("AGENTS.local.md [{level}]"))];
    // a level's packages come before the level's own files
    let micro = config::cfg().microspace_dotdir.clone();
    let packages = config::packages::session_or_none(&micro, microharness_config::anonymous::active());
    let packaged = |level: &str| -> Vec<Source> {
        config::packages::of(&packages, level).iter().flat_map(|p| pair(p, &format!("{level} package"))).collect()
    };
    let user = config::config_dir();
    let mut out: Vec<Source> = packaged("user");
    out.extend(pair(&user, "user"));
    if let Some(macrospace) = microprotocol_util::macrospace_config_dir() {
        out.extend(packaged("macrospace"));
        out.extend(pair(&macrospace, "macrospace"));
    }
    out.extend(packaged("microspace"));
    let [shared, local] = pair(&micro, "microspace");
    out.push(shared);
    out.push(Source::new(Path::new(&config::cfg().microspace), "AGENTS.md", "AGENTS.md [microspace root]".into()));
    out.push(local);
    out
}

/// one file of the prompt: the root it is read below (one agents cannot write), its name, and the label its divider shows.
/// A root is opened by its realpath (`Spot::alone`), and that is safe for the config folders: the shipped chain allows a command
/// to write only the files and folders below `$(microspace-config)/` (`AGENTS.md`, `rules/`, `skills/`...), and denies writes
/// to `$/` itself, as a folder (not the files in it), to its config folder as a folder, and to the macrospace, so it cannot rename or replace a config folder itself (`mv .microspace x; ln -s ~ .microspace`);
/// a microspace that opens `$/` or its config folder to writes in its own rules takes that risk on
pub struct Source {
    root: PathBuf,
    name: String,
    label: String,
}

impl Source {
    fn new(root: &Path, name: &str, label: String) -> Source {
        Source { root: root.to_path_buf(), name: name.to_string(), label }
    }

    /// its text and its realpath, when it is there and may be read (a link only to a declared target)
    fn read(&self, reader: &Reader) -> Option<(String, PathBuf)> {
        let dir = reader.open(&Spot::alone(&self.root))?;
        let text = reader.file(&dir, OsStr::new(&self.name))?;
        Some((text, resolved(dir.join(&self.name))))
    }
}

pub fn load_rules() -> Vec<Rule> {
    load_rules_from(None, true)
}

/// None or an empty list means the default dirs; a given directory is a group of its own
fn dirs_or_default(dirs: Option<&[PathBuf]>, subdir: &str) -> Vec<Vec<Spot>> {
    match dirs {
        Some(d) if !d.is_empty() => d.iter().map(|dir| vec![Spot::alone(dir)]).collect(),
        _ => rule_dirs(subdir),
    }
}

/// `items_of` each of a group's directories, in order, minus the entries a later
/// directory of the group names too: the `.local` one's replaces the shared one's
fn overriding<T>(reader: &Reader, group: &[Spot], items_of: impl Fn(&Dir) -> Vec<(String, T)>) -> Vec<T> {
    let per_dir: Vec<Vec<(String, T)>> = group.iter().map(|spot| reader.open(spot).map(|dir| items_of(&dir)).unwrap_or_default()).collect();
    let names: Vec<Vec<String>> = per_dir.iter().map(|items| items.iter().map(|(n, _)| n.clone()).collect()).collect();
    let mut out = Vec::new();
    for (i, items) in per_dir.into_iter().enumerate() {
        out.extend(items.into_iter().filter(|(n, _)| !names[i + 1..].iter().any(|later| later.contains(n))).map(|(_, t)| t));
    }
    out
}

/// load rules from `dirs` (None or empty: the global and microspace rules/ and
/// rules.local/ dirs, a `.local` file replacing a shared one of its name); empty globs = always applies. agents=false skips the AGENTS.md files.
pub fn load_rules_from(dirs: Option<&[PathBuf]>, agents: bool) -> Vec<Rule> {
    load_rules_with(&Reader::new(), dirs, agents)
}

fn load_rules_with(reader: &Reader, dirs: Option<&[PathBuf]>, agents: bool) -> Vec<Rule> {
    let mut rules: Vec<Rule> = Vec::new();
    if agents {
        for source in agents_md_sources() {
            if let Some((text, path)) = source.read(reader) {
                // one file at two levels (a symlink) is read once, at the first
                if rules.iter().any(|r| r.path == path) {
                    continue;
                }
                let (_, body) = parse_front_matter(&text);
                rules.push(Rule { name: source.label, globs: Vec::new(), body: body.trim().to_string(), path });
            }
        }
    }
    for group in dirs_or_default(dirs, "rules") {
        rules.extend(overriding(reader, &group, |dir| rules_in_dir(reader, dir)));
    }
    rules
}

/// the rules of one directory, each with its file name
fn rules_in_dir(reader: &Reader, dir: &Dir) -> Vec<(String, Rule)> {
    let mut out = Vec::new();
    for md in reader.files_with(dir, "md") {
        let Some(text) = reader.file(dir, &md) else { continue };
        let (meta, body) = parse_front_matter(&text);
        let globs = match meta_get(&meta, "paths") {
            Some(Meta::List(items)) => items.clone(),
            Some(Meta::Text(s)) if !s.is_empty() => vec![s.clone()],
            _ => Vec::new(),
        };
        let name = md.to_string_lossy().into_owned();
        out.push((name.clone(), Rule { name, globs, body: body.trim().to_string(), path: resolved(dir.join(&md)) }));
    }
    out
}

/// a rule that says it is a template (`template: true` in its front matter): a file to copy and
/// fill in, which `--check` leaves unremarked. The rule is loaded like any other
fn is_template(meta: &[(String, Meta)]) -> bool {
    matches!(meta_get(meta, "template"), Some(Meta::Text(s)) if s.eq_ignore_ascii_case("true"))
}

/// what is likely wrong with each rule file of `dir`, for `--check`: front matter opened
/// and never closed (the whole file would then be the rule's text, `paths:` and all), and a
/// `paths:` with no globs (the rule then applies everywhere, not nowhere). A template rule is not remarked on
fn rule_findings_in_dir(reader: &Reader, dir: &Dir) -> Vec<String> {
    let mut out = Vec::new();
    for name in reader.files_with(dir, "md") {
        let md = dir.join(&name);
        let Some(text) = reader.file(dir, &name) else { continue };
        let (meta, _) = parse_front_matter(&text);
        if is_template(&meta) {
            continue;
        }
        let lines = microprotocol_util::pyfmt::splitlines_keepends(&text);
        if lines.first().is_some_and(|l| l.trim() == "---") && !lines[1..].iter().any(|l| l.trim() == "---") {
            out.push(format!("rule {}: front matter opened with --- and never closed, so the whole file is the rule's text \
                              (a template meant to be copied says so with `template: true`)", md.display()));
            continue;
        }
        let empty = match meta_get(&meta, "paths") {
            Some(Meta::List(items)) => items.iter().all(String::is_empty),
            Some(Meta::Text(s)) => s.is_empty(),
            None => false,
        };
        if empty {
            out.push(format!("rule {}: `paths:` lists no globs, so the rule applies everywhere (remove the key, or give it \
                              globs; a template meant to be copied says so with `template: true`)", md.display()));
        }
    }
    out
}

/// every finding in the rule files of the default rules directories (`--check`)
pub fn check_rules() -> Vec<String> {
    let reader = Reader::new();
    rule_dirs("rules").iter().flatten().filter_map(|spot| reader.open(spot)).flat_map(|dir| rule_findings_in_dir(&reader, &dir)).collect()
}

/// the skills of one directory, each with its directory's name
fn skills_in_dir(reader: &Reader, dir: &Dir) -> Vec<(String, Skill)> {
    let mut out = Vec::new();
    for name in reader.folders(dir) {
        let Some(skill_dir) = reader.folder(dir, &name) else { continue };
        let Some(text) = reader.file(&skill_dir, OsStr::new("SKILL.md")) else { continue };
        let (meta, _) = parse_front_matter(&text);
        let dir_name = name.to_string_lossy().into_owned();
        out.push((dir_name.clone(), Skill {
            name: meta_str(&meta, "name", &dir_name),
            description: meta_str(&meta, "description", ""),
            path: resolved(skill_dir.join("SKILL.md")),
            own: false,
        }));
    }
    out
}

/// the skills manifest --- bodies are deliberately not read
pub fn load_skills() -> Vec<Skill> {
    load_skills_from(None)
}

/// the skills manifest from `dirs` (None or empty: the global and microspace skills/ and skills.local/ dirs)
pub fn load_skills_from(dirs: Option<&[PathBuf]>) -> Vec<Skill> {
    load_skills_with(&Reader::new(), dirs)
}

fn load_skills_with(reader: &Reader, dirs: Option<&[PathBuf]>) -> Vec<Skill> {
    let mut skills = Vec::new();
    for group in dirs_or_default(dirs, "skills") {
        skills.extend(overriding(reader, &group, |dir| skills_in_dir(reader, dir)));
    }
    skills
}

/// a rule's or skill's file, symlinks resolved, as reads of it are compared (and shown: it was opened without one followed)
fn resolved(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// the links the prompt's sources hold that are not followed, each as a start-up warning: a link whose target the user has not
/// declared (in tier 2, with a read allow) might have been planted by a sandboxed command, and what it leads to stays out of the prompt;
/// and each link that leads into a path the shipped rules deny as a secret (`~/.ssh/`), which is never followed
pub fn link_findings() -> Vec<String> {
    let check = prompt_check();
    let mut out = check.links;
    out.extend(check.built.warnings);
    out.extend(check.built.error.map(|e| format!("the prompt's recipe is broken, so the binary's copy of the system prompt is used: {e}")));
    out
}

/// the prompt built once for `--check`: the recipe's tree and findings, and the links its sources hold that are not followed
pub struct PromptCheck {
    pub built: recipe::Built,
    pub links: Vec<String>,
    /// the `[toolbox.links]` line for each link the sources hold that is not declared
    pub undeclared: Vec<String>,
}

pub fn prompt_check() -> PromptCheck {
    let reader = Reader::new();
    let base = if config::is_loaded() { config::cfg().system_prompt.as_str() } else { "" };
    let mut built = build_with(&reader, base, None, None, true);
    let hard = reader.hard_linked().into_iter().map(|(path, links)| prompt_files::hard_link_warning(&path, links));
    let secret = reader.into_secrets().into_iter().map(|(link, real, secret)| prompt_files::secret_link_warning(&link, &real, &secret));
    let undeclared = reader.refused().iter().filter_map(Refused::entry).collect();
    let links: Vec<String> = reader.refused().iter().map(Refused::warning).chain(hard).chain(secret).collect();
    // a file the reader refused is said once: by its own finding, not again as an include the recipe could not make
    let subject = |text: &str| text.split(" is ").next().unwrap_or_default().to_string();
    built.warnings.retain(|w| !(w.contains(" is not included: ") && links.iter().any(|l| subject(l) == subject(w))));
    PromptCheck { built, links, undeclared }
}

/// one prompt piece under a provenance divider
pub fn framed(label: &str, body: &str) -> String {
    let rule = "=".repeat(79);
    format!("\n{rule}\n== {label}\n{rule}\n\n{}\n", body.trim())
}

/// assemble the full system prompt: base + AGENTS.md pieces + unscoped rule
/// files + the listing of the scoped ones + skills manifest, every piece
/// framed by a divider naming what it is and where it came from. Nothing per session or per release: the prompt heads
/// every request, so a change rewrites the whole cached conversation behind it
/// (the version and provider ride on the session line instead,
/// `cores::link::session_line`). The curated scripts have no manifest here:
/// each is a tool, whose definition carries its description, arguments, stdin
/// and stdout, so a list here would only repeat it, and rewrite the prompt
/// with every script change
pub fn build_system_prompt(base: &str) -> String {
    build_system_prompt_from(base, None, None, true)
}

/// the prompt as the core is sent it, and the pieces that ride in `<instructions>` blocks instead: the stable text is
/// the frozen text (`recipe::FROZEN`, compiled in, the same bytes for every agent and release until it is edited by hand)
/// and every other thing (the include files of the recipe, the user's `SYSTEM-PROMPT.md`, the session notes, memory, rules
/// and lists) is a piece (docs/instructions-pieces.md). `build_system_prompt` is the whole in the old single text
pub fn build_split(base: &str) -> (String, Vec<microprotocol::entry::Instructions>) {
    let built = build_with(&Reader::new(), base, None, None, true);
    (built.prompt, built.pieces)
}

/// the stable system prompt alone (see `build_split`)
pub fn stable_prompt(base: &str) -> String {
    build_split(base).0
}

/// build_system_prompt with every source overridable (None or empty: the
/// default dirs)
pub fn build_system_prompt_from(base: &str, rules_dirs: Option<&[PathBuf]>, skills_dirs: Option<&[PathBuf]>,
                                agents: bool) -> String {
    build_with(&Reader::new(), base, rules_dirs, skills_dirs, agents).whole
}

/// the prompt as the recipe makes it, with the tree and what is wrong with it: `--check`'s Prompt section
pub fn prompt_report(base: &str) -> recipe::Built {
    build_with(&Reader::new(), base, None, None, true)
}

fn build_with(reader: &Reader, base: &str, rules_dirs: Option<&[PathBuf]>, skills_dirs: Option<&[PathBuf]>, agents: bool) -> recipe::Built {
    recipe::build(reader, base, &recipe::Spec { rules_dirs, skills_dirs, agents })
}

/// the memory files, in injection order, broadest level first, with the label each divider shows: each level's committed
/// `MEMORY.md`, then its `MEMORY.local.md` (gitignored, this machine's)
pub fn memory_sources() -> Vec<Source> {
    let mut levels: Vec<(PathBuf, &str)> = vec![(config::config_dir(), "user")];
    if !microharness_config::anonymous::active() {
        levels.extend(microprotocol_util::macrospace_level_dir().map(|dir| (dir, "macrospace")));
    }
    levels.push((config::cfg().microspace_dotdir.clone(), "microspace"));
    levels.iter().flat_map(|(dir, level)| ["MEMORY.md", "MEMORY.local.md"].map(|n| Source::new(dir, n, format!("{n} [{level}]")))).collect()
}

/// a memory file longer than this many lines gets a note under its divider asking for a prune
pub const MEMORY_PRUNE_LINES: usize = 200;

/// the system prompt's divider: the installed file's, or the binary's copy
/// standing in for a missing one
fn system_prompt_label() -> String {
    let from_file = config::is_loaded() && config::cfg().system_prompt_state != config::prompt_file::State::Missing;
    format!("{} [{}]", config::prompt_file::FILE_NAME, if from_file { "user" } else { "built in" })
}

/// what an anonymous session's prompt says of it: where
/// `$(microspace-config)/` is, and that only the user-level config applies
fn anonymous_note() -> String {
    let c = config::cfg();
    format!("\nThis session is anonymous: its folder `$/` ({}) has no `.microspace/`, and MICA writes nothing into it.\n\n\
             - `$(microspace-config)/` is {}/, outside the folder: it holds this folder's conversations, memory file and \
             transfer dir\n\
             - only the user-level config applies, so the sandbox rules are its alone; what they do not grant \
             (writing in the folder, most likely) is refused\n\
             - the instructions are the user level's (and the macrospace's, if the folder is in one) plus the folder's \
             own `AGENTS.md`, if it has one",
            c.microspace, c.microspace_dotdir.display())
}

/// the lead of the scoped rules' listing
const ON_DEMAND_LEAD: &str = "each of these rules applies to the paths its globs match. Its text comes with the result of the \
first read-file, write-file or edit-file call on a matching path since the context was last compacted, under a divider \
naming the rule; before changing a matching file any other way (run-shell), read the rule with read-file:\n";

#[cfg(test)]
mod tests;
