//! How long each phase of a start takes, in the agent's session log (115859: a slow start on a laptop whose
//! security product checks each launch).
//!
//! - **Marks:** each `mark` ends a phase, timed from the one before (the first from `begin`, at the process's start)
//! - **Held until the first prompt:** the agent's session log is pinned partway through the start, so the phases are
//!   kept, then written as `start-phase` entries (`phase`, `ms`, `total-ms`) at the first prompt (`finish`)
//! - **Real starts only:** nothing is kept until `begin`, which only `entry::main` calls, so an in-process test never
//!   logs them; after `finish` a mark does nothing

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::json;

/// one start's phases: when it began, when the last phase ended, and each phase's name and duration, in order
#[derive(Debug)]
pub struct Phases {
    began: Instant,
    last: Instant,
    done: Vec<(&'static str, Duration, Duration)>,
}

impl Phases {
    /// a start that began at `now`
    pub fn new(now: Instant) -> Self {
        Self { began: now, last: now, done: Vec::new() }
    }

    /// the phase `name` ended at `now`: its duration since the last mark, and the time since the start
    pub fn mark(&mut self, name: &'static str, now: Instant) {
        self.done.push((name, now.saturating_duration_since(self.last), now.saturating_duration_since(self.began)));
        self.last = now;
    }

    /// the session log entries' fields, in order: `phase`, `ms` and `total-ms`
    pub fn entries(&self) -> Vec<serde_json::Value> {
        self.done.iter().map(|(name, ms, total)| json!({"phase": name, "ms": ms.as_millis() as u64, "total-ms": total.as_millis() as u64})).collect()
    }
}

/// the start in progress: None before `begin` and after `finish`
static CURRENT: Mutex<Option<Phases>> = Mutex::new(None);

/// a real start begins: phases are kept from now on
pub fn begin() {
    *CURRENT.lock().expect("start phases lock") = Some(Phases::new(Instant::now()));
}

/// the phase `name` has ended (nothing, outside a real start)
pub fn mark(name: &'static str) {
    if let Some(phases) = CURRENT.lock().expect("start phases lock").as_mut() {
        phases.mark(name, Instant::now());
    }
}

/// the last phase, `name`, has ended: every phase goes to the session log, once
pub fn finish(name: &'static str) {
    let Some(mut phases) = CURRENT.lock().expect("start phases lock").take() else { return };
    phases.mark(name, Instant::now());
    for fields in phases.entries() {
        microprotocol_util::sessionlog::log("start-phase", fields);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_phase_is_kept_in_order_with_its_duration_and_the_time_since_the_start() {
        let t0 = Instant::now();
        let mut phases = Phases::new(t0);
        phases.mark("config", t0 + Duration::from_millis(30));
        phases.mark("proxy", t0 + Duration::from_millis(45));
        assert_eq!(phases.entries(), [json!({"phase": "config", "ms": 30, "total-ms": 30}),
                                      json!({"phase": "proxy", "ms": 15, "total-ms": 45})]);
    }

    #[test]
    fn a_mark_outside_a_real_start_keeps_nothing() {
        // `begin` is never called in-process: neither call has anything to keep or write
        mark("config");
        assert!(CURRENT.lock().unwrap().is_none(), "a mark alone keeps nothing");
        finish("first-prompt");
        assert!(CURRENT.lock().unwrap().is_none());
    }
}
