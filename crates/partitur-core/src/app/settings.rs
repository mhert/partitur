//! The settings the app runs with: the global settings from `config.toml`, the configured
//! backends with the one new sessions run on, and every project's `settings.toml`.
//!
//! The global settings and the backends are given at start and replaced, all but the home and
//! temporary folders, whenever a `config.toml` that applies is read or written. A project's
//! settings are read when the project is loaded or opened and replaced by every file the
//! settings dialog reads or writes for it; an unreadable or invalid file is kept as the
//! error's text, which every use reports.
//!
//! The settings call for nothing outside themselves, so they return no effects. The other
//! parts of the app read them through shared references.

use std::collections::HashMap;

use crate::command_check::{AllowedCommands, CheckModel};
use crate::config_file::AppliedConfig;
use crate::ids::{BackendId, BackendInfo, ProjectId, RepositoryId};
use crate::link_opener::LinkOpener;
use crate::notify_event::NotifyEvents;
use crate::proposal_settings::{ProposalRules, configured_backend};
use crate::settings::{GlobalSettings, ProjectSettings};

/// Whether `backends` has one whose id is `backend`; the app loads only when they list the
/// default backend.
pub(super) fn lists_backend(backends: &[BackendInfo], backend: &BackendId) -> bool {
    backends.iter().any(|info| &info.id == backend)
}

/// The global settings, the configured backends and every project's settings.
pub(super) struct Settings {
    /// The global settings layer from `config.toml`, the home folder a worktree path's leading
    /// `~` expands to, and the temporary folder in each of its spellings.
    global: GlobalSettings,
    /// The configured backends, in the order they were given (sorted by id, as the binary
    /// passes them).
    backends: Vec<BackendInfo>,
    /// The backend new sessions run on.
    default: BackendId,
    /// Every project's `settings.toml` as it was last read or written, or the reason it cannot
    /// be used.
    projects: HashMap<ProjectId, Result<ProjectSettings, String>>,
}

impl Settings {
    /// Settings with `global`, the configured `backends` and the `default` backend, and no
    /// project's settings yet.
    pub(super) fn new(
        global: GlobalSettings,
        backends: Vec<BackendInfo>,
        default: BackendId,
    ) -> Self {
        Self {
            global,
            backends,
            default,
            projects: HashMap::new(),
        }
    }

    /// The global settings.
    pub(super) fn global(&self) -> &GlobalSettings {
        &self.global
    }

    /// The link opener of the global layer, else the system's handler.
    pub(super) fn global_link_opener(&self) -> LinkOpener {
        self.global.layer.link_opener().cloned().unwrap_or_default()
    }

    /// The configured backends, in the order they were given.
    pub(super) fn backends(&self) -> &[BackendInfo] {
        &self.backends
    }

    /// The backend new sessions run on.
    pub(super) fn default_backend(&self) -> &BackendId {
        &self.default
    }

    /// Whether `backend` is one of the configured backends.
    pub(super) fn has_backend(&self, backend: &BackendId) -> bool {
        lists_backend(&self.backends, backend)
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
            Some(Ok(settings)) => settings.notify(&self.global.layer, repository),
            Some(Err(_)) | None => NotifyEvents::default(),
        }
    }

    /// The command patterns an orchestrator of `project` may run: the project's list when it
    /// sets one, else the global list, and the global list while the project's settings cannot
    /// be used or were never read.
    pub(super) fn allowed_commands(&self, project: &ProjectId) -> AllowedCommands {
        match self.project(project) {
            Some(Ok(settings)) => settings.allowed_commands(&self.global.layer),
            Some(Err(_)) | None => self
                .global
                .layer
                .allowed_commands()
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// The model that judges the commands of `project`'s orchestrators: the project's when it
    /// sets one, else the global one, and the global one while the project's settings cannot be
    /// used or were never read.
    pub(super) fn command_check_model(&self, project: &ProjectId) -> Option<CheckModel> {
        match self.project(project) {
            Some(Ok(settings)) => settings.command_check_model(&self.global.layer),
            Some(Err(_)) | None => self.global.layer.command_check_model().cloned(),
        }
    }

    /// Whether `project`'s `backends` setting allows `backend`, by its id or its name: always
    /// when the project sets no list, and while its settings cannot be used or were never read,
    /// as [`command_check_model`](Self::command_check_model) then falls back to the global
    /// setting too.
    pub(super) fn project_allows(&self, project: &ProjectId, backend: &BackendInfo) -> bool {
        let Some(Ok(settings)) = self.project(project) else {
            return true;
        };
        settings.project.backends().is_none_or(|names| {
            names.iter().any(|name| {
                configured_backend(&self.backends, name).is_some_and(|info| info.id == backend.id)
            })
        })
    }

    /// The backends and models `project` allows a proposal to suggest.
    ///
    /// # Errors
    ///
    /// Returns the reason when the project's settings were never read, cannot be read or name
    /// a backend that is not configured.
    pub(super) fn proposal_rules(&self, project: &ProjectId) -> Result<ProposalRules, String> {
        ProposalRules::new(&self.usable_project(project)?.project, &self.backends)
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

    /// Takes the global layer, the backends and the default backend from a `config.toml` that
    /// applies, keeping the home and temporary folders, and returns whether the file wants the
    /// check for updates.
    pub(super) fn apply(&mut self, applied: AppliedConfig) -> bool {
        self.global.layer = applied.global;
        self.backends = applied.backends;
        self.default = applied.default;
        applied.update_check
    }
}

#[cfg(test)]
mod tests;
