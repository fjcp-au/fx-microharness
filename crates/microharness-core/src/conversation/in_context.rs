//! Which rules and skills are in the model's context, and the rules on demand:
//! the scoped rules' text, attached to the first file-tool result on a path
//! they apply to.
//!
//! What is in context is read off the record: the current segment's entries
//! since this core started (a compaction opens a new segment; a fresh core
//! has only what its load gave it --- the claude core's seed clips tool
//! results, so a rule attached before a restart is not there). In it, a rule
//! or a skill counts once its file was read with read-file, and a rule once a
//! tool result carries its divider. The calls of the batch running now are
//! not recorded yet, so this session's own attachments count too.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use microprotocol as tp;
use microprotocol::entry::{Body, Entry, KIND_RETRACT};
use microprotocol_util::{sessionlog, workdir};
use regex::Regex;
use serde_json::{json, Map, Value};

use microharness_events::record;
use super::rules::{self, Rule, Skill};
use microharness_config::config;

/// the file tools whose `path` brings a rule
const FILE_TOOLS: [&str; 3] = ["read-file", "write-file", "edit-file"];

/// the tools whose read of a rule's or skill's own file puts it in context
const READ_TOOLS: [&str; 1] = ["read-file"];

/// the label a rule's attachment opens under, before its path
const ATTACHED_LABEL: &str = "rule ";

/// what counts from the record: the segment, and where this core's view of it starts
struct View {
    segment:  Option<PathBuf>,
    baseline: usize,
    /// this session's attachments and reads in that view, recorded or not
    seen:     BTreeSet<PathBuf>,
}

static VIEW: Mutex<View> = Mutex::new(View { segment: None, baseline: 0, seen: BTreeSet::new() });

/// the rules and skills in context, by their resolved files
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    pub rules:  BTreeSet<PathBuf>,
    pub skills: BTreeSet<PathBuf>,
}

/// a core started: it has seen none of the current segment's tool results
/// but what its load carried --- counted afresh from here
pub fn core_started() {
    let mut view = VIEW.lock().expect("view lock");
    view.segment = record::segment_path();
    view.baseline = record::entries().len();
    view.seen.clear();
}

/// the entries this core has in context, and this session's own marks; a new
/// segment (a compaction) starts the view over
fn current_view() -> (Vec<Entry>, BTreeSet<PathBuf>) {
    let segment = record::segment_path();
    let entries = record::entries();
    let mut view = VIEW.lock().expect("view lock");
    if view.segment != segment {
        view.segment = segment;
        view.baseline = 0;
        view.seen.clear();
    }
    (entries[view.baseline.min(entries.len())..].to_vec(), view.seen.clone())
}

fn mark(path: PathBuf) {
    VIEW.lock().expect("view lock").seen.insert(path);
}

/// what is in context now
pub fn loaded() -> Loaded {
    let (entries, seen) = current_view();
    let skills = rules::load_skills();
    let mut loaded = from_entries(&entries, &rules::load_rules(), &skills, &|p| resolve_tool_path(p));
    for path in seen {
        match skills.iter().any(|s| s.path == path) {
            true => loaded.skills.insert(path),
            false => loaded.rules.insert(path),
        };
    }
    loaded
}

/// the rules and skills a run of entries brought into context: a read-file of
/// the file (a result that is not an error), and a rule's attachment divider
/// in any tool result. Retracted entries are not in context
pub fn from_entries(entries: &[Entry], rules: &[Rule], skills: &[Skill], resolve: &dyn Fn(&str) -> PathBuf) -> Loaded {
    let withdrawn: BTreeSet<u64> = entries.iter().filter(|e| e.kind() == KIND_RETRACT)
        .filter_map(|e| e.get("of").and_then(Value::as_u64)).collect();
    let mut reads: Vec<(String, PathBuf)> = Vec::new();
    let mut loaded = Loaded::default();
    for entry in entries.iter().filter(|e| !e.seq().is_some_and(|s| withdrawn.contains(&s))) {
        match entry.body() {
            Body::ToolCall { call_id, tool, arguments }
                if READ_TOOLS.contains(&base(&tool)) && !tp::arg_str(&arguments, "path").trim().is_empty() => {
                reads.push((call_id, resolve(&tp::arg_str(&arguments, "path"))));
            }
            Body::ToolResult { call_id, content, .. } => {
                loaded.rules.extend(attached_paths(&content));
                if is_error(&content) {
                    continue;
                }
                let Some((_, path)) = reads.iter().find(|(id, _)| *id == call_id) else { continue };
                if rules.iter().any(|r| r.path == *path) {
                    loaded.rules.insert(path.clone());
                }
                if skills.iter().any(|s| s.path == *path) {
                    loaded.skills.insert(path.clone());
                }
            }
            _ => {}
        }
    }
    loaded
}

/// a tool's name without its `-unsandboxed` twin suffix
fn base(tool: &str) -> &str {
    tool.strip_suffix("-unsandboxed").unwrap_or(tool)
}

/// the toolbox's error results, and a declined call's
fn is_error(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("error") || text.starts_with("declined")
}

fn attached_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(&format!(r"(?m)^== {}.* --- (/.*)$", regex::escape(ATTACHED_LABEL))).unwrap())
}

/// the rule files whose attachment dividers a tool result carries
fn attached_paths(text: &str) -> Vec<PathBuf> {
    attached_re().captures_iter(text).map(|c| PathBuf::from(&c[1])).collect()
}

/// a file tool's `path` as the toolbox resolves it: `~` expanded, a relative
/// one under the conversation's working directory, symlinks resolved
pub fn resolve_tool_path(path: &str) -> PathBuf {
    let given = PathBuf::from(microprotocol_util::expanduser(path));
    let root = PathBuf::from(&config::cfg().microspace);
    let absolute = if given.is_absolute() { given } else { workdir::resolve(&root, &crate::workdir::current()).join(given) };
    microprotocol_util::realpath(&absolute)
}

/// what a glob is matched against: the path relative to the microspace root
/// when it is inside it, else the whole path
fn glob_subject(path: &Path) -> String {
    let root = microprotocol_util::realpath(Path::new(&config::cfg().microspace));
    match path.strip_prefix(&root) {
        Ok(inside) => inside.to_string_lossy().into_owned(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// a file tool's result, with the text of every scoped rule its path falls
/// under that is not in context yet; a failed call brings none. A read of a
/// rule's or skill's own file marks it
pub fn attach(tool: &str, args: &Map<String, Value>, text: String) -> String {
    let tool = base(tool);
    if !FILE_TOOLS.contains(&tool) || is_error(&text) || tp::arg_str(args, "path").trim().is_empty() {
        return text;
    }
    // read-only calls run beside each other: what is in context is checked and marked as one step,
    // or two reads under one rule would both deliver it
    static ATTACHING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = ATTACHING.lock().unwrap_or_else(|e| e.into_inner());
    let path = resolve_tool_path(&tp::arg_str(args, "path"));
    let rules = rules::load_rules();
    if READ_TOOLS.contains(&tool) {
        let read = rules.iter().find(|r| r.path == path).map(|r| ("rule", r.name.clone()))
            .or_else(|| rules::load_skills().into_iter().find(|s| s.path == path).map(|s| ("skill", s.name)));
        if let Some((kind, name)) = read {
            mark(path.clone());
            sessionlog::log("in-context", json!({"kind": kind, "name": name, "path": path.display().to_string()}));
        }
    }
    let subject = glob_subject(&path);
    let due: Vec<&Rule> = rules.iter().filter(|r| r.scoped() && r.applies_to(&subject)).collect();
    if due.is_empty() {
        return text;
    }
    let loaded = loaded();
    let mut text = text;
    for rule in due.into_iter().filter(|r| !loaded.rules.contains(&r.path)) {
        text.push_str(&attachment(rule));
        mark(rule.path.clone());
        sessionlog::log("rule-attached", json!({"rule": rule.name, "path": rule.path.display().to_string(), "for": subject}));
    }
    text
}

/// a rule's text as a tool result carries it, under a divider naming it
pub fn attachment(rule: &Rule) -> String {
    format!("\n{}", rules::framed(&format!("{ATTACHED_LABEL}{} {} --- {}", rule.name, rule.scope(), rule.path.display()), &rule.body))
}

#[cfg(test)]
mod tests;
