//! A recording stand-in for the [`HostLinks`] port.
//!
//! [`RecordingHostLinks`] is a cheap handle to a shared list of the calls it received, so a test
//! keeps one clone and hands the other to the app. It answers nothing by itself: the test feeds the
//! [`HostEvent`]s it wants to the app, or calls [`connect_host`].

use std::sync::{Arc, Mutex};

use super::locked;
use crate::app::App;
use crate::host::{HostEvent, HostFacts};
use crate::host_links::{HostLinks, HostTarget, TypedCode};
use crate::ids::{HostId, HostLinkId};

/// A call made through the [`HostLinks`] port, as it was queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCall {
    /// A [`HostLinks::connect`].
    Connect(HostLinkId, HostTarget),
    /// A [`HostLinks::pair`].
    Pair(HostTarget, TypedCode),
    /// A [`HostLinks::disconnect`].
    Disconnect(HostId),
    /// A [`HostLinks::forget`].
    Forget(HostId),
}

/// A [`HostLinks`] that records its calls and answers none.
#[derive(Debug, Clone, Default)]
pub struct RecordingHostLinks {
    calls: Arc<Mutex<Vec<HostCall>>>,
}

impl RecordingHostLinks {
    /// A port that was not called yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The calls made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<HostCall> {
        locked(&self.calls).clone()
    }

    /// The number of the connection to `host` that was asked for last.
    #[must_use]
    pub fn link(&self, host: &HostId) -> Option<HostLinkId> {
        let calls = locked(&self.calls);
        calls.iter().rev().find_map(|call| match call {
            HostCall::Connect(link, to) if to.host == *host => Some(*link),
            _ => None,
        })
    }
}

impl HostLinks for RecordingHostLinks {
    fn connect(&self, link: HostLinkId, to: HostTarget) {
        locked(&self.calls).push(HostCall::Connect(link, to));
    }

    fn pair(&self, to: HostTarget, code: TypedCode) {
        locked(&self.calls).push(HostCall::Pair(to, code));
    }

    fn disconnect(&self, host: &HostId) {
        locked(&self.calls).push(HostCall::Disconnect(host.clone()));
    }

    fn forget(&self, host: &HostId) {
        locked(&self.calls).push(HostCall::Forget(host.clone()));
    }
}

/// Has `app`, whose port is `links`, connect to `host`, which offers `facts`. The host has to be one
/// that the app was [given](App::set_hosts).
///
/// # Panics
///
/// When the app has not asked for a connection to `host`, now or before.
#[expect(
    clippy::expect_used,
    reason = "a test that connects a host the app does not have is wrong"
)]
pub fn connect_host(app: &mut App, links: &RecordingHostLinks, host: &HostId, facts: HostFacts) {
    app.connect_host(host);
    let link = links.link(host).expect("the app has the host");
    app.apply_host_event(HostEvent::Connected {
        host: host.clone(),
        link,
        facts,
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::testing::host;

    #[test]
    fn recording_host_links_keep_the_calls_in_order() {
        let links = RecordingHostLinks::new();
        assert!(links.calls().is_empty());
        let handle = links.clone();
        let to = |name| HostTarget {
            host: host(name),
            address: "10.0.0.7".parse().unwrap(),
        };

        handle.pair(to("host"), TypedCode::new("ABCD"));
        handle.connect(HostLinkId(1), to("host"));
        handle.connect(HostLinkId(2), to("server"));
        handle.connect(HostLinkId(3), to("host"));
        handle.disconnect(&host("host"));
        handle.forget(&host("server"));

        assert_eq!(
            links.calls(),
            [
                HostCall::Pair(to("host"), TypedCode::new("ABCD")),
                HostCall::Connect(HostLinkId(1), to("host")),
                HostCall::Connect(HostLinkId(2), to("server")),
                HostCall::Connect(HostLinkId(3), to("host")),
                HostCall::Disconnect(host("host")),
                HostCall::Forget(host("server")),
            ]
        );
        assert_eq!(links.link(&host("host")), Some(HostLinkId(3)));
        assert_eq!(links.link(&host("server")), Some(HostLinkId(2)));
        assert_eq!(links.link(&host("other")), None);
    }
}
