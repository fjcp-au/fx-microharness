//! The end-of-turn mail check: when a turn ends normally, the harness looks in
//! the conversation's own inbox (`fx-macromail check`, as the AI used to be
//! told to) and, for mail it has not yet told the AI about, starts one more
//! turn naming the ids.
//!
//! - **Once per id:** a session keeps the ids it has notified; a turn that
//!   ends with only those waiting starts nothing, so there are no loops
//! - **Only where there is a mailbox:** `.microspace/mail/` exists and the
//!   session is not anonymous; `[agent] end-of-turn-mail-check = false`
//!   turns it off
//! - **Low mail starts nothing** (074753): a turn's end starts a follow-up only for mail that is not low, and the
//!   end-agent check ignores it too; low mail waits for the next turn of any other kind, which carries it in
//!   (`low_waiting`, read by `link::submit_from`)
//! - **Kept mail starts nothing** (094848): mail marked `[kept]` is skipped by the follow-up, alone or beside fresh
//!   mail, and is not counted as told; the agent has it already (`ids` still lists it, so end-agent refuses)
//! - **Beside maha's nudge:** the nudge covers mail that arrives while the
//!   session is idle; this covers mail that is waiting as a turn ends, and
//!   starts its turn before the prompt comes back, so the macro harness sees
//!   no idle moment to nudge in

use std::collections::BTreeSet;
use std::process::{Command, Stdio};

use microharness_config::config;
use crate::conversation;
use crate::cores::TurnEnd;

/// the ids already notified in this session
#[derive(Debug, Default)]
pub struct Notified(BTreeSet<String>);

/// whether a mailbox is to be checked at all: the switch is on, the session
/// is not anonymous, and the microspace has a mailbox
pub fn enabled() -> bool {
    let cfg = config::cfg();
    cfg.conversation.end_of_turn_mail_check && !microharness_config::anonymous::active() && cfg.microspace_dotdir.join("mail").is_dir()
}

/// a message `fx-macromail check` lists, with the marks after its file name
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub id: String,
    /// marked `[low]`: its sender asked that it wait for the agent's next turn
    pub low: bool,
    /// marked `[kept]`: the agent kept it to come back to
    pub kept: bool,
}

/// the ids a `note: [MARK] ID.md, ID.md: ...` line of `check`'s stderr names, for a `mark` (`low`, `kept`)
fn marked(output: &str, mark: &str) -> Vec<String> {
    let prefix = format!("note: [{mark}] ");
    output.lines().filter_map(|l| l.strip_prefix(prefix.as_str())).filter_map(|rest| rest.split_once(':'))
        .flat_map(|(ids, _)| ids.split(", ").map(|id| id.trim().trim_end_matches(".md").to_string()).collect::<Vec<_>>())
        .filter(|id| !id.is_empty()).collect()
}

/// the messages in `fx-macromail check`'s output, its stdout and then its stderr: a message file name alone on a line
/// of stdout (`<id>.md`; its "No mail ..." line, or anything else, names none), marked low or kept by the stderr's
/// `note: [low] ...` and `note: [kept] ...` lines
pub fn waiting(output: &str) -> Vec<Waiting> {
    let (low, kept) = (marked(output, "low"), marked(output, "kept"));
    output.lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains(char::is_whitespace)).filter_map(|l| l.strip_suffix(".md"))
        .filter(|id| !id.is_empty())
        .map(|id| Waiting { id: id.to_string(), low: low.iter().any(|m| m == id), kept: kept.iter().any(|m| m == id) })
        .collect()
}

/// the ids of the messages in `fx-macromail check`'s output that are not low: the mail that starts a turn
pub fn ids(output: &str) -> Vec<String> {
    waiting(output).into_iter().filter(|w| !w.low).map(|w| w.id).collect()
}

/// the file names (`ID.md`) of the low mail waiting, not kept, which a turn of any other kind carries in; empty where
/// there is no mailbox, the check is off or can't run
pub fn low_waiting() -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    low_from(&run_check().unwrap_or_default())
}

fn low_from(output: &str) -> Vec<String> {
    waiting(output).into_iter().filter(|w| w.low && !w.kept).map(|w| format!("{}.md", w.id)).collect()
}

/// the line the AI is sent for `ids`; the mail itself rides with the turn (`tell`), and the words say what to do if a
/// message did not come
pub fn notice(ids: &[String]) -> String {
    format!("Mail for you: {}. The messages are in this turn's `<macromail>` blocks; read one with `mail-read` (`new` true) only if its block is missing, then deal with them", ids.join(", "))
}

/// the line for `ids`, whose mail the turn it starts carries, as for a nudge from the macro harness (`mail_prompt`): the
/// ids, as the message files name them (`ID.md`), wait for that turn, which reads them into the prompt and archives
/// them when it ends normally
pub fn tell(ids: &[String]) -> String {
    crate::mail_prompt::arrived(ids.iter().map(|id| format!("{id}.md")).collect());
    notice(ids)
}

impl Notified {
    /// of `found`, the ids not told before, which are now counted as told
    pub fn fresh(&mut self, found: Vec<String>) -> Vec<String> {
        found.into_iter().filter(|id| self.0.insert(id.clone())).collect()
    }

    /// whether `id` was told before
    fn knows(&self, id: &str) -> bool {
        self.0.contains(id)
    }
}

/// `fx-macromail check` for the current conversation, run from the microspace
/// root as the AI's tools run it; its stdout, then its stderr, which carries the low and kept marks; None when it
/// can't run or fails
fn run_check() -> Option<String> {
    let out = Command::new("fx-macromail").arg("check")
        .current_dir(&config::cfg().microspace)
        .envs(conversation::env_vars())
        .stdin(Stdio::null())
        .output().ok()?;
    out.status.success().then(|| format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// the ids of the unread mail waiting for the current conversation, whatever the
/// switch says and whoever was told; empty where there is no mailbox, or the
/// check can't run (nothing is then known to be waiting)
pub fn unread() -> Vec<String> {
    let cfg = config::cfg();
    if microharness_config::anonymous::active() || !cfg.microspace_dotdir.join("mail").is_dir() {
        return Vec::new();
    }
    run_check().map(|out| ids(&out)).unwrap_or_default()
}

/// the line to send as the next turn, if `end` was a normal one and mail not
/// yet notified is waiting
pub fn followup(end: TurnEnd, notified: &mut Notified) -> Option<String> {
    if end != TurnEnd::Answered || !enabled() {
        return None;
    }
    followup_from(run_check, notified)
}

/// the line for the ids `check` reports that `notified` has not seen, when one of them is not low: low mail alone
/// starts no turn and is not counted as told, so it still rides in with the next turn; with other mail it comes along;
/// kept mail is left out whole, as the agent asked to wait
fn followup_from(check: impl FnOnce() -> Option<String>, notified: &mut Notified) -> Option<String> {
    let unseen: Vec<Waiting> = waiting(&check()?).into_iter().filter(|w| !w.kept && !notified.knows(&w.id)).collect();
    if unseen.iter().all(|w| w.low) {
        return None;
    }
    let fresh = notified.fresh(unseen.into_iter().map(|w| w.id).collect());
    (!fresh.is_empty()).then(|| tell(&fresh))
}

#[cfg(test)]
mod tests;
