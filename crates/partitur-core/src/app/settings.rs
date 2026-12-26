//! The settings the app runs with: the global settings from `config.toml`, what each machine
//! offers (its configured backends with the one new sessions run on, its home folder and its
//! temporary folders), and every project's `settings.toml`.
//!
//! The global settings and what this computer offers are given at start, so nothing about this
//! computer is ever missing; its backends and the global settings are replaced, its home and
//! temporary folders kept, whenever a `config.toml` that applies is read or written. What a host
//! offers is known from the moment it connects until it is lost, and no `config.toml` of this
//! computer changes it. A caller names the machine it asks about, the one its project's root is on;
//! a question without a project is about this computer. A host that is not connected has no
//! backend, no default, no home folder and no temporary folder, and [`Settings::connected`] and
//! [`Settings::facts`] tell that apart from a backend it does not have. The global settings, such
//! as the link opener, the allowed commands and the notified events, are the same for every
//! machine. A project's settings are read when the project is loaded or opened and replaced by
//! every file the settings dialog reads or writes for it; an unreadable or invalid file is kept as
//! the error's text, which every use reports.
//!
//! The settings call for nothing outside themselves, so they return no effects. The other
//! parts of the app read them through shared references.

use std::collections::HashMap;

use crate::command_check::{AllowedCommands, CheckModel};
use crate::config_file::AppliedConfig;
use crate::host::{HostFacts, NotConnected};
use crate::ids::{BackendId, BackendInfo, HostId, ProjectId, RepositoryId};
use crate::link_opener::LinkOpener;
use crate::machine_path::{Machine, MachinePath};
use crate::notify_event::NotifyEvents;
use crate::proposal_settings::{ProposalRules, configured_backend};
use crate::settings::{GlobalSettings, ProjectSettings, SettingsLayer};

/// Whether `backends` has one whose id is `backend`; the app loads only when they list the
/// default backend.
pub(super) fn lists_backend(backends: &[BackendInfo], backend: &BackendId) -> bool {
    backends.iter().any(|info| &info.id == backend)
}

/// The global settings, what each machine offers and every project's settings.
pub(super) struct Settings {
    /// The global settings layer from `config.toml`.
    global: SettingsLayer,
    /// What this computer offers: its configured backends, in the order they were given (sorted
    /// by id, as the binary passes them), the one new sessions run on, the home folder a
    /// worktree path's leading `~` expands to, and the temporary folder in each of its
    /// spellings.
    local: HostFacts,
    /// What each connected host offers.
    hosts: HashMap<HostId, HostFacts>,
    /// Every project's `settings.toml` as it was last read or written, or the reason it cannot
    /// be used.
    projects: HashMap<ProjectId, Result<ProjectSettings, String>>,
}

impl Settings {
    /// Settings with `global`, this computer's configured `backends` and its `default` backend,
    /// no host connected and no project's settings yet.
    pub(super) fn new(
        global: GlobalSettings,
        backends: Vec<BackendInfo>,
        default: BackendId,
    ) -> Self {
        let GlobalSettings {
            layer,
            home,
            temp_dirs,
        } = global;
        Self {
            global: layer,
            local: HostFacts {
                config_error: None,
                home,
                temp_dirs,
                backends,
                default,
            },
            hosts: HashMap::new(),
            projects: HashMap::new(),
        }
    }

    /// The global settings layer.
    pub(super) fn global(&self) -> &SettingsLayer {
        &self.global
    }

    /// The link opener of the global layer, else the system's handler.
    pub(super) fn global_link_opener(&self) -> LinkOpener {
        self.global.link_opener().cloned().unwrap_or_default()
    }

    /// What `machine` offers.
    ///
    /// # Errors
    ///
    /// Returns [`NotConnected`] for a host that is not connected.
    pub(super) fn facts(&self, machine: &Machine) -> Result<&HostFacts, NotConnected> {
        match machine {
            Machine::Local => Ok(&self.local),
            Machine::Host(host) => self
                .hosts
                .get(host)
                .ok_or_else(|| NotConnected(host.clone())),
        }
    }

    /// Fails while `machine` is a host that is not connected, never for this computer.
    ///
    /// # Errors
    ///
    /// Returns [`NotConnected`] then.
    pub(super) fn connected(&self, machine: &Machine) -> Result<(), NotConnected> {
        self.facts(machine).map(drop)
    }

    /// The backends configured on `machine`, in the order they were given; none while it is not
    /// connected.
    pub(super) fn backends(&self, machine: &Machine) -> &[BackendInfo] {
        self.facts(machine).map_or(&[], |facts| &facts.backends)
    }

    /// The backend new sessions run on on `machine`; `None` while it is not connected.
    pub(super) fn default_backend(&self, machine: &Machine) -> Option<&BackendId> {
        self.facts(machine).ok().map(|facts| &facts.default)
    }

    /// The backend new sessions run on on this computer.
    pub(super) fn local_default(&self) -> &BackendId {
        &self.local.default
    }

    /// The home folder on `machine`; `None` while it is not connected, and where there is none.
    pub(super) fn home(&self, machine: &Machine) -> Option<&MachinePath> {
        self.facts(machine).ok()?.home.as_ref()
    }

    /// The temporary folder on `machine` in each of its spellings; none while it is not
    /// connected.
    pub(super) fn temp_dirs(&self, machine: &Machine) -> &[MachinePath] {
        self.facts(machine).map_or(&[], |facts| &facts.temp_dirs)
    }

    /// Whether `backend` is one of the backends configured on `machine`.
    pub(super) fn has_backend(&self, machine: &Machine, backend: &BackendId) -> bool {
        lists_backend(self.backends(machine), backend)
    }

    /// Takes `facts` as what `host`, which is connected now, offers, replacing what it offered
    /// before.
    pub(super) fn host_connected(&mut self, host: HostId, facts: HostFacts) {
        self.hosts.insert(host, facts);
    }

    /// Forgets what `host`, which is not connected any more, offered.
    pub(super) fn host_lost(&mut self, host: &HostId) {
        self.hosts.remove(host);
    }

    /// The settings of `project`, or the reason its file cannot be used; `None` when they were
    /// never read.
    pub(super) fn project(&self, project: &ProjectId) -> Option<&Result<ProjectSettings, String>> {
        self.projects.get(project)
    }

    /// The settings of `project` as they can be used.
    ///
    /// # Errors
    ///
    /// Returns the reason the file could not be read or was invalid, and
    /// "{project} has no settings read" when the project's settings were never read.
    pub(super) fn usable_project(&self, project: &ProjectId) -> Result<&ProjectSettings, String> {
        self.project(project)
            .ok_or_else(|| format!("{project} has no settings read"))?
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The events the `notify` setting switches on for a session of `project`, of `repository`
    /// when it works on one: the most specific of the repository's, the project's and the
    /// global layer that sets it, every event when none does, and every event while the
    /// project's settings cannot be used or were never read.
    pub(super) fn notify_events(
        &self,
        project: &ProjectId,
        repository: Option<&RepositoryId>,
    ) -> NotifyEvents {
        match self.project(project) {
            Some(Ok(settings)) => settings.notify(&self.global, repository),
            Some(Err(_)) | None => NotifyEvents::default(),
        }
    }

    /// The command patterns an orchestrator of `project` may run: the project's list when it
    /// sets one, else the global list, and the global list while the project's settings cannot
    /// be used or were never read.
    pub(super) fn allowed_commands(&self, project: &ProjectId) -> AllowedCommands {
        match self.project(project) {
            Some(Ok(settings)) => settings.allowed_commands(&self.global),
            Some(Err(_)) | None => self.global.allowed_commands().cloned().unwrap_or_default(),
        }
    }

    /// The model that judges the commands of `project`'s orchestrators: the project's when it
    /// sets one, else the global one, and the global one while the project's settings cannot be
    /// used or were never read.
    pub(super) fn command_check_model(&self, project: &ProjectId) -> Option<CheckModel> {
        match self.project(project) {
            Some(Ok(settings)) => settings.command_check_model(&self.global),
            Some(Err(_)) | None => self.global.command_check_model().cloned(),
        }
    }

    /// Whether the `backends` setting of `project`, which is on `machine`, allows `backend` of
    /// that machine, by its id or its name: always
    /// when the project sets no list, and while its settings cannot be used or were never read,
    /// as [`command_check_model`](Self::command_check_model) then falls back to the global
    /// setting too.
    pub(super) fn project_allows(
        &self,
        project: &ProjectId,
        machine: &Machine,
        backend: &BackendInfo,
    ) -> bool {
        let Some(Ok(settings)) = self.project(project) else {
            return true;
        };
        settings.project.backends().is_none_or(|names| {
            names.iter().any(|name| {
                configured_backend(self.backends(machine), name)
                    .is_some_and(|info| info.id == backend.id)
            })
        })
    }

    /// The backends and models `project`, which is on `machine`, allows a proposal to suggest.
    ///
    /// # Errors
    ///
    /// Returns the reason when the project's settings were never read, cannot be read or name
    /// a backend that is not configured there.
    pub(super) fn proposal_rules(
        &self,
        project: &ProjectId,
        machine: &Machine,
    ) -> Result<ProposalRules, String> {
        ProposalRules::new(
            &self.usable_project(project)?.project,
            self.backends(machine),
        )
        .map_err(|error| error.to_string())
    }

    /// Keeps `settings` as `project`'s, replacing what was kept before.
    pub(super) fn set_project(
        &mut self,
        project: ProjectId,
        settings: Result<ProjectSettings, String>,
    ) {
        self.projects.insert(project, settings);
    }

    /// Takes the global layer and this computer's backends and default backend from a
    /// `config.toml` that applies, keeping its home and temporary folders and what the hosts
    /// offer, and returns whether the file wants the check for updates. The hosts it names are not
    /// kept here.
    pub(super) fn apply(&mut self, applied: AppliedConfig) -> bool {
        self.global = applied.global;
        self.local.backends = applied.backends;
        self.local.default = applied.default;
        applied.update_check
    }
}

#[cfg(test)]
mod tests;
