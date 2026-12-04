//! A recording stand-in for the [`ProjectSettingsFile`] port.
//!
//! [`ScriptedProjectSettingsFile`] is a cheap handle to a shared list of the calls it received,
//! so a test keeps one clone and hands the other to the code under test. It answers nothing by
//! itself: the test feeds the events it wants to the app.

use std::sync::{Arc, Mutex};

use super::locked;
use crate::config_file::{ConfigRequestId, Fingerprint};
use crate::ids::ProjectId;
use crate::project_settings_file::{ProjectEdit, ProjectSettingsFile};

/// A call made through the [`ProjectSettingsFile`] port, as it was queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSettingsCall {
    /// A [`ProjectSettingsFile::read`].
    Read(ConfigRequestId, ProjectId),
    /// A [`ProjectSettingsFile::write`] with its edit and the fingerprint it expected.
    Write(ConfigRequestId, ProjectId, ProjectEdit, Fingerprint),
}

/// A [`ProjectSettingsFile`] that records its calls and answers none.
#[derive(Debug, Clone, Default)]
pub struct ScriptedProjectSettingsFile {
    calls: Arc<Mutex<Vec<ProjectSettingsCall>>>,
}

impl ScriptedProjectSettingsFile {
    /// A port that was not called yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The calls made so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<ProjectSettingsCall> {
        locked(&self.calls).clone()
    }
}

impl ProjectSettingsFile for ScriptedProjectSettingsFile {
    fn read(&self, request: ConfigRequestId, project: ProjectId) {
        locked(&self.calls).push(ProjectSettingsCall::Read(request, project));
    }

    fn write(
        &self,
        request: ConfigRequestId,
        project: ProjectId,
        edit: ProjectEdit,
        expected: Fingerprint,
    ) {
        locked(&self.calls).push(ProjectSettingsCall::Write(request, project, edit, expected));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_project_settings_file_records_calls_in_order() {
        let port = ScriptedProjectSettingsFile::new();
        assert!(port.calls().is_empty());
        let handle = port.clone();
        let project = ProjectId::new();
        let edit = ProjectEdit::Notify {
            scope: crate::Scope::Project,
            events: None,
        };
        handle.read(ConfigRequestId(1), project.clone());
        handle.write(
            ConfigRequestId(2),
            project.clone(),
            edit.clone(),
            Fingerprint(9),
        );
        assert_eq!(
            port.calls(),
            vec![
                ProjectSettingsCall::Read(ConfigRequestId(1), project.clone()),
                ProjectSettingsCall::Write(ConfigRequestId(2), project, edit, Fingerprint(9)),
            ]
        );
    }
}
