//! The hello: each side tells the other which version of Partitur it runs, before anything else.
//!
//! Both sides must run the same version, since only the hello can be read by every version. The
//! versions are compared once both hellos were exchanged, so that each side can name both.

use std::cmp::Ordering;

use partitur_core::{HostId, Version};
use quinn::{ConnectionError, RecvStream, SendStream};
use thiserror::Error;

use crate::frame::{self, FrameError, MAX_HELLO, encode};
use crate::message::Hello;

/// The most characters of the host's version that the user is told. A version may have a
/// pre-release and a build part of any length.
const MAX_VERSION: usize = 100;

/// Why two sides did not greet each other.
#[derive(Debug, Error)]
pub(crate) enum HelloError {
    /// The sides run different versions.
    #[error("this side runs Partitur {ours} and the other {theirs}")]
    VersionsDiffer {
        /// The version of this side.
        ours: Version,
        /// The version of the other side.
        theirs: Version,
    },
    /// The other side's hello names no version.
    #[error("the other side runs a Partitur of the unreadable version {0:?}")]
    UnreadableVersion(String),
    /// A hello could not be sent or read.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// The connection was lost.
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    /// The other side ended its stream without a hello.
    #[error("the other side ended the stream without a hello")]
    Ended,
}

/// Tells the other side `version`, reads its version and compares the two. The streams stay
/// open when the versions are equal, and carry what comes after the hello.
///
/// When they are not, this returns only once the other side has this side's hello or is gone, so
/// that a caller that then closes the connection does not keep the other side from naming both
/// versions. It sets no time limit of its own.
///
/// # Errors
///
/// Returns [`HelloError::VersionsDiffer`] when the other side runs another version,
/// [`HelloError::UnreadableVersion`] when it names none, [`HelloError::Ended`] when it ends its
/// stream without a hello, [`HelloError::Connection`] when the connection is lost, and
/// [`HelloError::Frame`] when a hello cannot be sent or read for another reason.
pub(crate) async fn greet(
    send: &mut SendStream,
    recv: &mut RecvStream,
    version: &Version,
) -> Result<(), HelloError> {
    let ours = Hello {
        version: version.to_string(),
    };
    let ours = encode(&ours, MAX_HELLO)?;
    send.write_all(&ours)
        .await
        .map_err(|error| stream_failed(FrameError::Io(error.into())))?;
    let theirs = frame::read(recv, MAX_HELLO)
        .await
        .map_err(stream_failed)?
        .ok_or(HelloError::Ended)?;
    let compared = compare(version, theirs);
    if compared.is_err() {
        // Either fails only when the stream or the connection is gone, and then nothing is left
        // to wait for.
        let _ = send.finish();
        let _ = send.stopped().await;
    }
    compared
}

fn compare(ours: &Version, theirs: Hello) -> Result<(), HelloError> {
    let Ok(theirs) = Version::parse(&theirs.version) else {
        return Err(HelloError::UnreadableVersion(theirs.version));
    };
    if *ours == theirs {
        Ok(())
    } else {
        Err(HelloError::VersionsDiffer {
            ours: ours.clone(),
            theirs,
        })
    }
}

/// `error`, or the loss of the connection when that is what made the stream fail.
fn stream_failed(error: FrameError) -> HelloError {
    if let FrameError::Io(io) = &error
        && let Some(cause) = io.get_ref().and_then(|stream| stream.source())
        && let Some(lost) = cause.downcast_ref::<ConnectionError>()
    {
        return lost.clone().into();
    }
    error.into()
}

/// What the user is told when `host` runs another version than this computer: both versions, and
/// which side to update, the older one. Of the host's version it holds at most [`MAX_VERSION`]
/// characters.
#[must_use]
pub(crate) fn versions_differ(host: &HostId, ours: &Version, theirs: &Version) -> String {
    let older = match ours.cmp(theirs) {
        Ordering::Less => "this computer",
        Ordering::Equal | Ordering::Greater => host.as_str(),
    };
    // Shortened as text, since a `Version` ignores the precision it is formatted with.
    let theirs = theirs.to_string();
    format!(
        "this computer runs Partitur {ours} and {host} runs {theirs:.MAX_VERSION$}; update {older}"
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::test_support::{Pair, accepted, pair, within};

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    /// What both sides of a new connection, the laptop's and the host's, learn from the hello.
    /// Each drops its connection as soon as it knows, as a side does that gives up.
    async fn greeted(laptop: &str, host: &str) -> [Result<(), HelloError>; 2] {
        let Pair {
            host: host_side,
            laptop: laptop_side,
            ..
        } = pair().await;
        let (laptop, host) = (version(laptop), version(host));
        let laptop = async move {
            let (mut send, mut recv) = laptop_side.open_bi().await.unwrap();
            let result = greet(&mut send, &mut recv, &laptop).await;
            laptop_side.close(0u8.into(), b"");
            result
        };
        let host = async move {
            let (mut send, mut recv) = accepted(&host_side).await;
            let result = greet(&mut send, &mut recv, &host).await;
            host_side.close(0u8.into(), b"");
            result
        };
        within(async { tokio::join!(laptop, host) }).await.into()
    }

    /// What greeting gives a laptop of version 0.9.0 whose host sends `bytes` and ends its stream.
    async fn greeted_with(bytes: &[u8]) -> HelloError {
        let pair = pair().await;
        let (mut send, mut recv) = pair.laptop.open_bi().await.unwrap();
        let host = async {
            let (mut send, recv) = accepted(&pair.host).await;
            send.write_all(bytes).await.unwrap();
            send.finish().unwrap();
            (send, recv)
        };
        let ours = version("0.9.0");
        let (result, _streams) =
            within(async { tokio::join!(greet(&mut send, &mut recv, &ours), host) }).await;
        result.unwrap_err()
    }

    #[tokio::test]
    async fn equal_versions_greet() {
        let pair = pair().await;
        let ours = version("0.9.0");
        let (mut laptop_send, mut laptop_recv) = pair.laptop.open_bi().await.unwrap();
        let laptop = greet(&mut laptop_send, &mut laptop_recv, &ours);
        let host = async {
            let (mut send, mut recv) = accepted(&pair.host).await;
            greet(&mut send, &mut recv, &ours).await.unwrap();
            (send, recv)
        };

        let (laptop, (mut host_send, mut host_recv)) =
            within(async { tokio::join!(laptop, host) }).await;
        laptop.unwrap();

        // The stream goes on after the hello, both ways.
        laptop_send.write_all(b"to").await.unwrap();
        host_send.write_all(b"fro").await.unwrap();
        let (mut to, mut fro) = ([0; 2], [0; 3]);
        within(host_recv.read_exact(&mut to)).await.unwrap();
        within(laptop_recv.read_exact(&mut fro)).await.unwrap();
        assert_eq!((&to, &fro), (b"to", b"fro"));
    }

    #[tokio::test]
    async fn both_sides_learn_both_versions_when_they_differ() {
        let [laptop, host] = greeted("0.9.0", "0.10.0").await;

        assert!(
            matches!(&laptop, Err(HelloError::VersionsDiffer { ours, theirs })
                if *ours == version("0.9.0") && *theirs == version("0.10.0")),
            "{laptop:?}"
        );
        assert!(
            matches!(&host, Err(HelloError::VersionsDiffer { ours, theirs })
                if *ours == version("0.10.0") && *theirs == version("0.9.0")),
            "{host:?}"
        );
    }

    #[test]
    fn a_long_version_of_the_host_leaves_which_side_to_update() {
        let pc = HostId::new("pc");
        let ours = version("0.9.0");
        for (number, older) in [("0.8.0", "pc"), ("1.0.0", "this computer")] {
            let theirs = version(&format!("{number}-{}", "a".repeat(60_000)));

            // Its first 100 characters.
            let shown = format!("{number}-{}", "a".repeat(94));
            assert_eq!(
                versions_differ(&pc, &ours, &theirs),
                format!("this computer runs Partitur 0.9.0 and pc runs {shown}; update {older}")
            );
        }
    }

    #[test]
    fn different_versions_name_the_older_side() {
        let pc = HostId::new("pc");
        let (older, newer) = (version("0.8.0"), version("0.9.0"));

        assert_eq!(
            versions_differ(&pc, &newer, &older),
            "this computer runs Partitur 0.9.0 and pc runs 0.8.0; update pc"
        );
        assert_eq!(
            versions_differ(&pc, &older, &newer),
            "this computer runs Partitur 0.8.0 and pc runs 0.9.0; update this computer"
        );
        assert_eq!(
            versions_differ(&pc, &version("0.10.0"), &newer),
            "this computer runs Partitur 0.10.0 and pc runs 0.9.0; update pc"
        );
    }

    #[tokio::test]
    async fn a_version_that_is_none_is_unreadable() {
        let hello = Hello {
            version: "nightly".into(),
        };

        let error = greeted_with(&encode(&hello, MAX_HELLO).unwrap()).await;

        assert!(
            matches!(&error, HelloError::UnreadableVersion(text) if text == "nightly"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_hello_over_64_kib_is_refused() {
        let error = greeted_with(&65_537_u32.to_be_bytes()).await;

        assert!(
            matches!(
                error,
                HelloError::Frame(FrameError::TooLarge {
                    size: 65_537,
                    limit: 65_536
                })
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_side_that_ends_without_a_hello_has_ended() {
        let error = greeted_with(&[]).await;

        assert!(matches!(error, HelloError::Ended), "{error:?}");
    }

    #[tokio::test]
    async fn a_connection_lost_while_waiting_for_the_hello_is_named() {
        let pair = pair().await;
        let (mut send, mut recv) = pair.laptop.open_bi().await.unwrap();
        let ours = version("0.9.0");
        let host = async {
            let _streams = accepted(&pair.host).await;
            pair.host.close(7u8.into(), b"");
        };

        let (result, ()) =
            within(async { tokio::join!(greet(&mut send, &mut recv, &ours), host) }).await;

        assert!(
            matches!(&result, Err(HelloError::Connection(ConnectionError::ApplicationClosed(close)))
                if close.error_code == 7u8.into()),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_connection_lost_before_the_hello_is_named() {
        let pair = pair().await;
        let (mut send, mut recv) = pair.laptop.open_bi().await.unwrap();
        pair.laptop.close(0u8.into(), b"");

        let result = within(greet(&mut send, &mut recv, &version("0.9.0"))).await;

        assert!(
            matches!(
                result,
                Err(HelloError::Connection(ConnectionError::LocallyClosed))
            ),
            "{result:?}"
        );
    }
}
