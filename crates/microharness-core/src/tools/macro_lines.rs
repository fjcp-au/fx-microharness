//! The macro harness's agent lines as tools (fx-microprotocol's `docs/tool-surface.md`, "The agent lines"; item 022606):
//! each maha request an agent may make is a slash command, and so a deferred tool of its own name (`slash_tools`).
//!
//! - **Offered per feature:** each command's tool is listed only when the `harness` line names its line's feature
//!   (`line-pause` and the rest); typed without it, the command answers that it needs FXMacroscope
//! - **The line:** one JSON line with the call's id as `req` (mitp has no type for these: `Event::HarnessLine`); the
//!   harness answers it once with `{"type":"tool-answer","req","line","ok","detail","result"?}`, heard on the JSONL
//!   reader's thread (`heard`)
//! - **The checks are the harness's:** who may pause, nominate or relink whom, and every path; the tools only ask
//! - **A silence or a ^C** stops only the wait: the request may still be carried out, and the answer says so

use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::tools::shells::call_id;
use crate::waiter::{Asked, Waiter};
use microharness_events::events::{self, Event, Severity, Voice};

/// how long a command waits for the harness's answer
const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// each command, the feature its line needs, and its typed usage
pub const COMMANDS: &[(&str, &[&str], &str)] = &[
    ("microspace-list", &["line-microspaces"], "/microspace-list"),
    ("microspace-new", &["line-make-microspace"], "/microspace-new [--mail CODE] FOLDER"),
    ("agent-sleep", &["line-pause"], "/agent-sleep [AGENT]"),
    ("agent-sleep-idle", &["line-pause"], "/agent-sleep-idle [MICROSPACE]"),
    ("agent-wake", &["line-unpause"], "/agent-wake AGENT"),
    ("agent-archive", &["line-archive-conversation"], "/agent-archive AGENT"),
    ("mail-recipient", &["line-nominate"], "/mail-recipient [AGENT]"),
    ("agent-relink", &["line-relink", "line-repair"], "/agent-relink AGENT [FILE]"),
    ("mail-deliver", &["line-mover-deliver"], "/mail-deliver"),
    ("mail-mover-restart", &["line-mover-restart"], "/mail-mover-restart"),
    ("resume-start", &["line-resume-go"], "/resume-start [AGENT]"),
];

fn entry(command: &str) -> Option<&'static (&'static str, &'static [&'static str], &'static str)> {
    COMMANDS.iter().find(|(name, _, _)| *name == command)
}

/// whether `command` is one of these
pub fn is_macro_command(command: &str) -> bool {
    entry(command).is_some()
}

/// whether the harness offers `command`'s line (any of its features)
pub fn offered(command: &str) -> bool {
    entry(command).is_some_and(|(_, features, _)| features.iter().any(|f| crate::ui::viewer::harness_offers(f)))
}

fn notice(text: String, severity: Severity) {
    events::emit(Event::Notice { text, voice: Voice::Harness, blank_after: false, separate: true, severity });
}

/// the typed command: its line built from the words, sent, and the answer said
pub fn slash(command: &str, args: &[&str]) {
    let Some((_, _, usage)) = entry(command) else { return };
    if !offered(command) {
        return notice(format!("[ERROR: /{command} needs FXMacroscope: open this microspace in an FXMacroscope macrospace window, \
                               whose harness does it (a plain terminal or a direct connection has none)]"),
                      Severity::Error);
    }
    let req = call_id();
    let line = match line_of(command, args, &req) {
        Ok(line) => line,
        Err(why) => return notice(format!("[ERROR: /{command}: {why} --- usage: {usage}]"), Severity::Error),
    };
    let (text, severity) = match ask(line, &req, ANSWER_WAIT) {
        Asked::Answer(answer) => said(command, &answer),
        Asked::Nothing => (format!("[ERROR: the harness didn't answer /{command} within {}s --- it may still be done: check in \
                                    FXMacroscope before asking again]", ANSWER_WAIT.as_secs()), Severity::Error),
        Asked::Interrupted => (format!("[interrupted: /{command} may still be done]"), Severity::Warning),
    };
    notice(text, severity);
}

/// the flags and the words left, from the typed words; a flag is `--NAME VALUE`, and only `allowed` ones
fn split_flags<'a>(args: &[&'a str], allowed: &[&str]) -> Result<(Map<String, Value>, Vec<&'a str>), String> {
    let mut flags = Map::new();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(word) = it.next() {
        match word.strip_prefix("--") {
            Some(flag) if allowed.contains(&flag) => {
                let Some(value) = it.next() else { return Err(format!("--{flag} needs a value")) };
                flags.insert(flag.to_string(), json!(value));
            }
            Some(flag) => return Err(format!("no flag --{flag}")),
            None => words.push(*word),
        }
    }
    Ok((flags, words))
}

/// the line for the typed words, or why they don't make one
fn line_of(command: &str, args: &[&str], req: &str) -> Result<Value, String> {
    let allowed: &[&str] = match command {
        "microspace-new" => &["mail"],
        _ => &[],
    };
    let (flags, words) = split_flags(args, allowed)?;
    let at_most = |n: usize| if words.len() > n { Err(format!("takes at most {n} word{}", if n == 1 { "" } else { "s" })) } else { Ok(()) };
    let mut line = Map::new();
    let kind = match command {
        "microspace-list" => {
            at_most(0)?;
            "microspaces"
        }
        "microspace-new" => {
            at_most(1)?;
            let folder = words.first().ok_or("name the folder, relative to the macrospace's root")?;
            line.insert("location".into(), json!(folder));
            if let Some(mail) = flags.get("mail") {
                line.insert("address".into(), mail.clone());
            }
            "make-microspace"
        }
        "agent-sleep" | "mail-recipient" => {
            at_most(1)?;
            if let Some(agent) = words.first() {
                line.insert("agent".into(), json!(agent));
            }
            if command == "agent-sleep" { "pause" } else { "nominate" }
        }
        "agent-sleep-idle" => {
            at_most(1)?;
            line.insert("idle".into(), json!(true));
            if let Some(microspace) = words.first() {
                line.insert("microspace".into(), json!(microspace));
            }
            "pause"
        }
        "agent-wake" => {
            at_most(1)?;
            line.insert("agent".into(), json!(words.first().ok_or("name the agent")?));
            "unpause"
        }
        "agent-archive" => {
            at_most(1)?;
            line.insert("agent".into(), json!(words.first().ok_or("name the agent")?));
            "archive-conversation"
        }
        "agent-relink" => {
            at_most(2)?;
            line.insert("agent".into(), json!(words.first().ok_or("name the agent")?));
            match words.get(1) {
                Some(file) => {
                    line.insert("path".into(), json!(file));
                    "relink"
                }
                None => "repair",
            }
        }
        "mail-deliver" => {
            at_most(0)?;
            "mover-deliver"
        }
        "mail-mover-restart" => {
            at_most(0)?;
            "mover-restart"
        }
        "resume-start" => {
            at_most(1)?;
            match words.first() {
                Some(agent) => {
                    line.insert("agent".into(), json!(agent));
                }
                None => {
                    // no agent: all of them, which an older harness would read as a bare go (mitp's `resume-go-all`)
                    if !crate::ui::viewer::harness_offers("resume-go-all") {
                        return Err("this harness can't start all at once (its feature `resume-go-all`): name the agent".into());
                    }
                    line.insert("all".into(), json!(true));
                }
            }
            "resume-go"
        }
        _ => return Err("not a macro-harness command".into()),
    };
    let feature = format!("line-{kind}");
    if !crate::ui::viewer::harness_offers(&feature) {
        return Err(format!("this harness doesn't offer `{kind}` (its feature `{feature}`)"));
    }
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    out.insert("req".into(), json!(req));
    out.extend(line);
    Ok(Value::Object(out))
}

/// the answer in words: the detail, and the result when it says more
fn said(command: &str, answer: &Value) -> (String, Severity) {
    let detail = answer["detail"].as_str().unwrap_or_default();
    if answer["ok"] != json!(true) {
        let why = if detail.is_empty() { "no reason given" } else { detail };
        return (format!("[ERROR: /{command} refused: {why}]"), Severity::Error);
    }
    let result = &answer["result"];
    let mut text = format!("[/{command}: {}", if detail.is_empty() { "done" } else { detail });
    if command == "agent-sleep-idle" && result.is_object() {
        let paused: Vec<&str> = result["paused"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !paused.is_empty() {
            text.push_str(&format!("\n  going to sleep: {}", paused.join(", ")));
        }
        for awake in result["awake"].as_array().into_iter().flatten() {
            let why = awake["why"].as_str().filter(|w| !w.is_empty()).unwrap_or("no reason given");
            text.push_str(&format!("\n  left awake: {}: {why}", awake["agent"].as_str().unwrap_or("?")));
        }
    } else if !result.is_null() {
        let pretty = serde_json::to_string_pretty(result).unwrap_or_default();
        text.push_str(&format!("\n{pretty}"));
    }
    text.push(']');
    (microprotocol_util::truncate_result(&text), Severity::Info)
}

/// the feature of the `restart-agent` line (051354)
const RESTART_FEATURE: &str = "line-restart-agent";

/// what `/agent-restart` names: another agent to restart (`--agent CODE/NAME`), `--force` to restart a child whose
/// shells run commands, and the reason (the words left)
#[derive(Debug, Default, PartialEq)]
pub struct Restart {
    pub agent: Option<String>,
    pub force: bool,
    pub reason: String,
}

impl Restart {
    /// from the words after `/agent-restart`: leading `--agent NAME` and `--force`, then the reason as it was typed
    pub fn parse(args: &[&str]) -> Result<Restart, String> {
        let mut out = Restart::default();
        let mut i = 0;
        while i < args.len() {
            match args[i] {
                "--agent" => {
                    out.agent = Some(args.get(i + 1).filter(|a| !a.starts_with("--")).ok_or("--agent needs an agent")?.to_string());
                    i += 2;
                }
                "--force" => {
                    out.force = true;
                    i += 1;
                }
                _ => break,
            }
        }
        out.reason = args[i..].join(" ");
        Ok(out)
    }
}

/// the first answer to a `restart-agent` line, or the second
pub enum Restarted {
    /// said in words (done or refused)
    Done(String, Severity),
    /// not a child: the harness did nothing and wants the user's y/N; the target's shell commands a restart would stop
    Needs(Vec<String>),
}

/// the `restart-agent` line. `approved` is set here and nowhere else: the tool has no such field, and a model's own
/// `approved` is never read (it is built from `Restart`, which has none), so only a y/N, or the user's typed command, sets it
fn restart_line(r: &Restart, approved: bool, req: &str) -> Value {
    let mut line = Map::new();
    line.insert("type".into(), json!("restart-agent"));
    line.insert("req".into(), json!(req));
    line.insert("agent".into(), json!(r.agent));
    if !r.reason.is_empty() {
        line.insert("reason".into(), json!(r.reason));
    }
    if r.force {
        line.insert("force".into(), json!(true));
    }
    if approved {
        line.insert("approved".into(), json!(true));
    }
    Value::Object(line)
}

/// one `restart-agent` line sent and its answer
pub fn restart_agent(r: &Restart, approved: bool) -> Restarted {
    const COMMAND: &str = "agent-restart";
    if !crate::ui::viewer::harness_offers(RESTART_FEATURE) {
        return Restarted::Done("[ERROR: restarting another agent needs FXMacroscope (a harness with the `line-restart-agent` \
                                feature): open this microspace in an FXMacroscope macrospace window]".into(), Severity::Error);
    }
    let req = call_id();
    match ask(restart_line(r, approved, &req), &req, ANSWER_WAIT) {
        Asked::Answer(answer) if answer["ok"] != json!(true) && answer["result"]["needs"] == json!("approval") => {
            let running = answer["result"]["running"].as_array().into_iter().flatten()
                .map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string)).collect();
            Restarted::Needs(running)
        }
        Asked::Answer(answer) => {
            let (text, severity) = said(COMMAND, &answer);
            Restarted::Done(text, severity)
        }
        Asked::Nothing => Restarted::Done(format!("[ERROR: the harness didn't answer /{COMMAND} within {}s --- it may still be done: \
                                                   check in FXMacroscope before asking again]", ANSWER_WAIT.as_secs()), Severity::Error),
        Asked::Interrupted => Restarted::Done(format!("[interrupted: /{COMMAND} may still be done]"), Severity::Warning),
    }
}

/// the user's typed `/agent-restart AGENT`: his command is his yes, so a "needs approval" is sent again at once, with the
/// commands it stops named
pub fn slash_restart(r: &Restart) {
    let (text, severity) = match restart_agent(r, false) {
        Restarted::Done(text, severity) => (text, severity),
        Restarted::Needs(running) => {
            if !running.is_empty() {
                notice(format!("[stopping its running commands: {}]", running.join("; ")), Severity::Warning);
            }
            match restart_agent(r, true) {
                Restarted::Done(text, severity) => (text, severity),
                Restarted::Needs(_) => ("[ERROR: the harness asked for approval again]".into(), Severity::Error),
            }
        }
    };
    notice(text, severity);
}

/// the command waiting for its answer (a command's id is its `req`)
///
/// One slot: a second command would replace the first, which would then time out unanswered. That is safe only while
/// these tools run one at a time, i.e. none of them is in `READ_ONLY_TOOLS` or `OVERLAPPING_TOOLS`; adding one there
/// needs this keyed by `req` first.
static WAITING: Waiter<Value> = Waiter::new();

/// a `tool-answer` from the harness (the JSONL reader's thread): to the command waiting for it; one for none waiting is
/// dropped
pub fn heard(answer: Value) {
    let Some(req) = answer["req"].as_str().map(str::to_string) else { return };
    WAITING.heard(&req, answer);
}

/// one line to the harness and its answer; ^C stops only the wait
fn ask(line: Value, req: &str, wait: Duration) -> Asked<Value> {
    WAITING.ask(req, wait, || send(line))
}

/// one line to the harness (a test's stand-in answers it at once)
fn send(line: Value) {
    #[cfg(test)]
    let answers = test_harness::answer(&line);
    events::emit(Event::HarnessLine { line });
    #[cfg(test)]
    answers.into_iter().for_each(heard);
}

/// a stand-in harness for tests: what it answers each line with
#[cfg(test)]
pub(crate) mod test_harness {
    use std::sync::Mutex;

    use serde_json::Value;

    type Answerer = Box<dyn FnMut(&Value) -> Vec<Value> + Send>;

    static ANSWERER: Mutex<Option<Answerer>> = Mutex::new(None);

    pub(crate) fn set(answerer: impl FnMut(&Value) -> Vec<Value> + Send + 'static) {
        *ANSWERER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(answerer));
    }

    pub(crate) fn clear() {
        *ANSWERER.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(crate) fn answer(line: &Value) -> Vec<Value> {
        ANSWERER.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map(|a| a(line)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
