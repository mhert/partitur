//! Why a connection ended, and how the laptop and the host's log are told.

use std::error::Error;

use partitur_core::SessionId;
use quinn::ConnectionError;
use thiserror::Error;
use tokio::task::JoinError;

use crate::frame::FrameError;
use crate::hello::HelloError;

/// The most characters of a reason that are sent or logged. The other side's version, which it
/// may hold, is as long as that side likes.
const MAX_REASON: usize = 500;

/// Why a connection ended.
#[derive(Debug, Error)]
pub(super) enum Ended {
    /// The connection is gone: the laptop closed it or was not heard of any more, or this side
    /// was stopped.
    #[error("the connection is gone")]
    Gone(#[source] ConnectionError),
    /// The laptop did not send its hello in time.
    #[error("no hello came in time")]
    Silent,
    /// The two sides did not greet each other.
    #[error(transparent)]
    Hello(#[from] HelloError),
    /// The adapters that were to serve the connection did not start.
    #[error("the host cannot serve")]
    Ports(#[source] Box<dyn Error + Send>),
    /// Work for the connection panicked.
    #[error("the host failed")]
    Panicked(#[from] JoinError),
    /// A message could not be sent or read, or was not understood.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// The laptop ended a stream that lasts as long as the connection.
    #[error("a stream ended that lasts as long as the connection")]
    StreamFinished,
    /// The laptop opened a second stream for a session.
    #[error("session {0} has a stream already")]
    SecondStream(SessionId),
}

impl Ended {
    /// The reason in words: the error and each error that caused it, joined by colons. What JSON
    /// that was not understood says is left out, since it quotes the message.
    pub(super) fn reason(&self) -> String {
        let mut text = self.to_string();
        let mut cause = self.source();
        while let Some(source) = cause.filter(|source| !source.is::<serde_json::Error>()) {
            text.push_str(": ");
            text.push_str(&source.to_string());
            cause = source.source();
        }
        text.chars().take(MAX_REASON).collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io;

    use super::*;
    use crate::message::Hello;

    #[derive(Debug, Error)]
    #[error("cannot start git")]
    struct NoGit(#[source] io::Error);

    #[test]
    fn a_reason_names_every_cause() {
        let ended = Ended::Ports(Box::new(NoGit(io::Error::other("no such program"))));

        assert_eq!(
            ended.reason(),
            "the host cannot serve: cannot start git: no such program"
        );
    }

    #[test]
    fn a_reason_does_not_quote_a_message() {
        let error = serde_json::from_str::<Hello>(r#"{"version":["secret"]}"#).unwrap_err();
        let error = Ended::from(FrameError::Unreadable(error));

        assert_eq!(
            error.reason(),
            "a message cannot be written or read as JSON"
        );
    }

    #[test]
    fn a_reason_is_short_whatever_the_other_side_calls_its_version() {
        let ended = Ended::from(HelloError::UnreadableVersion("ä".repeat(60_000)));

        let reason = ended.reason();

        assert!(
            reason.starts_with("the other side runs a Partitur of the unreadable version \"ää"),
            "{reason}"
        );
        assert_eq!(reason.chars().count(), 500);
    }
}
