//! The two ends of a connection between two machines: QUIC on loopback, its certificate and its
//! settings.
//!
//! Until two machines can be paired, a host is only reached on the computer it runs on, which
//! [`LoopbackAddr`] makes certain for both ends. The host makes a certificate for itself at each
//! start and keeps the key in memory. The laptop is given that certificate and trusts it alone:
//! it is the only root the usual check of a server's certificate knows. The host asks for no
//! certificate of the laptop. Both ends speak TLS 1.3 with ring, whatever the process default is.

use std::fmt;
use std::io;
use std::net::{AddrParseError, IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::{NoInitialCipherSuite, QuicClientConfig, QuicServerConfig};
use quinn::{Endpoint, IdleTimeout, TransportConfig, VarInt};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{OtherError, RootCertStore, SupportedProtocolVersion};
use thiserror::Error;

/// The name every host's certificate is made for and a laptop connects to.
pub(crate) const SERVER_NAME: &str = "partitur";

/// The protocol both ends name in the handshake.
const ALPN: &[u8] = b"partitur";

const TLS_VERSIONS: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];

/// How often a quiet connection shows that it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// The milliseconds after which a connection that nothing arrives on is lost.
const IDLE_LIMIT: VarInt = VarInt::from_u32(45_000);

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

/// Why a certificate cannot be made or used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CertificateError {
    /// The host could not make its certificate.
    #[error("cannot make a certificate")]
    Generate(#[source] rcgen::Error),
    /// The certificate cannot be used for a connection. That QUIC finds no cipher suite to start
    /// with is told here too, as the [`rustls::Error::Other`] that holds quinn's error.
    #[error("the certificate cannot be used")]
    Unusable(#[source] rustls::Error),
}

/// A host's certificate in DER, checked to be one. Its `Debug` does not print the bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Certificate(CertificateDer<'static>);

impl Certificate {
    /// The certificate that `der` holds.
    ///
    /// # Errors
    ///
    /// Returns [`CertificateError::Unusable`] when the bytes are no certificate.
    pub fn from_der(der: Vec<u8>) -> Result<Self, CertificateError> {
        let certificate = Self(der.into());
        certificate.as_only_root()?;
        Ok(certificate)
    }

    /// Its bytes, which [`from_der`](Self::from_der) reads back.
    #[must_use]
    pub fn as_der(&self) -> &[u8] {
        &self.0
    }

    /// The roots of a laptop that trusts this certificate and no other.
    fn as_only_root(&self) -> Result<RootCertStore, CertificateError> {
        let mut roots = RootCertStore::empty();
        roots
            .add(self.0.clone())
            .map_err(CertificateError::Unusable)?;
        Ok(roots)
    }
}

impl fmt::Debug for Certificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Certificate")
    }
}

/// A certificate the host makes at each start; the key stays in memory.
pub struct ServerIdentity {
    certificate: Certificate,
    key: PrivatePkcs8KeyDer<'static>,
}

impl ServerIdentity {
    /// A new certificate with a new key.
    ///
    /// # Errors
    ///
    /// Returns [`CertificateError::Generate`] when none can be made, and
    /// [`CertificateError::Unusable`] when the one made cannot be used.
    pub fn generate() -> Result<Self, CertificateError> {
        let made = rcgen::generate_simple_self_signed([SERVER_NAME.to_owned()])
            .map_err(CertificateError::Generate)?;
        Ok(Self {
            certificate: Certificate::from_der(made.cert.der().to_vec())?,
            key: made.signing_key.serialize_der().into(),
        })
    }

    /// The certificate, which a laptop needs to trust this host.
    #[must_use]
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }
}

impl fmt::Debug for ServerIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerIdentity")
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
    /// The host's certificate cannot be used.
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

/// A host's end, which listens on `listen` and shows the certificate of `identity`. It has to be
/// made inside a tokio runtime.
///
/// # Errors
///
/// Returns [`ServeError::Listen`] when the address cannot be listened on, and
/// [`ServeError::Certificate`] when the certificate cannot be used.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the host's side will accept its laptops on it")
)]
pub(crate) fn server_endpoint(
    listen: LoopbackAddr,
    identity: &ServerIdentity,
) -> Result<Endpoint, ServeError> {
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(TLS_VERSIONS)
        .map_err(CertificateError::Unusable)?
        .with_no_client_auth()
        .with_single_cert(
            vec![identity.certificate.0.clone()],
            identity.key.clone_key().into(),
        )
        .map_err(CertificateError::Unusable)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = QuicServerConfig::try_from(tls).map_err(no_initial_suite)?;
    let mut config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(Arc::new(transport()));
    let address = listen.get();
    Endpoint::server(config, address).map_err(|error| ServeError::Listen { address, error })
}

/// A laptop's end for `host`, which trusts `certificate` alone. Its socket is on the loopback
/// address of the host's family, so nothing outside this computer reaches it. It has to be made
/// inside a tokio runtime.
///
/// # Errors
///
/// Returns [`ConnectError::Certificate`] when the certificate cannot be used, and
/// [`ConnectError::Socket`] when no socket can be opened.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the laptop's side will connect to its host with it"
    )
)]
pub(crate) fn client_endpoint(
    host: LoopbackAddr,
    certificate: &Certificate,
) -> Result<Endpoint, ConnectError> {
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(TLS_VERSIONS)
        .map_err(CertificateError::Unusable)?
        .with_root_certificates(certificate.as_only_root()?)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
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

fn provider() -> Arc<CryptoProvider> {
    #[expect(
        deprecated,
        reason = "rustls deprecates ring for its lack of post-quantum key exchange and offers no other way to its provider"
    )]
    let ring = rustls::crypto::ring::default_provider();
    Arc::new(ring)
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

    use quinn::crypto::rustls::HandshakeData;
    use quinn::{Connection, ConnectionError};

    use super::*;
    use crate::test_support::{attempt, pair, within};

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

    #[test]
    fn bytes_that_are_no_certificate_are_refused() {
        let result = Certificate::from_der(vec![1, 2, 3]);

        assert!(
            matches!(result, Err(CertificateError::Unusable(_))),
            "{result:?}"
        );
    }

    #[test]
    fn a_certificate_survives_its_der() {
        let identity = ServerIdentity::generate().unwrap();

        let read = Certificate::from_der(identity.certificate().as_der().to_vec()).unwrap();

        assert_eq!(&read, identity.certificate());
    }

    #[test]
    fn an_identity_does_not_show_its_key() {
        let identity = ServerIdentity::generate().unwrap();

        assert_eq!(format!("{identity:?}"), "ServerIdentity");
        assert_eq!(format!("{:?}", identity.certificate()), "Certificate");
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
    async fn the_hosts_certificate_is_accepted() {
        let identity = ServerIdentity::generate().unwrap();

        for own in own_addresses() {
            let attempt = attempt(&format!("{own}:0"), &identity, identity.certificate()).await;

            for side in [attempt.host, attempt.laptop] {
                let data = side.unwrap().handshake_data().unwrap();
                let data = data.downcast::<HandshakeData>().unwrap();
                assert_eq!(data.protocol.as_deref(), Some(&b"partitur"[..]));
            }
        }
    }

    #[tokio::test]
    async fn another_certificate_is_refused() {
        let shown = ServerIdentity::generate().unwrap();
        let trusted = ServerIdentity::generate().unwrap();

        let attempt = attempt("127.0.0.1:0", &shown, trusted.certificate()).await;

        let refused = attempt.laptop.unwrap_err();
        assert!(
            matches!(&refused, ConnectionError::TransportError(error)
                if error.reason.contains("invalid peer certificate")),
            "{refused:?}"
        );
        assert!(attempt.host.is_err());
    }

    #[tokio::test]
    async fn a_laptops_socket_is_on_the_loopback_address_of_its_hosts_family() {
        let identity = ServerIdentity::generate().unwrap();

        for own in own_addresses() {
            let host = loopback(&format!("{own}:7411"));

            let endpoint = client_endpoint(host, identity.certificate()).unwrap();

            let address = endpoint.local_addr().unwrap();
            assert_eq!(address.ip(), host.get().ip());
            assert_ne!(address.port(), 0);
        }
    }

    #[tokio::test]
    async fn an_address_in_use_cannot_be_listened_on() {
        let identity = ServerIdentity::generate().unwrap();
        let first = server_endpoint(loopback("127.0.0.1:0"), &identity).unwrap();
        let taken = first.local_addr().unwrap();

        let second = server_endpoint(taken.try_into().unwrap(), &identity);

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
