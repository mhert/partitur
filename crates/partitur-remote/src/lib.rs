//! Carries Partitur's ports to another machine, a host, so that a project's agents, git and file
//! reads run there.
//!
//! The laptop's side, the one with the window, turns each command of a port into a message and
//! sends it to the host, and feeds the events that come back into the app. A router puts this
//! computer's own adapters and all hosts behind one set of ports. Hosts come and go while the app
//! runs, by the commands of one more port. The host's side reads those
//! messages, runs the commands on its own adapters and sends what they report. Both talk over one
//! QUIC connection: a control stream, one stream per session, and one stream for each answer of
//! git or of a file read. Every message is JSON behind its length.
//!
//! Each side lets in only those whose certificate it remembers. Two computers come to remember each
//! other's with a code, which the host shows and the user types on the laptop.
//!
//! A host listens in the network, and a laptop reaches it by a name or an IP address. Neither says
//! who answers there: only the certificate does.

mod access;
mod address;
mod answer;
mod code;
mod endpoint;
mod frame;
mod hello;
mod host;
mod host_set;
mod identity;
mod known_hosts;
mod laptop;
mod message;
mod pairing;
mod reason;
mod router;
#[cfg(test)]
mod test_support;
mod verify;

pub use access::{Access, InvalidName, LaptopName, PairedLaptop, PairingOffer};
pub use address::Unreachable;
pub use code::{MalformedCode, NoRandomness, PairingCode};
pub use endpoint::{ConnectError, ServeError};
pub use host::{HostPorts, Hosting, PairingRecords, RecordsError, Server};
pub use host_set::Linking;
pub use identity::{Certificate, CertificateError, Fingerprint, FingerprintError, Identity};
pub use known_hosts::KnownHosts;
pub use laptop::{HostAddress, RemoteHost, Sinks};
pub use pairing::{PairError, pair};
pub use partitur_core::{DEFAULT_PORT, InvalidAddress, NetAddress};
pub use router::{LocalPorts, Routed, route};
