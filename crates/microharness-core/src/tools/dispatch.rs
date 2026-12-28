//! The model's tool list and the dispatch of one model tool call to its
//! harness wrapper.

use microprotocol as tp;
use microprotocol_util::pyfmt::repr_str;
use microprotocol_sandbox::scripts::{ScriptCollisionError, TrustedScript};
use serde_json::{Map, Value};

use crate::tools::{self, Interrupted, ToolResult};
use crate::cores::Session;
use microharness_config::config;

const UNSANDBOXED: &str = "-unsandboxed";
/// the source `microprotocol_sandbox::scripts::script_dirs` gives the toolbox's own tier
const SHIPPED: &str = "shipped";

/// why a tool call produced no result of its own
pub enum Fail {
    Interrupted,
    /// junk the model emitted for a typed argument (offset: "abc")
    BadArgument(String),
}

impl From<Interrupted> for Fail {
    fn from(_: Interrupted) -> Self {
        Fail::Interrupted
    }
}

/// the tool list sent to the model: the primitive builtins plus every curated
/// script as its own tool, synthesized from front matter (one tool each: the old
/// `-unsandboxed` twins are gone). primitives win, then first synthesis wins.
/// The order runs from the most stable to the least --- the builtins, the
/// toolbox's shipped tier, then the curated scripts --- since the list heads
/// every request: a script added or edited rewrites the cache from its place on
/// (a name in two tiers is refused at startup, so the order picks no winner).
/// The scripts' part is the agent's snapshot (`script_definitions`), taken when it starts.
/// Last, tool search marks the tools the model finds by name instead of seeing them in full
pub fn model_tools() -> Vec<Value> {
    let mut definitions = script_definitions();
    // the chrome-... tools are offered only where `[toolbox.chrome] enabled` is set
    definitions.retain(|d| !chrome_off(d["function"]["name"].as_str().unwrap_or("")));
    let builtins = &config::cfg().builtins;
    let mut seen: Vec<String> = builtins.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect();
    let mut out = builtins.clone();
    for definition in definitions {
        let name = definition["function"]["name"].as_str().unwrap_or("").to_string();
        if !seen.contains(&name) {
            seen.push(name);
            out.push(definition);
        }
    }
    // the MCP servers' tools go last, after every builtin and script
    let all = crate::mcp::fold(crate::progress::tools(crate::end_agent::tools(crate::tools::reminders::tools(
        crate::tools::pacing::tools(crate::tools::agents::tools(crate::tools::shells::tools(crate::file_mode::tools(
            crate::tools::slash_tools::tools(out)))))))));
    let server_always = |server: &str| config::cfg().mcp.servers.get(server).is_some_and(|s| s.always);
    crate::tools::search::mark(all, &tools_with_role(), &server_always)
}

/// the config's `[tools]`, its `always` list joined by the agent's role's (135630): a union, never a narrowing
fn tools_with_role() -> microharness_config::config::tools::Tools {
    let mut tools = config::cfg().tools.clone();
    for name in crate::roles::config().always {
        if !tools.always.contains(&name) {
            tools.always.push(name);
        }
    }
    tools
}

/// the scripts' tool definitions, read once per agent: the first list built for an agent is kept until it ends,
/// so a script added, edited or removed mid-run changes no live agent's tool list (which heads every request:
/// a change would lose its whole prompt cache). The next start or restart picks it up; the `run-*-script`
/// runners and a call by name read the folders at once. Keyed on the script folders, so another microspace gets its
/// own (one agent per process: a switch hands the agent to a new MICA)
fn script_definitions() -> Vec<Value> {
    let dirs: Vec<String> = microprotocol_sandbox::scripts::SCRIPT_SUBDIRS.iter()
        .flat_map(|(_, subdir)| microprotocol_sandbox::scripts::script_dirs(subdir).unwrap_or_default().into_iter().map(|(_, dir)| dir))
        .collect();
    let key = dirs;
    let mut snapshot = SCRIPT_SNAPSHOT.lock().expect("script snapshot lock");
    match snapshot.as_ref() {
        Some((held, definitions)) if *held == key => definitions.clone(),
        _ => {
            let definitions = load_script_definitions();
            *snapshot = Some((key, definitions.clone()));
            definitions
        }
    }
}

/// the script folders a snapshot read
type SnapshotKey = Vec<String>;
static SCRIPT_SNAPSHOT: std::sync::Mutex<Option<(SnapshotKey, Vec<Value>)>> = std::sync::Mutex::new(None);

/// drop the snapshot, so the next list reads the script folders again (tests)
#[cfg(test)]
pub(crate) fn forget_script_snapshot() {
    *SCRIPT_SNAPSHOT.lock().expect("script snapshot lock") = None;
}

/// the scripts' tool definitions as the folders stand now, in the list's order: the toolbox's shipped tier, then
/// the curated safe, reported and unsafe scripts
fn load_script_definitions() -> Vec<Value> {
    let (safe, _) = load_scripts_per_turn("safe-scripts");
    let (reported, _) = load_scripts_per_turn(microprotocol_sandbox::scripts::REPORTED_SUBDIR);
    let (unsafe_, _) = load_scripts_per_turn("unsafe-scripts");
    let (shipped, curated): (Vec<&TrustedScript>, Vec<&TrustedScript>) = unsafe_.iter().partition(|s| s.source == SHIPPED);
    let mut definitions: Vec<Value> = shipped.into_iter().flat_map(offered_unsafe).collect();
    definitions.extend(safe.iter().map(|s| always_unsandboxed(microprotocol_sandbox::scripts::script_tool_definition(s), ALWAYS)));
    // a reported script is one tool and no twin: it runs on the host with no prompt
    definitions.extend(reported.iter().map(|s| always_unsandboxed(microprotocol_sandbox::scripts::script_tool_definition(s), ALWAYS)));
    definitions.extend(curated.into_iter().flat_map(offered_unsafe));
    definitions
}

/// the first words of a tool's description that always runs on the host (docs/tools-design.md, "One value")
const ALWAYS: &str = "always runs unsandboxed.";
/// and of one that also asks the human every call, which no pass covers (`chrome-*`)
const ALWAYS_ASKS: &str = "always runs unsandboxed, asks every call.";
/// and of one that asks the human unless a five-minute pass is open (`render-web-page`)
const ALWAYS_ASKS_PASS: &str = "always runs unsandboxed, asks the human (a five-minute pass covers it).";

/// how an unsandboxed-only tool's description opens: whether a pass covers it is mitp's `takes_pass`
fn asks(name: &str) -> &'static str {
    if microprotocol_sandbox::scripts::takes_pass(name) { ALWAYS_ASKS_PASS } else { ALWAYS_ASKS }
}

/// the definitions offered for one unsafe-class script: mitp's, less the `-unsandboxed` twins (gone:
/// `unsandboxed: true` replaces them), an unsandboxed-only tool under its bare name, and a file primitive without `unsandboxed`
/// (a file primitive has no unsandboxed form)
fn offered_unsafe(script: &TrustedScript) -> Vec<Value> {
    use microprotocol_sandbox::scripts as sc;
    let mut definitions = sc::unsafe_tool_definitions(script);
    definitions.retain(|d| !d["function"]["description"].as_str().unwrap_or("").starts_with("twin of "));
    for definition in &mut definitions {
        if script.builtin && sc::is_unsandboxed_only(&script.name) {
            definition["function"]["name"] = Value::String(script.name.clone());
            *definition = always_unsandboxed(std::mem::take(definition), asks(&script.name));
        } else if sc::is_file_primitive(&script.name) {
            if let Some(properties) = definition["function"]["parameters"]["properties"].as_object_mut() {
                properties.remove(sc::UNSANDBOXED_PARAM);
            }
        }
    }
    definitions
}

/// a definition whose description opens by saying the tool always runs on the host
fn always_unsandboxed(mut definition: Value, first: &str) -> Value {
    let description = definition["function"]["description"].as_str().unwrap_or("").to_string();
    definition["function"]["description"] = Value::String(format!("{first} {description}"));
    definition
}

/// the curated scripts skipped as malformed, across both trust classes --- a
/// tier collision is fatal here (startup)
pub fn startup_script_warnings() -> Result<Vec<String>, ScriptCollisionError> {
    let mut warnings = Vec::new();
    for (_, subdir) in microprotocol_sandbox::scripts::SCRIPT_SUBDIRS {
        // a bad `[level] packages` key is the start's refusal elsewhere (`clashes::current`), and a broken config file is
        // the config load's (safe mode starts without it): neither is told twice here
        let Ok(dirs) = microprotocol_sandbox::scripts::script_dirs(subdir) else { continue };
        warnings.extend(microprotocol_sandbox::scripts::load_scripts(&dirs)?.1);
    }
    Ok(warnings)
}

/// whether any curated script of the user or microspace exists: those are `.py` files and alone need `python-path` (the shipped ones are built in)
pub fn has_python_scripts() -> bool {
    microprotocol_sandbox::scripts::SCRIPT_SUBDIRS.iter().any(|(_, subdir)| {
        microprotocol_sandbox::scripts::script_dirs(subdir).ok().and_then(|dirs| microprotocol_sandbox::scripts::load_scripts(&dirs).ok())
            .map(|(scripts, _)| scripts.iter().any(|s| !s.builtin))
            .unwrap_or(false)
    })
}

/// after startup, a tier collision drops that class of scripts and becomes the warning
fn load_scripts_per_turn(subdir: &str) -> (Vec<TrustedScript>, Vec<String>) {
    microprotocol_sandbox::scripts::script_dirs(subdir).and_then(|dirs| microprotocol_sandbox::scripts::load_scripts(&dirs).map_err(|e| e.0)).unwrap_or_else(|e| (Vec::new(), vec![e]))
}

fn int(args: &Map<String, Value>, key: &str, default: i64) -> Result<i64, Fail> {
    tp::int_arg(args, key, default).map_err(Fail::BadArgument)
}

/// how much of a page `fetch-url` or `render-web-page` returns: its `offset` and `limit`, or a
/// `save_to` alone (the whole page goes to the file, so a window beside it is refused)
fn page(args: &Map<String, Value>) -> Result<tools::Page, Fail> {
    match args.get(crate::mcp::SAVE_TO) {
        None | Some(Value::Null) => Ok(tools::Page::Lines { offset: int(args, "offset", 1)?, limit: int(args, "limit", tp::READ_FILE_PAGE)? }),
        Some(Value::String(path)) if !path.trim().is_empty() => {
            if ["offset", "limit"].iter().any(|k| args.get(*k).is_some_and(|v| !v.is_null())) {
                return Err(Fail::BadArgument("`offset` and `limit` can't go with `save_to`: the whole page is saved".into()));
            }
            Ok(tools::Page::SaveTo(path.clone()))
        }
        Some(_) => Err(Fail::BadArgument("`save_to` must be a path (a folder ends `/`)".into())),
    }
}

fn raw<'a>(args: &'a Map<String, Value>, key: &str, default: &'a Value) -> &'a Value {
    tp::arg(args, key).unwrap_or(default)
}

/// a model tool call made plain, once, before anything else reads it (docs/tools-design.md, "One value"): the tool it
/// runs, by its base name, whether it runs unsandboxed, and its arguments with `unsandboxed`
/// taken out. The gate, the pass, the executor, the audit, the viewer and the conversation all read these, never the name
#[derive(Clone, Debug, PartialEq)]
pub struct Normal {
    pub tool:        String,
    pub unsandboxed: bool,
    pub args:        Map<String, Value>,
}

impl Normal {
    /// where the call runs, the one value the audit's `sandboxed`, the banner's and the conversation's `tool_call` entry
    /// read: outside the sandbox with `unsandboxed`, and for a moved tool, which always runs outside it
    /// (`moved::runs_unsandboxed`); `unsandboxed` itself stays the gate's, the pass's and the executor's
    pub fn sandboxed(&self) -> bool {
        !self.unsandboxed && !tools::moved::runs_unsandboxed(&self.tool)
    }
}

/// where a tool runs, which decides what its `unsandboxed` may be
#[derive(Clone, Copy, PartialEq, Debug)]
enum Place {
    /// sandboxed by default, on the host behind the human's y/N with `unsandboxed: true`
    Either,
    /// always on the host: `unsandboxed` defaults to true, and false is an error
    Always,
    /// the harness's own (no sandbox either way): `unsandboxed: true` is an error
    Harness,
    /// no tool of that name: the run says so
    Unknown,
}

/// the harness's own tools by name, apart from the file primitives and the slash commands' tools: the one list both
/// `is_harness_tool` and `shipped_tool_names` read, so a tool added here is both judged and listed
fn harness_tool_names() -> impl Iterator<Item = &'static str> {
    ["ask-human", microprotocol::limits::YES_NO_TOOL, crate::end_agent::TOOL, crate::progress::TOOL, tools::pacing::TOOL].into_iter()
        .chain(tools::shells::TOOLS).chain(tools::agents::TOOLS).chain(tools::agents::STOP_TOOLS)
        .chain([tools::agents::RED_ALERT_TOOL]).chain(tools::reminders::TOOLS).chain(crate::file_mode::view::TOOLS)
}

/// the harness's own tools, which never run in or out of a sandbox; a name here wins over a script's
fn is_harness_tool(name: &str) -> bool {
    harness_tool_names().any(|n| n == name) || microprotocol_sandbox::scripts::is_file_primitive(name)
        || tools::slash_tools::is_slash_tool(name)
}

/// where a tool (by its base name) runs: the fixed kinds first, then a curated script's class
fn place_of(tool: &str) -> Place {
    use microprotocol_sandbox::scripts::{is_unsandboxed_only, OWN_TOOL_NAMES};
    if OWN_TOOL_NAMES.contains(&tool) || ["run-shell", "run-unsafe-script"].contains(&tool) {
        return Place::Either;
    }
    if is_unsandboxed_only(tool) || ["run-safe-script", "run-reported-script"].contains(&tool) {
        return Place::Always;
    }
    if is_harness_tool(tool) {
        return Place::Harness;
    }
    match script_class(tool) {
        Some("run-unsafe-script") => Place::Either,
        Some(_) => Place::Always,
        None => Place::Unknown,
    }
}

/// every tool this build ships, by name, sorted: the builtins, the toolbox's shipped tier, the harness's own and the
/// slash commands' tools, each whatever a session would offer (a file view's, chrome's); never a tier's curated
/// scripts or an MCP server's tools, which vary by machine and microspace (`--list-tools`)
pub fn shipped_tool_names() -> Vec<String> {
    let builtins = config::builtins_asset();
    let mut names: Vec<String> = builtins.iter().filter_map(|t| t["function"]["name"].as_str().map(String::from)).collect();
    let fixed = microprotocol_sandbox::scripts::SHIPPED_SCRIPTS.iter().map(|(n, _)| *n)
        .chain(harness_tool_names()).chain(tools::slash_tools::names());
    names.extend(fixed.map(String::from));
    names.sort();
    names.dedup();
    names
}

/// where a shipped tool runs and what its call meets, as `--list-tools` words. `runs`: `either` (sandboxed, or on the
/// host with `unsandboxed: true`), `host` (always on the host), `harness` (the harness's own, no sandbox either way),
/// `unknown`. `gate`: `none`, `approve-unsandboxed` (the human's y/N with `unsandboxed: true`, unless a pass is open),
/// `approve` (y/N every call), `approve-or-pass` (y/N unless a pass is open), `approve-or-read-pass` (y/N unless the
/// human's site read pass covers it: `chrome-read`, `chrome-screenshot`, `chrome-tabs`), `reported` (no prompt; each
/// run in the audit trail). `chrome-act` is `approve`: only its scroll is covered by a read pass
pub fn runs_and_gate(tool: &str) -> (&'static str, &'static str) {
    use microprotocol_sandbox::scripts::{is_unsandboxed_only, takes_pass, SITE_READ_PASS_SCRIPTS};
    match place_of(tool) {
        Place::Either => ("either", "approve-unsandboxed"),
        Place::Always if SITE_READ_PASS_SCRIPTS.contains(&tool) => ("host", "approve-or-read-pass"),
        Place::Always if is_unsandboxed_only(tool) => ("host", if takes_pass(tool) { "approve-or-pass" } else { "approve" }),
        Place::Always if tool == "run-reported-script" => ("host", "reported"),
        Place::Always => ("host", "none"),
        Place::Harness => {
            let asks = tool == tools::pacing::TOOL
                || tools::slash_tools::gate_of(tool) == Some(tools::slash_tools::Gate::Approve);
            ("harness", if asks { "approve" } else { "none" })
        }
        Place::Unknown => ("unknown", "none"),
    }
}

/// the runner of the curated script by this exact name (`run-unsafe-script`, `run-safe-script` or `run-reported-script`),
/// or None when there is none (a file primitive is never a script tool)
fn script_class(name: &str) -> Option<&'static str> {
    let tiers = [("run-unsafe-script", "unsafe-scripts"), ("run-safe-script", "safe-scripts"),
                 ("run-reported-script", microprotocol_sandbox::scripts::REPORTED_SUBDIR)];
    tiers.into_iter().find_map(|(runner, subdir)| {
        load_scripts_per_turn(subdir).0.iter()
            .any(|s| s.name == name && !microprotocol_sandbox::scripts::is_file_primitive(&s.name)).then_some(runner)
    })
}

/// whether `name` is a curated script's own tool (a reminder's call may be one, or `run-shell`)
pub(crate) fn is_script_tool(name: &str) -> bool {
    script_class(name).is_some()
}

/// make a call plain (`Normal`): the error text is the call's result, and nothing runs. In order: an MCP server's tool
/// passes untouched; a renamed tool takes its current name; a human-only slash command (by name or alias) is refused;
/// an old twin name or `run-slash-command` is refused, naming the call that replaces it (a curated script by a twin's exact name is its own tool, and still runs unsandboxed);
/// the value must be a boolean; the tool's place decides what it may be; then it comes out
pub fn normalise(name: &str, args: &Map<String, Value>) -> Result<Normal, String> {
    use microprotocol_sandbox::scripts::{current_tool_name, UNSANDBOXED_PARAM};
    if crate::mcp::lookup(name).is_some() {
        return Ok(Normal { tool: name.to_string(), unsandboxed: false, args: args.clone() });
    }
    let tool = current_tool_name(name);
    if tool == OLD_SLASH_TOOL {
        return Err(OLD_SLASH_REFUSAL.to_string());
    }
    if let Some(refusal) = tools::slash_tools::human_only(&tool) {
        return Err(refusal);
    }
    let twin = old_twin(&tool);
    // a curated script named `…-unsandboxed` is its own tool, and runs unsandboxed as it always has
    let forced = (twin.is_none() && tool.ends_with(UNSANDBOXED)).then_some(true);
    let given = match args.get(UNSANDBOXED_PARAM) {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(other) => return Err(format!("error: nothing ran --- `{UNSANDBOXED_PARAM}` must be true or false, not {other}")),
    };
    if let Some(refusal) = twin.and_then(|base| twin_refusal(name, base)) {
        return Err(refusal);
    }
    let place = place_of(&tool);
    let unsandboxed = match (place, forced, given) {
        (Place::Always, _, Some(false)) if forced.is_none() =>
            return Err(format!("error: nothing ran --- {} always runs unsandboxed: leave `{UNSANDBOXED_PARAM}` out", repr_str(&tool))),
        (Place::Harness, Some(true), _) | (Place::Harness, None, Some(true)) =>
            return Err(format!("error: nothing ran --- {} has no unsandboxed form: it is the harness's own; leave `{UNSANDBOXED_PARAM}` out",
                               repr_str(&tool))),
        (Place::Always, _, _) => true,
        (Place::Harness, _, _) => false,
        (_, Some(forced), _) => forced,
        (_, None, given) => given.unwrap_or(false),
    };
    let mut args = args.clone();
    args.remove(UNSANDBOXED_PARAM);
    Ok(Normal { tool, unsandboxed, args })
}

/// the tool that ran a typed slash line, gone: each command is its own tool
const OLD_SLASH_TOOL: &str = "run-slash-command";
const OLD_SLASH_REFUSAL: &str = "error: nothing ran --- run-slash-command is gone: each slash command is a tool of its own \
                                  name (`/emergency-on` is the tool `emergency-on`), its fields the command's words";

/// an old `-unsandboxed` twin name, gone: the base tool it named, or None. A curated script by the
/// twin's exact name is its own tool, never a twin
fn old_twin(name: &str) -> Option<&str> {
    name.strip_suffix(UNSANDBOXED).filter(|base| !base.is_empty() && script_class(name).is_none())
}

/// the refusal for a call by an old twin name (`called`, as the model wrote it, before any rename), naming the call that
/// replaces it (or, for the harness's own tool, that it has none); None when the base is no tool either, or a Chrome tool
/// the config leaves off (the call then fails as any unknown tool does)
fn twin_refusal(called: &str, base: &str) -> Option<String> {
    if chrome_off(base) {
        return None;
    }
    let old = repr_str(called);
    let instead = match place_of(base) {
        Place::Either => format!("call {} with `unsandboxed: true`", repr_str(base)),
        Place::Always => format!("call {}, which always runs unsandboxed", repr_str(base)),
        Place::Harness => return Some(format!("error: nothing ran --- {} has no unsandboxed form: it is the harness's own", repr_str(base))),
        Place::Unknown => return None,
    };
    Some(format!("error: nothing ran --- the old name {old} is gone: {instead}"))
}

/// one model tool call, made plain first (`normalise`)
pub fn run_tool(session: &mut Session, name: &str, args: &Map<String, Value>) -> Result<tools::ToolOutput, Fail> {
    match normalise(name, args) {
        Ok(normal) => run_normal(Some(session), &normal),
        Err(refusal) => Ok(refusal.into()),
    }
}

/// a call that runs beside others on a worker thread (a read-only tool of
/// `toolhost::READ_ONLY_TOOLS`, or a sandboxed `run-shell`): it needs no
/// session, which is what lets it run beside others
pub fn run_beside(name: &str, args: &Map<String, Value>) -> Result<tools::ToolOutput, Fail> {
    match normalise(name, args) {
        Ok(normal) => run_normal(None, &normal),
        Err(refusal) => Ok(refusal.into()),
    }
}

/// one call already made plain: the session is None for a call run beside others
pub fn run_normal(mut session: Option<&mut Session>, normal: &Normal) -> Result<tools::ToolOutput, Fail> {
    let (name, args, unsandboxed) = (normal.tool.as_str(), &normal.args, normal.unsandboxed);
    // a tool of an MCP server: gated and run through the toolbox
    if let Some((server, tool)) = crate::mcp::lookup(name) {
        return tools::mcp_call::run(&server, &tool, args).map_err(Fail::from);
    }
    // a Chrome tool where the config leaves them off
    if let Some(refusal) = unsandboxed_only_refused(name) {
        return Ok(refusal.into());
    }
    // an attached agent's editor tools; and its file's writes, which go through its editor
    if crate::file_mode::active() {
        if let Some(result) = crate::file_mode::view::run(name, args).or_else(|| crate::file_mode::view::write_through(name, args)) {
            return result.map_err(Fail::from);
        }
    }
    if microprotocol_sandbox::scripts::is_file_primitive(name) {
        if !crate::file_mode::active() {
            return Ok(format!("error: {name} needs a file attached: this agent has none").into());
        }
        return tools::file_primitive(name, args.clone()).map_err(Fail::from);
    }
    let base = name;
    let sandboxed = !unsandboxed;
    let empty = Value::String(String::new());
    let s = |key: &str| tp::arg_str(args, key);
    // the tools the toolbox now runs (agents, pacing, the macro lines, the human tools, the commands), when it has them
    // and the harness offers them; a command runs on the session the call lends. None of them is read-only or
    // overlapping, so they stay serial
    if let Some(result) = tools::moved::run_tool(name, args, session.as_deref_mut()) {
        return result.map_err(Fail::from);
    }
    // starting and listing agents, the harness's to do (a toolbox before protocol 12)
    if let Some(result) = tools::agents::run_tool(name, args) {
        return result.map_err(Fail::from);
    }
    // the pacer's policy, the human's y/N first (docs/pacing.md)
    if let Some(result) = tools::pacing::run_tool(name, args) {
        return result.map_err(Fail::from);
    }
    // a reminder the macro harness says to this agent later, and cancelling one: run by the toolbox (no y/N: it
    // prompts only this agent)
    if let Some(result) = tools::reminders::run_tool(name, args) {
        return result.map_err(Fail::from);
    }
    // an agent another agent started ends itself
    if name == crate::end_agent::TOOL {
        return Ok(crate::end_agent::call(Some(s("reason")).filter(|r| !r.trim().is_empty()),
                                                   args.get("keep").and_then(Value::as_bool).unwrap_or(false)).into());
    }
    // the agent's own progress bar, kept in its conversation
    if name == crate::progress::TOOL {
        return Ok(crate::progress::call(args).into());
    }
    // a folder session's shells, when the harness runs them
    if let Some(result) = tools::shells::run_tool(base, name, args, sandboxed) {
        return result.map_err(Fail::BadArgument)?.map_err(Fail::from);
    }
    let result: ToolResult = match base {
        // `lines`, `pattern`, `context` and `rev` go on only when the model gave one (not null, not empty)
        "read-file" => tools::read_file_with(&s("path"), int(args, "offset", 1)?, int(args, "limit", tp::READ_FILE_PAGE)?,
                                             tools::given_selectors(args), sandboxed),
        "write-file" => tools::write_file(&s("path"), raw(args, "content", &empty), raw(args, "expected_sha", &empty),
                                          tp::flag(args, "append"), sandboxed),
        "edit-file" => tools::edit_file(&s("path"), raw(args, "old_string", &empty), raw(args, "new_string", &empty),
                                        raw(args, "expected_sha", &empty), args.get("edits").unwrap_or(&Value::Null),
                                        raw(args, "anchor", &Value::Null), sandboxed),
        "fetch-url" => {
            let markdown = Value::String("markdown".into());
            let format = tp::arg(args, "format").filter(|v| microprotocol_util::pyfmt::truthy(v)).unwrap_or(&markdown);
            tools::fetch_url(&s("url"), format, &page(args)?, sandboxed)
        }
        "web-search" => tools::web_search(&s("query"), int(args, "num", 5)?, sandboxed),
        "read-binary" => tools::read_binary(&s("path"), tp::flag(args, "meta_only"), sandboxed),
        // always unsandboxed
        "render-web-page" => tools::render_web_page(&s("url"), &page(args)?),
        "run-shell" => tools::run_shell(&s("command"), int(args, "timeout", 60)?, sandboxed,
                                   tp::arg(args, "filter").filter(|v| microprotocol_util::pyfmt::truthy(v)).map(microprotocol_util::pyfmt::py_str).as_deref(),
                                   tools::limit_arg(args, "head"), tools::limit_arg(args, "tail")),
        "run-safe-script" | "run-unsafe-script" | "run-reported-script" => run_script_runner(base, args, sandboxed),
        "ask-human" => {
            let request = tp::arg(args, "request").map(microprotocol_util::pyfmt::py_str).unwrap_or_else(|| "(no request given)".into());
            tools::ask_human(&request)
        }
        microprotocol::limits::YES_NO_TOOL => {
            let question = tp::arg(args, "question").map(microprotocol_util::pyfmt::py_str).unwrap_or_else(|| "(no question given)".into());
            tools::ask_yes_no(&question)
        }
        // a slash command's own tool (docs/tools-design.md, "Slash commands as tools")
        slash if tools::slash_tools::is_slash_tool(slash) => match session {
            Some(session) => tools::slash_tools::call(session, slash, args),
            None => Ok(format!("error: {slash} needs the session, and cannot run beside other calls").into()),
        },
        // the Chrome tools: only where the config enables them (checked above); each call is approved, a
        // five-minute pass covers none
        chrome if microprotocol_sandbox::scripts::NO_PASS_SCRIPTS.contains(&chrome) => tools::chrome::call(chrome, args),
        _ => run_script_tool(name, args, unsandboxed),
    };
    result.map_err(Fail::from)
}

/// the error result for a call (by its base name) to a Chrome tool while the config leaves them off
fn unsandboxed_only_refused(base: &str) -> Option<String> {
    chrome_off(base).then(|| format!("error: unknown tool {} --- it is offered only where [toolbox.chrome] enabled = true is set", repr_str(base)))
}

/// a `chrome-…` tool (the ones no five-minute pass covers) while `[toolbox.chrome] enabled` is not true:
/// not offered, and refused when called
fn chrome_off(name: &str) -> bool {
    let base = name.strip_suffix(UNSANDBOXED).unwrap_or(name);
    microprotocol_sandbox::scripts::NO_PASS_SCRIPTS.contains(&base) && !config::cfg().toolbox.chrome_enabled
}

/// the universal run-safe-script / run-unsafe-script / run-reported-script tools:
/// a safe or reported script always runs unsandboxed
fn run_script_runner(runner: &str, args: &Map<String, Value>, sandboxed: bool) -> ToolResult {
    let script_args = match given_arguments(args, &["arguments", "stdin", "name"]) {
        Ok(a) => a,
        Err(e) => return Ok(format!("error: `arguments' {e}").into()),
    };
    let name = tp::arg_str(args, "name");
    let arguments = script_args.map(Value::Object);
    if runner == "run-safe-script" {
        return tools::run_script(&name, arguments.as_ref(), args.get("stdin"), false, None);
    }
    if runner == "run-reported-script" {
        return tools::run_reported_script(&name, arguments.as_ref(), args.get("stdin"));
    }
    tools::run_script(&name, arguments.as_ref(), args.get("stdin"), sandboxed, Some(true))
}

/// a script call's arguments in either shape: wrapped in `arguments` (a
/// non-empty one wins) or flat at the top level, minus the envelope's keys
fn given_arguments(args: &Map<String, Value>, wire_keys: &[&str]) -> Result<Option<Map<String, Value>>, String> {
    if let Some(wrapped) = microprotocol_sandbox::scripts::wire_arguments(args.get("arguments"))? {
        return Ok(Some(wrapped));
    }
    let flat: Map<String, Value> = args.iter().filter(|(k, _)| !wire_keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    microprotocol_sandbox::scripts::wire_arguments(Some(&Value::Object(flat)))
}

/// a curated script called under its own name (made plain):
/// the script's trust class decides the runner and the flags. A script itself named *-unsandboxed is its own tool
fn run_script_tool(name: &str, args: &Map<String, Value>, unsandboxed: bool) -> ToolResult {
    let loaded = [("run-unsafe-script", load_scripts_per_turn("unsafe-scripts")), ("run-safe-script", load_scripts_per_turn("safe-scripts")),
                  ("run-reported-script", load_scripts_per_turn(microprotocol_sandbox::scripts::REPORTED_SUBDIR))];
    // the file primitives are their own tools, in a file session alone, and
    // have no twin: never a script tool
    let primitive = |s: &TrustedScript| microprotocol_sandbox::scripts::is_file_primitive(&s.name);
    let found = loaded.iter().find_map(|(runner, (scripts, _))| {
        scripts.iter().find(|s| s.name == name && !primitive(s)).map(|s| (*runner, s.clone()))
    });
    let Some((runner, script)) = found else {
        let mut names: Vec<&str> = loaded.iter().flat_map(|(_, (s, _))| s.iter().filter(|s| !primitive(s) && !chrome_off(&s.name)).map(|s| s.name.as_str()))
            .collect();
        names.sort();
        names.dedup();
        let listed = if names.is_empty() { "(none found)".to_string() } else { names.join(", ") };
        let skipped: String = loaded.iter().flat_map(|(_, (_, w))| w.iter().map(|w| format!("\n(note: {w})"))).collect();
        return Ok(format!("error: no script tool named {} --- available: {listed}{skipped}", repr_str(name)).into());
    };
    let given = match given_arguments(args, &["arguments", "stdin"]) {
        Ok(g) => g.unwrap_or_default(),
        Err(e) => return Ok(format!("error: `arguments' {e}").into()),
    };
    match runner {
        "run-reported-script" => tools::run_reported_script(&script.name, Some(&Value::Object(given)), args.get("stdin")),
        _ => {
            let unsafe_class = runner == "run-unsafe-script";
            tools::run_script(&script.name, Some(&Value::Object(given)), args.get("stdin"), unsafe_class && !unsandboxed, Some(unsafe_class))
        }
    }
}

#[cfg(test)]
mod tests;
