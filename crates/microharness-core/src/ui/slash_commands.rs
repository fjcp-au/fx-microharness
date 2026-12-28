//! The REPL's slash commands: dispatch by shortest unique prefix, the
//! conversation management commands, and the slash tools' captured runner.

use std::sync::Mutex;

use microprotocol::ui_events::HARNESS_FEATURE_CONVERSATION_DELETED;

use crate::conversation::{self, providers};
use microharness_events::record;
use crate::cores::{self, Session};
use crate::tools;
use microharness_events::events::{self, Event, Severity, Voice};
use microharness_config::config;
use microharness_events::outline;

pub use microharness_events::{expand_defaulting, ALIASES, COMMANDS, HUMAN_ONLY};

/// every command with its parameters and usage, a paragraph each (`slash_usage.txt`; a test keeps every command
/// in it): each slash tool's description carries its command's paragraph
pub const USAGE: &str = include_str!("slash_usage.txt");

/// the paragraph of `USAGE` for `command` (one that opens with `/command`, or names it before its ` --- `), or None
pub fn usage_of(command: &str) -> Option<&'static str> {
    let named = format!("/{command}");
    USAGE.split("\n\n").map(str::trim).filter(|p| p.starts_with('/'))
         .find(|p| p.split(" --- ").next().unwrap_or("").split_whitespace().any(|w| w == named))
}

/// the command a slash line names, resolved (an alias to its canonical name; an old `/clear-*` to its setting's
/// command), or None when it names none
pub fn command_of(line: &str) -> Option<&'static str> {
    let line = expand_defaulting(line);
    let word = line.strip_prefix('/').unwrap_or("").split_whitespace().next().unwrap_or("").to_lowercase();
    resolve(&word, &COMMANDS)
}

/// in each level's config dir; what /remember writes (`--local`: the `.local` twin, this machine's)
pub const MEMORY_FILE: &str = "MEMORY.md";
pub const MEMORY_LOCAL_FILE: &str = "MEMORY.local.md";

/// the commands that re-point the live conversation given a target: run via the tool mid-turn
/// they would swap the conversation under the running turn, so they queue
const REPOINTING: [&str; 1] = ["agent-delete"];
static DEFERRED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// a deferred command ran and ended the turn: the next turn is owed, and nothing else would start it (113638, 041856)
static ROLE_CARRY_ON: Mutex<bool> = Mutex::new(false);

/// the deferred commands after which the agent carries on: they change its role, context or provider and leave its work
/// in hand. Not `context-clear` (a cleared agent waits for mail), `agent-new`, `agent` and `agent-delete` (the session
/// moves or ends), nor `agent-restart` (it has its own carry-on)
const CARRIES_ON: [&str; 7] = ["role", "context-compact", "emergency-on", "emergency-off", "provider", "model", "tier"];

/// the current conversation, deleted under a harness that ends the session
/// for it: its stamp, until the prompt loop says so and exits (`ending`)
static ENDING: Mutex<Option<String>> = Mutex::new(None);

pub fn reset() {
    DEFERRED.lock().expect("deferred lock").clear();
    *ROLE_CARRY_ON.lock().expect("role carry-on lock") = false;
    *ENDING.lock().expect("ending lock") = None;
    crate::restart::reset();
    crate::end_agent::reset();
    crate::switch::reset();
}

/// the current conversation's deletion is pending (its session ends at the prompt)
pub fn deleting() -> bool {
    ENDING.lock().expect("ending lock").is_some()
}

/// a deletion pending, as `/delete-agent` of the current conversation leaves it --- TESTS ONLY
#[cfg(test)]
pub fn set_deleting_for_tests(stamp: &str) {
    *ENDING.lock().expect("ending lock") = Some(stamp.to_string());
}

/// the session is over because its conversation was deleted under a harness
/// that ends it: send `conversation-deleted`, MICA's last event, and give
/// the exit code (0). None otherwise
pub fn ending() -> Option<i32> {
    let conversation = ENDING.lock().expect("ending lock").take()?;
    tools::set_slash_live(false);
    events::emit(Event::ConversationDeleted { conversation });
    Some(0)
}

/// run `user` as a slash command (shortest unique prefix wins). true only for a
/// quit synonym.
pub fn handle(user: &str, session: &mut Session) -> bool {
    let expanded = expand_defaulting(user);
    let user = expanded.as_str();
    let words: Vec<&str> = user[1..].split_whitespace().collect();
    let word = words.first().map(|w| w.to_lowercase()).unwrap_or_default();
    if word.is_empty() {
        outline!("slash commands:");
        let mut names = COMMANDS.to_vec();
        names.sort();
        for name in names {
            outline!("  /{name}");
        }
        return false;
    }
    let rest = words[1..].join(" ");
    let first_arg = words.get(1).copied().unwrap_or("");
    let command = resolve(&word, &COMMANDS);
    match command {
        Some("quit" | "exit" | "bye" | "goodbye") => {
            say_bye();
            return true;
        }
        Some("attachments") => conversation::attachments::handle(&words[1..]),
        Some("context-compact") => cores::link::compact(session),
        Some("context-clear") => cores::cold::clear_context(session),
        Some(command @ ("emergency-on" | "emergency-off")) => crate::emergency_provider::slash(command == "emergency-on", &words[1..], session),
        Some("agent-delete") => {
            delete_convo(first_arg);
        }
        Some("agent-new") => new_convo_on(first_arg),
        Some(command @ ("file-view" | "file-edit")) => {
            let kind = if command == "file-edit" { crate::ui::viewer::Kind::Editor } else { crate::ui::viewer::Kind::Viewer };
            crate::ui::viewer::open(kind, user[1..].trim_start().split_once(char::is_whitespace).map_or("", |(_, path)| path));
        }
        Some("agent-rename") => rename_convo(&rest),
        Some("agent-restart") => match crate::tools::macro_lines::Restart::parse(&words[1..]) {
            Err(why) => events::emit(Event::Notice { text: format!("[ERROR: /agent-restart: {why}]"), voice: Voice::Harness,
                                                     blank_after: false, separate: true, severity: Severity::Error }),
            // another agent's restart is a line to the macro harness (051354); the user's typed command is his yes
            Ok(r) if r.agent.is_some() => crate::tools::macro_lines::slash_restart(&r),
            Ok(r) => crate::restart::request(&r.reason),
        },
        Some(command @ ("star-on" | "star-off")) => star(command == "star-on", &rest),
        Some(command @ ("stay-awake-on" | "stay-awake-off")) => stay_awake(command == "stay-awake-on", &rest),
        Some("remember") => remember(&rest),
        Some("agent") => handle_convo(&words[1..]),
        // each, typed or sent by another agent (`agent_command`), lifts a limit the move leaves behind
        Some("provider") => {
            if rest.eq_ignore_ascii_case("default") { providers::clear() } else { providers::handle(&rest) }
            cores::link::switch(session);
            cores::limited::lift_if_off_provider();
        }
        Some("model") => {
            if rest.eq_ignore_ascii_case("default") { providers::clear_model() } else { providers::handle_model(&rest) }
            cores::link::switch(session);
            cores::limited::lift_if_off_provider();
        }
        Some("tier") => {
            if rest.eq_ignore_ascii_case("default") { providers::model_tiers::clear() } else { providers::model_tiers::handle(&rest) }
            cores::link::switch(session);
            cores::limited::lift_if_off_provider();
        }
        Some("role") => crate::roles::slash(&rest, session),
        Some("send-command") => crate::agent_command::slash(&words[1..]),
        Some("claude-account") => crate::claude_account::slash(&rest),
        Some(command @ ("mcp-login" | "mcp-logout")) => {
            let text = crate::mcp::oauth::slash(command == "mcp-login", &rest);
            let severity = if text.starts_with("[ERROR") { Severity::Error } else { Severity::Info };
            events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
        }
        Some(c) if crate::red_alert::is_red_alert_command(c) => {
            // parsed once, by mitp's parser, as the user's own line is (a sent line reaches here)
            let line = microprotocol::red_alert::parse_line(user).unwrap_or(crate::red_alert::Line::Declare { topic: rest.clone() });
            let text = crate::red_alert::slash(&line);
            let severity = if text.starts_with("[ERROR") { Severity::Error } else { Severity::Info };
            events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false, severity });
        }
        Some(command) if crate::tools::macro_lines::is_macro_command(command) => crate::tools::macro_lines::slash(command, &words[1..]),
        None if word == "default-provider" => events::emit(Event::Notice {
            text: "[ERROR: /default-provider is gone: `fx-microharness --set-default-provider NAME` sets the global default, and \
                   `--macrospace DIR` one macrospace's own, for every agent that follows it; /provider NAME pins this agent]".into(),
            voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, }),
        Some("version") => events::emit(Event::Notice { text: format!("fx-microharness v{} [R]", microharness_config::VERSION), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info, }),
        None if candidates(&word, &COMMANDS).len() > 1 => {
            let names: Vec<String> = candidates(&word, &COMMANDS).iter().map(|c| format!("/{c}")).collect();
            events::emit(Event::Notice { text: format!("[ERROR: '/{word}' is ambiguous: {}]", names.join(", ")),
                                         voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, });
        }
        _ => events::emit(Event::Notice { text: format!("[ERROR: unknown command '{user}']"), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, }),
    }
    false
}

/// shortest-unique-prefix match; an exact match wins even when it prefixes another. An old name (an alias)
/// matches whole only and resolves to its canonical name, so everything after this sees the new one; it never
/// takes part in prefix matching
pub fn resolve<'a>(word: &str, commands: &[&'a str]) -> Option<&'a str> {
    if word.is_empty() {
        return None;
    }
    if let Some(exact) = commands.iter().find(|c| **c == word) {
        return Some(exact);
    }
    if let Some((_, canonical)) = ALIASES.iter().find(|(alias, _)| *alias == word) {
        return commands.iter().find(|c| *c == canonical).copied();
    }
    let matches: Vec<&&str> = commands.iter().filter(|c| c.starts_with(word)).collect();
    (matches.len() == 1).then(|| *matches[0])
}

/// the commands a typed word could be, when it is ambiguous (a prefix of more than one): for the error that names them
pub fn candidates<'a>(word: &str, commands: &[&'a str]) -> Vec<&'a str> {
    if word.is_empty() {
        return Vec::new();
    }
    commands.iter().filter(|c| c.starts_with(word)).copied().collect()
}

/// the slash tools' executor: run the typed-path handler against
/// the live conversation and return what it printed, de-coloured (events
/// carry text, never ANSI). a command that re-points the conversation is
/// queued instead (see run_deferred).
pub fn run_for_tool(line: &str, session: &mut Session) -> String {
    let expanded = expand_defaulting(line);
    let line = expanded.as_str();
    let words: Vec<&str> = line[1..].split_whitespace().collect();
    let command = resolve(&words.first().map(|w| w.to_lowercase()).unwrap_or_default(), &COMMANDS);
    // compacting rewrites the transcript the running turn is extending
    // the switch to the emergency provider moves the binding the running turn is using: it waits for the turn's end
    if command.is_some_and(|c| ["agent-new", "context-compact", "context-clear", "agent-restart", "emergency-on", "emergency-off"].contains(&c))
        || (command == Some("agent") && convo_repoints(&words[1..]))
        || (command.is_some_and(|c| REPOINTING.contains(&c)) && words.len() > 1)
        // a new role rebuilds the prompt and starts the claude core again: never under the running turn (135630)
        || (command == Some("role") && words.len() > 1)
        // a provider switch that moves the conversation to the other core
        || command.is_some_and(|c| providers::crosses_cores(c, &words[1..].join(" "))) {
        DEFERRED.lock().expect("deferred lock").push(line.to_string());
        return format!("queued: {line} runs once this turn's tool results are saved, and then the turn ends --- the \
                        conversation cannot change under a running turn. the human sees the command's output; the next \
                        turn continues in whichever conversation is then current");
    }
    let (_, printed) = events::intercept(|| handle(line, session));
    let plain = printed.trim().to_string();
    if plain.is_empty() { "(no output)".into() } else { plain }
}

/// the /agent forms that re-point the live conversation mid-turn --- they queue
/// through run_for_tool instead of running under a turn. `args` is what follows
/// the command word (the typed `/agents new`, `rename` and `delete` verb forms are kept).
fn convo_repoints(args: &[&str]) -> bool {
    match args.first().map(|w| w.to_lowercase()).as_deref() {
        None => false,                                  // bare /agent lists
        Some("new") => true,                            // always starts one
        Some("switch" | "delete") => args.len() > 1,    // bare, they list
        Some("rename") => args.len() > 2,               // bare, usage line
        Some(_) => true,                                // a switch target
    }
}

/// a command run_for_tool queued: the turn should yield
pub fn has_deferred() -> bool {
    !DEFERRED.lock().expect("deferred lock").is_empty()
}

/// run the commands run_for_tool queued, now that the turn's tool results are
/// saved; true when any ran (the caller ends the turn)
pub fn run_deferred(session: &mut Session) -> bool {
    let pending: Vec<String> = std::mem::take(&mut *DEFERRED.lock().expect("deferred lock"));
    if pending.is_empty() {
        return false;
    }
    // the model asked for these (the human's typed commands run at once): `/emergency-on` says so in the record
    let _asked = crate::emergency_provider::AskedByAgent::begin();
    // a `/restart` among them came from inside a turn; the guard ends that even if a command panics
    struct InTurn;
    impl Drop for InTurn {
        fn drop(&mut self) {
            crate::restart::in_turn(false);
        }
    }
    crate::restart::in_turn(true);
    let _in_turn = InTurn;
    for line in pending {
        // a deleted, restarting, switching or ended conversation's session runs nothing more
        if ENDING.lock().expect("ending lock").is_some() || crate::restart::pending() || crate::end_agent::pending()
            || crate::switch::pending() {
            break;
        }
        handle(&line, session);
        if let Some(c) = carries_on(&line) {
            *ROLE_CARRY_ON.lock().expect("carry-on lock") = true;
            tracing::info!(target: "role", "{c} applied: {line}; carry-on queued");
        }
    }
    true
}

/// the command a queued line names when the agent carries on after it (`CARRIES_ON`)
fn carries_on(line: &str) -> Option<&'static str> {
    command_of(line).filter(|c| CARRIES_ON.contains(c))
}

/// a deferred command (`CARRIES_ON`) just ended the turn and the agent is still here: true once, so the loop starts the
/// next turn with the restart's carry-on line, as `/agent-restart` does. False when the agent is ending, restarting or
/// switching (113638, 041856)
pub fn take_carry_on() -> bool {
    let owed = std::mem::take(&mut *ROLE_CARRY_ON.lock().expect("role carry-on lock"));
    owed && ENDING.lock().expect("ending lock").is_none() && !crate::restart::pending() && !crate::end_agent::pending()
        && !crate::switch::pending()
}

/// a leading `/` is a command only when the first word has no further `/`:
/// `/Users/alice/x.py explain this` is a prompt that starts with a path
pub fn is_command(user: &str) -> bool {
    user.starts_with('/') && !user.split_whitespace().next().unwrap_or("")[1..].contains('/')
}

/// the one exit path from the prompt: release the conversation, say goodbye
/// (the session's end stops the core and the toolbox, and its proxy with it)
pub fn say_bye() {
    tools::set_slash_live(false);
    record::close();
    conversation::release_lock();
    events::emit(Event::Notice { text: "Bye".into(), voice: Voice::Harness, blank_after: false, separate: true, severity: Severity::Info, });
}

/// /agent-new: make a fresh agent and switch to it: a new MICA opens it (`switch::switching`, at the prompt), on the
/// config's provider. The new agent is a folder agent, whatever this one has attached
fn new_convo() {
    // made first, as a folder agent: when it can't be, the command fails with the reason and this agent carries on
    let made = match conversation::make_folder_agent() {
        Ok(path) => path,
        Err(e) => {
            events::emit(Event::Notice { text: format!("[ERROR: /agent-new failed: {e}]"), voice: Voice::Harness, blank_after: false,
                                         separate: false, severity: Severity::Error, });
            return;
        }
    };
    record::close();
    conversation::release_lock();
    crate::file_mode::stop();
    let fresh = conversation::adopt_new(made); // its placement note is said by the MICA that opens it
    outline!("[new agent: {}]", conversation::display_name(&fresh));
    crate::switch::request(fresh);
}

/// /agent-new takes no argument now: the provider picks the core
fn new_convo_on(arg: &str) {
    if arg.is_empty() {
        return new_convo();
    }
    events::emit(Event::Notice { text: format!("[ERROR: /agent-new takes no argument ('{arg}'): a new agent starts on the config's \
                                                provider --- /provider NAME then picks another, a claude-code one for the claude core]"),
                                 voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, });
}

/// /agent [target]: bare lists; with a target, switch: the checks run here, and a refusal stays put; a switch that
/// passes them is queued, and a new MICA opens the target at the prompt (`switch::switching`)
fn switch_convo(arg: &str) -> bool {
    let Some(path) = conversation::find_to_start(arg) else { return false };
    if path == conversation::current_path() {
        outline!("[already in {}]", conversation::display_name(&path));
        return false;
    }
    if let Some(refusal) = record::check(&path) {
        events::emit(Event::Notice { text: refusal.to_string(), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, });
        return false;
    }
    if let Some(why) = conversation::copy_refusal(&path) {
        events::emit(Event::Notice { text: why, voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, });
        return false;
    }
    // the new MICA takes the lock: a held one is refused here, while this one stays
    if conversation::held_elsewhere(&path) {
        active_elsewhere(&path);
        return false;
    }
    crate::switch::request(path);
    true
}

/// a switch's target is held by another live session: the switch is refused
fn active_elsewhere(path: &std::path::Path) {
    events::emit(Event::Notice { text: format!("[{} is active in another window: {}]", conversation::display_name(path),
                                               conversation::holder_text(path)),
                                 voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning, });
}

/// today's date on this machine's clock, `YYYY-MM-DD`: what dates a memory entry
fn local_date() -> String {
    // SAFETY: `localtime_r` fills the zeroed `tm` it is given from a valid `time_t`
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// where `/remember`'s flag (or none) points: the microspace's MEMORY.md by default; `--user` the user config's,
/// `--macrospace` the macrospace config's, `--local` the microspace's MEMORY.local.md. The text after the flag,
/// or the refusal
fn memory_target(text: &str) -> Result<(std::path::PathBuf, &str), String> {
    let (flag, rest) = match text.split_once(char::is_whitespace) {
        Some((first, rest)) if first.starts_with("--") => (Some(first), rest.trim_start()),
        None if text.starts_with("--") => (Some(text), ""),
        _ => (None, text),
    };
    let microspace = config::cfg().microspace_dotdir.clone();
    let file = match flag {
        None => microspace.join(MEMORY_FILE),
        Some("--local") => microspace.join(MEMORY_LOCAL_FILE),
        Some("--user") => microprotocol_util::locations::config_dir().join(MEMORY_FILE),
        Some("--macrospace") => microprotocol_util::macrospace_config_dir()
            .ok_or("--macrospace: this microspace is in no macrospace".to_string())?
            .join(MEMORY_FILE),
        Some(other) => return Err(format!("unknown flag '{other}': /remember takes --user, --macrospace or --local")),
    };
    Ok((file, rest))
}

/// /remember [--user|--macrospace|--local] <text>: append a dated entry (`- 2026-11-15: text`) to that level's
/// MEMORY file, the one format whoever writes the file uses
fn remember(text: &str) {
    let (memory, text) = match memory_target(text) {
        Ok(target) => target,
        Err(why) => {
            events::emit(Event::Notice { text: format!("[ERROR: {why}]"), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error });
            return;
        }
    };
    if text.is_empty() {
        events::emit(Event::Notice {
            text: format!("usage: /remember [--user|--macrospace|--local] <text> --- one memory, appended as a bullet to {}", memory.display()),
            voice: Voice::Harness,
            blank_after: false,
            separate: false, severity: Severity::Info,
        });
        return;
    }
    let header = if memory.exists() { "" } else { "# Memory\n\n" };
    let written = (|| -> std::io::Result<()> {
        use std::io::Write;
        if let Some(parent) = memory.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new().create(true).append(true).open(&memory)?.write_all(format!("{header}- {}: {text}\n", local_date()).as_bytes())
    })();
    match written {
        Ok(()) => events::emit(Event::Notice {
            text: format!("remembered (appended to {})", memory.display()),
            voice: Voice::Harness,
            blank_after: false,
            separate: false, severity: Severity::Info,
        }),
        Err(e) => events::emit(Event::Notice { text: format!("[ERROR: could not write {}: {}]", memory.display(), microprotocol_util::pyfmt::oserror(&e, None)), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, }),
    }
}

/// /agent: bare lists; (typed as `/agents`) `new` starts a fresh one; `rename <target> <name>` and
/// `delete [target]` mirror the long forms; any other word is a switch target
/// (its pinned provider, if any, applying from the next request on)
fn handle_convo(args: &[&str]) {
    match args.first().map(|w| w.to_lowercase()).as_deref() {
        None => {
            conversation::find(""); // the listing
        }
        Some("new") => new_convo_on(args.get(1).copied().unwrap_or("")),
        Some("rename") => rename_convo(&args[1..].join(" ")),
        Some("delete") => {
            delete_convo(args.get(1).copied().unwrap_or(""));
        }
        Some("switch") => {
            switch_convo(args.get(1).copied().unwrap_or(""));
        }
        Some(_) => {
            switch_convo(args.first().copied().unwrap_or(""));
        }
    }
}

/// /star-on and /star-off: the current agent's `starred` in its meta.json, which a front end lists first in its group
/// (written only when true). It takes no argument: an agent is starred by itself or by asking it; idempotent
fn star(on: bool, args: &str) {
    let command = if on { "star-on" } else { "star-off" };
    if !args.is_empty() {
        outline!("[usage: /{command} --- no argument: it {} this agent]", if on { "stars" } else { "unstars" });
        return;
    }
    let path = conversation::current_path();
    if !path.is_dir() {
        // a terminal agent's folder is made with its first message: nothing to write the flag into yet
        outline!("[nothing to {} yet: send a first message]", if on { "star" } else { "unstar" });
        return;
    }
    let was = microharness_convos::meta::Meta::read(&path).starred();
    if was == on {
        outline!("[already {}]", if on { "starred" } else { "not starred" });
        return;
    }
    match microharness_convos::meta::Meta::update(&path, |m| m.set_starred(on)) {
        Ok(()) => {
            conversation::announce_meta();
            outline!("[{}]", if on { "starred" } else { "unstarred" });
        }
        Err(e) => events::emit(Event::Notice { text: format!("[ERROR: could not write the agent's meta.json: {}]", microprotocol_util::pyfmt::oserror(&e, None)),
                                               voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, }),
    }
}

/// /stay-awake-on and /stay-awake-off: the current agent's `stay-awake` in its meta.json (written only when true): while it is set a
/// front end's pause and blank Enters don't make the agent `away` (asleep). It takes no argument; idempotent. On an asleep agent
/// the line itself has already woken it, as any non-empty line does
fn stay_awake(on: bool, args: &str) {
    let command = if on { "stay-awake-on" } else { "stay-awake-off" };
    if !args.is_empty() {
        outline!("[usage: /{command} --- no argument: it {}]", if on { "keeps this agent awake" } else { "lets this agent sleep again" });
        return;
    }
    let path = conversation::current_path();
    if !path.is_dir() {
        // a terminal agent's folder is made with its first message: nothing to write the flag into yet
        outline!("[nothing to set yet: send a first message]");
        return;
    }
    if microharness_convos::meta::Meta::read(&path).stay_awake() == on {
        outline!("[already {}]", if on { "staying awake" } else { "allowed to sleep" });
        return;
    }
    match microharness_convos::meta::Meta::update(&path, |m| m.set_stay_awake(on)) {
        Ok(()) => {
            conversation::announce_meta();
            outline!("[{}]", if on { "staying awake" } else { "allowed to sleep" });
        }
        Err(e) => events::emit(Event::Notice { text: format!("[ERROR: could not write the agent's meta.json: {}]", microprotocol_util::pyfmt::oserror(&e, None)),
                                               voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, }),
    }
}

/// /agent-rename <target> <name>: append '-{slug}' to the target's stamp; slugs
/// are unique across conversations
fn rename_convo(arg: &str) {
    let mut words = arg.splitn(2, char::is_whitespace).map(str::trim).filter(|w| !w.is_empty());
    let Some(target) = words.next() else {
        conversation::find("");
        return;
    };
    let Some(name) = words.next() else {
        outline!("[usage: /agent-rename <target> <new name> --- no new name given for '{target}']");
        return;
    };
    let Some(path) = conversation::find(target) else { return };
    match conversation::name_as(&path, name) {
        Ok(renamed) if renamed == path => outline!("[already named {}]", conversation::display_name(&path)),
        Ok(renamed) => outline!("[renamed to {}]", conversation::display_name(&renamed)),
        Err((text, severity)) => events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: false,
                                                              severity }),
    }
}

/// /agent-delete [target]: bare lists; the agent goes to the Bin; deleting the current one starts fresh
/// (true then) --- or, under a harness that offers `conversation-deleted`,
/// ends the session (`ending`)
fn delete_convo(arg: &str) -> bool {
    let Some(path) = conversation::find(arg) else { return false };
    let current = path == conversation::current_path();
    let doomed = crate::audit::doomed(&path);
    let by = crate::audit::deleter();
    let stamp = conversation::file_name(&path); // a package's name is made from its files: read it before they go
    let shown = conversation::display_name(&path);
    let bin = match conversation::delete_dir(&path) {
        Ok(bin) => {
            crate::audit::deleted(doomed, &by);
            bin
        }
        Err(conversation::DeleteFailed::Locked(holder)) => {
            events::emit(Event::Notice { text: format!("[{shown} is active in another window: {holder} --- delete refused]"),
                                         voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Warning, });
            return false;
        }
        Err(conversation::DeleteFailed::Io(e)) => {
            events::emit(Event::Notice { text: format!("[ERROR: delete failed: {}]", microprotocol_util::pyfmt::oserror(&e, None)), voice: Voice::Harness, blank_after: false, separate: false, severity: Severity::Error, });
            return false;
        }
    };
    if current {
        conversation::release_lock(); // its mica.lock went to the Bin with the package
        cores::forget_conversation();
    }
    if bin.is_some() {
        outline!("[moved {shown} to the Bin]");
    } else {
        outline!("[deleted {shown}]");
    }
    conversation::recipient::deleted(&stamp);
    if current {
        if crate::ui::viewer::harness_offers(HARNESS_FEATURE_CONVERSATION_DELETED) {
            *ENDING.lock().expect("ending lock") = Some(stamp);
        } else {
            new_convo();
        }
    }
    current
}

#[cfg(test)]
pub(crate) mod tests;
