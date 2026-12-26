//! Pairing: how a laptop and a host come to know each other's certificate, by a code that the user
//! carries from the one to the other.
//!
//! ```text
//! laptop                                    host
//! LaptopProves { proof }      ─────►        counts the guess, checks it and spends the code
//!                             ◄─────        HostProves { proof }   or   Refused
//! LaptopIs { name }           ─────►        keeps the laptop
//!                             ◄─────        Remembered             or   Refused
//! ```
//!
//! They talk over a connection of its own, whose [`Protocol::Pairing`] has the number of this
//! exchange, on the one stream that the laptop opens. The connection itself proves nothing: the
//! laptop takes the certificate of any host, and the host that of any laptop. All that counts are
//! the two proofs. Each is bound to the TLS connection it is sent on and to the certificates of
//! both sides, see [`binding`]. Somebody in the middle has a connection to each side, so a proof
//! that it passes on is wrong at the other end. The laptop says its name only after the host has
//! proved that it knows the code, and what it returns is the certificate that this proof was
//! bound to.
//!
//! Until then nobody knows who answers. Whatever the other side says before, such as that no code
//! is valid, is told to the user as the state of things and is never taken for a sign of who it
//! is. The words that it closes the connection with are dropped, since anybody could have written
//! them.
//!
//! A name may lead to several addresses. The next one is tried only while nothing has answered: a
//! code may be guessed five times and works once, so whoever answers first is the only one that
//! gets a proof, and what it says is final.
//!
//! This module has the laptop's side, [`pair`], and what both sides share.
//! [`host::pairing`](crate::host) has the host's.

#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use thiserror::Error;
use tokio::time::{Instant, timeout_at};

use crate::access::LaptopName;
use crate::address::{Dialer, Failed, NetAddress, Resolver, Unreachable, system_resolver};
use crate::code::{Binding, PairingCode, Side, proof, proves};
use crate::endpoint::{
    CLOSING_LIMIT, ConnectError, Protocol, laptop_config, laptop_tls, peer_certificate, provider,
    refused_by_the_host,
};
use crate::frame::{FrameError, MAX_PAIRING, encode, read};
use crate::identity::{Certificate, Identity};
use crate::message::{PairingRefusal, PairingToHost, PairingToLaptop};
use crate::verify::only_tls13;

/// How long a pairing may take, the end of its connection included.
const LIMIT: Duration = Duration::from_secs(30);

/// The name of the thread a laptop pairs on.
const THREAD_NAME: &str = "remote-pairing";

/// What the keying material that a proof is bound to is exported for.
const EXPORTER_LABEL: &[u8] = b"partitur pairing";

/// Why two computers were not paired. None of these holds the code.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PairError {
    /// The host has another code. It counts wrong ones.
    #[error(r#"the pairing code is wrong; check it, or run "partitur pair" there again"#)]
    WrongCode,
    /// The host offers no code just now.
    #[error(
        "no pairing code is valid there: it was used, is too old, or \"partitur pair\" was not run; \
         run \"partitur pair\" there"
    )]
    NoCode,
    /// Whoever answers does not know the code. Its certificate must not be used.
    #[error(
        "the computer at {address} does not know the pairing code: it is not the one the code is from"
    )]
    NotTheHost {
        /// Where it answers.
        address: NetAddress,
    },
    /// The host could not write down the pairing. The code is spent all the same.
    #[error(
        "the other computer could not keep the pairing; \
         see the log of \"partitur serve\" there, and pair again with a new code"
    )]
    NotRemembered,
    /// The host did not answer in time, or not to the end.
    #[error(
        "the computer does not answer at {address}; check that \"partitur serve\" runs there and \
         that the network lets UDP through"
    )]
    NoAnswer {
        /// Where it should answer.
        address: NetAddress,
    },
    /// The address leads to no computer.
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
    /// The connection was refused or ended.
    #[error("the connection to {address} was lost")]
    Connection {
        /// Where the host was.
        address: NetAddress,
        /// How it ended, without the words the other side gave.
        #[source]
        error: ConnectionError,
    },
    /// Whoever answers sent a message that is too large, unknown or out of its order.
    #[error("the computer at {address} does not follow the pairing")]
    Unexpected {
        /// Where it answers.
        address: NetAddress,
    },
    /// The thread of the pairing panicked.
    #[error("the pairing ended unexpectedly")]
    Failed,
    /// This computer cannot connect to anybody.
    #[error(transparent)]
    Start(#[from] ConnectError),
}

/// Pairs this computer with the host at `address`, where `code` was shown, and returns the host's
/// certificate, to be kept. The host knows this computer by the certificate of `identity` from then
/// on and calls it `name`, or something like it when that name is taken.
///
/// This waits for the network, for at most 30 seconds with the look-up of the name, so it is not for
/// the thread of a window. It may be called inside an async runtime, since it works on a thread of
/// its own.
///
/// # Errors
///
/// Returns a [`PairError`] when the two are not paired. The host may know this computer all the
/// same when the connection is lost at the very end. That does no harm, and pairing again
/// replaces it.
pub fn pair(
    address: &NetAddress,
    identity: &Identity,
    code: &PairingCode,
    name: &LaptopName,
) -> Result<Certificate, PairError> {
    pair_within(address, identity, code, name, LIMIT, system_resolver())
}

/// [`pair`] with another limit on how long that may take and another resolver.
fn pair_within(
    address: &NetAddress,
    identity: &Identity,
    code: &PairingCode,
    name: &LaptopName,
    limit: Duration,
    resolver: Resolver,
) -> Result<Certificate, PairError> {
    let deadline = Instant::now() + limit;
    let pairing = Pairing {
        address,
        identity,
        code,
        name,
        deadline,
    };
    on_its_own_thread(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ConnectError::Runtime)?;
        let check = Arc::new(AnyHost::new());
        let tls = laptop_tls(check, Protocol::Pairing, identity).map_err(ConnectError::from)?;
        let config = laptop_config(tls).map_err(ConnectError::from)?;
        let mut dialer = Dialer::new(address.clone(), resolver, config, deadline);
        let paired = runtime.block_on(async {
            let paired = pairing.reach(&mut dialer).await;
            // Lets the host hear that the connection is closed, which it is by now. One that does
            // not answer is not waited for any longer.
            let closing = deadline.min(Instant::now() + CLOSING_LIMIT);
            let _ = timeout_at(closing, dialer.wait_idle()).await;
            paired
        });
        // Dropping it would wait for a look-up that is still under way.
        runtime.shutdown_background();
        paired
    })
}

/// What `work` gives on a thread of its own, which is waited for. A runtime may neither run nor be
/// dropped on a thread of another one.
fn on_its_own_thread<T: Send>(
    work: impl FnOnce() -> Result<T, PairError> + Send,
) -> Result<T, PairError> {
    thread::scope(|scope| {
        let thread = thread::Builder::new().name(THREAD_NAME.to_owned());
        let thread = thread.spawn_scoped(scope, work);
        let done = thread.map_err(ConnectError::Spawn)?.join();
        done.unwrap_or(Err(PairError::Failed))
    })
}

/// What a laptop pairs with.
struct Pairing<'a> {
    address: &'a NetAddress,
    identity: &'a Identity,
    code: &'a PairingCode,
    name: &'a LaptopName,
    /// When it has to be done.
    deadline: Instant,
}

impl Pairing<'_> {
    /// Pairs with whoever answers first at the addresses of `dialer`.
    async fn reach(&self, dialer: &mut Dialer) -> Result<Certificate, PairError> {
        dialer.look_up().await?;
        let no_answer = || PairError::NoAnswer {
            address: self.address.clone(),
        };
        let mut failed = None;
        while let Some(connected) = dialer.next().await {
            match connected {
                // Whatever comes of it, nobody else is given a proof.
                Ok(connection) => {
                    let paired = timeout_at(self.deadline, self.exchange(connection)).await;
                    return paired.unwrap_or_else(|_| Err(no_answer()));
                }
                Err(Failed::Refused(error)) => return Err(lost(self.address, error)),
                Err(Failed::Silent) => failed = Some(no_answer()),
                // Says less than that another address was silent.
                Err(Failed::Unreachable(error)) => {
                    failed.get_or_insert(error.into());
                }
            }
        }
        Err(failed.unwrap_or_else(no_answer))
    }

    /// Does the laptop's part over `connection`, which is closed when this returns. The certificate
    /// is that of a host that has proved to know the code.
    async fn exchange(&self, connection: Connection) -> Result<Certificate, PairError> {
        let address = self.address;
        let unexpected = || PairError::Unexpected {
            address: address.clone(),
        };
        let host = peer_certificate(&connection).ok_or_else(unexpected)?;
        let binding = binding(&connection, self.identity.certificate(), &host);
        let binding = binding.ok_or_else(unexpected)?;
        let opened = connection.open_bi().await;
        let (to_host, from_host) = opened.map_err(|error| lost(address, error))?;
        let mut talk = Talk {
            address: address.clone(),
            connection,
            to_host,
            from_host,
        };
        let proof = proof(self.code, Side::Laptop, &binding);
        talk.tell(&PairingToHost::LaptopProves { proof }).await?;
        match talk.next().await? {
            PairingToLaptop::HostProves { proof } => {
                if !proves(self.code, Side::Host, &binding, &proof) {
                    return Err(PairError::NotTheHost {
                        address: address.clone(),
                    });
                }
            }
            PairingToLaptop::Refused(PairingRefusal::WrongCode) => {
                return Err(PairError::WrongCode);
            }
            PairingToLaptop::Refused(PairingRefusal::NoCode) => return Err(PairError::NoCode),
            PairingToLaptop::Refused(PairingRefusal::NotRemembered) => {
                return Err(PairError::NotRemembered);
            }
            PairingToLaptop::Remembered => return Err(unexpected()),
        }
        // Only now is it the host that the code is from.
        let name = self.name.to_string();
        talk.tell(&PairingToHost::LaptopIs { name }).await?;
        match talk.next().await? {
            PairingToLaptop::Remembered => Ok(host),
            PairingToLaptop::Refused(PairingRefusal::NotRemembered) => {
                Err(PairError::NotRemembered)
            }
            PairingToLaptop::Refused(PairingRefusal::WrongCode | PairingRefusal::NoCode)
            | PairingToLaptop::HostProves { .. } => Err(unexpected()),
        }
    }
}

/// The laptop's end of the stream of a pairing. Dropping it closes the connection.
struct Talk {
    address: NetAddress,
    connection: Connection,
    to_host: SendStream,
    from_host: RecvStream,
}

impl Talk {
    async fn tell(&mut self, message: &PairingToHost) -> Result<(), PairError> {
        let frame = encode(message, MAX_PAIRING).map_err(|error| self.failed(&error))?;
        let written = self.to_host.write_all(&frame).await;
        written.map_err(|error| self.failed(&FrameError::Io(error.into())))
    }

    async fn next(&mut self) -> Result<PairingToLaptop, PairError> {
        let message = read(&mut self.from_host, MAX_PAIRING).await;
        let message = message.map_err(|error| self.failed(&error))?;
        message.ok_or(PairError::Unexpected {
            address: self.address.clone(),
        })
    }

    /// Why a message could not be sent or read: the connection is lost, or the host does not do
    /// what it should.
    fn failed(&self, error: &FrameError) -> PairError {
        let address = &self.address;
        match (error, self.connection.close_reason()) {
            (FrameError::Io(_), Some(error)) => lost(address, error),
            _ => PairError::Unexpected {
                address: address.clone(),
            },
        }
    }
}

/// Why the connection to `address` ended with `error`.
fn lost(address: &NetAddress, mut error: ConnectionError) -> PairError {
    if refused_by_the_host(&error) {
        return PairError::NoCode;
    }
    match &mut error {
        ConnectionError::ConnectionClosed(close) => close.reason.clear(),
        ConnectionError::ApplicationClosed(close) => close.reason.clear(),
        _ => {}
    }
    PairError::Connection {
        address: address.clone(),
        error,
    }
}

/// What the proofs of a pairing over `connection` are bound to: 32 bytes that TLS derives from the
/// secrets of this one connection, so that only its two ends have them, and the certificates of
/// both ends. `None` when TLS does not give the bytes, which it does once the handshake is done.
///
/// The bytes alone would not be enough: they are derived before the laptop has shown its
/// certificate.
pub(crate) fn binding(
    connection: &Connection,
    laptop: &Certificate,
    host: &Certificate,
) -> Option<Binding> {
    let mut exporter = [0; 32];
    let given = connection.export_keying_material(&mut exporter, EXPORTER_LABEL, b"");
    given.ok().map(|()| Binding {
        exporter,
        laptop: laptop.fingerprint(),
        host: host.fingerprint(),
    })
}

/// The check of a laptop that pairs: any host is taken that has the key of the certificate it
/// shows, since the laptop does not know the host's yet. Who the host is, its proof tells. No other
/// connection may be made with this.
#[derive(Debug)]
struct AnyHost {
    algorithms: WebPkiSupportedAlgorithms,
}

impl AnyHost {
    fn new() -> Self {
        Self {
            algorithms: provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for AnyHost {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(only_tls13())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
