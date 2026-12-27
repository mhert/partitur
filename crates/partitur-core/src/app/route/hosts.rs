//! Routes what concerns the hosts. The hosts the configuration names go to [`HostStates`], which
//! tells which of them to connect and which to let go, and so does what is heard of them.
//!
//! What a host that connected offers is taken in, the settings that waited for it apply, and the
//! current session is read again when it is on that host, since what was asked while the host was
//! away was refused. What a host offered is forgotten once it is lost, removed or connected anew,
//! with the probes that ran there. Either way the proposal tools' notes are written anew, and the
//! probes are synced with what is wanted now.
//!
//! A project's agents run on the machine its root is on, so every question about backends, the
//! default backend, the home folder and the temporary folders is asked of that machine. While
//! its host is not connected a project offers no backend, and what would start or prompt an
//! agent there is refused as [`NotConnected`](crate::NotConnected). A prompt to an agent on a host
//! takes pictures alone, since it is sent what they show and could not read any other file.
//!
//! [`HostStates`]: crate::app::host_states::HostStates

use std::path::Path;

use crate::app::host_states::HostEffect;
use crate::app::{App, AppError, Prepared};
use crate::attachments::image_mime;
use crate::config_file::HostConfig;
use crate::host::{HostEvent, HostState, HostView};
use crate::host_links::HostLinks;
use crate::ids::{BackendInfo, HostId, ProjectId, SessionId};
use crate::machine_path::{Machine, MachinePath};

impl App {
    /// Takes the port the hosts are connected through and the hosts of the configuration, and
    /// connects those that an open project is on. Until then the app has no hosts.
    pub fn set_hosts(&mut self, links: Box<dyn HostLinks>, hosts: Vec<HostConfig>) {
        self.host_links = links;
        self.configure_hosts(hosts);
    }

    /// Takes `hosts` as those the configuration names now: a new one that an open project is on is
    /// connected, and one that is not named any more is disconnected. The others stay connected.
    pub(in crate::app) fn configure_hosts(&mut self, hosts: Vec<HostConfig>) {
        let projects = self.sessions.projects();
        let effects = self.host_states.configure(hosts, projects, &mut self.ids);
        self.perform_hosts(effects);
    }

    /// The hosts the configuration names, by name.
    #[must_use]
    pub fn hosts(&self) -> Vec<HostView> {
        self.host_states.all()
    }

    /// The host `project` is on, `None` for one of this computer. It may be one the configuration
    /// does not name, which is not connected.
    #[must_use]
    pub fn host_of(&self, project: &ProjectId) -> Option<HostView> {
        self.host_states.on(self.sessions.machine_of(project))
    }

    /// The host the current session is on, while it is not connected; `None` when it is connected,
    /// for a session of this computer and without a current session.
    #[must_use]
    pub fn away_host(&self) -> Option<HostView> {
        let host = self
            .host_states
            .on(self.machine_of(self.sessions.current()?))?;
        (!matches!(host.state, HostState::Connected { .. })).then_some(host)
    }

    /// Connects `host`, in the background. Does nothing while it is connected or connecting, nor
    /// for one the configuration does not name.
    pub fn connect_host(&mut self, host: &HostId) {
        let effect = self.host_states.connect(host, &mut self.ids);
        self.perform_hosts(effect);
    }

    /// Takes in `event`. What a connected host offers replaces what it offered before, and the
    /// approved settings that waited for it apply to its sessions. A lost host offers nothing
    /// from then on, and its probes are gone with it; its sessions and their histories stay as
    /// they are. What is told of a connection that was replaced or let go changes nothing. The
    /// settings take in what came of a pairing, whether they still show or not.
    pub fn apply_host_event(&mut self, event: HostEvent) {
        match &event {
            HostEvent::Paired { host } => {
                let effects = self.settings_editor.host_paired(host, &mut self.ids);
                self.perform_config(effects);
            }
            HostEvent::PairingFailed { host, reason } => {
                self.settings_editor.host_not_paired(host, reason.clone());
            }
            HostEvent::Connected { .. } | HostEvent::Lost { .. } => {}
        }
        let effects = self.host_states.heard(event, &mut self.ids);
        self.perform_hosts(effects);
    }

    /// Performs `effects` in order.
    fn perform_hosts(&mut self, effects: impl IntoIterator<Item = HostEffect>) {
        for effect in effects {
            match effect {
                HostEffect::Connect(link, to) => self.host_links.connect(link, to),
                HostEffect::Disconnect(host) => self.host_links.disconnect(&host),
                HostEffect::Arrived(host, facts) => {
                    self.settings.host_connected(host.clone(), facts);
                    self.apply_pending_on(&host);
                    self.read_current_on(&host);
                    self.offers_changed();
                }
                HostEffect::Left(host) => {
                    self.settings.host_lost(&host);
                    let effects = self.probes.host_lost(&host);
                    self.perform_probes(effects);
                    self.offers_changed();
                }
            }
        }
    }

    /// Brings up to date what depends on the backends the machines offer.
    fn offers_changed(&mut self) {
        self.refresh_tool_notes();
        self.sync_probes();
    }

    /// Reads the context of the current session again, and git for its card while the Env tab is
    /// open, when the session is on `host`.
    fn read_current_on(&mut self, host: &HostId) {
        let Some(current) = self.sessions.current().cloned() else {
            return;
        };
        if matches!(self.machine_of(&current), Machine::Host(on) if on == host) {
            // A current session is always known, and so is its project.
            let _ = self.read_context(&current);
            self.recheck_env_git(&current);
        }
    }

    /// The backends the sessions of `project` can run on: those of the machine its root is on,
    /// in the order they were given; none while that is a host that is not connected.
    #[must_use]
    pub fn backends_of(&self, project: &ProjectId) -> &[BackendInfo] {
        self.settings.backends(self.sessions.machine_of(project))
    }

    /// How many sessions an end of the connection to each connected host would stop: those in a
    /// turn, waiting for an answer to a permission request among them, and those whose agent works
    /// in the background. A host without any is left out.
    #[must_use]
    pub fn running_on_hosts(&self) -> Vec<(HostId, usize)> {
        let connected = |view: &HostView| matches!(view.state, HostState::Connected { .. });
        let hosts = self.host_states.all().into_iter().filter(connected);
        hosts
            .map(|HostView { host, .. }| {
                let machine = Machine::Host(host.clone());
                let sessions = self.sessions.all().iter().map(|session| &session.id);
                let running = sessions
                    .filter(|id| *self.machine_of(id) == machine)
                    .filter(|id| self.in_turn(id).unwrap_or(false) || self.background_of(id) > 0)
                    .count();
                (host, running)
            })
            .filter(|(_, running)| *running > 0)
            .collect()
    }

    /// The home folder on `machine`; `None` while it is not connected, and where there is none.
    #[must_use]
    pub fn home_on(&self, machine: &Machine) -> Option<&MachinePath> {
        self.settings.home(machine)
    }

    /// The home folder of the machine `session` is on, by which its paths are shortened; `None`
    /// while that is not known, as [`home_on`](Self::home_on) tells.
    #[must_use]
    pub fn session_home(&self, session: &SessionId) -> Option<&MachinePath> {
        self.home_on(self.machine_of(session))
    }

    /// Whether `file` of this computer can be attached to `session`. The agent of a session on a
    /// host sees what a prompt carries, and that is a picture alone: any other file is only named
    /// to it, and the host does not have it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::FileNotOnHost`] when the session is on a host and `file` is no picture by its
    /// name.
    pub fn check_attachment(&self, session: &SessionId, file: &Path) -> Result<(), AppError> {
        self.session(session)?;
        match self.machine_of(session) {
            Machine::Host(host) if image_mime(file).is_none() => {
                let name = file.file_name().unwrap_or(file.as_os_str());
                Err(AppError::FileNotOnHost {
                    file: name.to_string_lossy().into_owned(),
                    host: host.clone(),
                })
            }
            _ => Ok(()),
        }
    }

    /// Fails when `session` is on a host and one of `prepared` is no picture its agent could be
    /// shown, whatever the file is called.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::FileNotOnHost`] with the first of them then.
    pub(in crate::app) fn check_prepared(
        &self,
        session: &SessionId,
        prepared: &[Prepared],
    ) -> Result<(), AppError> {
        let Machine::Host(host) = self.machine_of(session) else {
            return Ok(());
        };
        match prepared.iter().find(|one| !one.content.is_picture()) {
            Some(Prepared { sent, .. }) => Err(AppError::FileNotOnHost {
                file: sent.name().to_owned(),
                host: host.clone(),
            }),
            None => Ok(()),
        }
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
