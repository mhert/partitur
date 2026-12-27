//! The port to the hosts, the other computers whose agents, git and files are used from here.
//!
//! [`HostLinks`] is a command port: a method queues a command and returns at once, and the outcome
//! arrives later as a [`HostEvent`](crate::HostEvent). A host has to be paired before it can be
//! connected. Pairing takes the code that the host shows, and what comes of it, the host's
//! certificate, is kept behind the port and never seen here.
//!
//! Every connection has a [`HostLinkId`], which its events carry. The end of a connection may be
//! told after the next one was asked for, and by the number it is told from that one's.

use std::fmt;

use crate::ids::{HostId, HostLinkId};
use crate::net_address::NetAddress;

/// A host and where it is reached.
///
/// ```
/// use partitur_core::{HostId, HostTarget};
///
/// let host = HostTarget {
///     host: HostId::try_from("host")?,
///     address: "10.0.0.7".parse()?,
/// };
/// assert_eq!(host.address.to_string(), "10.0.0.7");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostTarget {
    /// The host.
    pub host: HostId,
    /// Where it is reached.
    pub address: NetAddress,
}

/// What the user typed as a pairing code. Whoever knows a code that is still valid can pair, so it
/// is not shown by `Debug`.
///
/// ```
/// use partitur_core::TypedCode;
///
/// let code = TypedCode::new("ABCD-EFGH");
///
/// assert_eq!(code.as_str(), "ABCD-EFGH");
/// assert_eq!(format!("{code:?}"), "TypedCode");
/// ```
#[derive(Clone, PartialEq, Eq, Default)]
pub struct TypedCode(String);

impl TypedCode {
    /// The code as it was typed.
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// What was typed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for TypedCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TypedCode")
    }
}

/// The command port to the hosts. Every method queues a command and returns at once. The commands
/// are carried out in their order, but a pairing does not hold up those after it.
pub trait HostLinks: Send {
    /// Connects to `to` as the connection `link`. It ends in
    /// [`HostEvent::Connected`](crate::HostEvent::Connected) or
    /// [`Lost`](crate::HostEvent::Lost), and after the first in the second. A connection to that
    /// host there is already is closed before.
    fn connect(&self, link: HostLinkId, to: HostTarget);

    /// Pairs with `to`, where `code` was shown. It ends in
    /// [`HostEvent::Paired`](crate::HostEvent::Paired) or
    /// [`PairingFailed`](crate::HostEvent::PairingFailed). An earlier pairing stays until this one
    /// has replaced it.
    fn pair(&self, to: HostTarget, code: TypedCode);

    /// Closes the connection to `host`, if there is one.
    fn disconnect(&self, host: &HostId);

    /// Closes the connection to `host`, and forgets that it was paired.
    fn forget(&self, host: &HostId);
}

/// The port of an app that has no hosts. It does nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHostLinks;

impl HostLinks for NoHostLinks {
    fn connect(&self, _: HostLinkId, _: HostTarget) {}

    fn pair(&self, _: HostTarget, _: TypedCode) {}

    fn disconnect(&self, _: &HostId) {}

    fn forget(&self, _: &HostId) {}
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_port_without_hosts_takes_every_command() {
        let (links, host) = (NoHostLinks, crate::testing::host("host"));
        let to = HostTarget {
            host: host.clone(),
            address: "host.test".parse().unwrap(),
        };

        links.connect(HostLinkId(1), to.clone());
        links.pair(to, TypedCode::new("code"));
        links.disconnect(&host);
        links.forget(&host);
    }

    #[test]
    fn a_typed_code_is_not_shown() {
        let code = TypedCode::new("ABCD-EFGH");

        assert_eq!(format!("{code:?} {code:#?}"), "TypedCode TypedCode");
        assert_eq!(format!("{:?}", Some(code)), "Some(TypedCode)");
    }
}
