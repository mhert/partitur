//! Whether agents are offered the `show_html` tool, which needs a widget engine to render the
//! page. The application switches it on once an engine runs, and the tool server reads it when a
//! session lists or calls its tools, on the server's own thread; clones of an [`HtmlOffer`]
//! share the one switch.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the tool server offers `show_html`. Off until [`HtmlOffer::enable`]; clones share the
/// one switch.
#[derive(Debug, Clone, Default)]
pub struct HtmlOffer(Arc<AtomicBool>);

impl HtmlOffer {
    /// Starts offering `show_html`.
    pub fn enable(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether `show_html` is offered.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_is_off_until_a_clone_of_it_is_enabled() {
        let offer = HtmlOffer::default();
        assert!(!offer.enabled());

        offer.clone().enable();

        assert!(offer.enabled());
    }
}
