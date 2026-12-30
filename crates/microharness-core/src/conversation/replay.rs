//! The replay wire (fx-microprotocol's docs/segment-format.md, "Replay and
//! the divider"): every replay --- a session start, a switch, an inbound
//! `replay` or `replay-more` --- is one `history-begin`, the `history` lines,
//! and `history-done`, sent whole so no live event lands inside it. And the
//! live `entry` event: an entry the agent files that no other event shows.
//! `microprotocol::replay` picks the entries and caps them; this module sends.

use microprotocol::entry::Entry;
use microprotocol::ui_events::{ReplayReason, Request};

use microharness_config::config;
use crate::conversation::names;
use microharness_events::record;
use microharness_events::events::{self, Event};

/// what a replay's caps and its bracket need: the current conversation's
/// stamp (empty when it has none) and its segment's entries, read together
fn current() -> (String, Vec<Entry>) {
    let (conversation, entries) = record::snapshot();
    (conversation.and_then(|c| names::stamp_of(&c)).unwrap_or_default(), entries)
}

/// one replay, whole: nothing else reaches the front end between its
/// `history-begin` and its `history-done`
fn bracket(conversation: String, reason: ReplayReason, tag: String, shown: Vec<Entry>, omitted: usize) {
    let mut run = Vec::with_capacity(shown.len() + 2);
    run.push(Event::HistoryBegin { conversation, reason, tag });
    run.extend(shown.into_iter().map(|entry| Event::History { entry }));
    run.push(Event::HistoryDone { omitted: omitted as u64 });
    events::emit_run(run);
}

/// replay the current segment under the caps (a start, a switch, a
/// `replay` request); the number of entries sent and of those left out
pub fn whole(reason: ReplayReason, tag: &str) -> (usize, usize) {
    let (stamp, entries) = current();
    let settings = &config::cfg().conversation;
    let (shown, omitted) = microprotocol::replay::replay(&entries, settings.replay_entries, settings.replay_field_bytes);
    let sent = shown.len();
    bracket(stamp, reason, tag.into(), shown, omitted);
    (sent, omitted)
}

/// an inbound request, answered at once (the JSONL reader's thread: at any
/// time, mid-turn included). A `replay-more` for a conversation that is no
/// longer current is skipped: the switch's replay superseded it. One that answers a line a toolbox built-in asked
/// to send (`tools::tool_asks`) goes to that built-in, and nowhere else
pub fn answer(request: Request) {
    if crate::tools::tool_asks::heard_request(&request) {
        return;
    }
    match request {
        Request::Replay { tag } => {
            whole(ReplayReason::Request, &tag);
            crate::cores::limits::resend(); // the usage limits, for a watcher that attached after they came
            crate::cores::spend::resend(); // and the extra usage spend
            crate::cores::limited::announce(); // and this agent's own limit, or none
            crate::cores::output::resend_tails(); // and a running call's output so far
        }
        Request::ReplayMore { before, count, conversation, tag } => {
            let (stamp, entries) = current();
            if !conversation.is_empty() && conversation != stamp {
                eprintln!("fx-microharness: skipped replay-more for conversation {conversation}: the current one is {stamp:?}");
                tracing::warn!(target: "replay", "skipped replay-more for conversation {conversation}: the current one is {stamp:?}");
                return;
            }
            let settings = &config::cfg().conversation;
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            let (shown, omitted) = microprotocol::replay::more(&entries, before, count, settings.replay_entries,
                                                               settings.replay_field_bytes);
            bracket(stamp, ReplayReason::More, tag, shown, omitted);
        }
        // no replay: the macro harness saying what it does with our events
        harness @ Request::Harness { .. } => crate::ui::viewer::heard(harness),
        // urgent macromail for the working agent (docs/urgent-mail.md): kept for its next tool result, no replay
        Request::UrgentMail { text, ids } => crate::cores::urgent::set(text, ids),
        // `prepare-cold` (133819) is taken by the reader itself (`ui::jsonl_mode`), which wakes the prompt for it
        Request::PrepareCold { hashes } => {
            crate::cores::prepare_cold::heard(&hashes);
        }
        // the files open in the harness's editors, for the writing tools' note
        Request::Editors { paths } => crate::ui::viewer::editors_open(paths),
        // file mode's (fx-microprotocol's `docs/file-sessions.md`): the view's
        // frames, to the editor tools; the harness following the file
        Request::ViewEvent { payload } => crate::file_mode::view::heard(payload),
        Request::FileMoved { from, to } => crate::file_mode::moved_by_harness(from, to),
        // a harness renaming this agent (docs/rename-agent.md): applied now at the prompt, held mid-turn;
        // answered at once either way
        Request::RenameAgent { req, name } => crate::rename::request(&req, &name),
        // the harness's own shells' answers, and the shells it brought back (mitp 8.4.0): MICA sends no `shell-run`
        // line now, the toolbox holds the shells (item 105914), and its hello no longer names `shells-resumed`, so a
        // harness sends none of them; one that arrives is ignored
        Request::ShellResult { .. } | Request::ShellRefused { .. } | Request::ShellsResumed { .. } => {}
        // workers' answers and a due prompt (mitp 6.13.0): MICA schedules nothing yet and never says it takes
        // a due prompt, so a harness sends none of them; one that arrives is ignored
        Request::WorkerDue { .. } | Request::WorkerScheduled { .. } | Request::WorkerCancelled { .. }
        | Request::WorkerRefused { .. } => {}
        // the answers to the old scheduled prompts' requests: MICA keeps reminders in the package now
        // (`tools/reminders.rs`) and sends none of those requests, so one that arrives is ignored
        Request::PromptScheduled { .. } | Request::PromptCancelled { .. } | Request::PromptRefused { .. } => {}
        // the answers to a `set-pacing` call, to `/emergency-on` or `/emergency-off` with names or `all`
        // (docs/emergency-provider.md), and to `/send-command` (docs/agent-command.md): to the call or command waiting
        // for each, never replayed
        answer @ (Request::PacingAnswer { .. } | Request::EmergencyResult { .. } | Request::AgentCommandResult { .. }) => {
            crate::tools::shells::heard(answer)
        }
        // where the human is (docs/place.md): held for the turn context; no answer, no log, no stderr
        Request::Place { place, why } => crate::place::heard(place, why),
        // agent starting's answers (docs/agent-starting.md), and the answer to a `stop-after-turn` or
        // `carry-on` (mitp 7.1.0, docs/agent-stop.md): to the tool call waiting for each
        answer @ (Request::AgentStarted { .. } | Request::StartRefused { .. } | Request::Agents { .. }
                  | Request::StopAnswer { .. }) => crate::tools::agents::heard(answer),
        // a note from the harness (mitp 8.10.0, docs/harness-event.md; the `hello` names `harness-event`): it rides on
        // the next tool result mid-turn, or opens the next turn's context; no answer, no replay
        Request::HarnessEvent { text } => crate::cores::harness_note::heard(text),
        // a stop is pending (mitp 8.60.0, docs/agent-stop.md, "Reaching a running agent"; the `hello` names `stop-pending`):
        // calls that have not started are refused, and a running one finishes; no answer, no replay
        Request::StopPending { by, at, active } => crate::cores::stop_pending::set(by, at, active),
        // an OAuth MCP server's token (mitp 8.10.0, docs/mcp-client.md, "OAuth"): on to the toolbox, logged by size only
        Request::McpToken { server, authorization, state } => crate::mcp::oauth::token(server, authorization, state),
    }
}

/// an entry just filed that no other live event shows (`user`, a `$$`
/// `shell`, `retract`): sent capped as a replayed one is
pub fn live(entry: Option<Entry>) {
    if let Some(entry) = entry {
        let cap = config::cfg().conversation.replay_field_bytes;
        events::emit(Event::Entry { entry: microprotocol::replay::entry(&entry, cap) });
    }
}

/// the core withdrew the latest in-context entry of `kind` (see the writer's
/// `retract`): the retraction is filed, and shown live
pub fn retract(kind: &str, reason: &str) -> Option<Entry> {
    let entry = record::retract(kind, reason);
    live(entry.clone());
    entry
}

#[cfg(test)]
mod tests;
