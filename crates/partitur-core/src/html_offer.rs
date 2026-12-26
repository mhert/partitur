//! Whether agents are offered the `show_html` tool, which needs a widget engine to render the
//! page. The application switches it on once an engine runs, and the tool server reads it when a
//! session lists or calls its tools, on the server's own thread; clones of an [`HtmlOffer`]
//! share the one switch. Whoever has to act on it, as the connection to a host does, listens with
//! [`HtmlOffer::on_change`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::listeners::{Listeners, Listening};

/// Whether the tool server offers `show_html`. Off until [`HtmlOffer::enable`]; clones share the
/// one switch and its listeners.
#[derive(Debug, Clone, Default)]
pub struct HtmlOffer(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    enabled: AtomicBool,
    listeners: Listeners,
}

impl HtmlOffer {
    /// Starts offering `show_html`.
    pub fn enable(&self) {
        let was_enabled = self.0.enabled.swap(true, Ordering::Relaxed);
        if !was_enabled {
            self.0.listeners.call();
        }
    }

    /// Calls `listener` after every change until what this returns is dropped, on the thread that
    /// made the change and with no lock held, so it may read the value. The offer changes once, when it is enabled.
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> Listening {
        self.0.listeners.add(listener)
    }

    /// Whether `show_html` is offered.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.0.enabled.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use super::*;

    #[test]
    fn an_offer_is_off_until_a_clone_of_it_is_enabled() {
        let offer = HtmlOffer::default();
        assert!(!offer.enabled());

        offer.clone().enable();

        assert!(offer.enabled());
    }

    #[test]
    fn a_listener_may_read_what_changed() {
        let offer = HtmlOffer::default();
        let read = Arc::new(Mutex::new(Vec::new()));
        let _listening = offer.on_change({
            let (offer, read) = (offer.clone(), Arc::clone(&read));
            move || read.lock().unwrap().push(offer.enabled())
        });
        assert!(read.lock().unwrap().is_empty());

        offer.clone().enable();
        assert_eq!(*read.lock().unwrap(), [true]);

        // Nothing changes any more.
        offer.enable();
        assert_eq!(*read.lock().unwrap(), [true]);
    }
}
