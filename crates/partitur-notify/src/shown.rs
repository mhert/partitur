//! The notices a backend without numbers of its own has shown, and which of their clicks count.
//!
//! The Windows and macOS backends do not get a number for a notification from the platform, so
//! [`Shown`] hands out its own: [`show`](Shown::show) numbers each notice and records it in the
//! shared [`Registry`] as the one shown for its key, in place of any before it.
//! [`withdraw`](Shown::withdraw) forgets the key. A click on any notice of a key counts while
//! that key is shown, whether the notice clicked is its newest or an older one the platform still
//! shows, and [`click`](Shown::click) turns it into [`NotifierEvent::Clicked`], without an
//! activation token, since neither platform gives one; a click after the
//! key was withdrawn is ignored. [`ended`](Shown::ended) forgets a notice the platform no longer
//! shows, unless a newer notice of its key took its place.
//!
//! The numbers count up from 1 and wrap around after `u32::MAX`; a number handed out again
//! replaces whatever it named, as the registry does for a platform's numbers.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use partitur_core::{NoticeKey, NotifierEvent};

use crate::registry::{self, Registry};

/// The notices shown, shared between a backend's threads.
#[derive(Debug, Default)]
pub(crate) struct Shown {
    registry: Mutex<Registry>,
    last: AtomicU32,
}

impl Shown {
    /// Records a new notice for `key` in place of any before it and returns its number.
    pub(crate) fn show(&self, key: NoticeKey) -> u32 {
        let id = self.last.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        registry::lock(&self.registry).shown(key, id);
        id
    }

    /// Forgets `key` and says whether a notice was shown for it.
    pub(crate) fn withdraw(&self, key: &NoticeKey) -> bool {
        registry::lock(&self.registry).remove(key).is_some()
    }

    /// What a click on a notice of `key` reports: [`NotifierEvent::Clicked`] while the key is
    /// shown, else nothing.
    pub(crate) fn click(&self, key: &NoticeKey) -> Option<NotifierEvent> {
        registry::lock(&self.registry)
            .id(key)
            .map(|_| NotifierEvent::Clicked {
                key: key.clone(),
                token: None,
            })
    }

    /// Forgets the notice numbered `id`, which the platform no longer shows. macOS never tells
    /// when a notification is gone, so only Windows calls this.
    #[cfg(any(windows, test))]
    pub(crate) fn ended(&self, id: u32) {
        registry::lock(&self.registry).closed(id);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::SessionId;

    use super::*;

    fn key() -> NoticeKey {
        NoticeKey::Session(SessionId::new())
    }

    #[test]
    fn numbers_count_up_from_one() {
        let shown = Shown::default();
        assert_eq!(shown.show(key()), 1);
        assert_eq!(shown.show(key()), 2);
    }

    #[test]
    fn numbers_wrap_around_after_the_last() {
        let shown = Shown {
            last: AtomicU32::new(u32::MAX),
            ..Shown::default()
        };
        assert_eq!(shown.show(key()), 0);
        assert_eq!(shown.show(key()), 1);
    }

    #[test]
    fn a_click_on_a_shown_key_counts() {
        let shown = Shown::default();
        let key = key();
        shown.show(key.clone());
        assert_eq!(
            shown.click(&key),
            Some(NotifierEvent::Clicked { key, token: None })
        );
    }

    #[test]
    fn a_click_on_an_unknown_key_is_ignored() {
        let shown = Shown::default();
        shown.show(key());
        assert_eq!(shown.click(&key()), None);
    }

    #[test]
    fn a_click_after_a_withdrawal_is_ignored() {
        let shown = Shown::default();
        let key = key();
        shown.show(key.clone());
        assert!(shown.withdraw(&key));
        assert_eq!(shown.click(&key), None);
        assert!(!shown.withdraw(&key));
    }

    #[test]
    fn a_withdrawal_of_an_unknown_key_finds_nothing() {
        let shown = Shown::default();
        assert!(!shown.withdraw(&key()));
    }

    #[test]
    fn a_click_on_an_older_notice_of_a_shown_key_counts() {
        let shown = Shown::default();
        let key = key();
        let older = shown.show(key.clone());
        shown.show(key.clone());
        shown.ended(older);
        assert_eq!(
            shown.click(&key),
            Some(NotifierEvent::Clicked { key, token: None })
        );
    }

    #[test]
    fn an_ended_notice_forgets_its_key() {
        let shown = Shown::default();
        let key = key();
        let id = shown.show(key.clone());
        shown.ended(id);
        assert_eq!(shown.click(&key), None);
        assert!(!shown.withdraw(&key));
    }
}
