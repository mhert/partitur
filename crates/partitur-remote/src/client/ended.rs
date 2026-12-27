//! Why a host is not connected any more, or never was, and how the user is told.

use partitur_core::{HostId, NetAddress};
use quinn::{ConnectionError, TransportErrorCode};
use thiserror::Error;
use tokio::task::JoinError;

use crate::address::Unreachable;
use crate::endpoint::{ACCESS_DENIED, refused_by_the_host};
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
    NoAnswer(NetAddress),
    /// The host at this address shows another certificate than the one that was paired.
    #[error("another computer answers at {0}")]
    OtherHost(NetAddress),
    /// The host does not know this computer, or not any more.
    #[error("the host does not know this computer")]
    NotPaired,
    /// The address leads to no computer.
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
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
    /// The host's default agent is none of its agents.
    #[error("the host offers no agent of the name of its default one")]
    NoDefaultAgent,
    /// The host announced the answer to one request and sent that to another.
    #[error("the host sent another answer than it announced")]
    OtherAnswer,
    /// A task of the connection panicked.
    #[error("the work for the connection failed")]
    Panicked(#[from] JoinError),
    /// The connection's own thread panicked.
    #[error("the work for the connection failed")]
    Failed,
}

impl Ended {
    /// Why the connection to the host at `address` ended with `error`. Which side refused the
    /// other's certificate shows in who closed the connection.
    pub(super) fn gone(error: ConnectionError, address: &NetAddress) -> Self {
        let denied = TransportErrorCode::crypto(ACCESS_DENIED);
        match error {
            ConnectionError::TransportError(own) if own.code == denied => {
                Self::OtherHost(address.clone())
            }
            hosts if refused_by_the_host(&hosts) => Self::NotPaired,
            other => Self::Gone(other),
        }
    }

    /// What the user is told when `host` was not connected yet.
    #[must_use]
    pub(super) fn not_connected(&self, host: &HostId) -> String {
        match self {
            Self::NoAnswer(address) => format!(
                "{host} does not answer at {address}; check that \"partitur serve\" runs there and \
                 that the network lets UDP through"
            ),
            Self::OtherHost(address) => {
                format!("the computer at {address} is not the {host} that was paired")
            }
            Self::NotPaired => not_paired(host),
            Self::Hello(HelloError::VersionsDiffer { ours, theirs }) => {
                versions_differ(host, ours, theirs)
            }
            other => format!("cannot connect to {host}: {}", reason(other)),
        }
    }

    /// What the user is told when `host` was connected.
    #[must_use]
    pub(super) fn disconnected(&self, host: &HostId) -> String {
        match self {
            Self::NotPaired => not_paired(host),
            other => format!("{}: {}", lost(host), reason(other)),
        }
    }
}

fn not_paired(host: &HostId) -> String {
    format!("{host} does not know this computer; pair it again")
}

/// What the user is told of all that was open on `host` when its connection was lost.
#[must_use]
pub(super) fn lost(host: &HostId) -> String {
    format!("the connection to {host} was lost")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use quinn::ConnectionClose;

    use super::*;

    /// The host may end the handshake for another reason than the certificate of this computer.
    #[test]
    fn only_a_refused_certificate_is_not_paired() {
        let closed = |alert| {
            let error = ConnectionError::ConnectionClosed(ConnectionClose {
                error_code: TransportErrorCode::crypto(alert),
                frame_type: None,
                reason: Vec::new().into(),
            });
            Ended::gone(error, &"host".parse().unwrap())
        };

        let refused = closed(ACCESS_DENIED);
        assert!(matches!(refused, Ended::NotPaired), "{refused:?}");
        let other = closed(ACCESS_DENIED + 1);
        assert!(matches!(other, Ended::Gone(_)), "{other:?}");
    }
}
