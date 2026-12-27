//! The hello: each side tells the other which version of Partitur it runs, before anything else.
//!
//! Both sides must run the same version, since only the hello can be read by every version. The
//! versions are compared once both hellos were exchanged, so that each side can name both.

use std::cmp::Ordering;

use partitur_core::{HostId, Version};
use quinn::{ConnectionError, RecvStream, SendStream};
use thiserror::Error;
use tokio::time::timeout;

use crate::endpoint::CLOSING_LIMIT;
use crate::frame::{self, FrameError, MAX_HELLO, encode};
use crate::message::Hello;

/// The most characters of the other side's version that anybody is told. A version may have a
/// pre-release and a build part of any length, and one that is none is any text.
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
    /// The other side's hello names no version. Of what it names instead these are the first
    /// [`MAX_VERSION`] characters.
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
/// When the two sides do not greet each other, this returns only once the other side has this side's
/// hello or is gone, so that a caller that then closes the connection does not keep the other side
/// from naming both versions. It waits for that for [`CLOSING_LIMIT`] at most, and sets no other
/// limit of its own.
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
    let greeted = heard(recv, version).await;
    if greeted.is_err() {
        // Either fails only when the stream or the connection is gone, and then nothing is left
        // to wait for.
        let _ = send.finish();
        let _ = timeout(CLOSING_LIMIT, send.stopped()).await;
    }
    greeted
}

/// Reads the other side's hello and compares its version with `ours`.
async fn heard(recv: &mut RecvStream, ours: &Version) -> Result<(), HelloError> {
    let theirs = frame::read(recv, MAX_HELLO).await.map_err(stream_failed)?;
    compare(ours, &theirs.ok_or(HelloError::Ended)?)
}

fn compare(ours: &Version, theirs: &Hello) -> Result<(), HelloError> {
    let Ok(theirs) = Version::parse(&theirs.version) else {
        let shown = theirs.version.chars().take(MAX_VERSION).collect();
        return Err(HelloError::UnreadableVersion(shown));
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

    use std::net::SocketAddr;
    use std::time::Duration;

    use tokio::sync::oneshot;
    use tokio::time::Instant;

    use super::*;
    use crate::endpoint::{SERVER_NAME, server_endpoint};
    use crate::test_support::{Keys, Pair, accepted, endpoint_trusting, hosting, pair, within};

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    /// What both sides of a new connection, the client's and the host's, learn from the hello.
    /// Each drops its connection as soon as it knows, as a side does that gives up.
    async fn greeted(client: &str, host: &str) -> [Result<(), HelloError>; 2] {
        let Pair {
            host: host_side,
            client: client_side,
            ..
        } = pair().await;
        let (client, host) = (version(client), version(host));
        let client = async move {
            let (mut send, mut recv) = client_side.open_bi().await.unwrap();
            let result = greet(&mut send, &mut recv, &client).await;
            client_side.close(0u8.into(), b"");
            result
        };
        let host = async move {
            let (mut send, mut recv) = accepted(&host_side).await;
            let result = greet(&mut send, &mut recv, &host).await;
            host_side.close(0u8.into(), b"");
            result
        };
        within(async { tokio::join!(client, host) }).await.into()
    }

    /// What greeting gives a client of version 0.9.0 whose host sends `bytes` and ends its stream.
    async fn greeted_with(bytes: &[u8]) -> HelloError {
        let pair = pair().await;
        let (mut send, mut recv) = pair.client.open_bi().await.unwrap();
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

    /// A host that sends what it was given for a hello and then stands still with all its thread
    /// does, so it does not even say that anything of the client's arrived.
    struct Unmoved {
        address: SocketAddr,
        keys: Keys,
        /// Resolves when the client has what was sent.
        still: oneshot::Receiver<()>,
        /// Dropping it lets the thread end.
        _go_on: std::sync::mpsc::Sender<()>,
    }

    impl Unmoved {
        async fn sending(hello: Vec<u8>) -> Self {
            let (hosting, keys) = hosting();
            let (listening, address) = oneshot::channel();
            let (stands_still, still) = oneshot::channel();
            let (go_on, gone) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime.block_on(async {
                    let host =
                        server_endpoint(hosting.listen, &hosting.identity, hosting.access).unwrap();
                    listening.send(host.local_addr().unwrap()).unwrap();
                    let connection = host.accept().await.unwrap().await.unwrap();
                    let (mut send, _recv) = connection.accept_bi().await.unwrap();
                    send.write_all(&hello).await.unwrap();
                    send.finish().unwrap();
                    send.stopped().await.unwrap();
                    stands_still.send(()).unwrap();
                    // Blocks the thread, which is the point. It fails when the test is done.
                    let _ = gone.recv();
                });
            });
            Self {
                address: within(address).await.unwrap(),
                keys,
                still,
                _go_on: go_on,
            }
        }

        /// What greeting it gives a client of version 0.9.0, and how long that took.
        async fn greeted(self) -> (HelloError, Duration) {
            let endpoint = endpoint_trusting(self.address, &self.keys.host, &self.keys.client);
            let client = endpoint.connect(self.address, SERVER_NAME).unwrap();
            let client = within(client).await.unwrap();
            let (mut send, mut recv) = client.open_bi().await.unwrap();
            // The host hears of the stream only with something on it.
            send.write_all(&[0]).await.unwrap();
            within(self.still).await.unwrap();

            let begun = Instant::now();
            let greeted = within(greet(&mut send, &mut recv, &version("0.9.0"))).await;
            (greeted.unwrap_err(), begun.elapsed())
        }
    }

    /// The other side reads why only from the hello of this one, so that one has to arrive before the
    /// connection is closed, whatever was wrong. Only a side that is not there is not waited for.
    #[tokio::test]
    async fn a_side_that_failed_to_greet_waits_briefly() {
        let hello = |version: &str| {
            let version = version.into();
            encode(&Hello { version }, MAX_HELLO).unwrap()
        };
        let unmoved = [
            hello("0.10.0"),
            hello("nightly"),
            65_537_u32.to_be_bytes().to_vec(),
            Vec::new(),
        ]
        .map(|hello| async { Unmoved::sending(hello).await.greeted().await });

        let [newer, nightly, long, none] =
            futures::future::join_all(unmoved).await.try_into().unwrap();

        assert!(matches!(newer.0, HelloError::VersionsDiffer { .. }));
        assert!(matches!(nightly.0, HelloError::UnreadableVersion(_)));
        assert!(matches!(long.0, HelloError::Frame(_)));
        assert!(matches!(none.0, HelloError::Ended));
        for (error, waited) in [newer, nightly, long, none] {
            assert!(waited >= Duration::from_secs(2), "{error:?}: {waited:?}");
            // Far from the time after which the connection is lost, which would end the wait too.
            assert!(waited < Duration::from_secs(8), "{error:?}: {waited:?}");
        }
    }

    #[tokio::test]
    async fn equal_versions_greet() {
        let pair = pair().await;
        let ours = version("0.9.0");
        let (mut client_send, mut client_recv) = pair.client.open_bi().await.unwrap();
        let client = greet(&mut client_send, &mut client_recv, &ours);
        let host = async {
            let (mut send, mut recv) = accepted(&pair.host).await;
            greet(&mut send, &mut recv, &ours).await.unwrap();
            (send, recv)
        };

        let (client, (mut host_send, mut host_recv)) =
            within(async { tokio::join!(client, host) }).await;
        client.unwrap();

        // The stream goes on after the hello, both ways.
        client_send.write_all(b"to").await.unwrap();
        host_send.write_all(b"fro").await.unwrap();
        let (mut to, mut fro) = ([0; 2], [0; 3]);
        within(host_recv.read_exact(&mut to)).await.unwrap();
        within(client_recv.read_exact(&mut fro)).await.unwrap();
        assert_eq!((&to, &fro), (b"to", b"fro"));
    }

    #[tokio::test]
    async fn both_sides_learn_both_versions_when_they_differ() {
        let [client, host] = greeted("0.9.0", "0.10.0").await;

        assert!(
            matches!(&client, Err(HelloError::VersionsDiffer { ours, theirs })
                if *ours == version("0.9.0") && *theirs == version("0.10.0")),
            "{client:?}"
        );
        assert!(
            matches!(&host, Err(HelloError::VersionsDiffer { ours, theirs })
                if *ours == version("0.10.0") && *theirs == version("0.9.0")),
            "{host:?}"
        );
    }

    #[test]
    fn a_long_version_of_the_host_leaves_which_side_to_update() {
        let the_host = partitur_core::testing::host("host");
        let ours = version("0.9.0");
        for (number, older) in [("0.8.0", "host"), ("1.0.0", "this computer")] {
            let theirs = version(&format!("{number}-{}", "a".repeat(60_000)));

            // Its first 100 characters.
            let shown = format!("{number}-{}", "a".repeat(94));
            assert_eq!(
                versions_differ(&the_host, &ours, &theirs),
                format!("this computer runs Partitur 0.9.0 and host runs {shown}; update {older}")
            );
        }
    }

    #[test]
    fn different_versions_name_the_older_side() {
        let the_host = partitur_core::testing::host("host");
        let (older, newer) = (version("0.8.0"), version("0.9.0"));

        assert_eq!(
            versions_differ(&the_host, &newer, &older),
            "this computer runs Partitur 0.9.0 and host runs 0.8.0; update host"
        );
        assert_eq!(
            versions_differ(&the_host, &older, &newer),
            "this computer runs Partitur 0.8.0 and host runs 0.9.0; update this computer"
        );
        assert_eq!(
            versions_differ(&the_host, &version("0.10.0"), &newer),
            "this computer runs Partitur 0.10.0 and host runs 0.9.0; update host"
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
    async fn an_unreadable_version_is_cut_to_100_characters() {
        let hello = Hello {
            version: "ä".repeat(30_000),
        };

        let error = greeted_with(&encode(&hello, MAX_HELLO).unwrap()).await;

        assert!(
            matches!(&error, HelloError::UnreadableVersion(text) if *text == "ä".repeat(100)),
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
        let (mut send, mut recv) = pair.client.open_bi().await.unwrap();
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
        let (mut send, mut recv) = pair.client.open_bi().await.unwrap();
        pair.client.close(0u8.into(), b"");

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
