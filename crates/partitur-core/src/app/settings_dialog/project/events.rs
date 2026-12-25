//! How the project pages take up the answers of the project settings port, and send their
//! waiting edits through it one at a time.

use std::path::PathBuf;

use super::{backends_known, edit_refusal};
use crate::app::ids::Ids;
use crate::app::settings::Settings;
use crate::app::settings_dialog::{ConfigEffect, NOT_SAVED, SettingField, SettingsEditor};
use crate::config_file::{ConfigFileError, ConfigRequestId, WriteRefusal};
use crate::ids::ProjectId;
use crate::project::Project;
use crate::project_settings_file::{ProjectSettingsEvent, ProjectSnapshot};
use crate::session::Scope;

impl SettingsEditor {
    /// Takes up the answer of a request made through the project settings port, as the
    /// module describes, then sends the project's next waiting edit and forgets what no longer
    /// shows and has nothing out. An answer to a request no page waits for is ignored.
    pub(in crate::app) fn project_answered(
        &mut self,
        event: ProjectSettingsEvent,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let (project, mut effects) =
            match event {
                ProjectSettingsEvent::Read {
                    request,
                    project,
                    path,
                    outcome,
                } => {
                    let (mut effects, drafts) = self.project_read(request, &project, path, outcome);
                    for (scope, field) in drafts {
                        effects.extend(self.commit_project_setting(
                            &project, &scope, field, projects, settings, ids,
                        ));
                    }
                    (project, effects)
                }
                ProjectSettingsEvent::Written { request, snapshot } => {
                    let project = snapshot.project.clone();
                    let effects = self.project_written(request, snapshot);
                    (project, effects)
                }
                ProjectSettingsEvent::Refused {
                    request,
                    project,
                    reason,
                } => {
                    self.project_refused(request, &project, &reason);
                    (project, Vec::new())
                }
            };
        effects.extend(self.pump_project(&project, projects, settings, ids));
        self.forget_closed_dialog();
        effects
    }

    /// The write of the next waiting edit of `project`'s page, when it can go out, with the
    /// next config id. An edit the file as the page has it no longer lets be made, as it
    /// waited across a read or a write that found the file broken, is dropped with the page's
    /// failure saying so, and so is a change of the rules whose project's host was lost while
    /// it waited.
    pub(in crate::app::settings_dialog) fn pump_project(
        &mut self,
        project: &ProjectId,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(page) = self
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        else {
            return Vec::new();
        };
        let known = backends_known(projects, settings, project);
        let fingerprint = page.snapshot.as_ref().map(|snapshot| snapshot.fingerprint);
        while let Some((waiting, fingerprint)) = page.writes.next(fingerprint) {
            if let Some(reason) = edit_refusal(projects, &known, project, page, &waiting.edit) {
                page.failure = Some(format!("{reason}{NOT_SAVED}"));
                continue;
            }
            let request = ids.config();
            let edit = waiting.edit.clone();
            page.writes.sent(request, waiting);
            return vec![ConfigEffect::WriteProject {
                request,
                project: project.clone(),
                edit,
                fingerprint,
            }];
        }
        Vec::new()
    }

    /// Takes up a read: a file that applies replaces the project's settings and the file
    /// becomes the page's. Returns that replacement and the drafts to commit afresh on top of
    /// the file, in the order they were first typed.
    fn project_read(
        &mut self,
        request: ConfigRequestId,
        project: &ProjectId,
        path: PathBuf,
        outcome: Result<ProjectSnapshot, ConfigFileError>,
    ) -> (Vec<ConfigEffect>, Vec<(Scope, SettingField)>) {
        let Some(page) = self
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
            .filter(|page| page.reading == Some(request))
        else {
            return (Vec::new(), Vec::new());
        };
        let effects: Vec<ConfigEffect> = outcome
            .as_ref()
            .ok()
            .and_then(|snapshot| snapshot.applied.as_ref().ok())
            .map(|applied| ConfigEffect::ApplyProject {
                project: project.clone(),
                settings: Ok(applied.clone()),
            })
            .into_iter()
            .collect();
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
        (effects, drafts)
    }

    /// Takes up a written file: it replaces the project's settings, valid or not, and becomes
    /// the page's.
    fn project_written(
        &mut self,
        request: ConfigRequestId,
        snapshot: ProjectSnapshot,
    ) -> Vec<ConfigEffect> {
        let Some(page) = self
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(&snapshot.project))
        else {
            return Vec::new();
        };
        if page.writes.answered(request).is_none() {
            return Vec::new();
        }
        let apply = ConfigEffect::ApplyProject {
            project: snapshot.project.clone(),
            settings: snapshot.applied.clone().map_err(|problem| problem.reason),
        };
        page.take(snapshot);
        vec![apply]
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
