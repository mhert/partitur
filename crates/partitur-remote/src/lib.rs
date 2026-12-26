//! Carries Partitur's ports to another machine, a host, so that a project's agents, git and file
//! reads run there.
//!
//! The laptop's side, the one with the window, turns each command of a port into a message and
//! sends it to the host, and feeds the events that come back into the app. A router puts this
//! computer's own adapters and all hosts behind one set of ports. The host's side reads those
//! messages, runs the commands on its own adapters and sends what they report. Both talk over one
//! QUIC connection: a control stream, one stream per session, and one stream for each answer of
//! git or of a file read. Every message is JSON behind its length.

mod access;
mod answer;
mod code;
mod endpoint;
mod frame;
mod hello;
mod host;
mod identity;
mod laptop;
mod message;
mod reason;
mod router;
#[cfg(test)]
mod test_support;
mod verify;

pub use access::{Access, InvalidName, LaptopName, PairedLaptop, PairingOffer};
pub use code::{MalformedCode, NoRandomness, PairingCode};
pub use endpoint::{AddressError, ConnectError, LoopbackAddr, NotLoopback, ServeError};
pub use host::{HostPorts, Hosting, Server};
pub use identity::{Certificate, CertificateError, Fingerprint, FingerprintError, Identity};
pub use laptop::{HostAddress, RemoteHost, Sinks};
pub use router::{LocalPorts, Routed, route};
