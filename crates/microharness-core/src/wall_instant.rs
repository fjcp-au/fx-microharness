//! A clock for durations that are wall time (094852, from 191031).

use std::time::Duration;

#[cfg(target_os = "linux")]
const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
#[cfg(not(target_os = "linux"))]
const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;

/// a point on a clock that keeps counting while the Mac sleeps, for a duration that is wall time;
/// `std::time::Instant` reads `CLOCK_UPTIME_RAW` on macOS, which stops in sleep (191031)
#[derive(Clone, Copy, Debug)]
pub struct WallInstant(Duration);

impl WallInstant {
    /// now; `Duration::ZERO` if the clock can't be read
    pub fn now() -> Self {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a valid timespec the call fills in
        let rc = unsafe { libc::clock_gettime(CLOCK, &mut ts) };
        if rc != 0 {
            return WallInstant(Duration::ZERO);
        }
        WallInstant(Duration::new(ts.tv_sec.max(0) as u64, ts.tv_nsec.clamp(0, 999_999_999) as u32))
    }

    /// the time since this point, never negative
    pub fn elapsed(&self) -> Duration {
        Self::now().0.saturating_sub(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_reads_never_go_back() {
        let a = WallInstant::now();
        let b = WallInstant::now();
        assert!(b.0 >= a.0);
    }

    #[test]
    fn elapsed_covers_a_sleep() {
        let a = WallInstant::now();
        std::thread::sleep(Duration::from_millis(20));
        assert!(a.elapsed() >= Duration::from_millis(20));
    }
}
