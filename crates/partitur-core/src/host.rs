//! What a machine that runs agents offers, and what is heard of a host.
//!
//! Every machine has its own backends, home folder and temporary folders, so the app keeps
//! [`HostFacts`] for this computer and for each host that is connected. A host tells its own when
//! the connection to it is made, which reaches the app as [`HostEvent::Connected`]. After the
//! [`HostEvent::Lost`] of that connection nothing is known of it any more, and what needs one of
//! its backends is refused as [`NotConnected`].
//!
//! [`HostState`] is what the app makes of it for the user, and [`HostView`] the host with its
//! state.
//!
//! The facts travel as plain text: a host writes its paths without saying which machine they are
//! on, and whoever reads them puts them on that host with [`HostFacts::placed_on`].

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ids::{BackendId, BackendInfo, HostId, HostLinkId};
use crate::machine_path::{Machine, MachinePath, stored};

/// What a machine tells about itself. Its paths serialize as plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostFacts {
    /// The user's home folder there, used to expand a leading `~` in a worktree path.
    #[serde(with = "stored::option")]
    pub home: Option<MachinePath>,
    /// The temporary folder there, in every spelling a path may name it by, as
    /// [`GlobalSettings::temp_dirs`](crate::GlobalSettings::temp_dirs) has this computer's.
    #[serde(with = "stored::list")]
    pub temp_dirs: Vec<MachinePath>,
    /// The backends configured there, sorted by id.
    pub backends: Vec<BackendInfo>,
    /// The one of `backends` new sessions run on there.
    pub default: BackendId,
    /// Why the configuration there cannot be used, if it cannot. `backends` are the built-in ones
    /// then.
    pub config_error: Option<String>,
}

impl HostFacts {
    /// The same facts with every path on `machine`, for facts read from plain text, whose paths
    /// are read as this computer's.
    ///
    /// ```
    /// use partitur_core::{BackendId, HostFacts, HostId, Machine, MachinePath};
    ///
    /// let told = HostFacts {
    ///     home: Some(MachinePath::local("/home/host")),
    ///     temp_dirs: vec![MachinePath::local("/tmp")],
    ///     backends: Vec::new(),
    ///     default: BackendId::try_from("claude")?,
    ///     config_error: None,
    /// };
    /// let host = Machine::Host(HostId::try_from("host")?);
    /// let facts = told.placed_on(&host);
    ///
    /// assert_eq!(facts.home, Some(MachinePath::new(host, "/home/host")));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn placed_on(self, machine: &Machine) -> Self {
        #[expect(
            clippy::disallowed_methods,
            reason = "the facts are about `machine`, and so are their paths"
        )]
        let place = |path: MachinePath| MachinePath::new(machine.clone(), path.as_path());
        Self {
            home: self.home.map(place),
            temp_dirs: self.temp_dirs.into_iter().map(place).collect(),
            ..self
        }
    }
}

/// What is heard of a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// The host is connected.
    Connected {
        /// The host.
        host: HostId,
        /// The connection, as it was asked for.
        link: HostLinkId,
        /// What it offers, its paths on the host.
        facts: HostFacts,
    },
    /// The host is not connected: the connection was lost or could not be made.
    Lost {
        /// The host.
        host: HostId,
        /// The connection, as it was asked for.
        link: HostLinkId,
        /// Why.
        reason: String,
    },
    /// This computer and the host know each other from now on.
    Paired {
        /// The host.
        host: HostId,
    },
    /// This computer and the host were not paired. An earlier pairing is still there.
    PairingFailed {
        /// The host.
        host: HostId,
        /// Why.
        reason: String,
    },
}

/// The state of the connection to a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostState {
    /// The configuration does not name the host, so there is nothing to connect to.
    NotSetUp,
    /// There is none.
    NotConnected {
        /// Why, when one was lost or could not be made. `None` when none was asked for yet.
        reason: Option<String>,
    },
    /// It is being made.
    Connecting,
    /// It is there.
    Connected {
        /// Why the configuration of the host cannot be used, if it cannot. Its built-in agent runs
        /// then.
        config_error: Option<String>,
    },
}

/// A host as the user sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostView {
    /// The host.
    pub host: HostId,
    /// The state of the connection to it.
    pub state: HostState,
}

/// The host is not connected, so nothing can be asked of it.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("{0} is not connected")]
pub struct NotConnected(pub HostId);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::testing::{at, at_host};

    /// Facts whose paths `place` makes.
    fn facts(place: fn(&str) -> MachinePath) -> HostFacts {
        HostFacts {
            home: Some(place("/home/host")),
            temp_dirs: vec![place("/tmp"), place("/private/tmp")],
            backends: vec![BackendInfo {
                id: BackendId::trusted("claude"),
                name: "Claude".into(),
                command: "claude-agent-acp".into(),
            }],
            default: BackendId::trusted("claude"),
            config_error: None,
        }
    }

    #[test]
    fn facts_travel_as_plain_text_and_are_placed_on_their_host() {
        let text = serde_json::to_string(&facts(|path| at_host("host", path))).unwrap();

        assert_eq!(
            text,
            r#"{"home":"/home/host","temp_dirs":["/tmp","/private/tmp"],"backends":[{"id":"claude","name":"Claude","command":"claude-agent-acp"}],"default":"claude","config_error":null}"#
        );
        let read: HostFacts = serde_json::from_str(&text).unwrap();
        assert_eq!(read, facts(|path| at(path)));
        assert_eq!(
            read.placed_on(&Machine::Host(crate::testing::host("host"))),
            facts(|path| at_host("host", path))
        );
    }

    #[test]
    fn a_host_that_is_not_connected_is_named() {
        let error = NotConnected(crate::testing::host("host"));

        assert_eq!(error.to_string(), "host is not connected");
        let text = serde_json::to_string(&error).unwrap();
        assert_eq!(serde_json::from_str::<NotConnected>(&text).unwrap(), error);
    }
}
