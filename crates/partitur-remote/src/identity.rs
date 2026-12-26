//! Who a machine is in a connection: its key, the certificate made for it and the name of that
//! certificate.
//!
//! A machine makes its certificate itself, so no authority vouches for it: the other side knows
//! it by exactly these bytes, and names it by its [`Fingerprint`], their SHA-256. The certificate
//! holds nothing but its key and the name `partitur`, since everyone who connects to a host may
//! see it. An [`Identity`] can be taken apart and put together again, so that a machine can keep
//! the one it is known by. This module reads and writes no file: whoever keeps the key has to keep
//! it where only the user can read it.

use std::fmt;
use std::str::FromStr;

use aws_lc_rs::digest::{SHA256, digest};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use thiserror::Error;

use crate::endpoint::{SERVER_NAME, provider};

/// Why a certificate or its key cannot be made or used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CertificateError {
    /// No certificate could be made.
    #[error("cannot make a certificate")]
    Generate(#[source] rcgen::Error),
    /// The certificate cannot be used for a connection, or the key is none or not the
    /// certificate's. That QUIC finds no cipher suite to start with is told here too, as the
    /// [`rustls::Error::Other`] that holds quinn's error.
    #[error("the certificate cannot be used")]
    Unusable(#[source] rustls::Error),
}

/// Why a text is no [`Fingerprint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum FingerprintError {
    /// The text is not 64 lower-case hexadecimal digits.
    #[error("not the 64 lower-case hexadecimal digits of a fingerprint")]
    Malformed,
}

/// The SHA-256 of a certificate. `Display` and `FromStr` are its 64 lower-case hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// The hash itself.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl FromStr for Fingerprint {
    type Err = FingerprintError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut bytes = [0; 32];
        let digits = text.as_bytes();
        if digits.len() != 2 * bytes.len() {
            return Err(FingerprintError::Malformed);
        }
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
            *byte = pair.iter().try_fold(0, |high, &digit| {
                let value = match digit {
                    b'0'..=b'9' => digit - b'0',
                    b'a'..=b'f' => digit - b'a' + 10,
                    _ => return Err(FingerprintError::Malformed),
                };
                Ok(high * 16 + value)
            })?;
        }
        Ok(Self(bytes))
    }
}

/// A machine's certificate in DER, checked to be one. Its `Debug` does not print the bytes.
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

    /// The name it is known by.
    ///
    /// ```
    /// use partitur_remote::{Fingerprint, Identity};
    ///
    /// let identity = Identity::generate()?;
    /// let fingerprint = identity.certificate().fingerprint();
    ///
    /// let written = fingerprint.to_string();
    /// assert_eq!(written.len(), 64);
    /// assert_eq!(written.parse::<Fingerprint>()?, fingerprint);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn fingerprint(&self) -> Fingerprint {
        let mut bytes = [0; 32];
        bytes.copy_from_slice(digest(&SHA256, &self.0).as_ref());
        Fingerprint(bytes)
    }

    /// The roots of a side that trusts this certificate and no other.
    pub(crate) fn as_only_root(&self) -> Result<RootCertStore, CertificateError> {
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

/// A key and the certificate made for it. `Debug` prints neither.
pub struct Identity {
    certificate: Certificate,
    key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    /// A new certificate with a new key.
    ///
    /// # Errors
    ///
    /// Returns [`CertificateError::Generate`] when none can be made, and
    /// [`CertificateError::Unusable`] when the one made cannot be used.
    pub fn generate() -> Result<Self, CertificateError> {
        let key = rcgen::KeyPair::generate().map_err(CertificateError::Generate)?;
        let mut params = rcgen::CertificateParams::new([SERVER_NAME.to_owned()])
            .map_err(CertificateError::Generate)?;
        // rcgen would name itself here, which everyone who connects could read.
        let mut name = rcgen::DistinguishedName::new();
        name.push(rcgen::DnType::CommonName, SERVER_NAME);
        params.distinguished_name = name;
        let made = params
            .self_signed(&key)
            .map_err(CertificateError::Generate)?;
        Self::from_parts(
            Certificate::from_der(made.der().to_vec())?,
            key.serialize_der(),
        )
    }

    /// The identity of `certificate` and its `key` in PKCS#8, as
    /// [`certificate`](Self::certificate) and [`key_der`](Self::key_der) gave them.
    ///
    /// # Errors
    ///
    /// Returns [`CertificateError::Unusable`] when the bytes are no key, or the key of another
    /// certificate.
    pub fn from_parts(certificate: Certificate, key: Vec<u8>) -> Result<Self, CertificateError> {
        let key = PrivatePkcs8KeyDer::from(key);
        // Made only to have the two checked against each other.
        CertifiedKey::from_der(
            vec![certificate.0.clone()],
            key.clone_key().into(),
            &provider(),
        )
        .map_err(CertificateError::Unusable)?;
        Ok(Self { certificate, key })
    }

    /// The certificate, which the other side needs to trust this one.
    #[must_use]
    pub fn certificate(&self) -> &Certificate {
        &self.certificate
    }

    /// The key in PKCS#8, to be kept where only the user can read it.
    #[must_use]
    pub fn key_der(&self) -> &[u8] {
        self.key.secret_pkcs8_der()
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Identity")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::test_support::attempt;

    /// The SHA-256 of the bytes `abc`, from the standard's own example.
    const OF_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[tokio::test]
    async fn an_identity_survives_its_parts() {
        let first = Identity::generate().unwrap();

        let again =
            Identity::from_parts(first.certificate().clone(), first.key_der().to_vec()).unwrap();

        assert_eq!(again.certificate(), first.certificate());
        assert_eq!(again.key_der(), first.key_der());
        let attempt = attempt("127.0.0.1:0", &again, first.certificate()).await;
        attempt.host.unwrap();
        attempt.laptop.unwrap();
    }

    #[test]
    fn a_key_of_another_certificate_is_refused() {
        let one = Identity::generate().unwrap();
        let other = Identity::generate().unwrap();

        let result = Identity::from_parts(one.certificate().clone(), other.key_der().to_vec());

        assert!(
            matches!(
                result,
                Err(CertificateError::Unusable(rustls::Error::InconsistentKeys(
                    _
                )))
            ),
            "{result:?}"
        );
    }

    #[test]
    fn bytes_that_are_no_key_are_refused() {
        let identity = Identity::generate().unwrap();

        let result = Identity::from_parts(identity.certificate().clone(), vec![1, 2, 3]);

        assert!(
            matches!(result, Err(CertificateError::Unusable(_))),
            "{result:?}"
        );
    }

    #[test]
    fn a_fingerprint_is_the_sha_256_of_the_certificate() {
        let certificate = Certificate(b"abc".to_vec().into());

        let fingerprint = certificate.fingerprint();

        assert_eq!(fingerprint.to_string(), OF_ABC);
        assert_eq!(OF_ABC.parse(), Ok(fingerprint));
    }

    #[test]
    fn every_digit_of_a_fingerprint_is_read() {
        let text = "0123456789abcdef".repeat(4);

        let fingerprint: Fingerprint = text.parse().unwrap();

        assert_eq!(fingerprint.to_string(), text);
    }

    #[test]
    fn what_is_no_fingerprint_is_refused() {
        for text in [
            String::new(),
            OF_ABC[1..].to_owned(),
            format!("{OF_ABC}0"),
            format!("g{}", &OF_ABC[1..]),
            format!("{}g", &OF_ABC[1..]),
            OF_ABC.to_uppercase(),
            // 64 bytes, but not 64 digits.
            format!("ä{}", &OF_ABC[2..]),
        ] {
            assert_eq!(
                text.parse::<Fingerprint>(),
                Err(FingerprintError::Malformed),
                "{text}"
            );
        }
    }

    #[test]
    fn a_certificate_names_nothing_but_partitur() {
        let identity = Identity::generate().unwrap();
        let der = identity.certificate().as_der();
        let holds = |name: &[u8]| der.windows(name.len()).any(|part| part == name);

        assert!(holds(b"partitur"));
        assert!(!holds(b"rcgen"));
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
        let identity = Identity::generate().unwrap();

        let read = Certificate::from_der(identity.certificate().as_der().to_vec()).unwrap();

        assert_eq!(&read, identity.certificate());
    }

    #[test]
    fn an_identity_does_not_show_its_key() {
        let identity = Identity::generate().unwrap();

        assert_eq!(format!("{identity:?}"), "Identity");
        assert_eq!(format!("{:?}", identity.certificate()), "Certificate");
    }
}
