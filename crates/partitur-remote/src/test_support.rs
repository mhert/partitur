//! What the tests of a connection share: two sides joined over real loopback sockets, and a
//! limit on how long a test waits.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use quinn::{Connection, ConnectionError, RecvStream, SendStream};

use crate::endpoint::{Certificate, SERVER_NAME, ServerIdentity, client_endpoint, server_endpoint};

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
