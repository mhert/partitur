//! What is called after a value changed that the app shares with an adapter, such as
//! [`ToolNotes`](crate::ToolNotes). The value keeps its [`Listeners`] and calls them itself once
//! it holds none of its locks any more.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Listener = Arc<dyn Fn() + Send + Sync>;

/// The listeners of one shared value, in the order they were added. None is ever removed.
#[derive(Default)]
pub(crate) struct Listeners(Mutex<Vec<Listener>>);

impl Listeners {
    pub(crate) fn add(&self, listener: impl Fn() + Send + Sync + 'static) {
        self.locked().push(Arc::new(listener));
    }

    /// Calls every listener on this thread, with no lock held, so a listener may even add
    /// another.
    pub(crate) fn call(&self) {
        let listeners = self.locked().clone();
        for listener in listeners {
            listener();
        }
    }

    /// The list, also after a holder panicked: nothing but a push or a clone happens under it.
    fn locked(&self) -> MutexGuard<'_, Vec<Listener>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl fmt::Debug for Listeners {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Listeners({})", self.locked().len())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_listener_is_called_in_order_and_may_add_another() {
        let listeners = Arc::new(Listeners::default());
        let called = Arc::new(Mutex::new(Vec::new()));
        for name in ["first", "second"] {
            let (again, called) = (Arc::clone(&listeners), Arc::clone(&called));
            listeners.add(move || {
                called.lock().unwrap().push(name);
                again.add(|| ());
            });
        }

        listeners.call();

        assert_eq!(*called.lock().unwrap(), ["first", "second"]);
        assert_eq!(format!("{listeners:?}"), "Listeners(4)");
    }
}
