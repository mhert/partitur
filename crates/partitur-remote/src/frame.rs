//! How a message goes over a stream: a `u32` big-endian length, then that many bytes of JSON.
//!
//! Both ends name the most bytes a message may have, [`MAX_HELLO`] while they greet each other,
//! [`MAX_FACTS`] for what the host offers, [`MAX_ANSWER_TO`] for the request an answer is of,
//! [`MAX_PAIRING`] while they pair and [`MAX_MESSAGE`] for all else. A longer one is not encoded, and
//! its length alone is enough to refuse it. Reading takes memory only as the bytes of a message
//! arrive.

use std::io;

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};

/// The most bytes of JSON a message may have.
pub(crate) const MAX_MESSAGE: u32 = 256 * 1024 * 1024;

/// The most bytes of JSON a message may have during the hello.
pub(crate) const MAX_HELLO: u32 = 64 * 1024;

/// The most bytes of JSON of what a host offers.
pub(crate) const MAX_FACTS: u32 = 1024 * 1024;

/// The most bytes of JSON of the message that says which request an answer is of.
pub(crate) const MAX_ANSWER_TO: u32 = 1024;

/// The most bytes of JSON a message may have when two sides pair, which do not know each other yet.
pub(crate) const MAX_PAIRING: u32 = 1024;

/// Why a message was not encoded or read.
#[derive(Debug, Error)]
pub(crate) enum FrameError {
    /// The message has more bytes than the limit allows.
    #[error("a message of {size} bytes is over the limit of {limit}")]
    TooLarge {
        /// The bytes of the message.
        size: u64,
        /// The most it may have had.
        limit: u32,
    },
    /// The stream ended inside a message.
    #[error("the stream ended inside a message")]
    Truncated,
    /// The message could not be written as JSON, or what was read is not the message expected.
    #[error("a message cannot be written or read as JSON")]
    Unreadable(#[source] serde_json::Error),
    /// The stream failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// `message` as it goes over a stream, its length ahead of it.
///
/// # Errors
///
/// Returns [`FrameError::TooLarge`] when the message has more than `limit` bytes of JSON, and
/// [`FrameError::Unreadable`] when it cannot be written as JSON, as with a path that is not text.
pub(crate) fn encode<T: Serialize>(message: &T, limit: u32) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(message).map_err(FrameError::Unreadable)?;
    let size = u64::try_from(body.len()).unwrap_or(u64::MAX);
    let length = u32::try_from(size)
        .ok()
        .filter(|&length| length <= limit)
        .ok_or(FrameError::TooLarge { size, limit })?;
    Ok([&length.to_be_bytes()[..], &body].concat())
}

/// The next message of `from`, `None` when the stream ended between two messages.
///
/// A read that is dropped before it returns loses what it took from the stream.
///
/// # Errors
///
/// Returns [`FrameError::TooLarge`] when the length is over `limit`, before anything of the
/// message is read, [`FrameError::Truncated`] when the stream ends inside a message,
/// [`FrameError::Unreadable`] when the bytes are not a `T`, and [`FrameError::Io`] when the
/// stream fails.
pub(crate) async fn read<T: DeserializeOwned>(
    from: &mut (impl AsyncRead + Unpin),
    limit: u32,
) -> Result<Option<T>, FrameError> {
    let prefix = read_up_to(from, 4).await?;
    if prefix.is_empty() {
        return Ok(None);
    }
    let length = <[u8; 4]>::try_from(prefix)
        .map(u32::from_be_bytes)
        .map_err(|_| FrameError::Truncated)?;
    if length > limit {
        return Err(FrameError::TooLarge {
            size: length.into(),
            limit,
        });
    }
    let body = read_up_to(from, length).await?;
    if body.len() < length as usize {
        return Err(FrameError::Truncated);
    }
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(FrameError::Unreadable)
}

/// The next `count` bytes of `from`, fewer when the stream ends first. The buffer grows with
/// what arrives, so `count` alone takes no memory.
async fn read_up_to(from: &mut (impl AsyncRead + Unpin), count: u32) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(count.into()).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

    use super::*;
    use crate::message::{Hello, ToHost};

    fn hello() -> Hello {
        Hello {
            version: "1.2.3".into(),
        }
    }

    /// The bytes of [`hello`] without their length.
    const BODY: &[u8] = br#"{"version":"1.2.3"}"#;

    fn body_length() -> u32 {
        u32::try_from(BODY.len()).unwrap()
    }

    async fn read_hello(mut from: &[u8], limit: u32) -> Result<Option<Hello>, FrameError> {
        read(&mut from, limit).await
    }

    #[test]
    fn a_message_is_its_length_and_its_json() {
        let frame = encode(&hello(), MAX_HELLO).unwrap();

        assert_eq!(frame, [&body_length().to_be_bytes()[..], BODY].concat());
    }

    #[test]
    fn each_kind_of_message_has_its_limit() {
        assert_eq!(MAX_MESSAGE, 268_435_456);
        assert_eq!(MAX_HELLO, 65_536);
        assert_eq!(MAX_FACTS, 1_048_576);
        assert_eq!(MAX_ANSWER_TO, 1024);
        assert_eq!(MAX_PAIRING, 1024);
    }

    #[tokio::test]
    async fn a_stream_that_ends_between_messages_is_done() {
        let two = encode(&hello(), MAX_HELLO).unwrap().repeat(2);
        let mut from = two.as_slice();

        for _ in 0..2 {
            let read: Option<Hello> = read(&mut from, MAX_HELLO).await.unwrap();
            assert_eq!(read, Some(hello()));
        }

        assert_eq!(read::<Hello>(&mut from, MAX_HELLO).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_stream_that_ends_inside_one_is_truncated() {
        let frame = encode(&hello(), MAX_HELLO).unwrap();

        for cut in 1..frame.len() {
            let result = read_hello(&frame[..cut], MAX_HELLO).await;

            assert!(
                matches!(result, Err(FrameError::Truncated)),
                "cut after {cut} bytes: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_length_over_the_limit_is_refused_before_it_is_read() {
        let result = read_hello(&100u32.to_be_bytes(), 99).await;

        assert!(
            matches!(
                result,
                Err(FrameError::TooLarge {
                    size: 100,
                    limit: 99
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn a_message_over_the_limit_is_not_encoded() {
        let limit = body_length() - 1;

        let result = encode(&hello(), limit);

        assert!(
            matches!(
                result,
                Err(FrameError::TooLarge { size, limit: over })
                    if size == u64::from(body_length()) && over == limit
            ),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_message_of_exactly_the_limit_is_encoded_and_read() {
        let frame = encode(&hello(), body_length()).unwrap();

        let read = read_hello(&frame, body_length()).await.unwrap();

        assert_eq!(read, Some(hello()));
    }

    #[tokio::test]
    async fn an_unknown_message_is_unreadable() {
        let body = br#"{"Explode":1}"#;
        let length = u32::try_from(body.len()).unwrap().to_be_bytes();
        let frame = [&length[..], body].concat();

        let result = read::<ToHost>(&mut frame.as_slice(), MAX_MESSAGE).await;

        assert!(
            matches!(result, Err(FrameError::Unreadable(_))),
            "{result:?}"
        );
    }
}
