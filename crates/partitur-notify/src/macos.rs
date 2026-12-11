//! Notifications on macOS through `UNUserNotificationCenter`, as the application bundle
//! Partitur runs from.
//!
//! [`MacNotifier`] is the [`CenterNotifier`] over the application's notification centre: one
//! worker thread, `notify-mac`, carries out every command, and no call blocks. A notice is
//! posted with the summary as its title and the body as its text, under its key's tag as the
//! request's identifier, so a newer notice for a key replaces the older one, and withdrawing a
//! key takes its notification away, delivered or pending. The centre's delegate reports a
//! click on a notification as [`NotifierEvent::Clicked`] while its key is shown.
//!
//! The worker reaches the centre before its first command, which asks the user once to allow
//! notifications. A refusal, and every notification the centre could not show, is reported as
//! [`NotifierEvent::Failed`].
//!
//! A run outside the application bundle, such as `cargo run`, has no notification centre: it
//! shows no notice at all, and each notice reports that one failure again, which the UI shows
//! once and logs.
//!
//! Dropping the notifier closes the command queue and does not wait. The notifications it
//! showed stay in the Notification Center.
//!
//! The rules above (one identifier per key, replace, withdraw, which clicks count, how failures
//! are reported) are those of [`CenterNotifier`], tested against a fake centre on every host.
//! The centre itself, `partitur_notify_mac`, could not be run from Linux, where it was only
//! type-checked for macOS; that crate says what is to be checked by hand.

use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent};
use partitur_notify_mac::{Handlers, UserNotifications};

use crate::center::{Center, CenterNotifier, Reports};

/// The name of the worker thread.
const THREAD_NAME: &str = "notify-mac";

/// The [`Notifier`] over macOS's notification centre.
#[derive(Debug)]
pub struct MacNotifier(CenterNotifier);

impl MacNotifier {
    /// Starts the worker and returns the notifier with the receiver of what it reports.
    #[must_use]
    pub fn start() -> (Self, UnboundedReceiver<NotifierEvent>) {
        let (notifier, events) = CenterNotifier::start(THREAD_NAME, connect);
        (Self(notifier), events)
    }
}

impl Notifier for MacNotifier {
    fn show(&mut self, notice: Notice) {
        self.0.show(notice);
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        self.0.withdraw(key);
    }
}

/// The application's notification centre reporting to `reports`, or why there is none.
fn connect(reports: Reports) -> Result<UserNotifications, String> {
    let (clicks, failures) = (reports.clone(), reports);
    UserNotifications::connect(Handlers {
        clicked: Box::new(move |identifier| clicks.clicked(identifier)),
        failed: Box::new(move |identifier, reason| match identifier {
            Some(identifier) => failures.failed(identifier, reason),
            None => failures.refused(reason),
        }),
    })
    .map_err(|error| error.to_string())
}

impl Center for UserNotifications {
    fn post(&mut self, identifier: &str, title: &str, body: &str) -> Result<(), String> {
        UserNotifications::post(self, identifier, title, body);
        Ok(())
    }

    fn remove(&mut self, identifier: &str) {
        UserNotifications::remove(self, identifier);
    }
}
