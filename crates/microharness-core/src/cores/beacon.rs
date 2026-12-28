//! The beacon: when an agent stops on a usage limit, MICA mails one notice itself, with no model
//! (design: fx-agents-arch's `2026-11-26-limits-and-cold-resume-design.md`, part 3). The text is fixed and filled
//! in from facts MICA holds; the mail is `fx-macromail send --auto beacon`, run as MICA's own subprocess outside
//! any model turn.
//!
//! - **To whom:** the agent's starter (the conversation's `starter`, an address `CODE/STAMP`), else the macrospace's
//!   coordinator (`.macrospace/config.toml`'s `coordinator`), and none when that is the agent's own microspace:
//!   the rows and the phone carry the news, and the facts go into the session log
//! - **One per limit:** `limited::entered` calls this once for a key; its file remembers it
//! - **An older `fx-macromail`** that lacks `--auto` is run again without it
//! - **A time limit per address:** a send still running after 30 seconds is killed, and the next address is tried

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use microprotocol::limits::{Limit, LimitKind};
use microprotocol::ui_events::{ORIGIN_AGENT, ORIGIN_HARNESS, ORIGIN_MAIL};
use microprotocol_util::clock::LocalTime;
use microprotocol_util::sessionlog;
use serde_json::json;

use super::limited::{self, State};
use crate::conversation;
use microharness_config::config;

/// the program that sends: `fx-macromail`, or in a debug build the one `MICA_TEST_MACROMAIL` names
fn program() -> String {
    #[cfg(debug_assertions)]
    if let Ok(path) = std::env::var("MICA_TEST_MACROMAIL") {
        return path;
    }
    "fx-macromail".to_string()
}

/// who gets it: the starter when another agent started this one, else the coordinator, none when that is this
/// agent's own microspace. `own` is the agent's own address (`CODE/NAME`)
pub fn recipient(starter: Option<&str>, own: Option<&str>, coordinator: Option<&str>) -> Option<String> {
    let own_code = own.map(|o| o.split('/').next().unwrap_or(o));
    if let Some(starter) = starter.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(microprotocol::agents::STARTER_FELIX)) {
        return Some(starter.to_string());
    }
    let coordinator = coordinator.map(str::trim).filter(|c| !c.is_empty())?;
    (own_code != Some(coordinator)).then(|| coordinator.to_string())
}

/// the macrospace's coordinator: the `coordinator` of the `.macrospace/config.toml` of the nearest macrospace above the
/// microspace (the nearest directory with a `.macrospace/`)
pub fn coordinator(microspace: &Path) -> Option<String> {
    let dir = microspace.ancestors().skip(1).find(|d| d.join(".macrospace").is_dir())?;
    let text = std::fs::read_to_string(dir.join(".macrospace").join("config.toml")).ok()?;
    let table: toml::Table = text.parse().ok()?;
    table.get("coordinator")?.as_str().map(str::to_string)
}

/// what the cut turn was, from its origin
fn origin_words(origin: Option<&str>) -> String {
    match origin {
        None | Some("") => "a line typed to it".to_string(),
        Some(ORIGIN_MAIL) => "a mail nudge".to_string(),
        Some(ORIGIN_HARNESS) => "a note from the harness".to_string(),
        Some(ORIGIN_AGENT) => "a task from the agent that started it".to_string(),
        Some(other) => format!("a line from {other}"),
    }
}

/// the cut turn's first line, clipped to one short line
fn clip(line: &str) -> String {
    let first = line.lines().next().unwrap_or("").trim();
    let mut chars = first.chars();
    let head: String = chars.by_ref().take(100).collect();
    if chars.next().is_some() { format!("{head}...") } else { head }
}

fn tool_calls_text(n: u64) -> String {
    match n {
        0 => "cut before its first request".to_string(),
        1 => "cut after 1 tool call".to_string(),
        n => format!("cut after {n} tool calls"),
    }
}

/// the subject and the body: the body opens with the subject as its H1, which is how a message names one.
/// `me` is the agent's address (or its name); `now` the time of the stop
pub fn compose(me: &str, state: &State, now: &LocalTime) -> (String, String) {
    let limit: &Limit = &state.limit;
    let resets = limited::resets_text(limit, now);
    let subject = match &resets {
        Some(at) => format!("limit: {me} stopped ({}, until {at})", limited::short(limit)),
        None => format!("limit: {me} stopped ({})", limited::short(limit)),
    };
    // the time the limit was seen: the time of day alone when it is today
    let seen = match state.since.split_once(' ') {
        Some((day, time)) if day == format!("{:04}-{:02}-{:02}", now.year, now.month, now.day) => time.to_string(),
        _ => state.since.clone(),
    };
    let rejected = match (limit.kind, &resets) {
        (LimitKind::Credit, _) => format!("{}; rejected at {seen}", limited::what(limit)),
        (_, Some(at)) => format!("{}, rejected at {seen}; resets {at}", limited::what(limit)),
        (_, None) => format!("{}, rejected at {seen}", limited::what(limit)),
    };
    let next = match (limit.kind, &resets) {
        (LimitKind::Credit, _) | (_, None) => {
            "it waits; it tries again on Try now (FXMacroscope or the phone) or a line typed to it".to_string()
        }
        (_, Some(_)) => "it resumes the cut turn by itself when the limit lifts (held in the resume queue); nothing to do unless it shouldn't".to_string(),
    };
    let doing = if state.line.trim().is_empty() {
        format!("- doing: a turn, {}\n", tool_calls_text(state.tool_calls))
    } else {
        format!("- doing: \"{}\" ({}), {}\n", clip(&state.line), origin_words(state.origin.as_deref()), tool_calls_text(state.tool_calls))
    };
    let body = format!(
        "# {subject}\n\n[sent by MICA itself, with no model: {me} hit a usage limit and stopped]\n\n- limit: {rejected}\n{doing}- next: {next}\n- no reply needed: it can't read mail until then\n"
    );
    (subject, body)
}

/// how long one address gets, its tries (with and without `--auto`) together: a send that has not finished by then
/// is killed, so `limited::entered` always returns. A debug build reads `MICA_TEST_BEACON_DEADLINE_MS`
fn deadline() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("MICA_TEST_BEACON_DEADLINE_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        return Duration::from_millis(ms);
    }
    Duration::from_secs(30)
}

/// `fx-macromail send` with `--auto beacon`, the body on stdin; run again without `--auto` when this
/// `fx-macromail` does not know it. Gives (the mail went, a send hit the deadline and was killed)
fn mail(to: &str, body: &str) -> (bool, bool) {
    let end = Instant::now() + deadline();
    let mut timed_out = false;
    let run = |auto: bool, timed_out: &mut bool| -> Option<(bool, String)> {
        let mut cmd = Command::new(program());
        cmd.arg("send").args(["--address", to]);
        if auto {
            cmd.args(["--auto", "beacon"]);
        }
        cmd.args(["--input", "-"])
            .current_dir(&config::cfg().microspace)
            .envs(conversation::env_vars())
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = cmd.spawn().ok()?;
        // a program that refuses its arguments without reading closes the pipe: its exit status says so
        let mut stdin = child.stdin.take()?;
        let _ = stdin.write_all(body.as_bytes());
        drop(stdin);
        // stderr is read on a thread, so a full pipe can't hold the child past the poll; after a kill the thread is
        // not joined (a grandchild may still hold the pipe)
        let mut pipe = child.stderr.take()?;
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
            text
        });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    *timed_out = true;
                    return None;
                }
            }
        };
        Some((status.success(), reader.join().unwrap_or_default()))
    };
    let sent = match run(true, &mut timed_out) {
        Some((true, _)) => true,
        Some((false, err)) if err.contains("--auto") || err.contains("unrecognized arguments") => {
            matches!(run(false, &mut timed_out), Some((true, _)))
        }
        _ => false,
    };
    (sent, timed_out)
}

/// compose and send the beacon for `state`; the address it went to, None when nobody was to get it or the
/// mail did not go. The facts go into the session log either way
pub fn send_for(state: &State, now: &LocalTime) -> Option<String> {
    let path = conversation::current_path();
    let own = crate::audit::current_address(&path);
    let me = own.clone().unwrap_or_else(|| conversation::file_name(&path));
    let starter = microharness_convos::store::agent_field(&path, microharness_convos::meta::STARTER_KEY);
    let coordinator = coordinator(Path::new(&config::cfg().microspace));
    let to = recipient(starter.as_deref(), own.as_deref(), coordinator.as_deref());
    let (subject, body) = compose(&me, state, now);
    let mut timed_out = false;
    let sent = to.as_deref().is_some_and(|to| {
        let (sent, hung) = mail(to, &body);
        timed_out |= hung;
        // a starter's stamp that is gone, or a send that hung, is not the end: its plain address still reaches its microspace
        sent || to.split_once('/').is_some_and(|(code, _)| {
            let (sent, hung) = mail(code, &body);
            timed_out |= hung;
            sent
        })
    });
    sessionlog::log("beacon", json!({"conversation": conversation::file_name(&path), "to": to, "sent": sent, "timed_out": timed_out, "subject_bytes": subject.len(), "bytes": body.len()}));
    to.filter(|_| sent)
}

#[cfg(test)]
mod tests;
