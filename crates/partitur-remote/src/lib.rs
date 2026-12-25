//! Carries Partitur's ports to another machine, a host, so that a project's agents, git and file
//! reads run there.
//!
//! The laptop's side, the one with the window, turns each command of a port into a message and
//! sends it to the host, and feeds the events that come back into the app. The host's side reads
//! those messages, runs the commands on its own adapters and sends what they report. Both talk
//! over one QUIC connection: a control stream, one stream per session, and one stream for each
//! answer of git or of a file read. Every message is JSON behind its length.

mod endpoint;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the connection between the two machines will read and write every message with it"
    )
)]
mod frame;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the host's side and the laptop's side will start a connection with it"
    )
)]
mod hello;
mod message;
#[cfg(test)]
mod test_support;

pub use endpoint::{
    AddressError, Certificate, CertificateError, ConnectError, LoopbackAddr, NotLoopback,
    ServeError, ServerIdentity,
};
