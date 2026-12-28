//! The shells a harness brought back after a relaunch (fx-microprotocol 8.4.0, docs/shells.md, "Resuming shells"):
//! the harness sends `shells-resumed` to a MICA whose `hello` names `shells-resumed`, and the agent's next turn
//! carries a `[shells resumed: …]` line in its context, once (fx-microprotocol's docs/turn-context.md, "The shells-resumed note").
//!
//! - **For whichever agent the session runs at the next turn:** the shells run in the session, and a switch moves
//!   them to the new conversation with it (arch's resume design, "The book"), so that agent is the one told
//! - **Several lines before a turn** make one note, the shells in the order they came

use std::sync::Mutex;

use microprotocol::resume::{shells_resumed_note, RememberedShell};
use microprotocol::ui_events::ResumedShell;

/// the shells heard since the last turn
static HELD: Mutex<Vec<RememberedShell>> = Mutex::new(Vec::new());

/// a `shells-resumed` line: held for the next turn's context
pub fn heard(shells: Vec<ResumedShell>) {
    // the note says the harness's label and command; where it ran is the harness's to keep
    let shells = shells.into_iter().map(|s| RememberedShell { label: s.label, cwd: String::new(), command: s.command });
    HELD.lock().unwrap_or_else(|e| e.into_inner()).extend(shells);
}

/// the note for the turn starting now, taken: None when no shells came back
pub fn turn_line() -> Option<String> {
    let shells = std::mem::take(&mut *HELD.lock().unwrap_or_else(|e| e.into_inner()));
    (!shells.is_empty()).then(|| shells_resumed_note(&shells))
}
