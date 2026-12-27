//! Where another computer is reached: the address the user types for a host.
//!
//! A [`NetAddress`] is a name or an IP address with a port. Only its form is checked here. Whether
//! there is a computer of that name shows when a connection to it is made.

use std::fmt;
use std::net::Ipv6Addr;
use std::num::NonZeroU16;
use std::str::FromStr;

use thiserror::Error;

/// The port a host listens on, and is reached at, unless another one is named.
pub const DEFAULT_PORT: u16 = 7411;

/// Where a host is reached: a name or an IP address, and a port, which is [`DEFAULT_PORT`] when it
/// is left out. An IPv6 address with a port stands in brackets. `Display` gives what was typed.
///
/// ```
/// use partitur_core::{InvalidAddress, NetAddress};
///
/// let host: NetAddress = "host.fritz.box".parse()?;
/// assert_eq!(host.to_string(), "host.fritz.box");
/// assert_eq!((host.host(), host.port()), ("host.fritz.box", 7411));
/// assert!("[::1]:7000".parse::<NetAddress>().is_ok());
///
/// assert_eq!("http://host".parse::<NetAddress>(), Err(InvalidAddress));
/// # Ok::<(), InvalidAddress>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetAddress {
    text: String,
    /// The name or the IP address, without brackets.
    host: String,
    port: u16,
}

/// A text that is no [`NetAddress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("not a name or an IP address, with or without a port")]
pub struct InvalidAddress;

impl NetAddress {
    /// The name or the IP address, an IPv6 address without its brackets.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }
}

impl FromStr for NetAddress {
    type Err = InvalidAddress;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (host, port) = split(text).ok_or(InvalidAddress)?;
        Ok(Self {
            text: text.to_owned(),
            host: host.to_owned(),
            port,
        })
    }
}

impl fmt::Display for NetAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The host and the port that `text` names.
fn split(text: &str) -> Option<(&str, u16)> {
    // Its colons are no sign of a port.
    if text.parse::<Ipv6Addr>().is_ok() {
        return Some((text, DEFAULT_PORT));
    }
    let (host, rest) = if let Some(bracketed) = text.strip_prefix('[') {
        let (host, rest) = bracketed.split_once(']')?;
        host.parse::<Ipv6Addr>().ok()?;
        (host, rest)
    } else {
        let (host, rest) = text.split_at(text.find(':').unwrap_or(text.len()));
        is_name(host).then_some((host, rest))?
    };
    if rest.is_empty() {
        return Some((host, DEFAULT_PORT));
    }
    let port = rest.strip_prefix(':')?;
    // Parsing alone would take a sign.
    let digits = port.bytes().all(|byte| byte.is_ascii_digit());
    let port: NonZeroU16 = digits.then(|| port.parse().ok())??;
    Some((host, port.get()))
}

/// Whether `host` can be a name, which an IPv4 address looks like too. Whether there is a computer
/// of that name, the look-up tells.
fn is_name(host: &str) -> bool {
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    !host.is_empty() && host.chars().all(fits)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn an_address_is_a_name_or_an_ip_with_or_without_a_port() {
        for (text, host, port) in [
            ("host", "host", 7411),
            ("host:7000", "host", 7000),
            ("host.fritz.box", "host.fritz.box", 7411),
            ("my-pc_2:65535", "my-pc_2", 65535),
            ("büro", "büro", 7411),
            ("192.0.2.1", "192.0.2.1", 7411),
            ("192.0.2.1:7000", "192.0.2.1", 7000),
            ("::1", "::1", 7411),
            ("[::1]", "::1", 7411),
            ("[::1]:7000", "::1", 7000),
        ] {
            let address: NetAddress = text.parse().unwrap();

            assert_eq!((address.host(), address.port()), (host, port));
            assert_eq!(address.to_string(), text);
        }
        for text in [
            "",
            "host:",
            "host:0",
            "host:70000",
            "host:+7000",
            "host:7000:7000",
            "a b",
            " host",
            "http://host",
            ":7411",
            "[host]:7000",
            "[::1",
            "[::1]7000",
            "[192.0.2.1]:7000",
        ] {
            assert_eq!(text.parse::<NetAddress>(), Err(InvalidAddress), "{text}");
        }
        assert_eq!(
            InvalidAddress.to_string(),
            "not a name or an IP address, with or without a port"
        );
    }
}
