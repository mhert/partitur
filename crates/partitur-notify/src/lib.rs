//! Desktop notifications: the platform adapter behind core's [`Notifier`] port.
//!
//! [`start`] gives the notifier of the platform Partitur runs on and the receiver of what it
//! reports, clicks and failures, as [`NotifierEvent`]s. No method of the notifier blocks the
//! caller: it queues the command for a thread of its own and returns at once.
//!
//! On Linux the notifier talks to the desktop's notification service over D-Bus
//! ([`linux::DbusNotifier`]): a worker thread, `notify-dbus`, makes the calls, and a second
//! thread, `notify-dbus-signals`, reads the service's signals. Both end once the notifier is
//! dropped. A platform without a backend gets [`NoNotifier`](partitur_core::NoNotifier), which
//! shows nothing, and a receiver that never yields anything.

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
mod registry;

use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::{Notifier, NotifierEvent};

/// Starts the platform's notifier, on Linux on the session bus, and returns it with the
/// receiver of what it reports.
pub fn start() -> (Box<dyn Notifier>, UnboundedReceiver<NotifierEvent>) {
    #[cfg(target_os = "linux")]
    {
        let (notifier, events) = linux::DbusNotifier::start_on(None);
        (Box::new(notifier), events)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (_, events) = futures::channel::mpsc::unbounded();
        (Box::new(partitur_core::NoNotifier), events)
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use futures::channel::mpsc::TryRecvError;

    #[test]
    fn without_a_backend_the_events_have_ended() {
        let (_notifier, mut events) = super::start();
        assert!(matches!(events.try_recv(), Err(TryRecvError::Closed)));
    }
}
