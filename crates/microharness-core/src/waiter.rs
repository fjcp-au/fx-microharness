//! One line to the harness, and the wait for its answer (item 164419): the pattern the agent lines share.
//!
//! - **A slot per kind of line:** a `static` [`Waiter`] holds the call waiting for its answer, by the call's `req`
//! - **The JSONL reader's thread** hands each answer to [`Waiter::heard`]; one for no waiting call is dropped
//! - **The calling thread** sends its line and waits in [`Waiter::ask`]; a silence or a ^C stops only the wait
//! - **One slot:** a second call would replace the first, which would then time out unanswered; that is safe while the
//!   tools that use a waiter run one at a time

use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use crate::tools::shells::test_budget;

/// what a wait came to
#[allow(clippy::large_enum_variant)] // one short-lived value per call; `Request` is large
#[derive(Debug, PartialEq)]
pub enum Asked<T> {
    /// the harness's answer for the call's `req`
    Answer(T),
    /// no answer within the wait
    Nothing,
    /// a ^C stopped the wait
    Interrupted,
}

/// the call waiting for its answer, if any: its `req` and where its answer goes
pub struct Waiter<T> {
    slot: Mutex<Option<(String, mpsc::Sender<T>)>>,
}

impl<T> Default for Waiter<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Waiter<T> {
    pub const fn new() -> Self {
        Self { slot: Mutex::new(None) }
    }

    fn set(&self, waiting: Option<(String, mpsc::Sender<T>)>) {
        *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = waiting;
    }

    /// the `req` of the call waiting, if any
    pub fn waiting(&self) -> Option<String> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(req, _)| req.clone())
    }

    /// an answer for `req`, to the call waiting for it; false when none is waiting for that `req` (the answer is dropped)
    pub fn heard(&self, req: &str, answer: T) -> bool {
        let slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_ref().filter(|(waiting, _)| waiting == req) {
            Some((_, to)) => {
                let _ = to.send(answer);
                true
            }
            None => false,
        }
    }

    /// `send` the line for `req`, then wait up to `wait` for its answer; a ^C stops only the wait
    pub fn ask(&self, req: &str, wait: Duration, send: impl FnOnce()) -> Asked<T> {
        self.ask_until(req, wait, send, &microprotocol_util::abort_requested)
    }

    fn ask_until(&self, req: &str, wait: Duration, send: impl FnOnce(), interrupted: &dyn Fn() -> bool) -> Asked<T> {
        let (to, from) = mpsc::channel();
        self.set(Some((req.to_string(), to)));
        microprotocol_util::take_abort(); // a stale ^C must not cut this call short
        send();
        let asked = match receive(&from, test_budget(wait), interrupted) {
            Asked::Interrupted => {
                microprotocol_util::take_abort();
                Asked::Interrupted
            }
            asked => asked,
        };
        self.set(None);
        asked
    }
}

/// the next answer within `budget`; `interrupted` cuts the wait short
fn receive<T>(from: &mpsc::Receiver<T>, budget: Duration, interrupted: &dyn Fn() -> bool) -> Asked<T> {
    let until = Instant::now() + budget;
    loop {
        if interrupted() {
            return Asked::Interrupted;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Asked::Nothing;
        }
        match from.recv_timeout(left.min(Duration::from_millis(50))) {
            Ok(answer) => return Asked::Answer(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Asked::Nothing,
        }
    }
}

#[cfg(test)]
mod tests;
