//! Which notification the desktop shows for which key.
//!
//! A platform names a shown notification by a number of its own. The [`Registry`] maps each
//! [`NoticeKey`] to the number of the notification shown for it and back, so a newer notice
//! replaces the older, a withdrawn key finds what to close and a click on a number finds its
//! key. A key holds at most one number and a number at most one key: showing a key again forgets
//! its old number, and a number the platform hands out again forgets the key it named before.
//!
//! The registry is shared between the threads of a backend behind a mutex; [`lock`] takes it
//! and treats a lock poisoned by a thread that panicked as an empty registry.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use partitur_core::NoticeKey;

/// The notifications shown, by key and by the platform's number.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    ids: HashMap<NoticeKey, u32>,
    keys: HashMap<u32, NoticeKey>,
}

impl Registry {
    /// Records that the notification numbered `id` shows for `key`.
    pub(crate) fn shown(&mut self, key: NoticeKey, id: u32) {
        if let Some(before) = self.keys.remove(&id) {
            self.ids.remove(&before);
        }
        if let Some(old) = self.ids.insert(key.clone(), id) {
            self.keys.remove(&old);
        }
        self.keys.insert(id, key);
    }

    /// The number of the notification shown for `key`.
    pub(crate) fn id(&self, key: &NoticeKey) -> Option<u32> {
        self.ids.get(key).copied()
    }

    /// Forgets `key` and returns the number of its notification.
    pub(crate) fn remove(&mut self, key: &NoticeKey) -> Option<u32> {
        let id = self.ids.remove(key)?;
        self.keys.remove(&id);
        Some(id)
    }

    /// The key the notification numbered `id` shows for.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only D-Bus reports clicks by number")
    )]
    pub(crate) fn key(&self, id: u32) -> Option<NoticeKey> {
        self.keys.get(&id).cloned()
    }

    /// Forgets the notification numbered `id`, which the platform closed.
    #[cfg(any(target_os = "linux", windows, test))]
    pub(crate) fn closed(&mut self, id: u32) {
        if let Some(key) = self.keys.remove(&id) {
            self.ids.remove(&key);
        }
    }
}

/// Takes the shared registry, emptied if a thread panicked while holding it.
pub(crate) fn lock(registry: &Mutex<Registry>) -> MutexGuard<'_, Registry> {
    registry.lock().unwrap_or_else(|poisoned| {
        registry.clear_poison();
        let mut guard = poisoned.into_inner();
        *guard = Registry::default();
        guard
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::sync::Arc;

    use partitur_core::SessionId;

    use super::*;

    fn key() -> NoticeKey {
        NoticeKey::Session(SessionId::new())
    }

    #[test]
    fn a_shown_key_maps_both_ways() {
        let mut registry = Registry::default();
        let key = key();
        registry.shown(key.clone(), 7);
        assert_eq!(registry.id(&key), Some(7));
        assert_eq!(registry.key(7), Some(key));
    }

    #[test]
    fn remove_forgets_both_ways() {
        let mut registry = Registry::default();
        let key = key();
        registry.shown(key.clone(), 7);
        assert_eq!(registry.remove(&key), Some(7));
        assert_eq!(registry.id(&key), None);
        assert_eq!(registry.key(7), None);
        assert_eq!(registry.remove(&key), None);
    }

    #[test]
    fn closed_forgets_the_key_of_that_id() {
        let mut registry = Registry::default();
        let (first, second) = (key(), key());
        registry.shown(first.clone(), 1);
        registry.shown(second.clone(), 2);
        registry.closed(1);
        assert_eq!(registry.id(&first), None);
        assert_eq!(registry.key(1), None);
        assert_eq!(registry.id(&second), Some(2));
        assert_eq!(registry.key(2), Some(second));
    }

    #[test]
    fn a_second_show_of_a_key_replaces_its_old_id() {
        let mut registry = Registry::default();
        let key = key();
        registry.shown(key.clone(), 1);
        registry.shown(key.clone(), 2);
        assert_eq!(registry.id(&key), Some(2));
        assert_eq!(registry.key(1), None);
        assert_eq!(registry.key(2), Some(key));
    }

    #[test]
    fn a_second_show_with_the_same_id_keeps_it() {
        let mut registry = Registry::default();
        let key = key();
        registry.shown(key.clone(), 1);
        registry.shown(key.clone(), 1);
        assert_eq!(registry.id(&key), Some(1));
        assert_eq!(registry.key(1), Some(key));
    }

    #[test]
    fn an_id_handed_out_again_forgets_the_key_it_named() {
        let mut registry = Registry::default();
        let (first, second) = (key(), key());
        registry.shown(first.clone(), 1);
        registry.shown(second.clone(), 1);
        assert_eq!(registry.id(&first), None);
        assert_eq!(registry.id(&second), Some(1));
        assert_eq!(registry.key(1), Some(second));
    }

    #[test]
    fn a_poisoned_registry_is_taken_as_an_empty_one() {
        let registry = Arc::new(Mutex::new(Registry::default()));
        let key = key();
        lock(&registry).shown(key.clone(), 1);
        let holder = Arc::clone(&registry);
        let _ = std::thread::spawn(move || {
            let _guard = holder.lock().unwrap();
            panic!("poison the registry");
        })
        .join();
        assert!(registry.is_poisoned());
        assert_eq!(lock(&registry).id(&key), None);
        assert!(!registry.is_poisoned());
    }
}
