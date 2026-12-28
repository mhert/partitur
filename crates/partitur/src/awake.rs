//! Keeping this computer from going to sleep while somebody needs it awake.
//!
//! [`Awake`] is shared by everybody who may need the computer awake; each of them holds a
//! [`Held`] for as long as they do. The first holder asks systemd-logind over the system bus for
//! a lock (`Inhibit` with what `sleep`, who `Partitur`, why `a paired computer is connected` and
//! mode `block`), which keeps the computer from suspending and hibernating, whoever asks for it.
//! The screen still locks and turns off. logind answers with a file descriptor, and the lock lasts
//! for as long as that is open: the connection to the bus is closed right after the call, and when
//! the last holder lets go the descriptor is closed, so the computer's own sleep settings apply
//! again. The next first holder asks anew.
//!
//! A lock that cannot be had does not keep anybody from their work: [`Awake::hold`] returns a
//! [`Held`] all the same, and the log says why, once for as long as the same trouble lasts. Only
//! Linux has logind; elsewhere no lock is ever had, and the log says so.
//!
//! [`Awake::hold`] waits for logind's answer, at most ten seconds, so it is called where waiting
//! does no harm. The call is made while the state is locked, and only when nobody holds a
//! [`Held`]: so a second holder that comes meanwhile waits for the answer, but letting go of a
//! [`Held`], which is no more than counting down and closing a descriptor, never waits for it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::compose::chain;
use crate::told::Told;

#[cfg(target_os = "linux")]
mod logind;
#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(target_os = "linux")]
use logind::{Lock, take_lock};

/// Why the computer may go to sleep all the same.
#[derive(Debug, thiserror::Error)]
enum SleepLockError {
    #[cfg(target_os = "linux")]
    #[error("could not reach the system bus")]
    Connect(#[source] zbus::Error),
    #[cfg(target_os = "linux")]
    #[error("systemd-logind did not block sleep")]
    Inhibit(#[source] zbus::Error),
    #[cfg(not(target_os = "linux"))]
    #[error("only Linux has systemd-logind")]
    Unsupported,
}

/// What nobody but Linux can hold.
#[cfg(not(target_os = "linux"))]
type Lock = std::convert::Infallible;

#[cfg(not(target_os = "linux"))]
fn take_lock(_address: Option<&str>) -> Result<Lock, SleepLockError> {
    Err(SleepLockError::Unsupported)
}

/// Keeps the computer awake while anybody holds a [`Held`] of it.
#[derive(Debug, Clone)]
pub(crate) struct Awake {
    shared: Arc<Mutex<Shared>>,
}

/// What every holder shares.
#[derive(Debug)]
struct Shared {
    /// The bus logind is on, or `None` for the system bus.
    address: Option<String>,
    holders: usize,
    /// Open while the computer is kept awake.
    lock: Option<Lock>,
    told: Told,
}

impl Awake {
    /// Asks logind on the system bus, which `DBUS_SYSTEM_BUS_ADDRESS` may name.
    pub(crate) fn on_system_bus() -> Self {
        Self::with(None)
    }

    /// Asks logind on the bus at `address`.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn on(address: String) -> Self {
        Self::with(Some(address))
    }

    fn with(address: Option<String>) -> Self {
        let shared = Shared {
            address,
            holders: 0,
            lock: None,
            told: Told::default(),
        };
        Self {
            shared: Arc::new(Mutex::new(shared)),
        }
    }

    /// Keeps the computer awake until what it returns is dropped, as the module doc has it.
    pub(crate) fn hold(&self) -> Held {
        let mut shared = lock(&self.shared);
        shared.holders += 1;
        if shared.holders == 1 {
            let (lock, error) = match take_lock(shared.address.as_deref()) {
                Ok(lock) => (Some(lock), None),
                Err(error) => (None, Some(chain(&error))),
            };
            shared.lock = lock;
            if let Some(error) = shared.told.news(error) {
                tracing::warn!(%error, "the computer may go to sleep while a client is connected");
            }
        }
        Held {
            shared: Arc::clone(&self.shared),
        }
    }
}

/// Keeps the computer awake until it is dropped.
#[derive(Debug)]
pub(crate) struct Held {
    shared: Arc<Mutex<Shared>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut shared = lock(&self.shared);
        shared.holders = shared.holders.saturating_sub(1);
        if shared.holders == 0 {
            shared.lock = None;
        }
    }
}

/// The shared state. What a panic left there is only a count and a descriptor.
fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
