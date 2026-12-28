//! The audit log's entries this agent writes (fx-microprotocol's `docs/audit-log.md`): a `tool-call`
//! when a call ends, who is writing, and the warning at an approval that would reach the log.
//! The writing itself, and the `approval` entries, are `microharness_events::audit`'s.

use std::cell::RefCell;
use std::path::Path;

use microprotocol_util::audit::{self, Who};
use serde_json::{json, Map, Value};

use microharness_config::config;
use microharness_events::events;
use crate::conversation;
use crate::wall_instant::WallInstant;

/// how a tool call ended, for the entry's `outcome`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Error,
    Declined,
    Interrupted,
}

impl Outcome {
    fn word(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Declined => "declined",
            Outcome::Interrupted => "interrupted",
        }
    }
}

/// a `tool-call` entry, from the call (made plain: its base name, `unsandboxed` taken out of `args`, and
/// `sandboxed` the call's one value) and its end: `started` is when it was read off the wire,
/// and `exit_code` is the shell's, from [`exit_code_for`]; the result itself is never kept
pub fn record_tool_call(tool: &str, call_id: &Value, args: &Map<String, Value>, sandboxed: bool, ran: Ran) {
    let mut fields = tool_call_fields(tool, call_id, args, sandboxed, ran.outcome, ran.started.elapsed().as_millis(), ran.exit_code);
    put_saved(&mut fields, take_saved());
    put_gate(&mut fields, take_gate());
    if ran.direct {
        fields.insert("direct".into(), json!(true)); // the call ran with direct_output; omitted otherwise
    }
    microharness_events::audit::tool_call(fields);
}

/// how a call ended, for its `tool-call` entry: `started` is when it was read off the wire, `exit_code` the
/// shell's, `direct` whether it ran with direct_output
pub struct Ran {
    pub outcome: Outcome,
    pub started: WallInstant,
    pub exit_code: Option<i64>,
    pub direct: bool,
}

thread_local! {
    /// the file this thread's call saved its result to, and its size: a call runs
    /// and is recorded on one thread, so `record_tool_call` takes it
    static SAVED: RefCell<Option<(String, u64)>> = const { RefCell::new(None) };
    /// the gate this thread's call to a slash command met: asked, and where the gate came from
    static GATE: RefCell<Option<(bool, String)>> = const { RefCell::new(None) };
}

/// note the gate the call being served met, a slash command's, for its `tool-call` entry: `asked` (the human's y/N) or
/// not, and where the gate came from (the file whose [tools] list set it, or `default`, the gate in code)
pub fn note_gate(asked: bool, source: &str) {
    GATE.with(|g| *g.borrow_mut() = Some((asked, source.to_string())));
}

/// the gate noted for this thread's call, taken once
pub(crate) fn take_gate() -> Option<(bool, String)> {
    GATE.with(|g| g.borrow_mut().take())
}

/// the entry's `gate` (`asked` or `allowed`) and `gate_source` fields, when the call met a slash command's gate
fn put_gate(fields: &mut Map<String, Value>, gate: Option<(bool, String)>) {
    if let Some((asked, source)) = gate {
        fields.insert("gate".into(), json!(if asked { "asked" } else { "allowed" }));
        fields.insert("gate_source".into(), json!(source));
    }
}

/// note that the call being served saved its result to `path` (`bytes` long), for its
/// `tool-call` entry's `saved`: the path and the size, never the content
pub fn note_saved(path: &str, bytes: u64) {
    SAVED.with(|s| *s.borrow_mut() = Some((path.to_string(), bytes)));
}

/// the saved file noted for this thread's call, taken once
pub(crate) fn take_saved() -> Option<(String, u64)> {
    SAVED.with(|s| s.borrow_mut().take())
}

/// the entry's `saved` field, when the call saved its result to a file
fn put_saved(fields: &mut Map<String, Value>, saved: Option<(String, u64)>) {
    if let Some((path, bytes)) = saved {
        fields.insert("saved".into(), json!({"path": path, "bytes": bytes}));
    }
}

/// the kind's own fields, in the order of the spec: integers only, no result
fn tool_call_fields(tool: &str, call_id: &Value, args: &Map<String, Value>, sandboxed: bool, outcome: Outcome, duration_ms: u128,
                    exit_code: Option<i64>) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("tool".into(), json!(tool));
    fields.insert("call_id".into(), json!(call_id.as_str().unwrap_or("")));
    fields.insert("args".into(), Value::Object(redact_args(tool, args)));
    fields.insert("sandboxed".into(), json!(sandboxed));
    fields.insert("outcome".into(), json!(outcome.word()));
    fields.insert("duration_ms".into(), json!(u64::try_from(duration_ms).unwrap_or(u64::MAX)));
    fields.insert("clock".into(), json!("wall")); // duration_ms counts the Mac's sleep (094852)
    if let Some(code) = exit_code {
        fields.insert("exit_code".into(), json!(code));
    }
    if let Some(category) = audit::category(tool, &Value::Object(args.clone())) {
        fields.insert("category".into(), json!(category));
    }
    fields
}


/// the toolbox's reply for the call being served, and the kernel denial lines it lists in `sandbox_denials`
/// (fx-microprotocol 6.9.0): each is noted for the call's `sandbox` entry. The call is this thread's own
/// (`current_call`: calls run side by side, so the newest one being served may be another's).
/// `fence`: the line names the audit directory, or a string argument of the call (its command, its path)
/// does. Either alone is enough: the line is the tool's own stderr, which repeats the path as it was given
/// (a relative name after a `cd`, a symlink), so it can miss what the arguments name; an over-alert is the
/// safe way to fail
pub fn sandbox_denials(response: &Map<String, Value>) {
    let Some(lines) = response.get("sandbox_denials").and_then(Value::as_array) else { return };
    let call = events::current_call();
    let args = events::current_arguments().unwrap_or_default();
    let args_touch = ["command", "path", "file_path", "cwd"].iter().filter_map(|k| args.get(*k)?.as_str()).any(touches_the_log);
    for line in lines.iter().filter_map(Value::as_str) {
        microharness_events::audit::denied_file(&call, line, args_touch || touches_the_log(line));
    }
}


// ---- what an entry keeps of a call's arguments ------------------------------------------------
//
// An entry can never be rewritten, and mitp's `append` only caps its size, so what goes into `args`
// stays. The arguments that say what was done (a command, a path, a URL, a query, a name, an address, a
// request, a task) are kept; the bulk content a call carries (a file's body, an edit's strings, a
// script's stdin, the text typed into a page) can hold a secret and tells less, so it is stored as its size.

/// the fields that carry bulk content: (tool, field); the tool is the base name (no MCP prefix; a call is
/// made plain before it is recorded, so an old twin name is its base), `*` for any tool. A new tool's bulk field is one line here
const BULK_FIELDS: &[(&str, &str)] = &[
    ("write-file", "content"),
    ("edit-file", "old_string"),
    ("edit-file", "new_string"),
    ("run-safe-script", "stdin"),
    ("run-unsafe-script", "stdin"),
    ("run-reported-script", "stdin"),
    ("chrome-act", "text"),
    ("*", "body"),
];

/// a string longer than this (bytes), in a field that is not in [`KEPT_WHEN_LONG`], is bulk too: that is
/// how an argument of a tool this table does not know is kept from filling the log
const LONG_STRING: usize = 1024;

/// the fields that identify the action even when long: mitp's cap on the entry bounds them
const KEPT_WHEN_LONG: &[&str] = &["command", "path", "file_path", "cwd", "url", "query", "request", "message", "task"];

/// what stands in the entry for a redacted string: its length in bytes
fn redacted(len: usize) -> Value {
    json!({"redacted": true, "len": len})
}

/// a tool's name without its MCP prefix
fn bare(tool: &str) -> &str {
    tool.rsplit("__").next().unwrap_or(tool)
}

/// the arguments as the entry keeps them: bulk content by its size, the rest as given
pub fn redact_args(tool: &str, args: &Map<String, Value>) -> Map<String, Value> {
    let tool = bare(tool);
    // `chrome-act`'s `text` is bulk only as the text typed into a field: a key to press or an option to select is short and says what was done
    let typing = tool != "chrome-act" || args.get("action").and_then(Value::as_str) == Some("type");
    args.iter().map(|(key, value)| (key.clone(), redact_value(tool, typing, key, value))).collect()
}

fn redact_value(tool: &str, typing: bool, key: &str, value: &Value) -> Value {
    match value {
        Value::String(text) => {
            let bulk = BULK_FIELDS.iter().any(|(t, k)| *k == key && (*t == tool || *t == "*")) && (typing || key != "text");
            let long = text.len() > LONG_STRING && !KEPT_WHEN_LONG.contains(&key);
            if bulk || long { redacted(text.len()) } else { value.clone() }
        }
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), redact_value(tool, typing, k, v))).collect()),
        // an array's strings are its key's (`edits`' entries are objects, which carry their own)
        Value::Array(items) => Value::Array(items.iter().map(|v| redact_value(tool, typing, key, v)).collect()),
        other => other.clone(),
    }
}

/// the exit code of a `run-shell` result, sandboxed or not (a name may carry an MCP prefix); none for any other
/// tool, and for a result that gives none (a timeout; a held shell's command that exited 0)
pub fn exit_code_for(tool: &str, text: &str) -> Option<i64> {
    (bare(tool) == "run-shell").then(|| exit_code_of(text)).flatten()
}

/// the code in the `exit code: N` row of a shell result's header (a one-shot run's leading rows, or the rows before
/// `--- output ---`), or a held shell's `exit status N`, the last line of its bare reply (the toolbox adds it only
/// when N is not 0)
pub fn exit_code_of(text: &str) -> Option<i64> {
    let lines: Vec<&str> = text.lines().collect();
    let rows = crate::tools::shells::one_shot_rows(&lines).or_else(|| lines.iter().position(|line| line.starts_with("---")));
    let header = rows.and_then(|n| lines[..n].iter().find_map(|line| line.strip_prefix("exit code:")?.trim().parse().ok()));
    header.or_else(|| crate::tools::shells::held::exit_status(text))
}


// ---- who is writing --------------------------------------------------------------------------

/// the writer's name and place from the conversation now current: the agent's address is the
/// microspace's mail address and the conversation's name (`miha/engineer`), the conversation is
/// its directory's name, and the microspace is its root. Called at every start, switch and rename
pub fn refresh_who() {
    if !config::is_loaded() {
        return;
    }
    let path = conversation::current_path();
    let cfg = config::cfg();
    let code = mail_address(&cfg.microspace_dotdir);
    let meta_name = conversation::meta::Meta::read(&path).name;
    microharness_events::audit::set_who(who_for(code.as_deref(), &path, meta_name.as_deref(), &cfg.microspace));
}

/// the writer for a conversation of the microspace at `microspace`, whose mail address is `code`
/// (none without mail: the entry then names no agent). The agent's name is the one macromail resolves:
/// the slug of the `name` in the conversation's `meta.json` (the macro harness writes it for an agent it
/// starts, whose folder is a bare stamp), else the slug in the folder's name, else the address alone
pub fn who_for(code: Option<&str>, conversation: &Path, meta_name: Option<&str>, microspace: &str) -> Who {
    let name = conversation::file_name(conversation);
    let agent = agent_address(code, conversation, meta_name);
    Who::new(agent.as_deref(), Some(&name).filter(|n| !n.is_empty()).map(String::as_str), microspace)
}

/// the agent's macromail address, `CODE/NAME` (the microspace's `code` and the name macromail resolves: the
/// slug of the `meta_name`, else the slug in the folder's name; the code alone with neither); none without
/// mail (no code)
pub fn agent_address(code: Option<&str>, conversation: &Path, meta_name: Option<&str>) -> Option<String> {
    let slug = meta_name.map(conversation::names::slug).filter(|s| !s.is_empty()).or_else(|| conversation::names::slug_of(conversation));
    code.map(|code| match slug {
        Some(slug) => format!("{code}/{slug}"),
        None => code.to_string(),
    })
}

/// the address of the conversation at `conversation` in this microspace (none before the config is loaded,
/// and in a microspace without mail)
pub fn current_address(conversation: &Path) -> Option<String> {
    if !config::is_loaded() {
        return None;
    }
    let code = mail_address(&config::cfg().microspace_dotdir);
    agent_address(code.as_deref(), conversation, conversation::meta::Meta::read(conversation).name.as_deref())
}

/// this microspace's macromail code (the `address` of its `[mail]` table); none before the config is loaded, and
/// in a microspace without mail
pub fn current_code() -> Option<String> {
    config::is_loaded().then(|| mail_address(&config::cfg().microspace_dotdir)).flatten()
}

/// the `address` of the `[mail]` table of the microspace's `config.toml`
pub(crate) fn mail_address(dotdir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dotdir.join("config.toml")).ok()?;
    let table: toml::Table = text.parse().ok()?;
    let address = table.get("mail")?.get("address")?.as_str()?.trim();
    (!address.is_empty()).then(|| address.to_string())
}


// ---- a deletion ---------------------------------------------------------------------------------

/// an agent about to be deleted, as its `agent` `deleted` entry will name it: read before its directory
/// goes, as the name and the segment count go with it
pub struct Doomed {
    who: Who,
    segments: usize,
}

/// the microspace's config directory and root: the loaded config's, else (the one-shot `--delete-agent`
/// loads none) the frozen microspace's
fn place() -> (std::path::PathBuf, String) {
    if config::is_loaded() {
        let cfg = config::cfg();
        (cfg.microspace_dotdir.clone(), cfg.microspace.clone())
    } else {
        (microprotocol_util::microspace_dotdir(), microprotocol_util::microspace_root())
    }
}

/// the agent whose conversation directory is `path`, before it is deleted
pub fn doomed(path: &Path) -> Doomed {
    let (dotdir, microspace) = place();
    let who = who_for(mail_address(&dotdir).as_deref(), path, conversation::meta::Meta::read(path).name.as_deref(), &microspace);
    let segments = std::fs::read_dir(path.join("segments")).map(|entries| entries.filter_map(Result::ok).count()).unwrap_or(0);
    Doomed { who, segments }
}

/// who asked for a deletion: the human's marker at a terminal or a client, else the address of the agent that ran
/// `/delete-agent` through a tool call
pub fn deleter() -> String {
    if events::current_call().is_empty() {
        return microprotocol::agents::STARTER_FELIX.into();
    }
    current_address(&conversation::current_path()).unwrap_or_else(|| "agent".into())
}

/// who ran the one-shot `--delete-agent`, as far as it can know: the agent whose shell it was run from
/// (`MICA_AGENT` is set in an agent's shells), by its address when it has one, else `agent`; with no such
/// variable, `client` (the macro harness acting on a client's request, or any other process)
pub fn one_shot_deleter() -> String {
    match microprotocol_util::agent_id() {
        Some(id) => {
            let path = conversation::agents_dir().join(&id);
            current_address_in(&path).unwrap_or_else(|| "agent".into())
        }
        None => "client".into(),
    }
}

/// the address of the conversation at `path`, with or without a loaded config
fn current_address_in(path: &Path) -> Option<String> {
    let (dotdir, _) = place();
    agent_address(mail_address(&dotdir).as_deref(), path, conversation::meta::Meta::read(path).name.as_deref())
}

/// the `agent` `deleted` entry for `doomed`, written as that agent, by `by`
pub fn deleted(doomed: Doomed, by: &str) {
    gone(doomed, "deleted", by);
}

/// the `agent` `archived` entry for `doomed` (read before the move), written as that agent, by `by` (the human's marker,
/// an address, or `auto`)
pub fn archived(doomed: Doomed, by: &str) {
    gone(doomed, "archived", by);
}

/// an `agent` entry for an agent that leaves the listing: `event`, `by` and `segments`
fn gone(doomed: Doomed, event: &str, by: &str) {
    let mut fields = Map::new();
    fields.insert("event".into(), json!(event));
    fields.insert("by".into(), json!(by));
    fields.insert("segments".into(), json!(doomed.segments));
    microharness_events::audit::write_as(Some(doomed.who), "agent", fields);
}


// ---- a migration -------------------------------------------------------------------------------

/// the `agent` `moved` entry for an agent the migration made a package, written as that agent: where it was, where it
/// is, and whether it was archived
pub fn moved(m: &microharness_convos::store::Migrated) {
    let (dotdir, microspace) = place();
    let conversation = m.to.join("conversation");
    let who = who_for(mail_address(&dotdir).as_deref(), &conversation, conversation::meta::Meta::read(&conversation).name.as_deref(), &microspace);
    let mut fields = Map::new();
    fields.insert("event".into(), json!("moved"));
    fields.insert("from".into(), json!(m.from.to_string_lossy()));
    fields.insert("to".into(), json!(m.to.to_string_lossy()));
    fields.insert("archived".into(), json!(m.archived));
    if let Some(note) = &m.note {
        fields.insert("placed".into(), json!(note));
    }
    microharness_events::audit::write_as(Some(who), "agent", fields);
}


// ---- the gate's warning ----------------------------------------------------------------------

/// said, in red, above an approval whose text would reach the audit log
pub const TOUCHES_THE_LOG: &str = "[touches the audit log: this call names the audit directory or the whole user-state directory]";

/// the red line, once, when `texts` (the gate's one-line subject and its detail) name the audit log
pub fn warn_if_touched(texts: &[&str]) {
    if let Some(warning) = warning(texts) {
        events::emit(warning);
    }
}

/// the red notice for a gate whose texts name the audit log; none when they don't
fn warning(texts: &[&str]) -> Option<events::Event> {
    texts.iter().any(|t| touches_the_log(t)).then(|| events::Event::Notice {
        text: TOUCHES_THE_LOG.into(), voice: events::Voice::Harness, blank_after: false, separate: false, severity: events::Severity::Error,
    })
}

/// whether `text` names the audit log: `audit/` under the user-state directory (or the directory
/// itself), as `$(user-state)/audit`, `~/.local/state/fx-agents/audit`, `$HOME/...`, or the
/// absolute path; or the user-state directory as a whole, by any of those names
pub fn touches_the_log(text: &str) -> bool {
    let state = microprotocol_util::state_dir();
    let home = microprotocol_util::home_dir();
    touches_in(text, &state, &home)
        // the real path too, when the state directory is reached through a symlink: a denial line names that
        || std::fs::canonicalize(&state).is_ok_and(|real| real != state && touches_in(text, &real, &home))
}

/// [`touches_the_log`] for a given user-state directory and home
fn touches_in(text: &str, state: &Path, home: &Path) -> bool {
    // the state directory: the audit directory in it, or the whole of it (`$(user-state)` is its own name)
    if names_of(state, home).iter().chain(std::iter::once(&"$(user-state)".to_string())).any(|root| names_dir(text, root, true)) {
        return true;
    }
    // each folder above it, up to but not including the home (or the root): taking one takes the log with it
    state.ancestors().skip(1)
        .take_while(|above| *above != home && !home.starts_with(above) && above.parent().is_some())
        .any(|above| names_of(above, home).iter().any(|root| names_dir(text, root, false)))
}

/// the ways a text can write `dir`: its absolute path, and under the home `~/...`, `$HOME/...` and `${HOME}/...`
fn names_of(dir: &Path, home: &Path) -> Vec<String> {
    let mut names = vec![dir.to_string_lossy().trim_end_matches('/').to_string()];
    if let Ok(under) = dir.strip_prefix(home) {
        names.push(format!("~/{}", under.display()));
        names.push(format!("$HOME/{}", under.display()));
        names.push(format!("${{HOME}}/{}", under.display()));
    }
    names.retain(|n| !n.is_empty());
    names
}

/// whether `text` has `root` followed by nothing that goes on into another name (so the whole directory is
/// named): `root`, `root/`; and, for the state directory (`audit`), `root/audit` or `root/audit/…`
fn names_dir(text: &str, root: &str, audit: bool) -> bool {
    let continues = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '$');
    text.match_indices(root).any(|(at, _)| {
        let rest = &text[at + root.len()..];
        if audit {
            if let Some(after) = rest.strip_prefix("/audit") {
                return !after.starts_with(continues);
            }
        }
        // the whole directory: the name ends here, or only a slash follows
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        !rest.starts_with(continues)
    })
}

pub mod rules;

#[cfg(test)]
mod tests;
