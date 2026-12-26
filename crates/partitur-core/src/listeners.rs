//! What is called after a value changed that the app shares with an adapter, such as
//! [`ToolNotes`](crate::ToolNotes). The value keeps its [`Listeners`] and calls them itself once
//! it holds none of its locks any more. Whoever listens holds a [`Listening`] for as long as it
//! wants to be called.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

type Listener = Arc<dyn Fn() + Send + Sync>;

/// The listeners of one shared value, in the order they were added.
#[derive(Default)]
pub(crate) struct Listeners(Arc<Mutex<Registered>>);

/// The listeners under the numbers they were given, which only grow.
#[derive(Default)]
struct Registered {
    next: u64,
    listeners: BTreeMap<u64, Listener>,
}

impl Listeners {
    /// Has `listener` called until what this returns is dropped.
    pub(crate) fn add(&self, listener: impl Fn() + Send + Sync + 'static) -> Listening {
        let mut registered = locked(&self.0);
        let number = registered.next;
        registered.next += 1;
        registered.listeners.insert(number, Arc::new(listener));
        Listening {
            registered: Arc::downgrade(&self.0),
            number,
        }
    }

    /// Calls every listener on this thread, with no lock held, so a listener may even add
    /// another, which is not called this time, or drop one, which is not called any more.
    pub(crate) fn call(&self) {
        let numbers: Vec<u64> = locked(&self.0).listeners.keys().copied().collect();
        for number in numbers {
            let listener = locked(&self.0).listeners.get(&number).cloned();
            if let Some(listener) = listener {
                listener();
            }
        }
    }
}

/// The list, also after a holder panicked: each change of it is whole.
fn locked(registered: &Mutex<Registered>) -> MutexGuard<'_, Registered> {
    registered.lock().unwrap_or_else(PoisonError::into_inner)
}

impl fmt::Debug for Listeners {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Listeners({})", locked(&self.0).listeners.len())
    }
}

/// A listener that is called until this is dropped. A call that is under way on another thread then
/// may still end after that.
#[must_use = "dropping it ends the listening"]
pub struct Listening {
    /// Gone with the value that was listened to.
    registered: Weak<Mutex<Registered>>,
    number: u64,
}

impl fmt::Debug for Listening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Listening").field(&self.number).finish()
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        let Some(registered) = self.registered.upgrade() else {
            return;
        };
        let listener = locked(&registered).listeners.remove(&self.number);
        // Without the lock, since what the listener holds may listen too.
        drop(listener);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// The names of the listeners that were called.
    type Called = Arc<Mutex<Vec<&'static str>>>;

    fn notes(called: &Called, name: &'static str) -> impl Fn() + Send + Sync + 'static {
        let called = Arc::clone(called);
        move || called.lock().unwrap().push(name)
    }

    #[test]
    fn every_listener_is_called_in_order_and_may_add_another() {
        let listeners = Arc::new(Listeners::default());
        let called = Called::default();
        let added = Arc::new(Mutex::new(Vec::new()));
        let _held = ["first", "second"].map(|name| {
            let (again, added) = (Arc::clone(&listeners), Arc::clone(&added));
            let note = notes(&called, name);
            let late = Arc::clone(&called);
            listeners.add(move || {
                note();
                added.lock().unwrap().push(again.add(notes(&late, "late")));
            })
        });

        listeners.call();

        assert_eq!(*called.lock().unwrap(), ["first", "second"]);
        assert_eq!(format!("{listeners:?}"), "Listeners(4)");
    }

    #[test]
    fn a_dropped_listener_is_not_called() {
        let listeners = Listeners::default();
        let called = Called::default();
        let first = listeners.add(notes(&called, "first"));
        let second = listeners.add(notes(&called, "second"));
        assert_eq!(format!("{second:?}"), "Listening(1)");

        drop(first);
        listeners.call();
        assert_eq!(*called.lock().unwrap(), ["second"]);
        assert_eq!(format!("{listeners:?}"), "Listeners(1)");

        // The number of the first is not given again, so nothing else can end the third.
        let _third = listeners.add(notes(&called, "third"));
        drop(second);
        listeners.call();
        assert_eq!(*called.lock().unwrap(), ["second", "third"]);
    }

    #[test]
    fn a_listener_may_drop_another_while_it_is_called() {
        let listeners = Listeners::default();
        let called = Called::default();
        let held = Arc::new(Mutex::new(None));
        let _first = listeners.add({
            let (note, held) = (notes(&called, "first"), Arc::clone(&held));
            move || {
                note();
                drop(held.lock().unwrap().take());
            }
        });
        *held.lock().unwrap() = Some(listeners.add(notes(&called, "second")));

        listeners.call();

        assert_eq!(*called.lock().unwrap(), ["first"]);
    }

    #[test]
    fn a_listening_may_outlive_what_it_listens_to() {
        let listeners = Listeners::default();
        let listening = listeners.add(|| ());

        drop(listeners);

        drop(listening);
    }
}
