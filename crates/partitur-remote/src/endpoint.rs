//! The two ends of a connection between two machines: QUIC, its certificates and its settings.
//!
//! A host listens on the address it is given, which may be every one of its computer, so anybody in
//! the network can knock. A client's socket takes any free port, and [`address`](crate::address)
//! finds the way to the host. Each end shows the certificate of its [`Identity`] and proves that it
//! has the key. The client lets in the one host whose certificate it was given, and the host the
//! clients its [`Access`] knows; [`verify`](crate::verify) has both checks. The one connection that
//! is made without knowing the other side is that of a [`pairing`](crate::pairing). Both ends speak
//! TLS 1.3 with aws-lc-rs, whatever the process default is, and prefer the post-quantum key
//! exchange X25519MLKEM768.
//!
//! No TLS session is ever resumed, since rustls then takes over the client's certificate of the
//! first connection and does not ask whether that client is still paired. The host hands out no
//! tickets and keeps no session, whatever a client would like, and the client does not ask.
//!
//! The handshake also says what a connection is for, its [`Protocol`]. A host takes little of a
//! connection before it knows who is there: [`ARRIVAL_WINDOW`] bytes that nobody has read. After
//! that, and on the client always, it is [`CONNECTION_WINDOW`]. Only a client opens two-way streams
//! and only a host one-way ones; neither can open one of the other kind.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::{
    HandshakeData, NoInitialCipherSuite, QuicClientConfig, QuicServerConfig,
};
use quinn::{
    Connection, ConnectionError, Endpoint, IdleTimeout, TransportConfig, TransportErrorCode, VarInt,
};
use rustls::client::Resumption;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::NoServerSessionStorage;
use rustls::{OtherError, SupportedProtocolVersion};
use thiserror::Error;

use crate::access::Access;
use crate::code::Side;
use crate::identity::{Certificate, CertificateError, Identity};
use crate::verify::{KnownClients, OnlyHost};

/// The name every host's certificate is made for and a client asks for in the handshake, whatever
/// name or address the user typed. It is readable on the way, so it must not say more.
pub(crate) const SERVER_NAME: &str = "partitur";

/// The code a host closes a connection with whose client is not paired, or not any more.
pub(crate) const NOT_PAIRED: VarInt = VarInt::from_u32(1);

/// The TLS alert `access_denied`, which a side ends the handshake with that refuses the other's
/// certificate.
pub(crate) const ACCESS_DENIED: u8 = 49;

/// Whether `error` is how a host ends a connection whose client it does not know. Everybody can end
/// one like that, also before it has shown who it is, so this says nothing about who the host is.
pub(crate) fn refused_by_the_host(error: &ConnectionError) -> bool {
    match error {
        ConnectionError::ConnectionClosed(hosts) => {
            hosts.error_code == TransportErrorCode::crypto(ACCESS_DENIED)
        }
        ConnectionError::ApplicationClosed(hosts) => hosts.error_code == NOT_PAIRED,
        _ => false,
    }
}

/// `error` without what the other side said when it closed the connection. As long as that side has
/// not proved who it is, its words are a stranger's, and the user must not read them.
pub(crate) fn without_words(mut error: ConnectionError) -> ConnectionError {
    match &mut error {
        ConnectionError::ConnectionClosed(close) => close.reason.clear(),
        ConnectionError::ApplicationClosed(close) => close.reason.clear(),
        _ => {}
    }
    error
}

/// What a connection is for, as the client names it in the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    /// Using the host, which is for paired clients alone.
    Work,
    /// Pairing with the host. The number is that of the exchange, which has to stay readable for
    /// other versions of Partitur.
    Pairing,
}

impl Protocol {
    /// The name in the handshake.
    const fn alpn(self) -> &'static [u8] {
        match self {
            Self::Work => b"partitur",
            Self::Pairing => b"partitur-pairing-1",
        }
    }

    /// The one that both ends of `connection` agreed on.
    pub(crate) fn of(connection: &Connection) -> Option<Self> {
        let data = connection.handshake_data()?;
        let agreed = data.downcast::<HandshakeData>().ok()?.protocol?;
        [Self::Work, Self::Pairing]
            .into_iter()
            .find(|protocol| protocol.alpn() == agreed)
    }
}

const TLS_VERSIONS: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// How often a quiet connection shows that it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// The milliseconds after which a connection that nothing arrives on is lost.
const IDLE_LIMIT: VarInt = VarInt::from_u32(45_000);

/// How many bytes a client may send that the host has not read yet, until its hello is done. For one
/// that pairs this never changes.
const ARRIVAL_WINDOW: VarInt = VarInt::from_u32(64 * 1024);

/// How many bytes a side may send that the other has not read yet. For a client that is from its
/// hello on.
pub(crate) const CONNECTION_WINDOW: VarInt = VarInt::from_u32(32 * 1024 * 1024);

/// How long an end that stops waits for the other to hear that their connection is closed.
pub(crate) const CLOSING_LIMIT: Duration = Duration::from_secs(2);

/// The most two-way streams a client may have open, one of which each session takes.
const MAX_STREAMS: VarInt = VarInt::from_u32(4096);

/// The most one-way streams a host may have open, one of which each answer takes.
const MAX_ONE_WAY_STREAMS: VarInt = VarInt::from_u32(1024);

/// Why a host's side does not start.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ServeError {
    /// The address cannot be listened on.
    #[error("cannot listen on {address}")]
    Listen {
        /// The address.
        address: SocketAddr,
        /// What the system said.
        #[source]
        error: io::Error,
    },
    /// The host has no certificate it can show.
    #[error(transparent)]
    Certificate(#[from] CertificateError),
    /// The runtime of the connections did not start.
    #[error("cannot start the runtime of the connections")]
    Runtime(#[source] io::Error),
    /// The thread of the connections did not start.
    #[error("cannot start the thread of the connections")]
    Spawn(#[source] io::Error),
}

/// Why a client's side does not start. An address that leads nowhere and a host that does not
/// answer are a [`HostEvent::Lost`](partitur_core::HostEvent::Lost) instead.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConnectError {
    /// The client's own certificate cannot be used.
    #[error(transparent)]
    Certificate(#[from] CertificateError),
    /// The runtime of the connection did not start.
    #[error("cannot start the runtime of the connection")]
    Runtime(#[source] io::Error),
    /// The thread of the connection did not start.
    #[error("cannot start the thread of the connection")]
    Spawn(#[source] io::Error),
}

/// A host's end, which listens on `listen`, shows the certificate of `identity` and lets in whom
/// `access` does. It has to be made inside a tokio runtime.
///
/// # Errors
///
/// Returns [`ServeError::Listen`] when the address cannot be listened on, and
/// [`ServeError::Certificate`] when the certificate cannot be used.
pub(crate) fn server_endpoint(
    listen: SocketAddr,
    identity: &Identity,
    access: Access,
) -> Result<Endpoint, ServeError> {
    listening_with(listen, server_tls(identity, access)?)
}

/// What a host does in the TLS handshake.
pub(crate) fn server_tls(
    identity: &Identity,
    access: Access,
) -> Result<rustls::ServerConfig, CertificateError> {
    let (chain, key) = shown(identity);
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(TLS_VERSIONS)
        .map_err(CertificateError::Unusable)?
        .with_client_cert_verifier(Arc::new(KnownClients::new(access)))
        .with_single_cert(chain, key)
        .map_err(CertificateError::Unusable)?;
    tls.alpn_protocols = [Protocol::Work, Protocol::Pairing]
        .map(|protocol| protocol.alpn().to_vec())
        .into();
    tls.send_tls13_tickets = 0;
    tls.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(tls)
}

/// A host's end on `listen` that does `tls`.
pub(crate) fn listening_with(
    listen: SocketAddr,
    tls: rustls::ServerConfig,
) -> Result<Endpoint, ServeError> {
    let crypto = QuicServerConfig::try_from(tls).map_err(no_initial_suite)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(Arc::new(transport(Side::Host)));
    Endpoint::server(config, listen).map_err(|error| ServeError::Listen {
        address: listen,
        error,
    })
}

/// What a client does in the TLS handshake with the host that shows `certificate`.
pub(crate) fn host_tls(
    certificate: &Certificate,
    identity: &Identity,
) -> Result<rustls::ClientConfig, CertificateError> {
    let only = OnlyHost::new(certificate.clone());
    client_tls(Arc::new(only), Protocol::Work, identity)
}

/// What a client does in the TLS handshake for a connection of `protocol`. `check` decides which
/// host it takes.
pub(crate) fn client_tls(
    check: Arc<dyn ServerCertVerifier>,
    protocol: Protocol,
    identity: &Identity,
) -> Result<rustls::ClientConfig, CertificateError> {
    let (chain, key) = shown(identity);
    // What rustls calls dangerous is any check but its own of a chain up to an authority.
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(TLS_VERSIONS)
        .map_err(CertificateError::Unusable)?
        .dangerous()
        .with_custom_certificate_verifier(check)
        .with_client_auth_cert(chain, key)
        .map_err(CertificateError::Unusable)?;
    tls.alpn_protocols = vec![protocol.alpn().to_vec()];
    tls.resumption = Resumption::disabled();
    Ok(tls)
}

/// What a client connects with that does `tls`.
pub(crate) fn client_config(
    tls: rustls::ClientConfig,
) -> Result<quinn::ClientConfig, CertificateError> {
    let crypto = QuicClientConfig::try_from(tls).map_err(no_initial_suite)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(Arc::new(transport(Side::Client)));
    Ok(config)
}

/// A client's end that connects to `host` with `config`. It is for addresses of that family alone,
/// and has to be made inside a tokio runtime.
///
/// # Errors
///
/// Fails when no socket can be opened, as one for IPv6 on a computer without it.
pub(crate) fn client_endpoint(
    host: SocketAddr,
    config: quinn::ClientConfig,
) -> io::Result<Endpoint> {
    let own: IpAddr = match host {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let mut endpoint = Endpoint::client((own, 0).into())?;
    endpoint.set_default_client_config(config);
    Ok(endpoint)
}

/// What a side shows of its `identity`, the key to sign with included.
pub(crate) fn shown(identity: &Identity) -> (Vec<CertificateDer<'static>>, PrivateKeyDer<'static>) {
    let certificate = identity.certificate().as_der().to_vec();
    let key = PrivatePkcs8KeyDer::from(identity.key_der().to_vec());
    (vec![certificate.into()], key.into())
}

/// The certificate the other end of `connection` has shown, whose key it has.
pub(crate) fn peer_certificate(connection: &Connection) -> Option<Certificate> {
    let chain = connection.peer_identity()?;
    let chain = chain.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    Certificate::from_der(chain.first()?.to_vec()).ok()
}

pub(crate) fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn no_initial_suite(error: NoInitialCipherSuite) -> CertificateError {
    CertificateError::Unusable(OtherError(Arc::new(error)).into())
}

/// What `side` sets for a connection. The streams and the window are what it lets the other side
/// have.
fn transport(side: Side) -> TransportConfig {
    let none = VarInt::from_u32(0);
    let (two_way, one_way, window) = match side {
        Side::Client => (none, MAX_ONE_WAY_STREAMS, CONNECTION_WINDOW),
        Side::Host => (MAX_STREAMS, none, ARRIVAL_WINDOW),
    };
    let mut transport = TransportConfig::default();
    transport
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(IdleTimeout::from(IDLE_LIMIT)))
        .max_concurrent_bidi_streams(two_way)
        .max_concurrent_uni_streams(one_way)
        .receive_window(window)
        // Nothing here is sent as a datagram, so none is kept.
        .datagram_receive_buffer_size(None);
    transport
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::net::UdpSocket;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Waker};

    use quinn::{ApplicationClose, ConnectionClose};
    use rustls::{NamedGroup, RootCertStore};
    use tokio::task::JoinSet;

    use super::*;
    use crate::test_support::{Pair, attempt, endpoint_trusting, hosting, pair, until, within};

    /// Either is enough to keep a client from resuming, so no connection shows that one is missing.
    #[test]
    fn a_host_gives_no_ticket_and_keeps_no_session() {
        let (hosting, _) = hosting();

        let tls = server_tls(&hosting.identity, hosting.access).unwrap();

        assert_eq!(tls.send_tls13_tickets, 0);
        assert!(!tls.session_storage.can_cache());
        assert!(!tls.session_storage.put(vec![1], vec![2]));
        assert_eq!(tls.session_storage.get(&[1]), None);
    }

    #[test]
    fn a_strangers_words_are_dropped() {
        let words = "pay\n\u{202e}here";
        let closings = [
            ConnectionError::ConnectionClosed(ConnectionClose {
                error_code: TransportErrorCode::crypto(40),
                frame_type: None,
                reason: words.into(),
            }),
            ConnectionError::ApplicationClosed(ApplicationClose {
                error_code: NOT_PAIRED,
                reason: words.into(),
            }),
        ];
        for closing in closings {
            assert!(closing.to_string().contains("pay"), "{closing}");
            let code = refused_by_the_host(&closing);

            let left = without_words(closing);

            assert!(!left.to_string().contains("pay"), "{left}");
            assert_eq!(refused_by_the_host(&left), code);
        }
    }

    #[test]
    fn the_key_exchange_is_post_quantum() {
        let first = provider().kx_groups.first().map(|group| group.name());

        assert_eq!(first, Some(NamedGroup::X25519MLKEM768));
    }

    #[test]
    fn a_provider_quic_cannot_start_with_is_unusable() {
        let mut provider = provider();
        Arc::make_mut(&mut provider)
            .cipher_suites
            .retain(|suite| suite.suite() != rustls::CipherSuite::TLS13_AES_128_GCM_SHA256);
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(TLS_VERSIONS)
            .unwrap()
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
        let cause = QuicClientConfig::try_from(tls).err().unwrap();

        let error = no_initial_suite(cause);

        assert!(
            matches!(
                &error,
                CertificateError::Unusable(rustls::Error::Other(OtherError(cause)))
                    if cause.is::<NoInitialCipherSuite>()
            ),
            "{error:?}"
        );
    }

    /// The loopback address of each family this machine has. One without IPv6 cannot bind it with
    /// a plain socket either.
    fn own_addresses() -> impl Iterator<Item = &'static str> {
        ["127.0.0.1", "[::1]"]
            .into_iter()
            .filter(|own| *own != "[::1]" || UdpSocket::bind("[::1]:0").is_ok())
    }

    #[tokio::test]
    async fn two_paired_sides_accept_each_other() {
        let identity = Identity::generate().unwrap();

        for own in own_addresses() {
            let attempt = attempt(&format!("{own}:0"), &identity, identity.certificate()).await;

            let (host, client) = (attempt.host.unwrap(), attempt.client.unwrap());
            let shown = attempt.keys.client.certificate();
            assert_eq!(peer_certificate(&host).as_ref(), Some(shown));
            assert_eq!(
                peer_certificate(&client).as_ref(),
                Some(identity.certificate())
            );
            for side in [host, client] {
                assert_eq!(Protocol::of(&side), Some(Protocol::Work));
            }
        }
    }

    #[tokio::test]
    async fn another_certificate_is_refused() {
        let shown = Identity::generate().unwrap();
        let trusted = Identity::generate().unwrap();

        let attempt = attempt("127.0.0.1:0", &shown, trusted.certificate()).await;

        let refused = attempt.client.unwrap_err();
        assert!(
            matches!(&refused, ConnectionError::TransportError(error)
                if error.code == TransportErrorCode::crypto(49)),
            "{refused:?}"
        );
        assert!(attempt.host.is_err());
    }

    #[tokio::test]
    async fn a_clients_socket_is_on_the_unspecified_address_of_its_hosts_family() {
        let (_, keys) = hosting();

        for own in own_addresses() {
            let host: SocketAddr = format!("{own}:7411").parse().unwrap();

            let endpoint = endpoint_trusting(host, &keys.host, &keys.client);

            let address = endpoint.local_addr().unwrap();
            assert!(address.ip().is_unspecified());
            assert_eq!(address.is_ipv6(), host.is_ipv6());
            assert_ne!(address.port(), 0);
        }
    }

    #[tokio::test]
    async fn an_address_in_use_cannot_be_listened_on() {
        let (host, _) = hosting();
        let access = host.access.clone();
        let first = server_endpoint(host.listen, &host.identity, access).unwrap();
        let taken = first.local_addr().unwrap();

        let second = server_endpoint(taken, &host.identity, host.access);

        assert!(
            matches!(
                &second,
                Err(ServeError::Listen { address, error })
                    if *address == taken && error.kind() == io::ErrorKind::AddrInUse
            ),
            "{second:?}"
        );
    }

    /// Whether the other side of `connection` lets it open one more stream now.
    fn opens_bi(connection: &Connection) -> bool {
        pin!(connection.open_bi())
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
    }

    fn opens_uni(connection: &Connection) -> bool {
        pin!(connection.open_uni())
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_ready()
    }

    #[tokio::test]
    async fn a_host_opens_no_two_way_stream() {
        let Pair { host, client, .. } = pair().await;

        assert!(!opens_bi(&host));

        let mut open = Vec::new();
        for _ in 0..4096 {
            open.push(within(client.open_bi()).await.unwrap());
        }
        assert!(!opens_bi(&client));
    }

    #[tokio::test]
    async fn a_client_opens_no_one_way_stream() {
        let Pair { host, client, .. } = pair().await;

        assert!(!opens_uni(&client));

        let mut open = Vec::new();
        for _ in 0..1024 {
            open.push(within(host.open_uni()).await.unwrap());
        }
        assert!(!opens_uni(&host));
    }

    #[tokio::test]
    async fn unread_data_is_bounded() {
        const LIMIT: usize = 32 * 1024 * 1024;
        let Pair { host, client, .. } = pair().await;
        let written = Arc::new(AtomicUsize::new(0));
        let mut writers = JoinSet::new();
        for _ in 0..1024 {
            let mut stream = host.open_uni().await.unwrap();
            let written = Arc::clone(&written);
            writers.spawn(async move {
                let bytes = vec![0; 64 * 1024];
                loop {
                    let count = stream.write(&bytes).await.unwrap();
                    written.fetch_add(count, Ordering::Relaxed);
                }
            });
        }

        until(|| written.load(Ordering::Relaxed) >= LIMIT).await;
        // Time for more to be written, if there was a way.
        tokio::time::sleep(Duration::from_millis(100)).await;

        assert_eq!(written.load(Ordering::Relaxed), LIMIT);
        assert!(client.close_reason().is_none());
    }

    #[test]
    fn a_quiet_connection_is_kept_alive_and_a_dead_one_given_up() {
        for side in [Side::Client, Side::Host] {
            let settings = format!("{:?}", transport(side));

            for setting in [
                "keep_alive_interval: Some(15s)",
                "max_idle_timeout: Some(45000)",
            ] {
                assert!(settings.contains(setting), "{settings}");
            }
        }
    }
}
