//! The code that pairs two computers, and the proofs that somebody knows it.
//!
//! The host shows a [`PairingCode`] and the user types it on the laptop. The code itself is never
//! sent: each side sends a [`Proof`], a keyed hash with the code as its key. What is hashed says
//! which side made the proof and on which connection, the [`Binding`], so a proof is worth nothing
//! on another connection, to somebody in the middle who passes it on, or sent back to the side it
//! came from. A code has 130 random bits, so nobody finds it by trying codes against a proof they
//! saw.
//!
//! Codes and proofs are compared in constant time, and no `Debug` and no error shows one.

use std::fmt::{self, Write as _};
use std::str::FromStr;

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::{hmac, rand};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::identity::Fingerprint;

/// The characters of a code. The letters I, L, O and U are left out.
const ALPHABET: [u8; 32] = *b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// How many characters a code has.
const LENGTH: usize = 26;

/// How many characters are shown together.
const GROUP: usize = 5;

/// The system gives no random numbers, so no code can be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the system gives no random numbers")]
pub struct NoRandomness;

/// A text is no [`PairingCode`]. It does not say which text, since that may be a mistyped code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a pairing code has 26 letters and digits")]
pub struct MalformedCode;

/// What the user carries from the host to the laptop to pair the two.
///
/// `Display` shows the code, its 26 characters grouped by five with `-`. `Debug` does not. There
/// is no `PartialEq`, since [`is_same`](Self::is_same) compares in constant time.
#[derive(Clone)]
pub struct PairingCode([u8; LENGTH]);

impl PairingCode {
    /// A new code of 130 random bits.
    ///
    /// # Errors
    ///
    /// Returns [`NoRandomness`] when the system gives no random numbers.
    pub fn generate() -> Result<Self, NoRandomness> {
        let mut characters = [0; LENGTH];
        rand::fill(&mut characters).map_err(|_| NoRandomness)?;
        for character in &mut characters {
            // Five of the eight random bits choose one of the 32 characters, each as likely.
            let chosen = usize::from(*character & 0b1_1111);
            *character = *ALPHABET.get(chosen).ok_or(NoRandomness)?;
        }
        Ok(Self(characters))
    }

    /// Whether `other` is the same code. The time this takes does not depend on what differs.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        verify_slices_are_equal(&self.0, &other.0).is_ok()
    }
}

/// Reads a code as people type or paste it: upper or lower case, with white space, line ends
/// included, and `-` anywhere, `I` and `L` for `1` and `O` for `0`.
///
/// ```
/// use partitur_remote::PairingCode;
///
/// let code: PairingCode = "7k3qf 9m2xa bcdef ghjkm npqrs o".parse()?;
/// assert_eq!(code.to_string(), "7K3QF-9M2XA-BCDEF-GHJKM-NPQRS-0");
///
/// assert!("7K3QF-9M2XA".parse::<PairingCode>().is_err());
/// # Ok::<(), partitur_remote::MalformedCode>(())
/// ```
impl FromStr for PairingCode {
    type Err = MalformedCode;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut typed = text
            .chars()
            .filter(|&typed| !typed.is_whitespace() && typed != '-');
        let mut characters = [0; LENGTH];
        for character in &mut characters {
            *character = typed.next().and_then(canonical).ok_or(MalformedCode)?;
        }
        match typed.next() {
            None => Ok(Self(characters)),
            Some(_) => Err(MalformedCode),
        }
    }
}

/// The character of a code that `typed` stands for.
fn canonical(typed: char) -> Option<u8> {
    let meant = match typed.to_ascii_uppercase() {
        'I' | 'L' => '1',
        'O' => '0',
        other => other,
    };
    ALPHABET
        .into_iter()
        .find(|&character| char::from(character) == meant)
}

impl fmt::Display for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, &character) in self.0.iter().enumerate() {
            if index > 0 && index.is_multiple_of(GROUP) {
                f.write_char('-')?;
            }
            f.write_char(char::from(character))?;
        }
        Ok(())
    }
}

impl fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingCode")
    }
}

/// What a proof is bound to: the one TLS connection it is sent on, by a value that both ends of
/// the connection share and nobody else has, and the certificates of both.
///
/// It has no `Debug`, since the exporter value is a secret of the connection.
pub(crate) struct Binding {
    /// The connection's exported keying material.
    pub(crate) exporter: [u8; 32],
    /// The certificate the laptop showed.
    pub(crate) laptop: Fingerprint,
    /// The certificate the host showed.
    pub(crate) host: Fingerprint,
}

/// One of the two ends of a connection.
#[derive(Clone, Copy)]
pub(crate) enum Side {
    /// The computer with the window, on which the code was typed.
    Laptop,
    /// The computer the agents run on, which showed the code.
    Host,
}

impl Side {
    /// What the hashed message begins with. The number is that of the construction, and the zero
    /// byte ends the text, so that no two messages of different sides can be equal.
    fn label(self) -> &'static [u8] {
        match self {
            Self::Laptop => b"partitur pairing 1 laptop\0",
            Self::Host => b"partitur pairing 1 host\0",
        }
    }
}

/// What shows that a side knows the code without telling it.
///
/// `Debug` does not print it. There is no `PartialEq`: only [`proves`] compares one, in constant
/// time.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Proof([u8; 32]);

impl fmt::Debug for Proof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Proof")
    }
}

/// The proof of `side` that it knows `code`, for the connection of `binding`.
///
/// It is the HMAC-SHA-256 with the 26 characters of the code as the key, in capitals and without
/// `-`, over `partitur pairing 1 laptop` or `partitur pairing 1 host`, a zero byte, the exporter
/// value, the laptop's fingerprint and the host's.
pub(crate) fn proof(code: &PairingCode, side: Side, binding: &Binding) -> Proof {
    let tag = hmac::sign(&key(code), &message(side, binding));
    let mut bytes = [0; 32];
    bytes.copy_from_slice(tag.as_ref());
    Proof(bytes)
}

/// Whether `proof` is that of `side` for `code` and the connection of `binding`.
pub(crate) fn proves(code: &PairingCode, side: Side, binding: &Binding, proof: &Proof) -> bool {
    hmac::verify(&key(code), &message(side, binding), &proof.0).is_ok()
}

fn key(code: &PairingCode) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, &code.0)
}

/// What is hashed. All parts after the label have a fixed length, so it can be read in one way
/// only.
fn message(side: Side, binding: &Binding) -> Vec<u8> {
    [
        side.label(),
        &binding.exporter,
        binding.laptop.as_bytes(),
        binding.host.as_bytes(),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use std::collections::HashSet;

    use super::*;

    const ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

    fn code(text: &str) -> PairingCode {
        text.parse().unwrap()
    }

    /// The fingerprint whose 32 bytes are all `byte`.
    fn fingerprint(byte: u8) -> Fingerprint {
        format!("{byte:02x}").repeat(32).parse().unwrap()
    }

    fn binding() -> Binding {
        Binding {
            exporter: [1; 32],
            laptop: fingerprint(2),
            host: fingerprint(3),
        }
    }

    #[test]
    fn a_code_has_130_random_bits() {
        let codes: Vec<String> = (0..200)
            .map(|_| PairingCode::generate().unwrap().to_string())
            .collect();

        for shown in &codes {
            let groups: Vec<&str> = shown.split('-').collect();
            let lengths: Vec<usize> = groups.iter().map(|group| group.len()).collect();
            assert_eq!(lengths, [5, 5, 5, 5, 5, 1], "{shown}");
        }
        let used: HashSet<char> = codes.iter().flat_map(|code| code.chars()).collect();
        let allowed: HashSet<char> = ALPHABET.chars().chain(['-']).collect();
        assert_eq!(used, allowed);
        assert_eq!(codes.iter().collect::<HashSet<_>>().len(), codes.len());
    }

    #[test]
    fn a_code_survives_its_text() {
        let made = PairingCode::generate().unwrap();

        assert!(code(&made.to_string()).is_same(&made));
    }

    #[test]
    fn a_code_is_read_as_people_type_it() {
        let read = code(" abcde-fghjk MNPQR stvwx  yzoil-2");

        assert_eq!(read.to_string(), "ABCDE-FGHJK-MNPQR-STVWX-YZ011-2");
        assert!(read.is_same(&code("ABCDEFGHJKMNPQRSTVWXYZ0112")));
        // As it is pasted: with a line end, a tab or a no-break space.
        assert!(read.is_same(&code("ABCDE-FGHJK-MNPQR\r\n\tSTVWX\u{a0}YZ011-2\n")));
        assert_eq!(
            code(&"OIL".repeat(9)[..26]).to_string(),
            code(&"011".repeat(9)[..26]).to_string()
        );
    }

    #[test]
    fn another_code_is_not_the_same() {
        let one = code("ABCDEFGHJKMNPQRSTVWXYZ0112");

        assert!(!one.is_same(&code("ABCDEFGHJKMNPQRSTVWXYZ0113")));
        assert!(!one.is_same(&code("0BCDEFGHJKMNPQRSTVWXYZ0112")));
    }

    #[test]
    fn what_is_no_code_is_refused() {
        for text in [
            "",
            "ABCDEFGHJKMNPQRSTVWXYZ011",
            "ABCDEFGHJKMNPQRSTVWXYZ01122",
            "UBCDEFGHJKMNPQRSTVWXYZ0112",
            "ABCDEFGHJKMNPQRSTVWXYZ011u",
            "ABCDE_FGHJKMNPQRSTVWXYZ0112",
            // 26 bytes, but not 26 letters.
            "ÄBCDEFGHJKMNPQRSTVWXYZ011",
        ] {
            let error = text.parse::<PairingCode>().unwrap_err();

            assert_eq!(
                error.to_string(),
                "a pairing code has 26 letters and digits",
                "{text}"
            );
            assert_eq!(format!("{error:?}"), "MalformedCode");
        }
    }

    #[test]
    fn a_code_and_a_proof_do_not_show_themselves() {
        let code = PairingCode::generate().unwrap();

        assert_eq!(format!("{code:?}"), "PairingCode");
        assert_eq!(
            format!("{:?}", proof(&code, Side::Host, &binding())),
            "Proof"
        );
    }

    #[test]
    fn a_proof_holds_for_its_code_side_and_connection_only() {
        let code = PairingCode::generate().unwrap();
        for (side, other) in [(Side::Laptop, Side::Host), (Side::Host, Side::Laptop)] {
            let shown = proof(&code, side, &binding());

            assert!(proves(&code, side, &binding(), &shown));

            let another = PairingCode::generate().unwrap();
            assert!(!proves(&another, side, &binding(), &shown));
            assert!(!proves(&code, other, &binding(), &shown));
            for elsewhere in [
                Binding {
                    exporter: [9; 32],
                    ..binding()
                },
                Binding {
                    laptop: fingerprint(9),
                    ..binding()
                },
                Binding {
                    host: fingerprint(9),
                    ..binding()
                },
                Binding {
                    laptop: binding().host,
                    host: binding().laptop,
                    ..binding()
                },
            ] {
                assert!(!proves(&code, side, &elsewhere, &shown));
            }
            for bit in 0..256 {
                let mut flipped = shown.clone();
                flipped.0[bit / 8] ^= 1 << (bit % 8);
                assert!(!proves(&code, side, &binding(), &flipped), "bit {bit}");
            }
        }
    }

    /// The values are from another implementation of HMAC-SHA-256, over the message as the
    /// documentation of [`proof`] has it.
    #[test]
    fn a_proof_is_what_is_written_down() {
        let code = code("0123456789ABCDEFGHJKMNPQRS");
        let shown = |side| {
            let bytes = proof(&code, side, &binding()).0;
            bytes.map(|byte| format!("{byte:02x}")).concat()
        };

        assert_eq!(
            shown(Side::Laptop),
            "66aa5846b6d1ea415854b752c10cd8e8cf6fd3d56ccedd07ff29a53a8f7e3904"
        );
        assert_eq!(
            shown(Side::Host),
            "db2d8ba407c66ac0ebc0c063557a4db15e467d79f7bc3e5c0ad776a0cadb5179"
        );
    }

    #[test]
    fn a_proof_survives_its_json() {
        let code = PairingCode::generate().unwrap();
        let sent = serde_json::to_string(&proof(&code, Side::Laptop, &binding())).unwrap();

        let received: Proof = serde_json::from_str(&sent).unwrap();

        assert!(proves(&code, Side::Laptop, &binding(), &received));
    }
}
