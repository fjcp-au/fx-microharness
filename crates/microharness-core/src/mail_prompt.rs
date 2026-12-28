//! Mail in the prompt (item 114030, miha-1; fx-microprotocol's `docs/mail-in-prompt.md`): a mail nudge's `mail_ids` are
//! read by the harness itself, shown to the model in the nudge's turn, and archived when that turn is answered.
//!
//! - **The ids arrive** with the line (`arrived`, from `ui::jsonl::prompted_from_wire`) and wait for its turn (`take`)
//! - **One read:** `fx-macromail read` once for all of them, as the agent, from the microspace root; the messages go in the
//!   turn's `user` entry and `submit` as `mail`, oldest first, 12 KB in all
//! - **One message** reads with no divider: its whole output is that message (`split_for`); ids match with or without `.md`
//! - **Past the cap,** a message is not carried and not archived: the agent reads it with `mail-read` (maha only names the
//!   ids that fit, so this is a second guard)
//! - **A failed read** carries nothing: the nudge's own words still tell the agent to read its mail
//! - **Archived** by `finish` when the turn is answered (before any command its tools queued runs, even one that ends the
//!   turn as `Repointed`, such as `/context-clear`), in one `fx-macromail archive` call, except a message the agent
//!   kept (`kept: true` in its front matter, found by reading each id on its own); a cut-off turn archives nothing, and maha nudges the ids again

use std::process::{Command, Stdio};
use std::sync::Mutex;

use microharness_config::config;
use microprotocol::entry::Mail;
use microprotocol_util::sessionlog;
use serde_json::json;

use crate::conversation;

/// the most mail text a turn carries, in bytes
pub const CARRY_LIMIT: usize = 12 * 1024;

/// the `hello` feature that tells maha this MICA reads a nudge's mail itself
pub const HELLO_FEATURE_MAIL_IN_PROMPT: &str = "mail-in-prompt";

/// the ids of the mail nudge that just arrived, for the turn it starts
static ARRIVED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn arrived_ids() -> std::sync::MutexGuard<'static, Vec<String>> {
    ARRIVED.lock().unwrap_or_else(|e| e.into_inner())
}

/// an id that is safe to give `fx-macromail` as an argument: letters, digits and `-_.`, never a leading `-`
fn safe(id: &str) -> bool {
    !id.is_empty() && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// a line arrived with these `mail_ids` (none for any other line): they replace the last line's
pub fn arrived(ids: Vec<String>) {
    *arrived_ids() = ids.into_iter().filter(|id| safe(id)).collect();
}

/// the ids of the line last arrived, taken
pub fn take() -> Vec<String> {
    std::mem::take(&mut *arrived_ids())
}

/// the messages in `fx-macromail read`'s output: each under a `===== ID =====` divider, as (id, text), with the
/// text's trailing blank lines dropped
pub fn split(output: &str) -> Vec<(String, String)> {
    let mut messages: Vec<(String, String)> = Vec::new();
    for line in output.lines() {
        if let Some(id) = divider(line) {
            messages.push((id.to_string(), String::new()));
        } else if let Some((_, text)) = messages.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    for (_, text) in &mut messages {
        let kept = text.trim_end().len();
        text.truncate(kept);
    }
    messages
}

/// the messages in a read of `ids`: as `split`; but a read of one message prints it with no divider, so its whole output is
/// that message (152202: the single read found none, so a lone message was never carried and a kept one was archived)
pub fn split_for(output: &str, ids: &[String]) -> Vec<(String, String)> {
    let messages = split(output);
    match ids {
        [one] if messages.is_empty() && !output.trim().is_empty() && !output.starts_with("No ") => vec![(one.clone(), output.trim_end().to_string())],
        _ => messages,
    }
}

/// the id in a `===== ID =====` line: `fx-macromail read` prints marks after the id (`===== ID [URGENT] [low] [kept] =====`),
/// and older output put `[kept]` after the closing bar; the marks are dropped (123719: a marked divider was no divider, so
/// a batch with low mail carried nothing)
fn divider(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("===== ")?;
    let inner = rest.strip_suffix(" =====").or_else(|| rest.strip_suffix(" ===== [kept]"))?.trim();
    let (id, marks) = inner.split_once(' ').map_or((inner, ""), |(id, marks)| (id, marks.trim()));
    let marked = marks.is_empty() || (marks.starts_with('[') && marks.ends_with(']'));
    (marked && safe(id)).then_some(id)
}

/// the messages that fit `CARRY_LIMIT` in all, oldest first: it stops at the first that would pass it
pub fn cap(messages: Vec<(String, String)>) -> Vec<Mail> {
    let mut total = 0;
    let mut carried = Vec::new();
    for (id, text) in messages {
        total += text.len();
        if total > CARRY_LIMIT {
            break;
        }
        carried.push(Mail { id, text });
    }
    carried
}

/// of the messages in a read's output, those whose id was asked for, once each: a body line that looks like a divider
/// (a mail quoting `read`'s output) starts no message the agent did not ask for, so `finish` never archives a stranger
pub fn asked(messages: Vec<(String, String)>, ids: &[String]) -> Vec<(String, String)> {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (id, text) in &messages {
        if ids.iter().any(|a| a.trim_end_matches(".md") == id.trim_end_matches(".md")) && !seen.contains(&id.as_str()) {
            seen.push(id);
            out.push((id.clone(), text.clone()));
        }
    }
    out
}

/// the ids among `ids` whose message `read` shows as kept; each is read on its own, so one the agent archived itself (gone
/// from the inbox, so its read fails) never hides another that it kept
pub fn kept_among(ids: &[String], read: impl Fn(&[String]) -> Option<String>) -> Vec<String> {
    ids.iter().filter(|id| {
        let one = std::slice::from_ref(*id);
        read(one).is_some_and(|out| asked(split_for(&out, one), one).iter().any(|(_, text)| is_kept(text)))
    }).cloned().collect()
}

/// whether a message's front matter holds `kept: true` (`fx-macromail keep`)
pub fn is_kept(text: &str) -> bool {
    text.lines().skip(1).take_while(|l| l.trim() != "---").any(|l| l.split_once(':').is_some_and(|(k, v)| k.trim() == "kept" && v.trim() == "true"))
}

/// the program that runs: `fx-macromail`, or in a debug build the one `MICA_TEST_MACROMAIL` names
fn program() -> String {
    #[cfg(debug_assertions)]
    if let Ok(path) = std::env::var("MICA_TEST_MACROMAIL") {
        return path;
    }
    "fx-macromail".to_string()
}

/// `fx-macromail` with `args`, run from the microspace root as the agent's tools run it; None when there is no mailbox, it
/// can't run or it fails
fn run(args: &[&str]) -> Option<String> {
    let cfg = config::cfg();
    if microharness_config::anonymous::active() || !cfg.microspace_dotdir.join("mail").is_dir() {
        return None;
    }
    let out = Command::new(program()).args(args).current_dir(&cfg.microspace).envs(conversation::env_vars())
        .stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `fx-macromail`'s arguments to `verb` each of `ids`
fn args_for<'a>(verb: &'a str, ids: &'a [String]) -> Vec<&'a str> {
    std::iter::once(verb).chain(ids.iter().flat_map(|id| ["-m", id.as_str()])).collect()
}

/// the mail the nudge carried, read: one call for `ids`, as many as fit the cap; empty when the read fails
pub fn read(ids: &[String]) -> Vec<Mail> {
    if ids.is_empty() {
        return Vec::new();
    }
    let out = run(&args_for("read", ids));
    // `read_ok`: the read ran and exited 0; `dividers`: the messages found in its output, so a read that gave text but no
    // messages shows (123719)
    let (read_ok, dividers) = (out.is_some(), out.as_deref().map_or(0, |o| split_for(o, ids).len()));
    let carried = out.map(|out| cap(asked(split_for(&out, ids), ids))).unwrap_or_default();
    // at info, a warning when nothing came (the agent then reads its mail itself), so the log shows whether mail rode
    // in the prompt (152202: at debug it never showed)
    let level = if carried.is_empty() { sessionlog::Level::Warning } else { sessionlog::Level::Info };
    sessionlog::log_at(level, "mail-in-prompt", json!({"asked": ids.len(), "carried": carried.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                                                       "bytes": carried.iter().map(|m| m.text.len()).sum::<usize>(),
                                                       "read_ok": read_ok, "dividers": dividers}));
    carried
}

/// the turn ended normally: archive what it carried, except what the agent kept. One call; if it fails (a message the
/// agent archived itself is gone from the inbox), one call each
pub fn finish(carried: &[Mail]) {
    let ids: Vec<String> = carried.iter().map(|m| m.id.clone()).collect();
    if ids.is_empty() {
        return;
    }
    let kept = kept_among(&ids, |one| run(&args_for("read", one)));
    let to_archive: Vec<String> = ids.iter().filter(|id| !kept.contains(id)).cloned().collect();
    if to_archive.is_empty() {
        return;
    }
    let archived = if run(&args_for("archive", &to_archive)).is_some() {
        to_archive.clone()
    } else {
        to_archive.iter().filter(|id| run(&args_for("archive", std::slice::from_ref(id))).is_some()).cloned().collect()
    };
    sessionlog::log_at(sessionlog::Level::Info, "mail-archived", json!({"archived": archived, "kept": kept}));
}

#[cfg(test)]
mod tests;
