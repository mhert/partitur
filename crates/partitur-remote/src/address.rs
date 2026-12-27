//! The way from the address the user types to a connection.
//!
//! A [`NetAddress`] is a name or an IP address with a port. The name is looked up each time a
//! connection is made, and it may lead to several addresses. [`Dialer`] tries them one after
//! another, in the order the system gives them. While others are left, each has [`EACH`] for the
//! handshake; the last one has all the time that remains. What a failure means is up to who dials:
//! [`client`](crate::client) goes on after any, and [`pairing`](crate::pairing) only while nothing
//! has answered.
//!
//! Nothing here says who answers. Which host is taken depends on its certificate or on the code,
//! and never on the name or the address, so a name that leads elsewhere leads to a computer that is
//! refused. Nor is the host told what was typed: the name in the TLS handshake is always
//! [`SERVER_NAME`].
//!
//! The look-up runs on a thread that tokio keeps for work that blocks, and nothing can end it
//! early. Dropping a runtime waits for such a thread, however long the system's resolver takes. So
//! a runtime that a [`Dialer`] was used in has to be ended with `shutdown_background`.

use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::BoxFuture;
use partitur_core::NetAddress;
use quinn::{ClientConfig, Connecting, Connection, ConnectionError, Endpoint};
use thiserror::Error;
use tokio::net::lookup_host;
use tokio::time::{Instant, timeout_at};

use crate::endpoint::{SERVER_NAME, client_endpoint, without_words};

/// How long an address has to answer while there are others to try.
const EACH: Duration = Duration::from_secs(3);

/// Why an address leads to no computer at all.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Unreachable {
    /// The name leads to no IP address, or its look-up took too long.
    #[error("cannot look up {address}")]
    LookUp {
        /// The address with that name.
        address: NetAddress,
        /// What the resolver said.
        #[source]
        error: io::Error,
    },
    /// This computer has no socket to connect from, such as one for IPv6.
    #[error("cannot open a socket to connect from")]
    Socket(#[source] io::Error),
    /// The address is none that can be connected to, such as `0.0.0.0`.
    #[error("nothing can be reached at {address}")]
    Address {
        /// The address.
        address: NetAddress,
        /// What is wrong with it.
        #[source]
        error: quinn::ConnectError,
    },
}

/// Finds the addresses of a name, or of an IP address, with a port.
pub(crate) type Resolver =
    Box<dyn Fn(String, u16) -> BoxFuture<'static, io::Result<Vec<SocketAddr>>> + Send>;

/// The resolver of this computer.
pub(crate) fn system_resolver() -> Resolver {
    Box::new(|host, port| async move { Ok(lookup_host((host, port)).await?.collect()) }.boxed())
}

/// Why one address did not give a connection.
#[derive(Debug)]
pub(crate) enum Failed {
    /// It could not even be tried.
    Unreachable(Unreachable),
    /// Nothing answered in time.
    Silent,
    /// Something answered, and the handshake failed. What it said is left out, since nobody knows who
    /// it is.
    Refused(ConnectionError),
}

/// Connects a client to the computer at an address.
pub(crate) struct Dialer {
    address: NetAddress,
    resolver: Resolver,
    config: ClientConfig,
    /// When connecting has to be done, the look-up included.
    deadline: Instant,
    /// Where the address leads and nobody was asked yet.
    left: VecDeque<SocketAddr>,
    /// The one that was used last. Each attempt has its own, since an endpoint is for one family.
    endpoint: Option<Endpoint>,
}

impl Dialer {
    pub(crate) fn new(
        address: NetAddress,
        resolver: Resolver,
        config: ClientConfig,
        deadline: Instant,
    ) -> Self {
        Self {
            address,
            resolver,
            config,
            deadline,
            left: VecDeque::new(),
            endpoint: None,
        }
    }

    /// Finds out which addresses [`next`](Self::next) has to try.
    pub(crate) async fn look_up(&mut self) -> Result<(), Unreachable> {
        let (host, port) = (self.address.host(), self.address.port());
        let found = timeout_at(self.deadline, (self.resolver)(host.to_owned(), port)).await;
        let found = match found.map_err(io::Error::from).flatten() {
            Ok(found) if found.is_empty() => {
                Err(io::Error::new(io::ErrorKind::NotFound, "it has no address"))
            }
            found => found,
        };
        self.left = found
            .map_err(|error| Unreachable::LookUp {
                address: self.address.clone(),
                error,
            })?
            .into();
        Ok(())
    }

    /// Tries the next address and does the handshake there. `None` when none is left or the time is
    /// up. It has to be called inside a tokio runtime.
    pub(crate) async fn next(&mut self) -> Option<Result<Connection, Failed>> {
        if Instant::now() >= self.deadline {
            return None;
        }
        let to = self.left.pop_front()?;
        let connecting = match self.connecting(to) {
            Ok(connecting) => connecting,
            Err(error) => return Some(Err(Failed::Unreachable(error))),
        };
        let until = if self.left.is_empty() {
            self.deadline
        } else {
            self.deadline.min(Instant::now() + EACH)
        };
        let connected = timeout_at(until, connecting).await;
        Some(connected.map_or(Err(Failed::Silent), |done| {
            done.map_err(|error| Failed::Refused(without_words(error)))
        }))
    }

    fn connecting(&mut self, to: SocketAddr) -> Result<Connecting, Unreachable> {
        let endpoint = client_endpoint(to, self.config.clone()).map_err(Unreachable::Socket)?;
        let connecting = endpoint.connect(to, SERVER_NAME);
        let connecting = connecting.map_err(|error| Unreachable::Address {
            address: self.address.clone(),
            error,
        })?;
        self.endpoint = Some(endpoint);
        Ok(connecting)
    }

    /// Waits until the other side of the last attempt has heard that its connection is closed,
    /// which it has to be by now. This has no limit of its own.
    pub(crate) async fn wait_idle(&self) {
        if let Some(endpoint) = &self.endpoint {
            endpoint.wait_idle().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_address_has_three_seconds_while_others_are_left() {
        assert_eq!(EACH, Duration::from_secs(3));
    }
}
