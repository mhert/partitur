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

use crate::config_file::AppliedConfig;
use crate::ids::{BackendId, BackendInfo, ProjectId};
use crate::settings::{GlobalSettings, ProjectSettings};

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
        self.backends.iter().any(|info| &info.id == backend)
    }

    /// The settings of `project`, or the reason its file cannot be used; `None` when they were
    /// never read.
    pub(super) fn project(&self, project: &ProjectId) -> Option<&Result<ProjectSettings, String>> {
        self.projects.get(project)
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
