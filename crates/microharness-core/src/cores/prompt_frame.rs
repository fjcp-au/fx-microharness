//! The `prompt-frame` log line: what the prompt costs beyond the parts `prompt-components` counts.
//!
//! - **Why:** `prompt-components` estimates the system prompt, the instruction files and the tools at session
//!   start; nothing counts the frame around them (the turn context, the wrapping, the core's own additions)
//! - **What:** on the first model call after the whole set was sent, one line with the provider's reported input
//!   tokens, the estimated total, and the difference
//! - **The first call:** the core sends one `usage` per model call (020130), so the first `usage` is that call
//! - **`fresh`:** true when only the opening came before: the human's lines, the session entry, opening notices, a clear
//!   - only a fresh line's difference is the frame alone
//!   - after a real compaction, an emergency clear or on a resume the call's input also holds the summary or the history
//! - **Numbers only:** no prompt text

use std::sync::Mutex;

use serde_json::{json, Value};

/// the estimate waiting for the first call's usage, and whether the context was fresh
#[derive(Default)]
struct Frame {
    waiting: Option<(i64, bool)>,
}

impl Frame {
    /// the whole set was sent: the next request is the first call
    fn arm(&mut self, estimated: i64, fresh: bool) {
        self.waiting = Some((estimated, fresh));
    }

    /// the line's fields for a request that reported `input` tokens, once per arming; a `usage` with no input leaves it armed
    fn first_call(&mut self, input: Option<i64>) -> Option<Value> {
        let input = input?;
        let (estimated, fresh) = self.waiting.take()?;
        Some(json!({"reported_input": input, "estimated_total": estimated, "difference": input - estimated, "fresh": fresh}))
    }
}

static FRAME: Mutex<Frame> = Mutex::new(Frame { waiting: None });

/// the whole instruction set went out with a total estimated at `estimated` tokens (`prompt-components`'s `total`)
pub fn note_estimate(estimated: i64, fresh: bool) {
    FRAME.lock().expect("prompt frame lock").arm(estimated, fresh);
}

/// a `usage` event arrived: on the first one after `note_estimate`, log the line
pub fn on_usage(input: Option<i64>) {
    let fields = FRAME.lock().expect("prompt frame lock").first_call(input);
    if let Some(fields) = fields {
        microprotocol_util::sessionlog::log_at(microprotocol_util::sessionlog::Level::Info, "prompt-frame", fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_call_after_the_set_was_sent_logs_the_difference_once() {
        let mut frame = Frame::default();
        assert_eq!(frame.first_call(Some(9_000)), None, "nothing sent yet, nothing to compare");
        frame.arm(7_500, true);
        assert_eq!(frame.first_call(None), None, "a usage with no input leaves it waiting");
        assert_eq!(frame.first_call(Some(9_000)),
                   Some(json!({"reported_input": 9_000, "estimated_total": 7_500, "difference": 1_500, "fresh": true})));
        assert_eq!(frame.first_call(Some(9_400)), None, "the second call is not the first");
        frame.arm(8_000, false); // the set went out whole again, after a compaction
        let again = frame.first_call(Some(7_900)).unwrap();
        assert_eq!((again["difference"].as_i64(), again["fresh"].as_bool()), (Some(-100), Some(false)));
    }
}
