//! The hub that decides which notices reach the desktop and when. It returns what to show and
//! withdraw as [`NotifierEffect`]s, in the order the notifier is to receive them.
//!
//! One notice shows per key: a notice replaces the one on screen for its key, a notice equal to
//! it is skipped, and a withdrawal is returned only when something shows for the key.
//! [`replace`](Notifications::replace) updates the notice held or shown for a key and posts
//! nothing when there is none.
//!
//! A [`FocusRule::WhenAway`] notice shows only while the window lacks the focus. While the
//! window has it, the notice counts as seen: it is not shown, no attention is requested, and it
//! does not appear later when the focus is lost; a different notice still on screen for its key
//! is withdrawn as stale. Until the window first reports its focus such notices are held, and
//! the first report shows them, in the order they were posted, if the window is unfocused and
//! drops them if it is focused. [`FocusRule::Always`] shows regardless of focus.
//!
//! Each time the hub shows a notice it asks for the window's attention, which
//! [`take_attention`](Notifications::take_attention) hands out once. The hub knows nothing of
//! sessions' state or of settings: its caller decides what to post.

use std::collections::HashMap;

use crate::notifications::FocusRule;
use crate::notifier::{Notice, NoticeKey};

/// What the notifier is to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NotifierEffect {
    /// Show the notice, replacing any notice shown for its key.
    Show(Notice),
    /// Take away the notice shown for the key.
    Withdraw(NoticeKey),
}

/// What the hub knows of the window's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// The window has not reported its focus yet.
    Unknown,
    /// The window has the focus.
    Focused,
    /// The window lacks the focus.
    Away,
}

/// Holds the notices on screen and the window's focus.
#[derive(Debug)]
pub(super) struct Notifications {
    /// The window's focus as last reported.
    focus: Focus,
    /// The notices posted before the focus was known, oldest first.
    held: Vec<Notice>,
    /// The notice on screen for each key.
    shown: HashMap<NoticeKey, Notice>,
    /// Whether a notice was shown since attention was last taken.
    attention: bool,
    /// Whether a failure was reported in this run.
    failed: bool,
}

impl Notifications {
    /// A hub with nothing on screen and the focus not yet known.
    pub(super) fn new() -> Self {
        Self {
            focus: Focus::Unknown,
            held: Vec::new(),
            shown: HashMap::new(),
            attention: false,
            failed: false,
        }
    }

    /// Posts a notice under the focus rule and returns what the notifier is to do.
    pub(super) fn post(&mut self, notice: Notice, rule: FocusRule) -> Vec<NotifierEffect> {
        let mut effects = Vec::new();
        self.held.retain(|held| held.key != notice.key);
        match (rule, self.focus) {
            (FocusRule::Always, _) | (FocusRule::WhenAway, Focus::Away) => {
                self.show(notice, &mut effects);
            }
            (FocusRule::WhenAway, Focus::Unknown) => self.held.push(notice),
            (FocusRule::WhenAway, Focus::Focused) => {
                if self
                    .shown
                    .get(&notice.key)
                    .is_some_and(|shown| *shown != notice)
                {
                    effects.extend(self.withdraw(&notice.key));
                }
            }
        }
        effects
    }

    /// Posts `notice` under the focus rule in place of the notice held or shown for its key,
    /// and does nothing when none is: an update of a notice's text never brings back one that
    /// was withdrawn or seen while the window had the focus.
    pub(super) fn replace(&mut self, notice: Notice, rule: FocusRule) -> Vec<NotifierEffect> {
        let pending = self.held.iter().any(|held| held.key == notice.key)
            || self.shown.contains_key(&notice.key);
        if pending {
            self.post(notice, rule)
        } else {
            Vec::new()
        }
    }

    /// Takes away the notice for the key, whether held or shown; only a shown one is withdrawn
    /// from the notifier.
    pub(super) fn withdraw(&mut self, key: &NoticeKey) -> Vec<NotifierEffect> {
        self.held.retain(|held| held.key != *key);
        if self.shown.remove(key).is_some() {
            vec![NotifierEffect::Withdraw(key.clone())]
        } else {
            Vec::new()
        }
    }

    /// Records the window's focus. The first report decides the held notices.
    pub(super) fn set_focused(&mut self, focused: bool) -> Vec<NotifierEffect> {
        let mut effects = Vec::new();
        let first = self.focus == Focus::Unknown;
        self.focus = if focused { Focus::Focused } else { Focus::Away };
        if first {
            let held = std::mem::take(&mut self.held);
            if !focused {
                for notice in held {
                    self.show(notice, &mut effects);
                }
            }
        }
        effects
    }

    /// Whether the hub asked for the window's attention since the last call.
    pub(super) fn take_attention(&mut self) -> bool {
        std::mem::take(&mut self.attention)
    }

    /// Returns the error the first time one is reported in a run, and `None` after.
    pub(super) fn failed(&mut self, error: String) -> Option<String> {
        if std::mem::replace(&mut self.failed, true) {
            None
        } else {
            Some(error)
        }
    }

    /// Whether a notice shows for the key. Only the tests ask.
    #[cfg(test)]
    pub(super) fn is_shown(&self, key: &NoticeKey) -> bool {
        self.shown.contains_key(key)
    }

    /// Shows `notice` unless the same notice already shows for its key, and asks for the
    /// window's attention when it does.
    fn show(&mut self, notice: Notice, effects: &mut Vec<NotifierEffect>) {
        if self.shown.get(&notice.key) == Some(&notice) {
            return;
        }
        self.shown.insert(notice.key.clone(), notice.clone());
        effects.push(NotifierEffect::Show(notice));
        self.attention = true;
    }
}

#[cfg(test)]
mod tests;
