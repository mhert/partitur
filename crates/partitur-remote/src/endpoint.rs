//! The two ends of a connection between two machines: QUIC on loopback, its certificate and its
//! settings.
//!
//! For now a host is only reached on the computer it runs on, which [`LoopbackAddr`] makes certain
//! for both ends. Each end shows the certificate of its [`Identity`] and proves that it has the key.
//! The laptop lets in the one host whose certificate it was given, and the host the laptops its
//! [`Access`] knows; [`verify`](crate::verify) has both checks. The one connection that is made
//! without knowing the other side is that of a [`pairing`](crate::pairing). Both ends speak TLS 1.3
//! with aws-lc-rs, whatever the process default is, and prefer the post-quantum key exchange
//! X25519MLKEM768.
//!
//! No TLS session is ever resumed, since rustls then takes over the laptop's certificate of the
//! first connection and does not ask whether that laptop is still paired. The host hands out no
//! tickets and keeps no session, whatever a laptop would like, and the laptop does not ask.
//!
//! The handshake also says what a connection is for, its [`Protocol`]. A host takes little of a
//! connection before it knows who is there: [`ARRIVAL_WINDOW`] bytes that nobody has read.

use std::io;
use std::net::{AddrParseError, IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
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
use crate::identity::{Certificate, CertificateError, Identity};
use crate::verify::{KnownLaptops, OnlyHost};

/// The name every host's certificate is made for and a laptop connects to.
pub(crate) const SERVER_NAME: &str = "partitur";

/// The code a host closes a connection with whose laptop is not paired, or not any more.
pub(crate) const NOT_PAIRED: VarInt = VarInt::from_u32(1);

/// The TLS alert `access_denied`, which a side ends the handshake with that refuses the other's
/// certificate.
pub(crate) const ACCESS_DENIED: u8 = 49;

/// Whether `error` is how a host ends a connection whose laptop it does not know. Everybody can end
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

/// What a connection is for, as the laptop names it in the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Protocol {
    /// Using the host, which is for paired laptops alone.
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

/// How many bytes a laptop may send that the host has not read yet, until its hello is done. For one
/// that pairs this never changes.
const ARRIVAL_WINDOW: VarInt = VarInt::from_u32(64 * 1024);

/// How many bytes a laptop may send that the host has not read yet, from its hello on.
pub(crate) const CONNECTION_WINDOW: VarInt = VarInt::from_u32(32 * 1024 * 1024);

/// How long an end that stops waits for the other to hear that their connection is closed.
pub(crate) const CLOSING_LIMIT: Duration = Duration::from_secs(2);

/// The most two-way streams the other end may have open, one of which each session takes.
const MAX_STREAMS: VarInt = VarInt::from_u32(4096);

/// The most one-way streams the other end may have open, one of which each answer takes.
const MAX_ONE_WAY_STREAMS: VarInt = VarInt::from_u32(1024);

/// An address of this computer itself, the only kind served or connected to until pairing exists.
///
/// ```
/// use partitur_remote::{AddressError, LoopbackAddr};
///
/// let own: LoopbackAddr = "127.0.0.1:7411".parse()?;
/// assert_eq!(own.get().port(), 7411);
///
/// let every = "0.0.0.0:7411".parse::<LoopbackAddr>();
/// assert!(matches!(every, Err(AddressError::NotLoopback(_))));
/// # Ok::<(), AddressError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackAddr(SocketAddr);

/// An address that is not one of this computer itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{0} is not an address of this computer; only loopback is served until pairing exists")]
pub struct NotLoopback(pub SocketAddr);

/// Why a text is no [`LoopbackAddr`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AddressError {
    /// The text is not an IP address with a port.
    #[error("not an IP address with a port")]
    Malformed(#[from] AddrParseError),
    /// The address is another computer's, or stands for every address of this one.
    #[error(transparent)]
    NotLoopback(#[from] NotLoopback),
}

impl LoopbackAddr {
    /// The address itself.
    #[must_use]
    pub fn get(self) -> SocketAddr {
        self.0
    }
}

impl TryFrom<SocketAddr> for LoopbackAddr {
    type Error = NotLoopback;

    fn try_from(address: SocketAddr) -> Result<Self, Self::Error> {
        if address.ip().is_loopback() {
            Ok(Self(address))
        } else {
            Err(NotLoopback(address))
        }
    }
}

impl FromStr for LoopbackAddr {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(text.parse::<SocketAddr>()?.try_into()?)
    }
}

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

/// Why a laptop's side does not start. A host that does not answer is a
/// [`HostEvent::Lost`](partitur_core::HostEvent::Lost) instead.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ConnectError {
    /// The laptop's own certificate cannot be used.
    #[error(transparent)]
    Certificate(#[from] CertificateError),
    /// The laptop has no socket to connect from.
    #[error("cannot open a socket to connect from")]
    Socket(#[source] io::Error),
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
    listen: LoopbackAddr,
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
        .with_client_cert_verifier(Arc::new(KnownLaptops::new(access)))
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
    listen: LoopbackAddr,
    tls: rustls::ServerConfig,
) -> Result<Endpoint, ServeError> {
    let crypto = QuicServerConfig::try_from(tls).map_err(no_initial_suite)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    let mut transport = transport();
    transport.receive_window(ARRIVAL_WINDOW);
    config.transport_config(Arc::new(transport));
    let address = listen.get();
    Endpoint::server(config, address).map_err(|error| ServeError::Listen { address, error })
}

/// A laptop's end for `host`, which lets in the one that shows `certificate` alone and shows that
/// of `identity`. Its socket is on the loopback address of the host's family, so nothing outside
/// this computer reaches it. It has to be made inside a tokio runtime.
///
/// # Errors
///
/// Returns [`ConnectError::Certificate`] when the certificate of `identity` cannot be used, and
/// [`ConnectError::Socket`] when no socket can be opened.
pub(crate) fn client_endpoint(
    host: LoopbackAddr,
    certificate: &Certificate,
    identity: &Identity,
) -> Result<Endpoint, ConnectError> {
    connecting_with(host, client_tls(certificate, identity)?)
}

/// What a laptop does in the TLS handshake with the host that shows `certificate`.
pub(crate) fn client_tls(
    certificate: &Certificate,
    identity: &Identity,
) -> Result<rustls::ClientConfig, CertificateError> {
    let only = OnlyHost::new(certificate.clone());
    laptop_tls(Arc::new(only), Protocol::Work, identity)
}

/// What a laptop does in the TLS handshake for a connection of `protocol`. `check` decides which
/// host it takes.
pub(crate) fn laptop_tls(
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

/// A laptop's end for `host` that does `tls`.
pub(crate) fn connecting_with(
    host: LoopbackAddr,
    tls: rustls::ClientConfig,
) -> Result<Endpoint, ConnectError> {
    let crypto = QuicClientConfig::try_from(tls).map_err(no_initial_suite)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    config.transport_config(Arc::new(transport()));
    let own: IpAddr = match host.get() {
        SocketAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
        SocketAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
    };
    let mut endpoint = Endpoint::client((own, 0).into()).map_err(ConnectError::Socket)?;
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

/// What both ends set for a connection.
fn transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(IdleTimeout::from(IDLE_LIMIT)))
        .max_concurrent_bidi_streams(MAX_STREAMS)
        .max_concurrent_uni_streams(MAX_ONE_WAY_STREAMS);
    transport
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::net::UdpSocket;
    use std::pin::pin;
    use std::task::{Context, Waker};

    use rustls::{NamedGroup, RootCertStore};

    use super::*;
    use crate::test_support::{attempt, hosting, pair, within};

    fn loopback(text: &str) -> LoopbackAddr {
        text.parse().unwrap()
    }

    #[test]
    fn only_this_computers_addresses_are_loopback() {
        for other in ["0.0.0.0:0", "192.0.2.1:0", "[::]:0"] {
            let address: SocketAddr = other.parse().unwrap();

            assert_eq!(LoopbackAddr::try_from(address), Err(NotLoopback(address)));
            assert!(
                matches!(
                    other.parse::<LoopbackAddr>(),
                    Err(AddressError::NotLoopback(NotLoopback(refused))) if refused == address
                ),
                "{other}"
            );
        }
        for own in ["127.0.0.1:0", "127.0.0.2:0", "[::1]:0"] {
            assert_eq!(loopback(own).get().to_string(), own);
        }
        assert!(matches!(
            "pc:7411".parse::<LoopbackAddr>(),
            Err(AddressError::Malformed(_))
        ));
    }

    #[test]
    fn a_refused_address_says_why() {
        let refused = "192.0.2.1:7411".parse::<LoopbackAddr>().unwrap_err();

        assert_eq!(
            refused.to_string(),
            "192.0.2.1:7411 is not an address of this computer; \
             only loopback is served until pairing exists"
        );
    }

    /// Either is enough to keep a laptop from resuming, so no connection shows that one is missing.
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

            let (host, laptop) = (attempt.host.unwrap(), attempt.laptop.unwrap());
            let shown = attempt.keys.laptop.certificate();
            assert_eq!(peer_certificate(&host).as_ref(), Some(shown));
            assert_eq!(
                peer_certificate(&laptop).as_ref(),
                Some(identity.certificate())
            );
            for side in [host, laptop] {
                assert_eq!(Protocol::of(&side), Some(Protocol::Work));
            }
        }
    }

    #[tokio::test]
    async fn another_certificate_is_refused() {
        let shown = Identity::generate().unwrap();
        let trusted = Identity::generate().unwrap();

        let attempt = attempt("127.0.0.1:0", &shown, trusted.certificate()).await;

        let refused = attempt.laptop.unwrap_err();
        assert!(
            matches!(&refused, ConnectionError::TransportError(error)
                if error.code == TransportErrorCode::crypto(49)),
            "{refused:?}"
        );
        assert!(attempt.host.is_err());
    }

    #[tokio::test]
    async fn a_laptops_socket_is_on_the_loopback_address_of_its_hosts_family() {
        let (_, keys) = hosting();

        for own in own_addresses() {
            let host = loopback(&format!("{own}:7411"));

            let endpoint = client_endpoint(host, &keys.host, &keys.laptop).unwrap();

            let address = endpoint.local_addr().unwrap();
            assert_eq!(address.ip(), host.get().ip());
            assert_ne!(address.port(), 0);
        }
    }

    #[tokio::test]
    async fn an_address_in_use_cannot_be_listened_on() {
        let (host, _) = hosting();
        let access = host.access.clone();
        let first = server_endpoint(host.listen, &host.identity, access).unwrap();
        let taken = first.local_addr().unwrap();

        let second = server_endpoint(taken.try_into().unwrap(), &host.identity, host.access);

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
    async fn each_side_may_open_4096_streams_and_1024_one_way() {
        let pair = pair().await;

        for side in [&pair.host, &pair.laptop] {
            let mut open = Vec::new();
            for _ in 0..4096 {
                open.push(within(side.open_bi()).await.unwrap());
            }
            assert!(!opens_bi(side));

            let mut one_way = Vec::new();
            for _ in 0..1024 {
                one_way.push(within(side.open_uni()).await.unwrap());
            }
            assert!(!opens_uni(side));
        }
    }

    #[test]
    fn a_quiet_connection_is_kept_alive_and_a_dead_one_given_up() {
        let settings = format!("{:?}", transport());

        assert!(
            settings.contains("keep_alive_interval: Some(15s)"),
            "{settings}"
        );
        assert!(
            settings.contains("max_idle_timeout: Some(45000)"),
            "{settings}"
        );
    }
}
