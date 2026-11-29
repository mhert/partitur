//! The hub that decides which notices reach the [`Notifier`] and when.
//!
//! One notice shows per key: a notice replaces the one on screen for its key, a notice equal to
//! it is skipped, and a withdrawal reaches the notifier only when something shows for the key.
//! [`replace`](Notifications::replace) updates the notice held or shown for a key and posts
//! nothing when there is none.
//!
//! A [`FocusRule::WhenAway`] notice shows only while the window lacks the focus. While the
//! window has it, the notice counts as seen: it is not shown, no attention is requested, and it
//! does not appear later when the focus is lost; a different notice still on screen for its key
//! is withdrawn as stale. Until the window first reports its focus such notices are held, and
//! the first report shows them if the window is unfocused and drops them if it is focused.
//! [`FocusRule::Always`] shows regardless of focus.
//!
//! Each time the hub shows a notice it asks for the window's attention, which
//! [`take_attention`](Notifications::take_attention) hands out once. The hub knows nothing of
//! sessions' state or of settings: its caller decides what to post.

use std::collections::HashMap;

use crate::notifier::{Notice, NoticeKey, Notifier};

/// Whether a notice depends on the window's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRule {
    /// Shown only while the window lacks the focus.
    WhenAway,
    /// Shown whatever the focus.
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Unknown,
    Focused,
    Away,
}

/// Holds the notifier, the notices on screen and the window's focus.
pub struct Notifications {
    notifier: Box<dyn Notifier>,
    focus: Focus,
    held: Vec<Notice>,
    shown: HashMap<NoticeKey, Notice>,
    attention: bool,
    failed: bool,
}

impl Notifications {
    /// A hub over the notifier, with the focus not yet known.
    #[must_use]
    pub fn new(notifier: Box<dyn Notifier>) -> Self {
        Self {
            notifier,
            focus: Focus::Unknown,
            held: Vec::new(),
            shown: HashMap::new(),
            attention: false,
            failed: false,
        }
    }

    /// Swaps the notifier; later calls go to the new one. The notices on screen stay with the
    /// old notifier, which is no longer asked to withdraw them, so this is meant to be called
    /// before anything shows.
    pub fn replace_notifier(&mut self, notifier: Box<dyn Notifier>) {
        self.notifier = notifier;
    }

    /// Posts a notice under the focus rule.
    pub fn post(&mut self, notice: Notice, rule: FocusRule) {
        self.held.retain(|held| held.key != notice.key);
        match (rule, self.focus) {
            (FocusRule::Always, _) | (FocusRule::WhenAway, Focus::Away) => self.show(notice),
            (FocusRule::WhenAway, Focus::Unknown) => self.held.push(notice),
            (FocusRule::WhenAway, Focus::Focused) => {
                if self
                    .shown
                    .get(&notice.key)
                    .is_some_and(|shown| *shown != notice)
                {
                    self.withdraw(&notice.key);
                }
            }
        }
    }

    /// Posts `notice` under the focus rule in place of the notice held or shown for its key,
    /// and does nothing when none is: an update of a notice's text never brings back one that
    /// was withdrawn or seen while the window had the focus.
    pub fn replace(&mut self, notice: Notice, rule: FocusRule) {
        let pending = self.held.iter().any(|held| held.key == notice.key)
            || self.shown.contains_key(&notice.key);
        if pending {
            self.post(notice, rule);
        }
    }

    /// Takes away the notice for the key, whether held or shown.
    pub fn withdraw(&mut self, key: &NoticeKey) {
        self.held.retain(|held| held.key != *key);
        if self.shown.remove(key).is_some() {
            self.notifier.withdraw(key);
        }
    }

    /// Records the window's focus. The first report decides the held notices.
    pub fn set_focused(&mut self, focused: bool) {
        let first = self.focus == Focus::Unknown;
        self.focus = if focused { Focus::Focused } else { Focus::Away };
        if first {
            let held = std::mem::take(&mut self.held);
            if !focused {
                for notice in held {
                    self.show(notice);
                }
            }
        }
    }

    /// Whether the hub asked for the window's attention since the last call.
    pub fn take_attention(&mut self) -> bool {
        std::mem::take(&mut self.attention)
    }

    /// Returns the error the first time one is reported in a run, and `None` after.
    pub fn failed(&mut self, error: String) -> Option<String> {
        if std::mem::replace(&mut self.failed, true) {
            None
        } else {
            Some(error)
        }
    }

    /// Whether a notice shows for the key.
    #[must_use]
    pub fn is_shown(&self, key: &NoticeKey) -> bool {
        self.shown.contains_key(key)
    }

    fn show(&mut self, notice: Notice) {
        if self.shown.get(&notice.key) == Some(&notice) {
            return;
        }
        self.shown.insert(notice.key.clone(), notice.clone());
        self.notifier.show(notice);
        self.attention = true;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::ids::SessionId;
    use crate::notifier::NoNotifier;
    use crate::testing::{NotifierCall, RecordingNotifier};

    fn hub() -> (Notifications, RecordingNotifier, Vec<SessionId>) {
        let rec = RecordingNotifier::new();
        let hub = Notifications::new(Box::new(rec.clone()));
        (hub, rec, (0..3).map(|_| SessionId::new()).collect())
    }

    fn notice(ids: &[SessionId], n: usize) -> Notice {
        Notice {
            key: NoticeKey::Session(ids[n].clone()),
            summary: format!("s{n}"),
            body: format!("b{n}"),
        }
    }

    #[test]
    fn tags_round_trip() {
        let key = NoticeKey::Session(SessionId::new());
        assert!(key.tag().starts_with("session:"));
        assert_eq!(NoticeKey::from_tag(&key.tag()), Some(key));
        assert_eq!(NoticeKey::from_tag("session:nope"), None);
        assert_eq!(NoticeKey::Update.tag(), "update");
        assert_eq!(NoticeKey::from_tag("update"), Some(NoticeKey::Update));
        assert_eq!(NoticeKey::from_tag("updates"), None);
    }

    #[test]
    fn no_notifier_does_nothing() {
        let mut n = NoNotifier;
        let ids = [SessionId::new()];
        n.show(notice(&ids, 0));
        n.withdraw(&NoticeKey::Session(ids[0].clone()));
    }

    #[test]
    fn held_until_the_first_focus_report_then_shown_when_away() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.post(a.clone(), FocusRule::WhenAway);
        assert!(rec.calls().is_empty());
        hub.set_focused(false);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a)]);
        assert!(hub.take_attention());
        assert!(!hub.take_attention());
    }

    #[test]
    fn held_notices_are_dropped_when_the_first_report_is_focused() {
        let (mut hub, rec, ids) = hub();
        hub.post(notice(&ids, 0), FocusRule::WhenAway);
        hub.set_focused(true);
        hub.set_focused(false);
        assert!(rec.calls().is_empty());
        assert!(!hub.take_attention());
    }

    #[test]
    fn a_later_focus_report_does_not_show_anything() {
        let (mut hub, rec, ids) = hub();
        hub.set_focused(true);
        hub.post(notice(&ids, 0), FocusRule::WhenAway);
        hub.set_focused(false);
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn a_held_notice_for_a_key_is_replaced_by_a_newer_one() {
        let (mut hub, rec, ids) = hub();
        let mut a2 = notice(&ids, 0);
        a2.body = "other".into();
        hub.post(notice(&ids, 0), FocusRule::WhenAway);
        hub.post(a2.clone(), FocusRule::WhenAway);
        hub.set_focused(false);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a2)]);
    }

    #[test]
    fn nothing_shows_while_focused() {
        let (mut hub, rec, ids) = hub();
        hub.set_focused(true);
        hub.post(notice(&ids, 0), FocusRule::WhenAway);
        assert!(rec.calls().is_empty());
        assert!(!hub.take_attention());
    }

    #[test]
    fn a_stale_notice_is_withdrawn_when_its_key_changes_while_focused() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        let mut a2 = a.clone();
        a2.body = "other".into();
        hub.set_focused(false);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.set_focused(true);
        hub.post(a2, FocusRule::WhenAway);
        assert_eq!(
            rec.calls(),
            vec![
                NotifierCall::Show(a.clone()),
                NotifierCall::Withdraw(a.key.clone())
            ]
        );
        assert!(!hub.is_shown(&a.key));
    }

    #[test]
    fn an_equal_notice_while_focused_keeps_the_shown_one() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.set_focused(false);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.set_focused(true);
        hub.post(a.clone(), FocusRule::WhenAway);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a.clone())]);
        assert!(hub.is_shown(&a.key));
    }

    #[test]
    fn always_shows_even_while_focused() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.set_focused(true);
        hub.post(a.clone(), FocusRule::Always);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a)]);
        assert!(hub.take_attention());
    }

    #[test]
    fn always_shows_before_the_focus_is_known_and_leaves_nothing_held() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.post(a.clone(), FocusRule::Always);
        hub.set_focused(false);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a)]);
    }

    #[test]
    fn the_same_notice_twice_shows_once() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.set_focused(false);
        hub.post(a.clone(), FocusRule::WhenAway);
        assert!(hub.take_attention());
        hub.post(a.clone(), FocusRule::WhenAway);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a)]);
        assert!(!hub.take_attention());
    }

    #[test]
    fn a_new_notice_for_the_key_replaces() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        let mut a2 = a.clone();
        a2.body = "other".into();
        hub.set_focused(false);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.post(a2.clone(), FocusRule::WhenAway);
        assert_eq!(
            rec.calls(),
            vec![NotifierCall::Show(a), NotifierCall::Show(a2)]
        );
    }

    #[test]
    fn withdraw_only_what_shows() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.set_focused(false);
        hub.withdraw(&a.key);
        assert!(rec.calls().is_empty());
        hub.post(a.clone(), FocusRule::WhenAway);
        assert!(hub.is_shown(&a.key));
        hub.withdraw(&a.key);
        assert_eq!(
            rec.calls(),
            vec![
                NotifierCall::Show(a.clone()),
                NotifierCall::Withdraw(a.key.clone())
            ]
        );
        assert!(!hub.is_shown(&a.key));
    }

    #[test]
    fn withdraw_drops_a_held_notice() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.withdraw(&a.key);
        hub.set_focused(false);
        assert!(rec.calls().is_empty());
    }

    #[test]
    fn withdraw_leaves_other_keys_alone() {
        let (mut hub, rec, ids) = hub();
        let (a, b) = (notice(&ids, 0), notice(&ids, 1));
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.post(b.clone(), FocusRule::WhenAway);
        hub.withdraw(&a.key);
        hub.set_focused(false);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(b)]);
    }

    #[test]
    fn replace_notifier_sends_later_calls_to_the_new_one() {
        let (mut hub, old, ids) = hub();
        let new = RecordingNotifier::new();
        hub.replace_notifier(Box::new(new.clone()));
        hub.set_focused(false);
        let a = notice(&ids, 0);
        hub.post(a.clone(), FocusRule::WhenAway);
        assert!(old.calls().is_empty());
        assert_eq!(new.calls(), vec![NotifierCall::Show(a)]);
    }

    #[test]
    fn replace_posts_nothing_when_nothing_is_held_or_shown() {
        let (mut hub, rec, ids) = hub();
        hub.set_focused(false);
        hub.replace(notice(&ids, 0), FocusRule::WhenAway);
        assert!(rec.calls().is_empty());
        assert!(!hub.is_shown(&notice(&ids, 0).key));
    }

    #[test]
    fn replace_updates_a_held_notice() {
        let (mut hub, rec, ids) = hub();
        let mut a2 = notice(&ids, 0);
        a2.body = "other".into();
        hub.post(notice(&ids, 0), FocusRule::WhenAway);
        hub.replace(a2.clone(), FocusRule::WhenAway);
        hub.set_focused(false);
        assert_eq!(rec.calls(), vec![NotifierCall::Show(a2)]);
    }

    #[test]
    fn replace_updates_a_shown_notice() {
        let (mut hub, rec, ids) = hub();
        let a = notice(&ids, 0);
        let mut a2 = a.clone();
        a2.body = "other".into();
        hub.set_focused(false);
        hub.post(a.clone(), FocusRule::WhenAway);
        hub.replace(a2.clone(), FocusRule::WhenAway);
        assert_eq!(
            rec.calls(),
            vec![NotifierCall::Show(a), NotifierCall::Show(a2)]
        );
    }

    #[test]
    fn only_the_first_failure_is_reported() {
        let (mut hub, _rec, _ids) = hub();
        assert_eq!(hub.failed("x".into()), Some("x".into()));
        assert_eq!(hub.failed("y".into()), None);
    }
}
