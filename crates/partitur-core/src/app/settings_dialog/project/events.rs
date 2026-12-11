//! How the project pages take up the answers of the project settings port, and send their
//! waiting edits through it one at a time.

use std::path::PathBuf;

use super::{NOT_EDITABLE, edit_allowed};
use crate::app::App;
use crate::app::settings_dialog::{NOT_SAVED, SettingField};
use crate::config_file::{ConfigFileError, ConfigRequestId, WriteRefusal};
use crate::ids::ProjectId;
use crate::project_settings_file::{ProjectSettingsEvent, ProjectSnapshot};
use crate::session::Scope;

impl App {
    /// Takes up the answer of a request made through the project settings port, as the
    /// module describes. An answer to a request no page waits for is ignored.
    pub fn apply_project_settings_event(&mut self, event: ProjectSettingsEvent) {
        let project = match event {
            ProjectSettingsEvent::Read {
                request,
                project,
                path,
                outcome,
            } => {
                self.project_read(request, &project, path, outcome);
                project
            }
            ProjectSettingsEvent::Written { request, snapshot } => {
                let project = snapshot.project.clone();
                self.project_written(request, snapshot);
                project
            }
            ProjectSettingsEvent::Refused {
                request,
                project,
                reason,
            } => {
                self.project_refused(request, &project, &reason);
                project
            }
        };
        self.pump_project(&project);
        self.settings_editor.forget_closed_dialog();
        self.sync_probes();
    }

    /// Sends the next waiting edit of `project`'s page, when it can go out. An edit the file
    /// as the page has it no longer lets be made, as it waited across a read or a write that
    /// found the file broken, is dropped with the page's failure saying so.
    pub(in crate::app::settings_dialog) fn pump_project(&mut self, project: &ProjectId) {
        let Some(page) = self
            .settings_editor
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        else {
            return;
        };
        let fingerprint = page.snapshot.as_ref().map(|snapshot| snapshot.fingerprint);
        while let Some((waiting, fingerprint)) = page.writes.next(fingerprint) {
            if edit_allowed(
                &self.projects,
                self.settings.backends(),
                project,
                page,
                &waiting.edit,
            ) {
                let request = self.ids.config();
                self.project_files.write(
                    request,
                    project.clone(),
                    waiting.edit.clone(),
                    fingerprint,
                );
                page.writes.sent(request, waiting);
                return;
            }
            page.failure = Some(format!("{NOT_EDITABLE}{NOT_SAVED}"));
        }
    }

    /// Takes up a read: a file that applies replaces the project's settings, the file becomes
    /// the page's, and every draft is committed afresh on top of it.
    fn project_read(
        &mut self,
        request: ConfigRequestId,
        project: &ProjectId,
        path: PathBuf,
        outcome: Result<ProjectSnapshot, ConfigFileError>,
    ) {
        let Some(page) = self
            .settings_editor
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
            .filter(|page| page.reading == Some(request))
        else {
            return;
        };
        let applied = outcome
            .as_ref()
            .ok()
            .and_then(|snapshot| snapshot.applied.as_ref().ok());
        if let Some(applied) = applied {
            self.settings
                .set_project(project.clone(), Ok(applied.clone()));
        }
        let refresh = applied.is_some();
        page.reading = None;
        page.path = Some(path);
        page.writes.resolve();
        page.failure = None;
        let kept = page
            .writes
            .take_waiting()
            .into_iter()
            .filter(|waiting| !waiting.redone)
            .collect();
        page.writes.set_waiting(kept);
        match outcome {
            Ok(snapshot) => {
                page.file_error = None;
                page.take(snapshot);
            }
            Err(error) => {
                page.file_error = Some(error);
                page.snapshot = None;
            }
        }
        let drafts: Vec<(Scope, SettingField)> = page
            .drafts
            .iter()
            .map(|(scope, field, _)| (scope.clone(), *field))
            .collect();
        if refresh {
            self.refresh_tool_notes();
        }
        for (scope, field) in drafts {
            self.commit_project_setting(project, &scope, field);
        }
    }

    /// Takes up a written file: it replaces the project's settings, valid or not, and becomes
    /// the page's.
    fn project_written(&mut self, request: ConfigRequestId, snapshot: ProjectSnapshot) {
        let Some(page) = self
            .settings_editor
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(&snapshot.project))
        else {
            return;
        };
        if page.writes.answered(request).is_none() {
            return;
        }
        self.settings.set_project(
            snapshot.project.clone(),
            snapshot.applied.clone().map_err(|problem| problem.reason),
        );
        page.take(snapshot);
        self.refresh_tool_notes();
    }

    /// Takes up a refused write: a conflict keeps the edit waiting for reload, any other
    /// refusal marks what it came from.
    fn project_refused(
        &mut self,
        request: ConfigRequestId,
        project: &ProjectId,
        reason: &WriteRefusal,
    ) {
        let Some(page) = self
            .settings_editor
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        else {
            return;
        };
        let Some(waiting) = page.writes.answered(request) else {
            return;
        };
        match reason {
            WriteRefusal::Conflict => page.writes.conflicted(waiting),
            WriteRefusal::Invalid(reason) | WriteRefusal::Io(reason) => {
                page.refuse(&waiting.edit, format!("{reason}{NOT_SAVED}"));
            }
        }
    }
}
