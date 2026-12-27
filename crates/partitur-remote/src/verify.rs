//! The two certificate checks of the TLS handshake: a client lets in one host, and a host lets in
//! the clients that [`Access`] knows. A client that pairs knows no host yet and has a check of its
//! own, in [`pairing`](crate::pairing).
//!
//! No authority vouches for a certificate here, so nothing in it is looked at: no name, no date
//! and no issuer. Its bytes are compared with those that were remembered, and any other is refused
//! with one and the same error, which the other side gets as the TLS alert `access_denied`. A
//! certificate is public, though, and shows only whom somebody claims to be. That they have its key
//! is proved by their signature over the handshake, which rustls' own functions check. That
//! signature is checked on both sides of every connection. Only TLS 1.3 is spoken, so a signature
//! of TLS 1.2 is always refused.
//!
//! While a code is valid, a host lets every client through the handshake that has the key of the
//! certificate it shows, since one that wants to pair is not known yet. All that the host does with
//! such a client is to pair with it, and for anything else it asks [`Access`] again.

use std::time::SystemTime;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, PeerIncompatible,
    SignatureScheme,
};

use crate::access::Access;
use crate::endpoint::provider;
use crate::identity::Certificate;

/// The check of a client: the host shows this certificate and no other.
#[derive(Debug)]
pub(crate) struct OnlyHost {
    certificate: Certificate,
    algorithms: WebPkiSupportedAlgorithms,
}

impl OnlyHost {
    pub(crate) fn new(certificate: Certificate) -> Self {
        Self {
            certificate,
            algorithms: provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for OnlyHost {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if end_entity.as_ref() == self.certificate.as_der() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(refused())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(only_tls13())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, certificate, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// The check of a host: the client has to show a certificate, and it is that of a paired one, or a
/// code is valid.
#[derive(Debug)]
pub(crate) struct KnownClients {
    access: Access,
    algorithms: WebPkiSupportedAlgorithms,
}

impl KnownClients {
    pub(crate) fn new(access: Access) -> Self {
        Self {
            access,
            algorithms: provider().signature_verification_algorithms,
        }
    }
}

impl ClientCertVerifier for KnownClients {
    /// Without a certificate nobody gets in.
    fn client_auth_mandatory(&self) -> bool {
        true
    }

    /// No authority is named that a certificate should come from: there is none.
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        let certificate = Certificate::from_der(end_entity.to_vec()).map_err(|_| refused())?;
        // Not the time that rustls passes, which is cut to the second: a code offered in this very
        // second would seem to come from the future.
        if self.access.knows(&certificate) || self.access.takes_codes(SystemTime::now()) {
            return Ok(ClientCertVerified::assertion());
        }
        // Anybody can cause this, so the usual log does not show it.
        tracing::debug!(fingerprint = %certificate.fingerprint(), "a client that is not paired was refused");
        Err(refused())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(only_tls13())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, certificate, signed, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Why any certificate is refused that is not a remembered one.
fn refused() -> Error {
    CertificateError::ApplicationVerificationFailure.into()
}

/// Why a signature of TLS 1.2 is refused.
pub(crate) fn only_tls13() -> Error {
    PeerIncompatible::Tls13RequiredForQuic.into()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use rustls::internal::msgs::codec::Codec;

    use super::*;
    use crate::access::PairingOffer;
    use crate::code::PairingCode;
    use crate::identity::Identity;
    use crate::test_support::{client_with, hosting};

    fn new_certificate() -> Certificate {
        Identity::generate().unwrap().certificate().clone()
    }

    fn der(certificate: &Certificate) -> CertificateDer<'static> {
        certificate.as_der().to_vec().into()
    }

    /// Checks `shown`, with `others` sent along, as a host's certificate.
    fn check_host(host: &OnlyHost, shown: &Certificate, others: &[&Certificate]) -> bool {
        let others: Vec<_> = others.iter().map(|other| der(other)).collect();
        // Another name and a time long gone: neither counts.
        let name = ServerName::try_from("example.com").unwrap();
        let time = UnixTime::since_unix_epoch(Duration::from_secs(1));
        match host.verify_server_cert(&der(shown), &others, &name, &[], time) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error, refused());
                false
            }
        }
    }

    /// Checks `shown`, with `others` sent along, as a client's certificate.
    fn check_client(
        clients: &KnownClients,
        shown: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
    ) -> bool {
        let time = UnixTime::since_unix_epoch(Duration::from_secs(1));
        match clients.verify_client_cert(shown, others, time) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error, refused());
                false
            }
        }
    }

    #[test]
    fn a_client_takes_its_host_alone() {
        let (host, other) = (new_certificate(), new_certificate());
        let only = OnlyHost::new(host.clone());

        assert!(check_host(&only, &host, &[]));
        assert!(!check_host(&only, &other, &[]));
        // Whose certificate is sent along is of no use.
        assert!(!check_host(&only, &other, &[&host]));
    }

    #[test]
    fn a_host_takes_the_clients_it_knows() {
        let (known, stranger) = (new_certificate(), new_certificate());
        let clients = KnownClients::new(Access::new(vec![client_with(&known)]));

        assert!(clients.client_auth_mandatory());
        assert!(check_client(&clients, &der(&known), &[]));
        assert!(!check_client(&clients, &der(&stranger), &[]));
        assert!(!check_client(&clients, &der(&stranger), &[der(&known)]));
        assert!(!check_client(&clients, &vec![1, 2, 3].into(), &[]));

        clients.access.set_clients(Vec::new());
        assert!(!check_client(&clients, &der(&known), &[]));
    }

    #[test]
    fn a_stranger_passes_while_a_code_is_valid() {
        let stranger = der(&new_certificate());
        let clients = KnownClients::new(Access::new(Vec::new()));
        let now = SystemTime::now();
        let offer = |until| {
            let code = PairingCode::generate().unwrap();
            clients.access.set_offer(Some(PairingOffer { code, until }));
        };

        offer(now + Duration::from_secs(300));
        assert!(check_client(&clients, &stranger, &[]));
        // What is no certificate stays out all the same.
        assert!(!check_client(&clients, &vec![1, 2, 3].into(), &[]));

        offer(now - Duration::from_secs(1));
        assert!(!check_client(&clients, &stranger, &[]));
    }

    #[test]
    fn a_signature_of_tls_1_2_is_refused() {
        let (hosting, keys) = hosting();
        let only = OnlyHost::new(keys.host.clone());
        let clients = KnownClients::new(hosting.access);
        // The scheme ECDSA with P-256, and a signature of no bytes.
        let signed = DigitallySignedStruct::read_bytes(&[4, 3, 0, 0]).unwrap();

        let (host, client) = (der(&keys.host), der(keys.client.certificate()));
        for result in [
            only.verify_tls12_signature(b"", &host, &signed),
            clients.verify_tls12_signature(b"", &client, &signed),
        ] {
            assert_eq!(result.unwrap_err(), only_tls13());
        }
    }
}
