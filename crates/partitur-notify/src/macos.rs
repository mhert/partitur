//! Notifications on macOS through `mac-notification-sys`, as the application `mhert.partitur`.
//!
//! [`MacNotifier`] starts a thread of its own, `notify-mac`, for every notice it shows, and the
//! call returns at once. The first of these threads sets the application the notifications come
//! from to the bundle id `mhert.partitur`, once for the process; a failure to set it is kept and
//! reported by every later notice too. Each thread then delivers its notice with the summary as
//! the title and the body as the message, without a main button, and waits for it: a click on
//! the notice is reported as [`NotifierEvent::Clicked`] while its key is shown ([`Shown`]), and
//! the thread ends once the notice is clicked, dismissed or gone from the Notification Center.
//! So each notice keeps one thread waiting for as long as it is on screen. A notice that cannot
//! be delivered is reported as [`NotifierEvent::Failed`].
//!
//! Setting the application fails for a run outside the bundle, such as `cargo run`, since no
//! application with the bundle id `mhert.partitur` is found: such a run shows no notice at all,
//! and each notice reports that one failure again, which the UI shows once and logs.
//!
//! The crate offers no way to take a delivered notification away, so withdrawing only forgets
//! the key: the notice stays until the user dismisses it, and a click on it after that is
//! ignored. A newer notice for the same key does not replace the older one either; a click on
//! either counts while the key is shown.
//!
//! Dropping the notifier waits for nothing: a thread still waiting for its notice ends with the
//! process.
//!
//! None of this could be run from Linux, where the crate does not build for macOS (its build
//! script compiles Objective-C). Whether the ad hoc signed bundle may post at all, whether a
//! click arrives while the iced window runs the main run loop, and whether a dismissed notice
//! ends its thread are checked by hand on macOS.

use std::sync::{Arc, OnceLock};
use std::thread;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use mac_notification_sys::{Notification, NotificationResponse};
use partitur_core::{Notice, NoticeKey, Notifier, NotifierEvent};

use crate::shown::Shown;

/// The bundle id the notifications come from.
const APP_ID: &str = "mhert.partitur";

/// The outcome of setting the application, once for the process.
static APPLICATION: OnceLock<Result<(), String>> = OnceLock::new();

/// What went wrong showing a notification.
#[derive(Debug, thiserror::Error)]
enum MacError {
    #[error("could not show notifications as {APP_ID}: {0}")]
    Application(String),
    #[error("could not show a notification: {0}")]
    Show(mac_notification_sys::error::Error),
    #[error("could not start a notification thread: {0}")]
    Spawn(std::io::Error),
}

/// The [`Notifier`] over macOS notifications.
#[derive(Debug)]
pub struct MacNotifier {
    shown: Arc<Shown>,
    events: UnboundedSender<NotifierEvent>,
}

impl MacNotifier {
    /// Returns the notifier with the receiver of what it reports. Nothing is set up before the
    /// first notice.
    #[must_use]
    pub fn start() -> (Self, UnboundedReceiver<NotifierEvent>) {
        let (events, receiver) = unbounded();
        let notifier = Self {
            shown: Arc::new(Shown::default()),
            events,
        };
        (notifier, receiver)
    }
}

impl Notifier for MacNotifier {
    fn show(&mut self, notice: Notice) {
        let id = self.shown.show(notice.key.clone());
        let (shown, events) = (Arc::clone(&self.shown), self.events.clone());
        let spawned = thread::Builder::new()
            .name("notify-mac".to_owned())
            .spawn(move || deliver(&notice, id, &shown, &events));
        if let Err(error) = spawned {
            self.shown.ended(id);
            report(&self.events, &MacError::Spawn(error));
        }
    }

    fn withdraw(&mut self, key: &NoticeKey) {
        self.shown.withdraw(key);
    }
}

/// Sends a failure to the receiver, if it is still there.
fn report(events: &UnboundedSender<NotifierEvent>, error: &MacError) {
    let _ = events.unbounded_send(NotifierEvent::Failed(error.to_string()));
}

/// Delivers the notice numbered `id`, waits for it and reports a click on it.
fn deliver(notice: &Notice, id: u32, shown: &Shown, events: &UnboundedSender<NotifierEvent>) {
    match send(notice) {
        Ok(NotificationResponse::Click) => {
            if let Some(event) = shown.click(&notice.key) {
                let _ = events.unbounded_send(event);
            }
        }
        Ok(_) => {}
        Err(error) => report(events, &error),
    }
    shown.ended(id);
}

/// Sets the application once, then delivers `notice` and waits for what the user does with it.
fn send(notice: &Notice) -> Result<NotificationResponse, MacError> {
    APPLICATION
        .get_or_init(|| mac_notification_sys::set_application(APP_ID).map_err(|e| e.to_string()))
        .clone()
        .map_err(MacError::Application)?;
    let mut options = Notification::new();
    options.wait_for_click(true);
    mac_notification_sys::send_notification(&notice.summary, None, &notice.body, Some(&options))
        .map_err(MacError::Show)
}
