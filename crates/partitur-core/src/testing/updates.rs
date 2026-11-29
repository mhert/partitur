//! A recording stand-in for the [`Updates`] port.
//!
//! [`RecordingUpdates`] is a cheap handle to a shared count of the checks it was asked to
//! start, so a test keeps one clone and hands the other to the code under test.

use std::sync::{Arc, Mutex};

use super::locked;
use crate::updates::Updates;

/// An [`Updates`] that counts its checks and answers none.
#[derive(Debug, Clone, Default)]
pub struct RecordingUpdates {
    checks: Arc<Mutex<usize>>,
}

impl RecordingUpdates {
    /// A port that was asked for no check yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many checks were started so far.
    #[must_use]
    pub fn checks(&self) -> usize {
        *locked(&self.checks)
    }
}

impl Updates for RecordingUpdates {
    fn check(&mut self) {
        *locked(&self.checks) += 1;
    }
}
