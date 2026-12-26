//! Routes what is heard of the hosts: takes in what a host that connected offers, with which the
//! settings that waited for it apply, and forgets it when the host is lost, with the probes that
//! ran there. Either way the proposal tools' notes are written anew, and the probes are synced
//! with what is wanted now.
//!
//! A project's agents run on the machine its root is on, so every question about backends, the
//! default backend, the home folder and the temporary folders is asked of that machine. While
//! its host is not connected a project offers no backend, and what would start or prompt an
//! agent there is refused as [`NotConnected`](crate::NotConnected).

use crate::app::{App, AppError};
use crate::host::HostEvent;
use crate::ids::{BackendInfo, ProjectId, SessionId};
use crate::machine_path::Machine;

impl App {
    /// Takes in `event`. What a connected host offers replaces what it offered before, and the
    /// approved settings that waited for it apply to its sessions. A lost host offers nothing
    /// from then on, and its probes are gone with it; its sessions and their histories stay as
    /// they are.
    pub fn apply_host_event(&mut self, event: HostEvent) {
        match event {
            HostEvent::Connected { host, facts, .. } => {
                self.settings.host_connected(host.clone(), facts);
                self.apply_pending_on(&host);
            }
            HostEvent::Lost { host, reason, .. } => {
                tracing::warn!("lost the host {host}: {reason}");
                self.settings.host_lost(&host);
                let effects = self.probes.host_lost(&host);
                self.perform_probes(effects);
            }
            HostEvent::Paired { .. } | HostEvent::PairingFailed { .. } => return,
        }
        self.refresh_tool_notes();
        self.sync_probes();
    }

    /// The backends the sessions of `project` can run on: those of the machine its root is on,
    /// in the order they were given; none while that is a host that is not connected.
    #[must_use]
    pub fn backends_of(&self, project: &ProjectId) -> &[BackendInfo] {
        self.settings.backends(self.sessions.machine_of(project))
    }

    /// The machine `session` runs on, as
    /// [`Sessions::machine_of_session`](crate::app::sessions::Sessions::machine_of_session)
    /// tells.
    pub(crate) fn machine_of(&self, session: &SessionId) -> &Machine {
        self.sessions.machine_of_session(session)
    }

    /// Fails while the machine `session` runs on is a host that is not connected.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NotConnected`] then.
    pub(in crate::app) fn check_connected(&self, session: &SessionId) -> Result<(), AppError> {
        Ok(self.settings.connected(self.machine_of(session))?)
    }
}

#[cfg(test)]
mod tests;
