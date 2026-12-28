//! The [agent] settings: alert sound, the prompt and tab-title templates (with their token checks), and
//! the context thresholds, as the config's tiers merge them (any tier may set
//! them); each refusal names the file that sets the key.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use microprotocol as tp;
use microprotocol_util::pyfmt::repr;
use regex::Regex;
use serde_json::{Map, Value};

use crate::config::{self, Fallible, Fatal};

/// `cold-resume-unattended`: what a turn the harness started does at the cold-resume gate
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColdUnattended {
    /// wait at the gate (the default)
    Ask,
    /// compact first, then go
    Compact,
    /// go as it is
    Send,
}

/// Claude Code's cap on a `PreCompact` hook's output, in characters; the longest `compact-instructions` allowed
/// (see the hooks reference, https://code.claude.com/docs/en/hooks, "PreCompact output")
pub const COMPACT_INSTRUCTIONS_MAX: usize = 10_000;

pub struct Conversation {
    /// text each core adds to its compaction summary prompt; "" = none (today's behavior)
    pub compact_instructions: String,
    /// played by the approval gate (afplay); "" = silent
    pub alert_sound: String,
    /// required: cli refuses to start on ""
    pub prompt_template: String,
    pub unknown_prompt_tokens: Vec<String>,
    /// required: cli refuses to start on ""
    pub tab_title_template: String,
    pub unknown_tab_title_tokens: Vec<String>,
    /// prompt-token threshold
    pub compact_at: i64,
    /// tail kept verbatim
    pub keep_recent: usize,
    /// compact a conversation left idle shortly before its prompt cache
    /// expires (a provider's own idle-compact overrides it)
    pub idle_compact: bool,
    /// ... only when its context holds at least this many tokens (a
    /// provider's own idle-compact-min-tokens overrides it)
    pub idle_compact_min: i64,
    /// the cold-resume gate asks only when the context holds at least this many
    /// tokens (unset: `idle_compact_min`, so "large" is one number; a provider's
    /// own cold-resume-min-tokens overrides it)
    pub cold_resume_min: i64,
    /// the recommended maximum context per call, in tokens: the agent's row warns above it, and one
    /// `context-over-max` log line per crossing; advice, never a cap; 0 turns the warning off
    pub context_max_tokens: i64,
    /// a changed instruction file goes whole after this many diffs of it in a row (081940); 0 sends no diffs
    pub instructions_diff_cap: usize,
    /// ... and whole when its diff is longer than this share of the new text
    pub instructions_diff_max_ratio: f64,
    /// what a turn the harness started (mail, a resume note) does at a cold,
    /// large context: ask, compact first or send as it is; a typed line always asks
    pub cold_resume_unattended: ColdUnattended,
    /// the startup replay sends at most this many of the segment's last
    /// entries as `history` events; 0 = none
    pub replay_entries: usize,
    /// a replayed tool output string over this many bytes is cut to its start
    /// and end; 0 = never cut
    pub replay_field_bytes: usize,
    /// when a turn ends normally, check the conversation's inbox and start a
    /// turn for mail not yet notified (see `mail_check`)
    pub end_of_turn_mail_check: bool,
    /// `[harness] return-home`: as every turn ends, the agent's working directory goes back to its home
    /// (docs/agent-home.md); false leaves it wherever the turn left it
    pub return_home: bool,
    /// `[harness] log-level`: the level miha logs at, and passes to its core, toolbox and proxy (docs/logging.md);
    /// `--log-level` beats it
    pub log_level: microprotocol_log::Level,
    /// `[agent] place`: how much of where the human is the agent is told (docs/place.md in fx-microprotocol); the
    /// narrowest value found in any tier wins, so no file can widen what another narrowed
    pub place: tp::place::PlaceLevel,
}

pub const PROMPT_TOKENS: [&str; 14] = ["APP", "APP-ABBR", "VERSION", "PROVIDER", "CONVO-TIME", "CONTEXT-USED", "HOSTNAME",
                                       "CWD-NAME", "CONVO-CWD", "NEWLINE", "BEGIN-UNDERLINE", "END-UNDERLINE", "BEGIN-GREEN", "END-GREEN"];

/// the prompt's tokens minus the readline colour pairs, {CONTEXT-USED} and
/// {CONVO-CWD} (microscope's title renders neither), plus {CONVO-ID} and {ACTIVITY}
pub fn tab_title_tokens() -> BTreeSet<&'static str> {
    let mut tokens: BTreeSet<&str> = PROMPT_TOKENS.iter().copied()
        .filter(|t| !["NEWLINE", "BEGIN-UNDERLINE", "END-UNDERLINE", "BEGIN-GREEN", "END-GREEN", "CONTEXT-USED", "CONVO-CWD"].contains(t))
        .collect();
    tokens.insert("CONVO-ID");
    tokens.insert("ACTIVITY");
    tokens
}

/// a {TOKEN} the renderer may substitute
pub fn token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{([A-Z][A-Z0-9-]*)\}").unwrap())
}

/// {TOKENS} a renderer will not substitute --- warned about once at startup,
/// then passed through verbatim
pub fn unknown_tokens(template: &str, known: &BTreeSet<&str>) -> Vec<String> {
    let found: BTreeSet<String> = token_re().captures_iter(template).map(|c| c[1].to_string()).collect();
    found.into_iter().filter(|t| !known.contains(t.as_str())).collect()
}

/// the file that sets [agent]'s `keys`
fn where_(keys: &[&str]) -> String {
    let mut path = vec!["agent"];
    path.extend_from_slice(keys);
    config::tiers::file_of(&path)
}

fn err<T>(m: String) -> Fallible<T> {
    Err(Fatal::Message(m))
}

fn subtable(table: &Map<String, Value>, key: &str, shape: &str) -> Fallible<Map<String, Value>> {
    match table.get(key) {
        None => Ok(Map::new()),
        Some(Value::Object(m)) => Ok(m.clone()),
        Some(_) => err(format!("error: [agent.{key}] in {} must be a table{shape}", where_(&[key]))),
    }
}

pub fn load(global: &Map<String, Value>) -> Fallible<Conversation> {
    let table = match global.get("agent") {
        None => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return err(format!("error: [agent] in {} must be a table", where_(&[]))),
    };

    let alert_sound = match table.get("alert-sound-path") {
        None => String::new(),
        Some(Value::String(s)) if s.is_empty() => String::new(),
        Some(Value::String(raw)) => microprotocol_sandbox::policy::expand_placeholders(raw, &config::environ())
            .map_err(|e| Fatal::Message(format!("error: invalid [agent] alert-sound-path in {}: {e}",
                                                where_(&["alert-sound-path"]))))?,
        Some(other) => return err(format!("error: invalid [agent] alert-sound-path in {}: {} --- expected a file \
                                           path (or \"\" for silence)", where_(&["alert-sound-path"]), repr(other))),
    };

    let prompt_template = match table.get("prompt") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => return err(format!("error: invalid [agent] prompt in {}: {} --- expected a string",
                                          where_(&["prompt"]), repr(other))),
    };
    let tab_title = subtable(&table, "tab-title", " --- expected 'template = \"...\"'")?;
    let tab_title_template = match tab_title.get("template") {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => return err(format!("error: invalid [agent.tab-title] template in {}: {} --- expected a string",
                                          where_(&["tab-title", "template"]), repr(other))),
    };

    let context = subtable(&table, "context", "")?;
    let context_int = |key: &str, default: i64| -> Fallible<i64> {
        match context.get(key) {
            None => Ok(default),
            Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n > 0) => Ok(n.as_i64().unwrap_or(default)),
            Some(other) => err(format!("error: invalid [agent.context] {key} in {}: {} --- expected a positive integer",
                                       where_(&["context", key]), repr(other))),
        }
    };
    let compact_at = context_int("compact-at-tokens", 80_000)?;
    let keep_recent = context_int("keep-recent-messages", 10)? as usize;
    let idle_compact_min = context_int("idle-compact-min-tokens", 100_000)?;
    let cold_resume_min = context_int("cold-resume-min-tokens", idle_compact_min)?;
    let context_max_tokens = match context.get("context-max-tokens") {
        None => 100_000,
        Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n >= 0) => n.as_i64().unwrap_or(100_000),
        Some(other) => return err(format!("error: invalid [agent.context] context-max-tokens in {}: {} --- expected an integer, 0 or more (0 turns the warning off)",
                                          where_(&["context", "context-max-tokens"]), repr(other))),
    };
    let instructions_diff_cap = match context.get("instructions-diff-cap") {
        None => 5,
        Some(Value::Number(n)) if n.as_u64().is_some() => n.as_u64().unwrap_or(5) as usize,
        Some(other) => return err(format!("error: invalid [agent.context] instructions-diff-cap in {}: {} --- expected an integer, 0 or more (0 sends no diffs)",
                                          where_(&["context", "instructions-diff-cap"]), repr(other))),
    };
    let instructions_diff_max_ratio = match context.get("instructions-diff-max-ratio") {
        None => 0.5,
        Some(Value::Number(n)) if n.as_f64().is_some_and(|r| (0.0..=1.0).contains(&r)) => n.as_f64().unwrap_or(0.5),
        Some(other) => return err(format!("error: invalid [agent.context] instructions-diff-max-ratio in {}: {} --- expected a number from 0 to 1",
                                          where_(&["context", "instructions-diff-max-ratio"]), repr(other))),
    };
    let cold_resume_unattended = match context.get("cold-resume-unattended") {
        None => ColdUnattended::Ask,
        Some(Value::String(s)) if s == "ask" => ColdUnattended::Ask,
        Some(Value::String(s)) if s == "compact" => ColdUnattended::Compact,
        Some(Value::String(s)) if s == "send" => ColdUnattended::Send,
        Some(other) => return err(format!("error: invalid [agent.context] cold-resume-unattended in {}: {} --- expected \"ask\", \"compact\" or \"send\"",
                                          where_(&["context", "cold-resume-unattended"]), repr(other))),
    };
    let compact_instructions = match context.get("compact-instructions") {
        None => String::new(),
        Some(Value::String(s)) if s.chars().count() <= COMPACT_INSTRUCTIONS_MAX => s.clone(),
        Some(Value::String(s)) => return err(format!("error: invalid [agent.context] compact-instructions in {}: a string of {} characters --- expected a string of at most {COMPACT_INSTRUCTIONS_MAX} characters",
                                                     where_(&["context", "compact-instructions"]), s.chars().count())),
        Some(other) => return err(format!("error: invalid [agent.context] compact-instructions in {}: {} --- expected a string of at most {COMPACT_INSTRUCTIONS_MAX} characters",
                                          where_(&["context", "compact-instructions"]), repr(other))),
    };
    let idle_compact = match context.get("idle-compact") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(other) => return err(format!("error: invalid [agent.context] idle-compact in {}: {} --- expected true or false",
                                          where_(&["context", "idle-compact"]), repr(other))),
    };

    let end_of_turn_mail_check = match table.get("end-of-turn-mail-check") {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(other) => return err(format!("error: invalid [agent] end-of-turn-mail-check in {}: {} --- expected true or false",
                                          where_(&["end-of-turn-mail-check"]), repr(other))),
    };

    let return_home = match global.get("harness").and_then(|h| h.get("return-home")) {
        None => true,
        Some(Value::Bool(b)) => *b,
        Some(other) => return err(format!("error: invalid [harness] return-home in {}: {} --- expected true or false",
                                          config::tiers::file_of(&["harness", "return-home"]), repr(other))),
    };

    let log_level = match global.get("harness").and_then(|h| h.get("log-level")) {
        None => microprotocol_log::Level::DEFAULT,
        Some(value) => match value.as_str().map(str::parse::<microprotocol_log::Level>) {
            Some(Ok(level)) => level,
            _ => return err(format!("error: invalid [harness] log-level in {}: {} --- expected trace, debug, info, \
                                     warning, error or critical", config::tiers::file_of(&["harness", "log-level"]), repr(value))),
        },
    };

    let place = place_level(&table)?;

    let whole = |key: &str, default: usize, zero: &str| -> Fallible<usize> {
        match table.get(key) {
            None => Ok(default),
            Some(Value::Number(n)) if n.as_u64().is_some() => Ok(n.as_u64().unwrap_or(0) as usize),
            Some(other) => err(format!("error: invalid [agent] {key} in {}: {} --- expected a whole number \
                                        (0 for {zero})", where_(&[key]), repr(other))),
        }
    };
    let replay_entries = whole("replay-entries", tp::replay::DEFAULT_ENTRIES, "none")?;
    let replay_field_bytes = whole("replay-field-bytes", tp::replay::DEFAULT_FIELD_BYTES, "no cut")?;

    Ok(Conversation {
        alert_sound,
        unknown_prompt_tokens: unknown_tokens(&prompt_template, &PROMPT_TOKENS.iter().copied().collect()),
        prompt_template,
        unknown_tab_title_tokens: unknown_tokens(&tab_title_template, &tab_title_tokens()),
        tab_title_template,
        compact_at,
        keep_recent,
        compact_instructions,
        idle_compact,
        idle_compact_min,
        cold_resume_min,
        context_max_tokens,
        instructions_diff_cap,
        instructions_diff_max_ratio,
        cold_resume_unattended,
        replay_entries,
        replay_field_bytes,
        end_of_turn_mail_check,
        return_home,
        log_level,
        place,
    })
}

/// `[agent] place`: `precise` (the default), `time-zone` or `off`; unlike every other key the narrowest value of
/// all the tiers wins (`PlaceLevel::narrowest`), so a committed file can narrow it but never widen what a `.local`
/// file narrowed. `table` is the merged `[agent]`, used when no tier is loaded (a direct call)
fn place_level(table: &Map<String, Value>) -> Fallible<tp::place::PlaceLevel> {
    let mut found = config::tiers::values_of(&["agent", "place"]);
    if found.is_empty() {
        found.extend(table.get("place").map(|v| (std::path::PathBuf::from(where_(&["place"])), v.clone())));
    }
    let mut level = tp::place::PlaceLevel::Precise;
    for (path, value) in found {
        match value.as_str().and_then(tp::place::PlaceLevel::parse) {
            Some(one) => level = level.narrowest(one),
            None => return err(format!("error: invalid [agent] place in {}: {} --- expected \"precise\", \"time-zone\" or \"off\"",
                                       path.display(), repr(&value))),
        }
    }
    Ok(level)
}

#[cfg(test)]
mod tests;
