//! The port through which [`App`](crate::App) learns the time.
//!
//! [`Clock`] answers with the current time in whole seconds since the Unix epoch. `App` stamps
//! creation times, last activity, archive marks and workflow events with it, so a test can hold
//! the time still or move it. [`SystemClock`] is the one place in the core that asks the operating
//! system for the time; everything else takes it from a [`Clock`]. The binary passes it.

use std::time::{SystemTime, UNIX_EPOCH};

/// A source of the current time.
pub trait Clock: Send {
    /// The current time in seconds since the Unix epoch.
    fn now(&self) -> u64;
}

/// The clock of the running system. A system time before the Unix epoch reads as 0.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "the adapter of the Clock port, the one place that reads the system time"
    )]
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_clock_reads_a_time_after_2020() {
        assert!(SystemClock.now() > 1_577_836_800);
    }
}
