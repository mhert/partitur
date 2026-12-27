//! The call to systemd-logind that blocks sleep, as the module doc of [`awake`](super) has it.

use std::os::fd::OwnedFd;
use std::time::Duration;

use zbus::block_on;
use zbus::connection::Builder;

use super::SleepLockError;

/// The longest the call may take before it counts as failed.
const CALL_LIMIT: Duration = Duration::from_secs(10);

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// What is blocked, by whom, why and how, in the order `Inhibit` takes them.
pub(super) const INHIBIT: (&str, &str, &str, &str) = (
    "sleep",
    "Partitur",
    "a paired computer is connected",
    "block",
);

/// The lock logind hands out: it lasts while this is open.
pub(super) type Lock = OwnedFd;

/// Asks logind on the bus at `address`, or on the system bus, to block sleep.
///
/// # Errors
///
/// Fails when the bus cannot be reached, and when logind does not answer with a lock in time.
pub(super) fn take_lock(address: Option<&str>) -> Result<Lock, SleepLockError> {
    let builder = match address {
        Some(address) => Builder::address(address),
        None => Builder::system(),
    };
    block_on(async {
        let connection = builder
            .method_timeout(CALL_LIMIT)
            .build()
            .await
            .map_err(SleepLockError::Connect)?;
        let answer = connection
            .call_method(Some(SERVICE), PATH, Some(MANAGER), "Inhibit", &INHIBIT)
            .await
            .map_err(SleepLockError::Inhibit)?;
        let lock: zbus::OwnedFd = answer
            .body()
            .deserialize()
            .map_err(SleepLockError::Inhibit)?;
        Ok(lock.into())
    })
}
