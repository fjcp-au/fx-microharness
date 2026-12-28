//! `prepare-cold` (133819, fx-microprotocol's `docs/prepare-cold.md`): the macro harness is about to install a build and
//! asks the agent to compact while its cache is still warm, because the install changes what every request begins with.
//!
//! - **The request** comes on the reader's thread (`heard`): the installed build's prefix hashes (`system`, `tools`, as
//!   `--prompt-hashes` prints them) are compared with this build's own (`prompt_change::running`). Equal: answered
//!   `skipped`, `same-prefix`, at once. Else the request is held for the prompt loop, and the reader wakes a prompt that
//!   waits (`ui::jsonl_mode`)
//! - **The compaction** is made at the prompt, never mid-turn (`run`, which the loop calls before it waits for a line,
//!   so a request held through a turn is made when the turn ends). It is one `skipped` (`cold`: the cache has gone;
//!   `small`: under `cold-resume-min-tokens`; `limited`: the account is at its limit) or `compacting` then `compacted`
//!   or `failed`. A failed compaction is not retried: the cold gate is the fallback
//! - **Only the last request counts:** a second one while one is held is the same ask, answered once
//! - **The log line** is `pre-cold-compact`, as for a switch (`cold::before_switch`), with `ask: prepare-cold`

use std::sync::atomic::{AtomicBool, Ordering};

use microprotocol::cold::{PrefixHashes, PrepareColdState, SKIPPED_COLD, SKIPPED_LIMITED, SKIPPED_SAME_PREFIX, SKIPPED_SMALL};
use microprotocol_util::sessionlog;
use serde_json::json;

use super::cold::{self, Assessment, Why};
use super::{limited, link, Session};
use crate::conversation;
use crate::prompt_change;
use microharness_events::events::{self, Event, Severity, Voice};

/// a request is held for the prompt loop
static HELD: AtomicBool = AtomicBool::new(false);

/// the prompt loop waits for the human's line: its gate is the prompt, so a synthetic `unpause` answers nothing else (an
/// approval's gate must never be woken by it)
static AT_PROMPT: AtomicBool = AtomicBool::new(false);

pub fn set_at_prompt(at: bool) {
    AT_PROMPT.store(at, Ordering::SeqCst);
}

pub fn at_prompt() -> bool {
    AT_PROMPT.load(Ordering::SeqCst)
}

/// why not to compact, or `None` to compact: the hashes match; the cache is not warm; the context is small; the account
/// is limited (in that order: the first reason that holds is the one given)
pub fn decide(same_prefix: bool, a: &Assessment, limited: bool) -> Option<&'static str> {
    if same_prefix {
        Some(SKIPPED_SAME_PREFIX)
    } else if a.why != Why::Warm {
        Some(SKIPPED_COLD)
    } else if !a.large {
        Some(SKIPPED_SMALL)
    } else if limited {
        Some(SKIPPED_LIMITED)
    } else {
        None
    }
}

/// whether the asked hashes are this build's own. A key the ask lacks or this build does not have is a difference
/// (a build that adds a prefix part must not be told it is the same)
pub fn same_prefix(asked: &PrefixHashes, own: &PrefixHashes) -> bool {
    !asked.is_empty() && asked == own
}

fn answer(state: PrepareColdState, reason: &str) {
    events::emit(Event::PrepareColdResult { state, reason: reason.to_string() });
}

/// the inbound `prepare-cold` (the reader's thread). True when the compaction is held for the prompt loop: the reader
/// then wakes a prompt that waits
pub fn heard(asked: &PrefixHashes) -> bool {
    if same_prefix(asked, &prompt_change::as_map(&prompt_change::running())) {
        answer(PrepareColdState::Skipped, SKIPPED_SAME_PREFIX);
        return false;
    }
    HELD.store(true, Ordering::SeqCst);
    true
}

/// a request is held for the prompt loop
pub fn pending() -> bool {
    HELD.load(Ordering::SeqCst)
}

/// the prompt loop is about to wait: make the held compaction, or say why not (nothing when none is held)
pub fn run(session: &mut Session) {
    if !HELD.swap(false, Ordering::SeqCst) {
        return;
    }
    let path = conversation::current_path();
    let mut fields = json!({"conversation": conversation::file_name(&path), "ask": "prepare-cold"});
    let Some(a) = cold::current(session) else {
        // no running core, or one with no cache lifetime: there is no cache to save
        fields["skipped"] = json!(SKIPPED_COLD);
        answer(PrepareColdState::Skipped, SKIPPED_COLD);
        sessionlog::log_at(sessionlog::Level::Info, "pre-cold-compact", fields);
        return;
    };
    fields["why"] = json!(format!("{:?}", a.why).to_lowercase());
    fields["tokens"] = json!(a.tokens);
    if let Some(reason) = decide(false, &a, limited::is_limited()) {
        fields["skipped"] = json!(reason);
        answer(PrepareColdState::Skipped, reason);
    } else {
        answer(PrepareColdState::Compacting, "");
        events::emit(Event::Notice {
            text: "[an install is coming: compacting first, while the cache is still warm]".into(),
            voice: Voice::Harness,
            blank_after: false,
            separate: true,
            severity: Severity::Info,
        });
        let before = session.status.percent;
        link::compact(session);
        // the core reports its context no smaller: the compaction failed (the core's own notice says why)
        let failed = before > 0 && session.status.percent >= before;
        fields["after_percent"] = json!(session.status.percent);
        if failed {
            fields["failed"] = json!(true);
        }
        answer(if failed { PrepareColdState::Failed } else { PrepareColdState::Compacted }, "");
    }
    sessionlog::log_at(sessionlog::Level::Info, "pre-cold-compact", fields);
}

#[cfg(test)]
mod tests;
