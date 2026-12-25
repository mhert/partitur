//! What the tests of a connection share: two sides joined over real loopback sockets, a laptop
//! that speaks the messages itself, and a limit on how long a test waits.
#![allow(clippy::unwrap_used)]

use std::net::SocketAddr;
use std::time::Duration;

use partitur_core::SessionId;
use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::endpoint::{Certificate, SERVER_NAME, ServerIdentity, client_endpoint, server_endpoint};
use crate::frame::{MAX_MESSAGE, encode, read};
use crate::hello::{HelloError, greet};
use crate::message::{Answer, Lane};

/// What `work` gives. A test whose work hangs fails here instead of holding up the suite.
pub(crate) async fn within<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .unwrap()
}

/// What each end makes of one attempt to connect.
pub(crate) struct Attempt {
    pub(crate) host: Result<Connection, ConnectionError>,
    pub(crate) laptop: Result<Connection, ConnectionError>,
}

/// Connects to a host listening on `listen` that shows `identity`, trusting `trusted` alone.
pub(crate) async fn attempt(
    listen: &str,
    identity: &ServerIdentity,
    trusted: &Certificate,
) -> Attempt {
    let server = server_endpoint(listen.parse().unwrap(), identity).unwrap();
    let address = server.local_addr().unwrap();
    let client = client_endpoint(address.try_into().unwrap(), trusted).unwrap();
    let connecting = client.connect(address, SERVER_NAME).unwrap();
    let (host, laptop) =
        within(async { tokio::join!(async { server.accept().await.unwrap().await }, connecting) })
            .await;
    Attempt { host, laptop }
}

/// A connection whose laptop trusts its host.
pub(crate) struct Pair {
    pub(crate) host: Connection,
    pub(crate) laptop: Connection,
}

pub(crate) async fn pair() -> Pair {
    let identity = ServerIdentity::generate().unwrap();
    let attempt = attempt("127.0.0.1:0", &identity, identity.certificate()).await;
    Pair {
        host: attempt.host.unwrap(),
        laptop: attempt.laptop.unwrap(),
    }
}

/// The stream a host accepts once the laptop has sent something on it.
pub(crate) async fn accepted(connection: &Connection) -> (SendStream, RecvStream) {
    within(connection.accept_bi()).await.unwrap()
}

/// A laptop's end that speaks the messages itself, connected to a host.
pub(crate) struct TestLaptop {
    pub(crate) connection: Connection,
}

/// The two halves of a stream that carries messages both ways.
pub(crate) struct Stream {
    pub(crate) send: SendStream,
    pub(crate) recv: RecvStream,
}

impl TestLaptop {
    /// Connects to the host at `address`, trusting `trusted` alone.
    pub(crate) async fn connect(
        address: SocketAddr,
        trusted: &Certificate,
    ) -> Result<Self, ConnectionError> {
        let endpoint = client_endpoint(address.try_into().unwrap(), trusted).unwrap();
        let connecting = endpoint.connect(address, SERVER_NAME).unwrap();
        Ok(Self {
            connection: within(connecting).await?,
        })
    }

    /// The control stream, after a hello of `version`.
    pub(crate) async fn greet(&self, version: &str) -> Result<Stream, HelloError> {
        let (mut send, mut recv) = self.connection.open_bi().await?;
        within(greet(&mut send, &mut recv, &version.parse().unwrap())).await?;
        Ok(Stream { send, recv })
    }

    /// A stream for `session`.
    pub(crate) async fn lane(&self, session: &SessionId) -> Stream {
        let (send, recv) = within(self.connection.open_bi()).await.unwrap();
        let mut stream = Stream { send, recv };
        let session = session.clone();
        stream.send(&Lane { session }).await;
        stream
    }

    /// The next answer to a request of git or of the files.
    pub(crate) async fn answer(&self) -> Answer {
        let mut stream = within(self.connection.accept_uni()).await.unwrap();
        let answer = within(read(&mut stream, MAX_MESSAGE)).await.unwrap();
        // It is alone on its stream.
        let end: Option<Answer> = within(read(&mut stream, MAX_MESSAGE)).await.unwrap();
        assert_eq!(end, None);
        answer.unwrap()
    }

    /// The reason the host closed the connection with.
    pub(crate) async fn closed(&self) -> String {
        let closed = within(self.connection.closed()).await.to_string();
        let reason = closed
            .strip_prefix("closed by peer: ")
            .and_then(|reason| reason.strip_suffix(" (code 0)"));
        // One the host did not close itself fails the comparison with what it was.
        reason.unwrap_or(&closed).to_owned()
    }
}

impl Stream {
    pub(crate) async fn send<T: Serialize>(&mut self, message: &T) {
        let frame = encode(message, MAX_MESSAGE).unwrap();
        within(self.send.write_all(&frame)).await.unwrap();
    }

    pub(crate) async fn next<T: DeserializeOwned>(&mut self) -> T {
        within(read(&mut self.recv, MAX_MESSAGE))
            .await
            .unwrap()
            .unwrap()
    }
}

/// Waits until `done` holds, for what a fake records without telling anybody.
pub(crate) async fn until(done: impl Fn() -> bool) {
    within(async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}
