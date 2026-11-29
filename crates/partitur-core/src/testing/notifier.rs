//! A recording stand-in for the [`Notifier`] port.
//!
//! [`RecordingNotifier`] is a cheap handle to a shared list of the calls it received, so a test
//! keeps one clone and hands the other to the code under test.

use std::sync::{Arc, Mutex};

use super::locked;
use crate::notifier::{Notice, NoticeKey, Notifier};

/// One call received by a [`RecordingNotifier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifierCall {
    /// [`Notifier::show`] with this notice.
    Show(Notice),
    /// [`Notifier::withdraw`] with this key.
    Withdraw(NoticeKey),
}

/// A [`Notifier`] that records every call.
#[derive(Debug, Clone, Default)]
pub struct RecordingNotifier {
    calls: Arc<Mutex<Vec<NotifierCall>>>,
}

impl RecordingNotifier {
    /// A notifier with no calls yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every call received so far, oldest first.
    #[must_use]
    pub fn calls(&self) -> Vec<NotifierCall> {
        locked(&self.calls).clone()
    }
}

impl Notifier for RecordingNotifier {
    fn show(&mut self, notice: Notice) {
        locked(&self.calls).push(NotifierCall::Show(notice));
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        locked(&self.calls).push(NotifierCall::Withdraw(key.clone()));
    }
}
