//! `reminder-set` and `reminder-cancel` (fx-agents-arch's `docs/2026-12-03-sidebar-rows-and-names-design.md`, "The
//! micro harness (miha)"; the store is fx-microtoolbox's `reminders.rs`): an agent sets a prompt for its later self,
//! once, every interval or on a calendar rule, kept in its own package's `reminders.json`.
//!
//! - **Offered** only to a package agent under a harness that offers `reminders` (FXMacroscope, which says each one
//!   when it is due)
//! - **Run by the toolbox,** like a toolbox built-in: it finds the package from the agent's env vars; no y/N, since a
//!   reminder only ever prompts the agent that set it
//! - **Told:** a reminder set or cancelled sends `reminders-changed`, so the macro harness reads the file again
//! - **Ran:** a line that arrives with a `reminder` id is that reminder's turn: at the turn's start (after a moved
//!   package is followed) `fx-microtoolbox reminders ran --package P --id X` moves it on, then `reminders-changed`
//! - **Never lost:** the macro harness never says the same reminder twice, so a `ran` missed would stop it. The prompt
//!   loop takes the id with the line (`take_arrived`) and keeps it beside the line while a limit or the cold gate
//!   holds it back. A reminder line that starts no turn (a kept line a typed one replaced; a reminder's line is never run as a command) is marked ran
//!   at once (`ran_without_turn`)
//! - **Bounded:** the toolbox has `RAN_WAIT` to answer a `ran` (its lock is a blocking one), then it is killed
//! - **A call:** a reminder may hold a tool call instead of a prompt (`call`, `timeout`): offered only when the harness
//!   offers `reminder-calls` and the toolbox lists it. `call` runs it, with no model

use std::sync::Mutex;

use microprotocol::ui_events::{Event as WireEvent, HARNESS_FEATURE_REMINDERS};
use serde_json::{json, Map, Value};

use super::ToolResult;

pub mod call;

#[cfg(test)]
mod tests;

/// the tool that sets a reminder
pub const SET: &str = "reminder-set";
/// the tool that cancels one, or lists them
pub const CANCEL: &str = "reminder-cancel";
/// both tools
pub const TOOLS: [&str; 2] = [SET, CANCEL];

/// how long the toolbox has to answer a call
const TOOL_WAIT: u64 = 30;

/// how long the toolbox has to answer a `ran`
const RAN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// the reminder id of the line that last arrived from the gate (None: not a reminder's); every line replaces it
static ARRIVED: Mutex<Option<String>> = Mutex::new(None);

/// the reminder whose line starts the next turn (`for_turn`), marked ran at that turn's start
static TURN: Mutex<Option<String>> = Mutex::new(None);

/// how many turns this session has started: a session whose only line was a quiet reminder's call has none (it ends again)
static TURNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// the turns this session has started
pub fn turns() -> usize {
    TURNS.load(std::sync::atomic::Ordering::SeqCst)
}

/// the model's tools with both added after `set-pacing`, else `list-agents` (or at the end, when neither is listed);
/// none for an agent with no package, or when the harness doesn't offer `reminders`
pub fn tools(mut all: Vec<Value>) -> Vec<Value> {
    if !offered() {
        return all;
    }
    let after = |name: &str| all.iter().position(|t| t["function"]["name"] == name);
    let at = after(super::pacing::TOOL).or_else(|| after("list-agents")).map_or(all.len(), |i| i + 1);
    all.splice(at..at, [set_definition(calls_offered()), cancel_definition()]);
    all
}

fn offered() -> bool {
    crate::conversation::package().is_some() && crate::ui::viewer::harness_offers(HARNESS_FEATURE_REMINDERS)
}

/// whether `reminder-set` takes a `call`: the tools are offered, the harness offers `reminder-calls` and the toolbox lists it
/// (the toolbox is asked once per toolbox, the answer kept)
pub fn calls_offered() -> bool {
    offered() && crate::ui::viewer::harness_offers(call::FEATURE) && toolbox_lists_calls()
}

/// the toolbox and whether its `--features` lists `reminder-calls`, for the toolbox last asked
static TOOLBOX_CALLS: Mutex<Option<(std::path::PathBuf, bool)>> = Mutex::new(None);

fn toolbox_lists_calls() -> bool {
    let Some(toolbox) = super::toolbox_path() else { return false };
    let mut kept = TOOLBOX_CALLS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(listed) = kept.as_ref().filter(|(path, _)| *path == toolbox).map(|(_, listed)| *listed) {
        return listed;
    }
    let listed = super::toolbox_features().is_ok_and(|features| features.iter().any(|f| f == call::FEATURE));
    *kept = Some((toolbox, listed));
    listed
}

fn set_definition(calls: bool) -> Value {
    let mut definition = set_definition_plain();
    if calls {
        let function = &mut definition["function"];
        function["description"] = json!(format!("{} Or give a `call` instead of a `prompt` (a script check): at each due time the harness \
            runs it with no model, and wakes you with its result only when it fails or prints something; a quiet run (exit 0, no \
            output) wakes nobody. With a `call`, `prompt` is optional and heads the wake line.",
            function["description"].as_str().unwrap_or_default()));
        let properties = &mut function["parameters"]["properties"];
        properties["call"] = json!({"type": "object", "description": "the tool call to make, as you would make it now: `tool` is `run-shell` \
            or the name of a curated script tool, `args` its arguments (`unsandboxed` too, which asks at each run unless your pass is open; \
            a run-shell call takes no `timeout`, `shell`, `name` or `resume`)",
            "properties": {"tool": {"type": "string"}, "args": {"type": "object"}}, "required": ["tool"]});
        properties["timeout"] = json!({"type": "integer", "description": "seconds a `call` may run before it is killed: 1 to 600, default 60; only with a `call`"});
        function["parameters"]["required"] = json!([]);
    }
    definition
}

fn set_definition_plain() -> Value {
    json!({"type": "function", "function": {"name": SET,
        "description": "set a reminder for yourself, under FXMacroscope: the harness says `prompt` to this agent when it is \
                        due, as a new turn, only while this agent is active (a session runs it): one due while the agent is \
                        inactive is skipped, never fired late, and mail still starts the agent. Give exactly one of `at` (once, a date-time \
                        with its offset), `every` (an interval of at least 1 minute) or `calendar` (a rule in local time); the first firing \
                        is at least 1 minute ahead. Answers with the reminder's id and when it is next due; reminder-cancel \
                        cancels it, or lists yours",
        "parameters": {"type": "object", "properties": {
            "prompt": {"type": "string", "description": "the line you get when it is due: one line, written to your later self; plain text: a `/` or `$` line in it is not run, it reaches you as text"},
            "label": {"type": "string", "description": "what it is called in lists (a few words); omitted, the prompt's first words"},
            "at": {"type": "string", "description": "once, at a date-time with its offset, at least 1 minute ahead, such as 2026-12-03T09:00:00+11:00"},
            "every": {"type": "string", "description": "an interval of at least 1 minute: 1m, 15m, 2h, 1d, 1w"},
            "calendar": {"type": "string", "description": "a rule: daily 18:00, weekdays 09:00, or days and a time: mon,thu 08:30"}},
            "required": ["prompt"]}}})
}

fn cancel_definition() -> Value {
    json!({"type": "function", "function": {"name": CANCEL,
        "description": "cancel one of your reminders (reminder-set) by its `id`, and see the ones left; with no `id` it cancels \
                        nothing and lists them, marking one the user switched off `(off)`; a reminder fires only while this agent is \
                        active, and only the user switches one on or off",
        "parameters": {"type": "object", "properties": {
            "id": {"type": "string", "description": "the reminder's id, as reminder-set or the list gave it; omitted, only list"}}}}})
}

/// the call's answer when the tools can't run here, or None when they can
fn unavailable(name: &str) -> Option<String> {
    if crate::conversation::package().is_none() {
        return Some(format!("error: {name} needs an agent package (a <name>.agent/ folder), where reminders are kept: an \
                             agent of the old store or of an anonymous session has none"));
    }
    (!crate::ui::viewer::harness_offers(HARNESS_FEATURE_REMINDERS)).then(|| {
        format!("error: {name} needs FXMacroscope: open this microspace in an FXMacroscope macrospace window, whose harness \
                 says reminders when they are due (a plain terminal or a direct connection has none)")
    })
}

/// a tool call this takes: None when it isn't theirs
pub fn run_tool(name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
    if !TOOLS.contains(&name) {
        return None;
    }
    if let Some(why) = unavailable(name) {
        return Some(Ok(why.into()));
    }
    if name == SET && ["call", "timeout"].iter().any(|k| args.get(*k).is_some_and(|v| !v.is_null())) && !calls_offered() {
        return Some(Ok("error: nothing was set --- a `call` and a `timeout` need FXMacroscope and a toolbox that hold call reminders \
                        (`reminder-calls`): this session has not both".to_string().into()));
    }
    // run by the toolbox, which runs these two outside the sandbox (its one narrow exception) whatever is asked
    let result = super::spawn_executor(name, args, true, Some(false), TOOL_WAIT);
    if let Ok(output) = &result {
        if changed(name, args, &output.clone().text()) {
            changed_now();
        }
    }
    Some(result)
}

/// whether a call's answer says the file changed: a reminder set, or one cancelled (a bare cancel only lists). The
/// wording is mito's (`reminders::set` answers `reminder {id} set`, `reminders::cancel` answers `cancelled {id}`): a
/// change there would silently stop `reminders-changed`
fn changed(name: &str, args: &Map<String, Value>, text: &str) -> bool {
    match name {
        SET => text.starts_with("reminder "),
        CANCEL => args.get("id").and_then(Value::as_str).is_some_and(|id| !id.trim().is_empty()) && text.starts_with("cancelled "),
        _ => false,
    }
}

/// tell the macro harness the agent's reminders changed, so it reads the file again
fn changed_now() {
    super::shells::send(WireEvent::RemindersChanged {});
}

/// the line that just arrived was reminder `reminder`'s (None: not a reminder's); every line replaces it
pub fn arrived(reminder: Option<String>) {
    let reminder = reminder.filter(|id| !id.trim().is_empty());
    if let Some(id) = &reminder {
        call::arrival(id);
    }
    *ARRIVED.lock().unwrap_or_else(|e| e.into_inner()) = reminder;
}

/// the reminder id of the line the prompt loop just took (None: not a reminder's), taken once: the loop keeps it
/// beside the line from here on, as it keeps the line's origin
pub fn take_arrived() -> Option<String> {
    ARRIVED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// the next turn is started by reminder `reminder`'s line (None: by no reminder's)
pub fn for_turn(reminder: Option<String>) {
    *TURN.lock().unwrap_or_else(|e| e.into_inner()) = reminder;
}

/// a turn starts: when its line was a reminder's, mark that reminder ran (the toolbox moves it on, or drops a
/// one-off), then tell the macro harness. Called after a moved package is followed, so `--package` is where it is now
pub fn turn_started() {
    TURNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let id = TURN.lock().unwrap_or_else(|e| e.into_inner()).take();
    let _ = ran_without_turn(id);
}

/// a reminder's line that starts no turn (a kept line dropped for a typed one; never a command): it was said, so it is
/// marked ran now, or the macro harness, which never says it twice, would never move it on
///
/// Err(why) when the mark failed (also logged at warn, whoever the caller): the reminder's next due time did not move
pub fn ran_without_turn(reminder: Option<String>) -> Result<(), String> {
    match reminder {
        Some(id) => mark_ran(&id, RAN_WAIT),
        None => Ok(()),
    }
}

/// `fx-microtoolbox reminders ran` for `id`, given `wait` to answer, then `reminders-changed`
fn mark_ran(id: &str, wait: std::time::Duration) -> Result<(), String> {
    let (Some(package), Some(toolbox)) = (crate::conversation::package(), super::toolbox_path()) else {
        let why = "no package or no toolbox to mark it with".to_string();
        tracing::warn!(target: "reminders", "reminder {id} could not be marked ran: {why}");
        return Err(why);
    };
    let mut command = std::process::Command::new(toolbox);
    command.arg("reminders").arg("ran").arg("--package").arg(&package).arg("--id").arg(id).envs(crate::conversation::env_vars());
    crate::logging::apply(&mut command);
    let result = match super::output_within(&mut command, wait) {
        Ok(Some(out)) if out.status.success() => Ok(()),
        Ok(Some(out)) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Ok(None) => Err(format!("the toolbox gave no answer in {} s", wait.as_secs_f32().ceil())),
        Err(why) => Err(why.to_string()),
    };
    if let Err(why) = &result {
        tracing::warn!(target: "reminders", "reminder {id} could not be marked ran: {why}");
        warn(id, why);
    }
    changed_now(); // the harness reads the file whatever happened, so its list is never left stale
    result
}

/// `fx-microtoolbox reminders exit` for `id`: the code its call left, kept for the listing, then `reminders-changed`. A
/// failure (a one-off `ran` already dropped) is only logged: the run's result matters, the listing's last exit does not
pub(crate) fn mark_exit(id: &str, code: i32) {
    let (Some(package), Some(toolbox)) = (crate::conversation::package(), super::toolbox_path()) else { return };
    let mut command = std::process::Command::new(toolbox);
    command.arg("reminders").arg("exit").arg("--package").arg(&package).arg("--id").arg(id).arg("--code").arg(code.to_string())
        .envs(crate::conversation::env_vars());
    crate::logging::apply(&mut command);
    match super::output_within(&mut command, RAN_WAIT) {
        Ok(Some(out)) if out.status.success() => {}
        Ok(Some(out)) => tracing::debug!(target: "reminders", "reminders exit {id}: {}", String::from_utf8_lossy(&out.stderr).trim()),
        Ok(None) => tracing::debug!(target: "reminders", "reminders exit {id}: no answer in {} s", RAN_WAIT.as_secs()),
        Err(why) => tracing::debug!(target: "reminders", "reminders exit {id}: {why}"),
    }
    changed_now();
}

/// a `ran` that failed: said once, plainly; the reminder stays as it was
fn warn(id: &str, why: &str) {
    use microharness_events::events::{self, Event, Severity, Voice};
    events::emit(Event::Notice { text: format!("[reminder {id} could not be marked ran: {why}]"), voice: Voice::Harness,
                                 blank_after: false, separate: false, severity: Severity::Warning });
}
