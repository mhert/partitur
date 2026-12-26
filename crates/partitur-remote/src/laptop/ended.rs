//! Why a host is not connected any more, or never was, and how the user is told.

use std::net::SocketAddr;

use partitur_core::HostId;
use quinn::{ConnectError, ConnectionError};
use thiserror::Error;
use tokio::task::JoinError;

use crate::frame::FrameError;
use crate::hello::{HelloError, versions_differ};
use crate::reason::reason;

/// Why the connection to a host ended or was not made.
#[derive(Debug, Error)]
pub(super) enum Ended {
    /// The last [`RemoteHost`](super::RemoteHost) of the host was dropped.
    #[error("Partitur closed it")]
    Stopped,
    /// The host did not answer in time, or not all that comes before it is connected.
    #[error("nothing answers at {0}")]
    NoAnswer(SocketAddr),
    /// The address is none that can be connected to.
    #[error(transparent)]
    Address(#[from] ConnectError),
    /// The connection is gone: the host closed it or was not heard of any more.
    #[error(transparent)]
    Gone(#[from] ConnectionError),
    /// The two sides did not greet each other.
    #[error(transparent)]
    Hello(#[from] HelloError),
    /// A message could not be sent or read, or was not understood.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// The host ended a stream that was to bring a message.
    #[error("the host ended a stream without a message")]
    StreamFinished,
    /// The host sent its facts again.
    #[error("the host told what it offers twice")]
    FactsAgain,
    /// A task of the connection panicked.
    #[error("the work for the connection failed")]
    Panicked(#[from] JoinError),
    /// The connection's own thread panicked.
    #[error("the work for the connection failed")]
    Failed,
}

impl Ended {
    /// What the user is told when `host` was not connected yet.
    #[must_use]
    pub(super) fn not_connected(&self, host: &HostId) -> String {
        match self {
            Self::NoAnswer(address) => format!("{host} does not answer at {address}"),
            Self::Hello(HelloError::VersionsDiffer { ours, theirs }) => {
                versions_differ(host, ours, theirs)
            }
            other => format!("cannot connect to {host}: {}", reason(other)),
        }
    }
}

/// What the user is told of all that was open on `host` when its connection was lost.
#[must_use]
pub(super) fn lost(host: &HostId) -> String {
    format!("the connection to {host} was lost")
}
