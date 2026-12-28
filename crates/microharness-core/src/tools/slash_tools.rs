//! The slash commands as tools (docs/tools-design.md, "Slash commands as tools"): each command is a deferred tool
//! of its own name, with a schema whose fields become the typed line's words, and a gate for the agent's call.
//! The gate is the agent's alone: the human's typed line is never gated (the channel decides, never an argument).
//! Each command's gate in code is its default: the [tools] `ask` and `allow` lists of the guarded files override it
//! (microharness-config's `tool_gates`), read once at the start, so every reader below sees the same gate (`gate_of`).
//! A human-only command is no tool: a call by its name or an alias is refused (`human_only`).

use std::sync::atomic::Ordering;

use microharness_config::config::{self, tool_gates::Listed};
use microprotocol::tool_ask::{CommandEntry, GateClass};
use microprotocol_util::pyfmt::repr_str;
use serde_json::{json, Map, Value};

use microharness_events::events::{self, Attention, Event};

use super::{declined, gate_no_pass, macro_lines, ToolResult, SLASH_LIVE};
use crate::ui::slash_commands::{self, ALIASES, HUMAN_ONLY};

/// what an agent's call to a slash tool needs before it runs
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// runs at once
    None,
    /// the human's y/N first
    Approve,
}

/// one slash command as a tool: its name, gate, `when` line and fields (each a word, or the rest, of the line)
struct SlashTool {
    name:   &'static str,
    gate:   Gate,
    when:   &'static str,
    fields: &'static [Field],
}

/// a schema field, and how it goes into the typed line
struct Field {
    name:        &'static str,
    kind:        Kind,
    required:    bool,
    description: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// one word, or the rest of the line when it is the last field
    Text,
    /// a whole number
    Integer,
    /// a list of words
    Words,
    /// a flag word (`--user`), from one of the listed values; `microspace` (the default) adds none
    Level,
    /// a flag and its one-word value (`--mail CODE`), named for the field
    Named,
    /// a boolean: true adds the flag word named for the field (`--window`), false adds none
    Flag,
}

const fn field(name: &'static str, kind: Kind, required: bool, description: &'static str) -> Field {
    Field { name, kind, required, description }
}

const TARGET: Field = field("target", Kind::Text, false,
                            "an agent: its full directory name, a stamp prefix, its slug or its unique six-digit time");
const NAME_OR_DEFAULT: Field = field("name", Kind::Text, false, "the name to switch to, or `default` to remove the pin; omit to list");
const PATH: Field = field("path", Kind::Text, true, "the file, relative to the working directory or absolute, inside the microspace");
const AGENTS: Field = field("agents", Kind::Words, false,
                            "agents to switch (a name, a CODE/NAME address, or `all`), under FXMacroscope; omit for this agent");

/// every slash command an agent may call, in the order the tool list shows them; the human-only ones are not here
const TOOLS: &[SlashTool] = &[
    SlashTool { name: "agent", gate: Gate::Approve, when: "you need the list of agents, or to switch this window to another agent",
                fields: &[TARGET] },
    SlashTool { name: "agent-rename", gate: Gate::Approve, when: "you need to give an agent a name (a slug on its directory)",
                fields: &[field("target", Kind::Text, true, "the agent: `current`, its directory name, a stamp prefix, its slug or six-digit time"),
                          field("name", Kind::Text, true, "the new name (`all` and `default` are reserved)")] },
    SlashTool { name: "agent-delete", gate: Gate::Approve, when: "the human asks you to delete this agent, with its history",
                fields: &[field("target", Kind::Text, false, "this agent (the only one an agent may delete); omit for this agent")] },
    SlashTool { name: "agent-restart", gate: Gate::None,
                when: "you need this agent restarted to pick up a new release, config or tool (call it last in the turn), or an \
                       agent that is stuck restarted (`agent`)",
                fields: &[field("agent", Kind::Named, false,
                                "another agent to restart, CODE/NAME (or NAME in this microspace), under FXMacroscope: an agent you \
                                 started restarts at once, any other asks the human's y/N; its turn is cut and its shell commands stop; \
                                 omit for this agent"),
                          field("force", Kind::Flag, false,
                                "with `agent`: restart a child even while its shells run commands, which stops them"),
                          field("reason", Kind::Text, false, "why, said in the next turn's note (or to the other agent)")] },
    // on itself an agent clears and compacts with no y/N (135631): each runs when the turn ends, as `agent-restart` does
    SlashTool { name: "context-compact", gate: Gate::None,
                when: "your context is large, or an item has ended while another of yours is still open: compact it (call it last in the turn)",
                fields: &[] },
    SlashTool { name: "context-clear", gate: Gate::None,
                when: "an item has ended and nothing else of yours is open: write down what is worth keeping, then clear (call it last in the turn)",
                fields: &[] },
    SlashTool { name: "remember", gate: Gate::Approve, when: "you need to add a dated bullet to a MEMORY.md",
                fields: &[field("level", Kind::Level, false, "`microspace` (the default), `user`, `macrospace` or `local` (the microspace's MEMORY.local.md)"),
                          field("text", Kind::Text, true, "the note")] },
    SlashTool { name: "attachments", gate: Gate::Approve, when: "a provider refuses an image, or you need to see what is attached to your context",
                fields: &[field("action", Kind::Text, false, "`drop`, `shrink` or `restore`; omit to list"),
                          field("n", Kind::Integer, false, "the attachment's number, from the list")] },
    SlashTool { name: "version", gate: Gate::Approve, when: "you need the harness version", fields: &[] },
    SlashTool { name: "provider", gate: Gate::Approve, when: "the human asks you to list or switch the inference provider", fields: &[NAME_OR_DEFAULT] },
    SlashTool { name: "model", gate: Gate::None, when: "the human asks you to list or switch the model", fields: &[NAME_OR_DEFAULT] },
    SlashTool { name: "tier", gate: Gate::None, when: "the human asks you to list or switch the model tier", fields: &[NAME_OR_DEFAULT] },
    // takes effect at the turn's end, as `agent-restart` does (135630): the core starts again with the role's prompt
    SlashTool { name: "role", gate: Gate::None, when: "you are told to take a role (or none), or need to see the roles there are",
                fields: &[field("name", Kind::Text, false, "the role to take, or `default` to have none; omit to list")] },
    SlashTool { name: "claude-account", gate: Gate::Approve, when: "the human asks you to list or switch the Claude account",
                fields: &[field("name", Kind::Text, false, "the account to make active; omit to list")] },
    SlashTool { name: "file-view", gate: Gate::None, when: "you want to show the human a file (a diagram, image, PDF or document) in a viewer",
                fields: &[field("window", Kind::Flag, false,
                                "true: in a new FXMacroscope window of its own, not beside your transcript (false, the default); \
                                 refused under a harness that can't; neither shows on the phone, and the answer says only \
                                 that FXMacroscope was asked"),
                          PATH] },
    SlashTool { name: "file-edit", gate: Gate::None, when: "the human wants to edit a text file themselves, in an editor beside the transcript",
                fields: &[PATH] },
    SlashTool { name: "star-on", gate: Gate::None, when: "the human asks you to star this agent", fields: &[] },
    SlashTool { name: "star-off", gate: Gate::None, when: "the human asks you to unstar this agent", fields: &[] },
    SlashTool { name: "stay-awake-on", gate: Gate::None, when: "the human asks you to keep this agent awake", fields: &[] },
    SlashTool { name: "stay-awake-off", gate: Gate::None, when: "the human asks you to let this agent sleep again", fields: &[] },
    SlashTool { name: "emergency-on", gate: Gate::Approve, when: "the human tells you to switch to the emergency provider", fields: &[AGENTS] },
    SlashTool { name: "emergency-off", gate: Gate::None, when: "the human tells you to switch back from the emergency provider", fields: &[AGENTS] },
    // listed only when the macro harness offers `agent-command` (`agent_command::offered`); its gate is the sent command's
    // (`gate_in_force`), so the one here is never read
    SlashTool { name: "send-command", gate: Gate::Approve,
                when: "other agents should move to another provider, model or tier (their account is at its limit, say), under FXMacroscope",
                fields: &[field("agents", Kind::Words, true, "the agents to send it to: CODE/NAME, or NAME in this microspace (never this agent)"),
                          field("command", Kind::Text, true, "the command: provider, model or tier"),
                          field("name", Kind::Text, true, "the provider, model or tier to switch to, or `default` to remove the pin")] },
    // the macro harness's agent lines (`macro_lines`): each listed only when the harness offers its line
    SlashTool { name: "microspace-list", gate: Gate::None, when: "you need the list of this macrospace's microspaces", fields: &[] },
    SlashTool { name: "microspace-new", gate: Gate::Approve, when: "you need a new microspace made in this macrospace",
                fields: &[field("mail", Kind::Named, false, "its macromail code, if it gets a mailbox"),
                          field("folder", Kind::Text, true, "the new microspace's folder, relative to the macrospace's root")] },
    SlashTool { name: "agent-sleep", gate: Gate::None, when: "an agent (this one, or another) should go to sleep until a message wakes it",
                fields: &[field("agent", Kind::Text, false, "the agent: CODE/NAME, or NAME in this microspace; omit for this agent")] },
    SlashTool { name: "agent-sleep-idle", gate: Gate::None, when: "every idle agent of a microspace, except this one, should go to sleep",
                fields: &[field("microspace", Kind::Text, false, "the microspace, as microspace-list names it; omit for this one")] },
    SlashTool { name: "agent-wake", gate: Gate::None, when: "a sleeping agent should wake",
                fields: &[field("agent", Kind::Text, true, "the agent: CODE/NAME, or NAME in this microspace")] },
    // maha does the checks (own microspace, not running, not starred, not the mail recipient); no y/N, as for the menu's archive
    SlashTool { name: "agent-archive", gate: Gate::None,
                when: "an agent of this microspace that is stopped or inactive should be archived into z_archive/ (a running one must first be stopped with stop-agent-after-turn)",
                fields: &[field("agent", Kind::Text, true, "the agent: NAME in this microspace, or its stamp or CODE/NAME; an exact match only")] },
    SlashTool { name: "mail-recipient", gate: Gate::Approve, when: "an agent of this microspace should be the one that gets its mail",
                fields: &[field("agent", Kind::Text, false, "an agent of this microspace (NAME or CODE/NAME); omit for this agent")] },
    SlashTool { name: "agent-relink", gate: Gate::Approve, when: "an agent should be linked to a file, or its broken link to a file repaired",
                fields: &[field("agent", Kind::Text, true, "the agent: CODE/NAME, or NAME in this microspace"),
                          field("file", Kind::Text, false, "the file, relative to the agent's microspace root; omit to repair its link")] },
    SlashTool { name: "mail-deliver", gate: Gate::None, when: "mail you sent should go out now, without waiting for the mail mover", fields: &[] },
    SlashTool { name: "mail-mover-restart", gate: Gate::Approve, when: "the mail mover is stuck and must be restarted", fields: &[] },
    // the user's word only, never in night mode or on another agent's word: his y/N asks on every call
    SlashTool { name: "resume-start", gate: Gate::Approve,
                when: "the user has told you to start an agent the Resumer holds, or all of them (never in night mode, never on another agent's word)",
                fields: &[field("agent", Kind::Text, false, "the held agent: CODE/NAME, or NAME in this microspace; omit to start all of them")] },
];

/// the typed `/agents` verbs, refused as an `agent` target: each has its own tool
const AGENT_VERBS: [&str; 4] = ["new", "switch", "rename", "delete"];

fn tool(name: &str) -> Option<&'static SlashTool> {
    TOOLS.iter().find(|t| t.name == name)
}

/// the names of a tool's fields (a test's check that a field is not offered)
#[cfg(test)]
pub(crate) fn tool_fields(name: &str) -> Vec<&'static str> {
    tool(name).map(|t| t.fields.iter().map(|f| f.name).collect()).unwrap_or_default()
}

/// whether `name` is a slash command's own tool
pub fn is_slash_tool(name: &str) -> bool {
    tool(name).is_some()
}

/// every slash command's tool name, in the table's order
pub fn names() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|t| t.name)
}

/// the commands `send-command` sends: a send asks when the command it sends does
pub const SENT: [&str; 3] = ["provider", "model", "tier"];

/// where a gate in code comes from, for the audit
pub const DEFAULT_SOURCE: &str = "default";

/// the gate an agent's call to a command meets; a human-only command has none (it is refused), nor an unknown one
pub fn gate_of(command: &str) -> Option<Gate> {
    gate_in_force(command).map(|(gate, _)| gate)
}

/// the gate an agent's call to `command` meets, and where it came from: the file whose [tools] list set it, or `default`
/// (its gate in code). `send-command`'s is the commands it sends': it asks when any of them does (a call asks by the one
/// it sends, `sent_gate`)
pub fn gate_in_force(command: &str) -> Option<(Gate, String)> {
    let t = tool(command)?;
    if command == crate::agent_command::COMMAND {
        let asks = SENT.iter().any(|c| gate_of(c) == Some(Gate::Approve));
        return Some((if asks { Gate::Approve } else { Gate::None }, DEFAULT_SOURCE.into()));
    }
    let listed = if config::is_loaded() { config::cfg().tool_gates.get(command) } else { None };
    Some(match listed {
        Some((Listed::Ask, file)) => (Gate::Approve, file.display().to_string()),
        Some((Listed::Allow, file)) => (Gate::None, file.display().to_string()),
        None => (t.gate, DEFAULT_SOURCE.into()),
    })
}

/// the gate a `send-command` line meets: the sent command's (the word before the name), as its own call would meet it
fn sent_gate(line: &str) -> Option<(Gate, String)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let sent = words.len().checked_sub(2).map(|i| words[i].trim_start_matches('/').to_lowercase())?;
    SENT.contains(&sent.as_str()).then(|| gate_in_force(&sent)).flatten()
}

/// the warnings about the [tools] ask and allow lists, for the log and `--check`: the config's own, and each name that is
/// no slash command an agent may call (an older harness reads a newer file, so it is never a refusal)
pub fn gate_warnings() -> Vec<String> {
    if !config::is_loaded() {
        return Vec::new();
    }
    let gates = &config::cfg().tool_gates;
    let mut out = gates.warnings.clone();
    for name in gates.names() {
        if name == crate::agent_command::COMMAND {
            out.push(format!("[tools] {name} can't be listed in ask or allow: a send asks when the command it sends does \
                              ({}), so list those", SENT.join(", ")));
        } else if !is_slash_tool(name) {
            out.push(format!("[tools] {name} in ask or allow is no slash command an agent may call: it has no effect"));
        }
    }
    out
}

/// the tools' definitions, each deferred with its `when` line; added after `before`, the tool list so far
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    all.extend(TOOLS.iter().filter(|t| !macro_lines::is_macro_command(t.name) || macro_lines::offered(t.name)).filter(|t| sendable(t))
                           .map(definition));
    all
}

/// `send-command` only under a harness that takes it; every other command always
fn sendable(t: &SlashTool) -> bool {
    t.name != crate::agent_command::COMMAND || crate::agent_command::offered()
}

/// the commands table for the toolbox (fx-microprotocol's `tool_ask`, control protocol 12): each command it may offer as
/// a tool of the command's name, run by its `harness-command` built-in, which asks this harness to run the command. The
/// macro harness's commands are left out: their tools send lines (`macro_lines`), not commands
pub fn commands() -> Vec<CommandEntry> {
    TOOLS.iter().filter(|t| !macro_lines::is_macro_command(t.name) && sendable(t)).map(|t| {
        let function = &definition(t)["function"];
        CommandEntry {
            name:        t.name.to_string(),
            description: function["description"].as_str().unwrap_or_default().to_string(),
            when:        t.when.to_string(),
            schema:      function["parameters"].clone(),
            gate:        match gate_of(t.name).unwrap_or(Gate::Approve) {
                Gate::None => GateClass::None,
                Gate::Approve => GateClass::Approve,
            },
        }
    }).collect()
}

fn definition(t: &SlashTool) -> Value {
    let mut properties = Map::new();
    for f in t.fields {
        let schema = match f.kind {
            Kind::Text | Kind::Named => json!({"type": "string", "description": f.description}),
            Kind::Integer => json!({"type": "integer", "description": f.description}),
            Kind::Flag => json!({"type": "boolean", "description": f.description}),
            Kind::Words => json!({"type": "array", "items": {"type": "string"}, "description": f.description}),
            Kind::Level => json!({"type": "string", "enum": ["microspace", "user", "macrospace", "local"], "description": f.description}),
        };
        properties.insert(f.name.into(), schema);
    }
    let required: Vec<&str> = t.fields.iter().filter(|f| f.required).map(|f| f.name).collect();
    let asks = if t.name == crate::agent_command::COMMAND {
        let asking: Vec<&str> = SENT.into_iter().filter(|c| gate_of(c) == Some(Gate::Approve)).collect();
        if asking.is_empty() { String::new() } else { format!(" asks the human's y/N when it sends {}.", asking.join(" or ")) }
    } else if gate_of(t.name) == Some(Gate::Approve) {
        " asks the human's y/N.".to_string()
    } else {
        String::new()
    };
    let usage = slash_commands::usage_of(t.name).map_or(String::new(), |u| format!(" its usage, typed: {u}"));
    json!({
        "type": "function",
        "function": {
            "name": t.name,
            "description": format!("the /{} slash command, as if the human typed it.{asks}{usage}", t.name),
            "parameters": {"type": "object", "properties": properties, "required": required},
        },
        "when": t.when,
    })
}

/// the typed line for a call's arguments, or the error for a bad one
fn line_of(t: &SlashTool, args: &Map<String, Value>) -> Result<String, String> {
    // `role` called with `role: X` (not `name`) was ignored, listed the roles and took none, so the agent went on in the old
    // one believing it had taken the new (113638): a key the tool lacks is an error here
    if t.name == "role" {
        if let Some(key) = args.keys().find(|k| !t.fields.iter().any(|f| f.name == k.as_str())) {
            return Err(format!("error: role has no `{key}`: the role to take goes in `name`, and nothing was changed"));
        }
    }
    let mut words = vec![format!("/{}", t.name)];
    for f in t.fields {
        let value = args.get(f.name).filter(|v| !v.is_null());
        let Some(value) = value else {
            if f.required {
                return Err(format!("error: {} needs `{}`", t.name, f.name));
            }
            continue;
        };
        match (f.kind, value) {
            (Kind::Text, Value::String(s)) if !s.trim().is_empty() => words.push(s.trim().to_string()),
            (Kind::Text, Value::String(_)) if !f.required => {}
            (Kind::Integer, Value::Number(n)) if n.is_u64() => words.push(n.to_string()),
            (Kind::Flag, Value::Bool(on)) => {
                if *on {
                    words.push(format!("--{}", f.name));
                }
            }
            (Kind::Named, Value::String(s)) => match s.trim() {
                "" if !f.required => {}
                s if !s.is_empty() && !s.contains(char::is_whitespace) => words.push(format!("--{} {s}", f.name)),
                _ => return Err(format!("error: `{}` is one word", f.name)),
            },
            (Kind::Words, Value::Array(items)) => {
                for item in items {
                    match item.as_str().map(str::trim) {
                        Some(s) if !s.is_empty() && !s.contains(char::is_whitespace) => words.push(s.to_string()),
                        _ => return Err(format!("error: each of `{}` is one word", f.name)),
                    }
                }
            }
            (Kind::Level, Value::String(s)) => match s.as_str() {
                "microspace" => {}
                "user" | "macrospace" | "local" => words.push(format!("--{s}")),
                other => return Err(format!("error: `{}` is microspace, user, macrospace or local, not '{other}'", f.name)),
            },
            _ => return Err(format!("error: `{}` of {} is not a valid value", f.name, t.name)),
        }
    }
    Ok(words.join(" "))
}

/// an agent's call to a slash tool: its line built from the fields, the tool's own checks, its gate, then the command
pub fn call(session: &mut crate::cores::Session, name: &str, args: &Map<String, Value>) -> ToolResult {
    let Some(t) = tool(name) else { return Ok(format!("error: no slash tool '{name}'").into()) };
    let line = match line_of(t, args) {
        Ok(line) => line,
        Err(e) => return Ok(e.into()),
    };
    // the bare tool deletes this agent (the typed bare command lists)
    let line = if name == "agent-delete" && args.get("target").is_none_or(Value::is_null) { format!("{line} current") } else { line };
    // another agent's restart (051354) is a line to the macro harness, run now: not this agent's own, which waits for
    // the turn's end and is refused while a shell of its own runs a command
    if name == "agent-restart" {
        // built from the fields, never by parsing the joined line: a reason of "--agent X --force" is only a reason
        let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("").to_string();
        let r = macro_lines::Restart {
            agent: Some(text("agent")).filter(|a| !a.is_empty()),
            force: args.get("force").and_then(Value::as_bool).unwrap_or(false),
            reason: text("reason"),
        };
        if r.reason.starts_with("--") {
            return Ok("error: a reason may not start with `--`".to_string().into());
        }
        if r.agent.is_some() {
            return restart_other(&r, &line);
        }
    }
    match checked(name, &line) {
        Ok(line) => {
            let in_force = if name == crate::agent_command::COMMAND { sent_gate(&line) } else { gate_in_force(name) };
            let (gate, source) = in_force.unwrap_or((Gate::Approve, DEFAULT_SOURCE.into()));
            crate::audit::note_gate(gate == Gate::Approve, &source);
            run_gated(session, &line, t.name, gate, "SLASH TOOL")
        }
        Err(e) => Ok(e.into()),
    }
}

/// an agent's call to restart another (051354): the line goes to the macro harness, which restarts a child at once and
/// answers "needs approval" for any other, then the human's y/N (naming the commands a restart stops) and the line
/// again with `approved`; no is "declined" and sends nothing more. The gate is `None` in the table: it is asked only here
fn restart_other(r: &macro_lines::Restart, line: &str) -> ToolResult {
    use macro_lines::Restarted;
    let agent = r.agent.as_deref().unwrap_or_default();
    events::emit(events::tool_banner("SLASH TOOL", line, Attention::Plain));
    events::emit(Event::Narration { text: format!("runs slash command {}", repr_str(line)) });
    let running = match macro_lines::restart_agent(r, false) {
        Restarted::Done(text, _) => return Ok(text.into()),
        Restarted::Needs(running) => running,
    };
    let detail = if running.is_empty() { String::new() } else { format!("a yes stops its running commands: {}", running.join("; ")) };
    crate::audit::note_gate(true, DEFAULT_SOURCE);
    let (approved, comment) = gate_no_pass(&format!("agent-restart --- /agent-restart {agent}"), &detail)?;
    if !approved {
        return Ok(declined("command", &comment).into());
    }
    match macro_lines::restart_agent(r, true) {
        Restarted::Done(text, _) => Ok(text.into()),
        Restarted::Needs(_) => Ok("error: the harness asked for approval again".to_string().into()),
    }
}

/// the checks an agent's line meets, whichever tool sent it: `agent` takes no verb (each has its own tool),
/// `agent-delete` names only this agent (rewritten to its directory name), and `agent-restart` waits while a shell
/// the toolbox holds runs a command (checked again when the queued restart runs: a sibling call may start one), where
/// the user's typed `/restart` goes ahead. The line to run, or the error
pub fn checked(command: &str, line: &str) -> Result<String, String> {
    let words: Vec<&str> = line.split_whitespace().skip(1).collect();
    match command {
        "agent" => match words.first() {
            Some(first) if AGENT_VERBS.contains(&first.to_lowercase().as_str()) || words.len() > 1 => Err(not_an_agent(&words.join(" "))),
            _ => Ok(line.to_string()),
        },
        "agent-delete" if !words.is_empty() => Ok(format!("/agent-delete {}", own_agent(Some(&words.join(" ")))?)),
        "agent-restart" => match crate::tools::shells::held::restart_check(true) {
            Err(refusal) => Err(format!("error: {}", refusal.trim_start_matches('[').trim_end_matches(']'))),
            Ok(_) => Ok(line.to_string()),
        },
        // a send that can't go is refused before the y/N
        crate::agent_command::COMMAND => crate::agent_command::check(&words).map(|_| line.to_string()).map_err(|e| format!("error: {e}")),
        _ => Ok(line.to_string()),
    }
}

fn not_an_agent(target: &str) -> String {
    format!("error: '{target}' is not an agent: `agent` switches to one; agent-rename, agent-delete and start-agent are \
             their own tools")
}

/// the directory name of the agent `target` names, when that is this agent (an agent deletes only itself)
fn own_agent(target: Option<&str>) -> Result<String, String> {
    let current = crate::conversation::current_path();
    let path = match target.map(str::trim).filter(|t| !t.is_empty() && *t != "." && !t.eq_ignore_ascii_case("current")) {
        None => current.clone(),
        Some(target) => crate::conversation::resolve(target)
            .map_err(|_| format!("error: no single agent '{target}' --- agent-delete deletes only this agent"))?,
    };
    if path != current {
        return Err("error: an agent may delete only itself: ask the human to delete another".into());
    }
    // the stamp, which /agent-delete resolves: a package's path ends in `conversation/`, not its name
    let stamp = crate::conversation::file_name(&path);
    if stamp.is_empty() { Err("error: this agent has no directory to delete".into()) } else { Ok(stamp) }
}

/// a line run for the agent behind `gate`: the banner, the y/N when it asks, the command, and the viewer's line shown
fn run_gated(session: &mut crate::cores::Session, line: &str, command: &str, gate_kind: Gate, banner: &str) -> ToolResult {
    let asks = gate_kind == Gate::Approve;
    events::emit(events::tool_banner(banner, line, if asks { Attention::Stop } else { Attention::Plain }));
    events::emit(Event::Narration { text: format!("runs slash command {}", repr_str(line)) });
    if asks {
        // a slash command's own y/N opens no five-minute pass: a `5` approves this line alone (110858)
        let (approved, comment) = gate_no_pass(&format!("{command} --- {line}"), "")?;
        if !approved {
            return Ok(declined("command", &comment).into());
        }
    }
    if !SLASH_LIVE.load(Ordering::SeqCst) {
        return Ok("error: no interactive session is live to run this against".to_string().into());
    }
    let output = slash_commands::run_for_tool(line, session);
    // the capture kept the command's own line from the transcript: an opened viewer or editor is the human's to
    // see, so its line is shown
    if ["file-view", "file-edit"].contains(&command) {
        let opened = |l: &&str| l.starts_with(crate::ui::viewer::OPENED) || l.starts_with(crate::ui::viewer::OPENED_EDITOR);
        if let Some(line) = output.lines().find(opened) {
            events::emit(Event::Notice { text: line.to_string(), voice: events::Voice::Harness, blank_after: false, separate: true,
                                         severity: events::Severity::Info });
        }
    }
    if command == "file-view" {
        return Ok(asked_answer(line, &output).into());
    }
    Ok(output.into())
}

/// a `file-view` call's output for the agent: the transcript's "Opened a viewer: PATH" said as what was done, that
/// FXMacroscope was asked to show it (beside the transcript, or in a new window); any other line as it is
fn asked_answer(line: &str, output: &str) -> String {
    let (window, _) = crate::ui::viewer::window_and_path(line.split_once(char::is_whitespace).map_or("", |(_, rest)| rest));
    let ends = output.ends_with('\n');
    let mut answer = output.lines()
        .map(|l| l.strip_prefix(crate::ui::viewer::OPENED).map_or_else(|| l.to_string(), |path| crate::ui::viewer::asked(path, window)))
        .collect::<Vec<_>>().join("\n");
    if ends {
        answer.push('\n');
    }
    answer
}

/// the refusal for a call to a human-only command, by its name or an alias (`quit`, `new-agent`); None for any other
pub fn human_only(name: &str) -> Option<String> {
    let command = ALIASES.iter().find(|(alias, _)| *alias == name).map_or(name, |(_, c)| *c);
    HUMAN_ONLY.contains(&command).then(|| format!(
        "error: nothing ran --- /{name} is the human's own command, refused to an agent ({}): ask the human to do it themselves",
        match command {
            "agent-new" => "start-agent starts an agent",
            "mcp-login" | "mcp-logout" => "signing in to an MCP server, or out, is the human's",
            c if crate::red_alert::is_red_alert_command(c) => "only the user declares or ends a Red Alert",
            _ => "the agent cannot end mid-tool-call",
        }))
}

#[cfg(test)]
mod tests;
