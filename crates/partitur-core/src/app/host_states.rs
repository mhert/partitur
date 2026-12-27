//! The hosts the configuration names, and the state of the connection to each.
//!
//! A host is connected when an open project is on it as the configuration that names it applies,
//! and whenever the user asks for it. Nothing connects again by itself after a loss: the state keeps
//! its reason for the user.
//!
//! Every connection is asked for under a [`HostLinkId`] of its own, and only what is heard of the
//! latest one counts. So the end of a connection that was replaced, or a host that connects after it
//! was removed, changes nothing. What a replaced or removed connection gave is left at once, without
//! waiting for its end.
//!
//! A changed address is used by the next connection. The one there is stays, as it does when only
//! the file opener changes.
//!
//! A project may be on a host that the configuration does not name, since its entry can be removed
//! by hand. That host reads as not connected, with the way to set it up again.

use std::collections::BTreeMap;

use super::ids::Ids;
use crate::config_file::HostConfig;
use crate::file_opener::FileOpener;
use crate::host::{HostEvent, HostFacts, HostState, HostView};
use crate::host_links::HostTarget;
use crate::ids::{HostId, HostLinkId};
use crate::machine_path::Machine;
use crate::project::Project;

#[cfg(test)]
mod tests;

/// What is to happen outside after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HostEffect {
    /// Connect to the host under this number. The port closes the connection there was.
    Connect(HostLinkId, HostTarget),
    /// Close the connection to the host, if there is one.
    Disconnect(HostId),
    /// The host is there from now on and offers these.
    Arrived(HostId, HostFacts),
    /// What the host offered, if it did, is not there any more.
    Left(HostId),
}

/// The connection to a host.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    /// There is none, and why, when one was lost or could not be made.
    Down(Option<String>),
    /// It was asked for.
    Connecting(HostLinkId),
    /// It is there. The host may have told why its own configuration cannot be used.
    Up(HostLinkId, Option<String>),
}

impl Link {
    /// The number of the connection, if there is one or one was asked for.
    fn id(&self) -> Option<HostLinkId> {
        match self {
            Self::Down(_) => None,
            Self::Connecting(id) | Self::Up(id, _) => Some(*id),
        }
    }

    fn state(&self) -> HostState {
        match self {
            Self::Down(reason) => HostState::NotConnected {
                reason: reason.clone(),
            },
            Self::Connecting(_) => HostState::Connecting,
            Self::Up(_, config_error) => HostState::Connected {
                config_error: config_error.clone(),
            },
        }
    }
}

/// A host the configuration names.
#[derive(Debug, Clone)]
struct Known {
    config: HostConfig,
    link: Link,
}

/// The hosts, by name.
#[derive(Debug, Default)]
pub(super) struct HostStates {
    hosts: BTreeMap<HostId, Known>,
}

impl HostStates {
    /// Takes `hosts` as those the configuration names now. One that is new is connected when one of
    /// `projects` that is open is on it, and one that is not named any more is let go. The others
    /// stay as they are.
    pub(super) fn configure(
        &mut self,
        hosts: Vec<HostConfig>,
        projects: &[Project],
        ids: &mut Ids,
    ) -> Vec<HostEffect> {
        let mut before = std::mem::take(&mut self.hosts);
        let mut effects = Vec::new();
        for config in hosts {
            let host = config.host.clone();
            let known = before.remove(&host);
            let wanted = known.is_none() && has_open_project(projects, &host);
            let link = known.map_or(Link::Down(None), |known| known.link);
            self.hosts.insert(host.clone(), Known { config, link });
            if wanted {
                effects.extend(self.connect(&host, ids));
            }
        }
        for host in before.into_keys() {
            effects.extend([HostEffect::Left(host.clone()), HostEffect::Disconnect(host)]);
        }
        effects
    }

    /// Asks for a connection to `host`, unless there is one or one was asked for. A host the
    /// configuration does not name cannot be connected.
    pub(super) fn connect(&mut self, host: &HostId, ids: &mut Ids) -> Option<HostEffect> {
        let known = self.hosts.get_mut(host)?;
        matches!(known.link, Link::Down(_)).then(|| known.connect(ids))
    }

    /// Takes in `event`. What is heard of a connection that is not the latest one, or of a host the
    /// configuration does not name, changes nothing. A host that was paired is connected anew, since
    /// the certificate it is known by may be another one.
    pub(super) fn heard(&mut self, event: HostEvent, ids: &mut Ids) -> Vec<HostEffect> {
        match event {
            HostEvent::Connected { host, link, facts } => {
                let Some(known) = self.linked(&host, link) else {
                    return Vec::new();
                };
                known.link = Link::Up(link, facts.config_error.clone());
                vec![HostEffect::Arrived(host, facts)]
            }
            HostEvent::Lost { host, link, reason } => {
                let Some(known) = self.linked(&host, link) else {
                    return Vec::new();
                };
                known.link = Link::Down(Some(reason));
                vec![HostEffect::Left(host)]
            }
            HostEvent::Paired { host } => match self.hosts.get_mut(&host) {
                Some(known) => vec![HostEffect::Left(host), known.connect(ids)],
                None => Vec::new(),
            },
            // The connection there may be goes on under the earlier pairing.
            HostEvent::PairingFailed { .. } => Vec::new(),
        }
    }

    /// The hosts the configuration names, by name.
    pub(super) fn all(&self) -> Vec<HostView> {
        let hosts = self.hosts.iter();
        hosts
            .map(|(host, known)| HostView {
                host: host.clone(),
                state: known.link.state(),
            })
            .collect()
    }

    /// The host `machine` is, `None` for this computer.
    pub(super) fn on(&self, machine: &Machine) -> Option<HostView> {
        let Machine::Host(host) = machine else {
            return None;
        };
        let state = self.hosts.get(host).map_or_else(
            || HostState::NotConnected {
                reason: Some(format!(
                    "{host} is not set up on this computer; add it in the settings"
                )),
            },
            |known| known.link.state(),
        );
        Some(HostView {
            host: host.clone(),
            state,
        })
    }

    /// The command the configuration names for the files of `host`, if any.
    pub(super) fn file_opener(&self, host: &HostId) -> Option<&FileOpener> {
        self.hosts.get(host)?.config.file_opener.as_ref()
    }

    /// The number of the latest connection to `host`, while it is there or was asked for.
    pub(super) fn link(&self, host: &HostId) -> Option<HostLinkId> {
        self.hosts.get(host)?.link.id()
    }

    /// `host`, when `link` is the latest connection to it.
    fn linked(&mut self, host: &HostId, link: HostLinkId) -> Option<&mut Known> {
        if self.link(host) != Some(link) {
            return None;
        }
        self.hosts.get_mut(host)
    }
}

impl Known {
    /// Asks for a connection in place of the one there may be.
    fn connect(&mut self, ids: &mut Ids) -> HostEffect {
        let link = ids.host_link();
        self.link = Link::Connecting(link);
        let to = HostTarget {
            host: self.config.host.clone(),
            address: self.config.address.clone(),
        };
        HostEffect::Connect(link, to)
    }
}

/// Whether one of `projects` that is open is on `host`.
fn has_open_project(projects: &[Project], host: &HostId) -> bool {
    projects.iter().any(|project| {
        !project.closed && matches!(project.root.machine(), Machine::Host(on) if on == host)
    })
}
