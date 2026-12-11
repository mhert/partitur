//! Desktop notifications: the platform adapter behind core's [`Notifier`] port.
//!
//! [`start`] gives the notifier of the platform Partitur runs on and the receiver of what it
//! reports, clicks and failures, as [`NotifierEvent`]s. No method of the notifier blocks the
//! caller: it queues the command for a thread of its own and returns at once.
//!
//! On Linux the notifier talks to the desktop's notification service over D-Bus
//! ([`linux::DbusNotifier`]): a worker thread, `notify-dbus`, makes the calls, and a second
//! thread, `notify-dbus-signals`, reads the service's signals. Both end once the notifier is
//! dropped.
//!
//! On Windows the notifier shows toasts under the application id `mhert.partitur`
//! (`windows::ToastNotifier`): a worker thread, `notify-toast`, makes the calls and ends once the
//! notifier is dropped. On macOS it posts notifications through the notification centre of the
//! bundle it runs from (`macos::MacNotifier`): a worker thread, `notify-mac`, makes the calls and
//! ends once the notifier is dropped, a newer notice replaces the one shown for its key and a
//! withdrawn one is taken away. Neither of these two runs on Linux; their modules say what was
//! checked by hand on their platform. The macOS worker's rules are in `center`, which is tested
//! against a fake centre on every host.
//!
//! A platform without a backend gets [`NoNotifier`](partitur_core::NoNotifier), which shows
//! nothing, and a receiver that never yields anything.

#[cfg(any(target_os = "macos", test))]
mod center;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
mod registry;
#[cfg(any(target_os = "macos", windows, test))]
mod shown;
#[cfg(any(windows, test))]
mod toast;
#[cfg(windows)]
pub mod windows;

use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::{Notifier, NotifierEvent};

/// Starts the platform's notifier, on Linux on the session bus, and returns it with the
/// receiver of what it reports. On Windows this also sets the process's application id, so it
/// belongs before the window opens.
pub fn start() -> (Box<dyn Notifier>, UnboundedReceiver<NotifierEvent>) {
    #[cfg(target_os = "linux")]
    {
        let (notifier, events) = linux::DbusNotifier::start_on(None);
        (Box::new(notifier), events)
    }
    #[cfg(windows)]
    {
        let (notifier, events) = windows::ToastNotifier::start();
        (Box::new(notifier), events)
    }
    #[cfg(target_os = "macos")]
    {
        let (notifier, events) = macos::MacNotifier::start();
        (Box::new(notifier), events)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let (_, events) = futures::channel::mpsc::unbounded();
        (Box::new(partitur_core::NoNotifier), events)
    }
}

#[cfg(all(test, not(any(target_os = "linux", target_os = "macos", windows))))]
mod tests {
    #![allow(clippy::unwrap_used)]

    use futures::channel::mpsc::TryRecvError;

    #[test]
    fn without_a_backend_the_events_have_ended() {
        let (_notifier, mut events) = super::start();
        assert!(matches!(events.try_recv(), Err(TryRecvError::Closed)));
    }
}
