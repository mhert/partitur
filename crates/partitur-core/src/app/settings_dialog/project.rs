//! The settings dialog's project pages: one per open project, for its `settings.toml`, read
//! and written through the [`ProjectSettingsFile`] port.
//!
//! [`App::open_settings`] gives every open project a page and reads its file, and a project
//! that joins the tree while the dialog shows gets one too. A page works like the Application
//! pages: a text field keeps what was typed until [`App::commit_project_setting`] validates it
//! with the rule the file's loading uses, and a valid draft is queued as a [`ProjectEdit`];
//! the `notify` switch and checkboxes queue at once. Each page has its own queue of writes,
//! one in flight at a time and each checked against the fingerprint of the answer before it;
//! a conflict waits for [`App::reload_project_settings`], which commits every draft afresh on
//! top of the file read again.
//!
//! Every answered write replaces the project's entry in the app's settings with the file it
//! left, valid or not, so new worktrees, link and file clicks, notifications and proposals
//! use it at once; running sessions are never touched. A read replaces it only with a file
//! that applies. A file that does not apply lets only the setting its problem lies in be
//! edited, and a file that cannot be read, or whose problem lies in the file as a whole or in
//! a repository the project does not have, none.
//!
//! A waiting edit that the file, as read or written meanwhile, no longer lets be made is
//! dropped instead of written, and the page's failure says so.
//!
//! Closing a project drops its page's drafts and waiting edits, even a `notify` change the
//! page already showed as made; the page goes at once, or once its write in flight is
//! answered. Closing the dialog drops every page's drafts; a page
//! whose write is in flight stays until it and the edits behind it are answered.

use std::path::Path;

use super::{Draft, NOT_SAVED, SettingField, SettingsDialog, next_request, shown, typed};
use crate::app::App;
use crate::config_file::{ConfigFileError, ConfigRequestId, WriteRefusal};
use crate::file_opener::FileOpener;
use crate::ids::{ProjectId, RepositoryId};
use crate::link_opener::LinkOpener;
use crate::notify_event::NotifyEvent;
use crate::project::Project;
use crate::project_settings_file::{
    LayerValues, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt, ProjectSettingsEvent,
    ProjectSettingsFile, ProjectSnapshot, ProjectValues,
};
use crate::session::Scope;
use crate::worktree_path::WorktreePattern;

use super::writes::WriteQueue;

/// Why a waiting edit was dropped: the file as last read or written no longer lets it be made.
const NOT_EDITABLE: &str = "settings.toml changed and no longer lets this change be made";

/// One open project in the dialog's sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsGroup {
    /// The project.
    pub project: ProjectId,
    /// Its name, which heads the group.
    pub name: String,
    /// Every repository of the project, the root repository included, in its order.
    pub repositories: Vec<RepositoryId>,
}

/// What an unset field of a project or repository page falls back to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// The value it falls back to.
    pub value: String,
    /// Where that value comes from.
    pub from: FallbackFrom,
}

/// Where a [`Fallback`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackFrom {
    /// `config.toml`.
    Config,
    /// The project's own section of `settings.toml`.
    Project,
    /// The built-in default.
    Default,
}

/// The `notify` choice of a project or repository page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyChoice {
    /// Whether the page uses the inherited events, as its section has no `notify`.
    pub inherited: bool,
    /// The events notified, the inherited set while `inherited`, in [`NotifyEvent::ALL`]
    /// order.
    pub events: Vec<NotifyEvent>,
}

/// An edit of a project's file waiting to be written, or being written.
#[derive(Debug, Clone)]
pub(super) struct ProjectWaiting {
    /// The edit.
    edit: ProjectEdit,
    /// Whether a reload makes the edit afresh from the draft it came from, which the page
    /// still shows; a closed page's edits stay as they are.
    redone: bool,
}

impl ProjectWaiting {
    /// `edit`, queued from a page that shows.
    pub(super) fn new(edit: ProjectEdit) -> Self {
        let redone = matches!(edit, ProjectEdit::Text { .. });
        Self { edit, redone }
    }
}

/// The page of one project: its `settings.toml` as last read or written, the drafts typed
/// into it and the writes that carry them to the file.
#[derive(Debug)]
pub struct ProjectPage {
    /// Whether the page shows: the dialog is open and the project too.
    open: bool,
    /// The read in flight, the latest only.
    reading: Option<ConfigRequestId>,
    /// The file as last read or written; `None` before the first answer and while the file
    /// cannot be read.
    snapshot: Option<ProjectSnapshot>,
    /// Why the file could not be read.
    file_error: Option<ConfigFileError>,
    /// The text fields typed and not saved, by section and setting, in the order first typed.
    drafts: Vec<(Scope, SettingField, Draft)>,
    /// The write in flight and the edits waiting for it.
    pub(super) writes: WriteQueue<ProjectWaiting>,
    /// Why the last write of a change without a draft was not saved.
    failure: Option<String>,
}

impl ProjectPage {
    /// A page that shows and has read nothing yet.
    fn new() -> Self {
        Self {
            open: true,
            reading: None,
            snapshot: None,
            file_error: None,
            drafts: Vec::new(),
            writes: WriteQueue::new(),
            failure: None,
        }
    }

    /// The path of the project's `settings.toml`, once it was read.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.path.as_path())
    }

    /// What the file holds, once it was read.
    #[must_use]
    pub fn values(&self) -> Option<&ProjectValues> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.values)
    }

    /// Why the file could not be read.
    #[must_use]
    pub fn file_error(&self) -> Option<&ConfigFileError> {
        self.file_error.as_ref()
    }

    /// The draft of `field` in `scope`'s section, while it holds something the file does not.
    #[must_use]
    pub fn draft(&self, scope: &Scope, field: SettingField) -> Option<&Draft> {
        self.drafts
            .iter()
            .find(|(at, each, _)| at == scope && *each == field)
            .map(|(_, _, draft)| draft)
    }

    /// Whether a write was refused because the file changed outside Partitur; nothing is
    /// written until [`App::reload_project_settings`].
    #[must_use]
    pub fn conflict(&self) -> bool {
        self.writes.conflict()
    }

    /// Why the last write of a `notify` change was not saved.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// How many changes are not saved: the text drafts and the waiting edits that no draft
    /// stands for.
    #[must_use]
    pub fn unsaved(&self) -> usize {
        let waiting = self
            .writes
            .waiting()
            .filter(|waiting| !waiting.redone)
            .count();
        self.drafts.len() + waiting
    }

    /// The events `scope`'s section lists, the waiting edits included; `None` while it
    /// inherits them.
    #[must_use]
    pub fn notify(&self, scope: &Scope) -> Option<Vec<String>> {
        self.pending(|edit| match edit {
            ProjectEdit::Notify { scope: at, events } if at == scope => Some(events.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            self.values()
                .and_then(|values| values.layer(scope))
                .and_then(|layer| layer.notify.clone())
        })
    }

    /// The backends proposals may suggest, the waiting edits included; `None` while any may.
    #[must_use]
    pub fn backends(&self) -> Option<Vec<String>> {
        self.pending(|edit| match edit {
            ProjectEdit::Rules { backends, .. } => Some(backends.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            self.values()
                .and_then(|values| values.project.backends.clone())
        })
    }

    /// The models proposals may suggest, the waiting edits included; `None` while any may.
    #[must_use]
    pub fn models(&self) -> Option<Vec<String>> {
        self.pending(|edit| match edit {
            ProjectEdit::Rules { models, .. } => Some(models.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            self.values()
                .and_then(|values| values.project.models.clone())
        })
    }

    /// The newest waiting or written value an edit `pick` finds.
    fn pending<T>(&self, pick: impl Fn(&ProjectEdit) -> Option<T>) -> Option<T> {
        self.writes
            .newest_first()
            .find_map(|waiting| pick(&waiting.edit))
    }

    /// Stores `value` as the draft of `field` in `scope`'s section.
    fn set_draft(&mut self, scope: Scope, field: SettingField, value: String) {
        let draft = Draft { value, error: None };
        match self
            .drafts
            .iter_mut()
            .find(|(at, each, _)| *at == scope && *each == field)
        {
            Some((_, _, slot)) => *slot = draft,
            None => self.drafts.push((scope, field, draft)),
        }
    }

    /// Validates the draft of `field` in `scope`'s section: one the file already holds is
    /// dropped, an invalid one gets its reason, and a valid one gives the edit that writes it.
    fn commit_text(&mut self, scope: &Scope, field: SettingField) -> Option<ProjectEdit> {
        let current = text_of(self.values().and_then(|values| values.layer(scope)), field);
        let at = self
            .drafts
            .iter()
            .position(|(at, each, _)| at == scope && *each == field)?;
        let (_, _, draft) = self.drafts.get_mut(at)?;
        let value = typed(&draft.value);
        if value == current {
            self.drafts.remove(at);
            return None;
        }
        let checked = value
            .as_deref()
            .map_or(Ok(()), |value| field.validate(value));
        draft.error = checked.err();
        draft.error.is_none().then(|| ProjectEdit::Text {
            scope: scope.clone(),
            field,
            value,
        })
    }

    /// Takes `snapshot` as the file and drops the drafts it holds.
    fn take(&mut self, snapshot: ProjectSnapshot) {
        let values = &snapshot.values;
        self.drafts.retain(|(scope, field, draft)| {
            typed(&draft.value) != text_of(values.layer(scope), *field)
        });
        self.snapshot = Some(snapshot);
    }

    /// Marks what `edit` came from with `message`: its text draft, else the page's failure.
    fn refuse(&mut self, edit: &ProjectEdit, message: String) {
        let draft = match edit {
            ProjectEdit::Text { scope, field, .. } => self
                .drafts
                .iter_mut()
                .find(|(at, each, _)| at == scope && each == field)
                .map(|(_, _, draft)| draft),
            ProjectEdit::Notify { .. } | ProjectEdit::Rules { .. } => None,
        };
        match draft {
            Some(draft) => draft.error = Some(message),
            None => self.failure = Some(message),
        }
    }

    /// Drops what the closed page showed: its drafts and failure. Its waiting edits are kept
    /// as they are.
    fn close(&mut self) {
        self.open = false;
        self.drafts.clear();
        self.failure = None;
        for waiting in self.writes.all_mut() {
            waiting.redone = false;
        }
    }

    /// Whether the page can be forgotten: it does not show and no write is in flight.
    pub(super) fn forgettable(&self) -> bool {
        !self.open && self.writes.idle()
    }
}

impl SettingsDialog {
    /// The page of `project`, while it shows.
    #[must_use]
    pub fn project(&self, project: &ProjectId) -> Option<&ProjectPage> {
        self.projects.get(project).filter(|page| page.open)
    }

    /// Closes every page.
    pub(super) fn close_pages(&mut self) {
        for page in self.projects.values_mut() {
            page.close();
        }
    }
}

impl App {
    /// Gives the app the port each project's `settings.toml` is read and written through.
    pub fn set_project_settings_file(&mut self, port: Box<dyn ProjectSettingsFile>) {
        self.project_files = port;
    }

    /// The open projects the dialog lists, in the tree's order, each with every repository.
    #[must_use]
    pub fn settings_groups(&self) -> Vec<SettingsGroup> {
        self.projects
            .iter()
            .filter(|project| !project.closed)
            .map(|project| SettingsGroup {
                project: project.id.clone(),
                name: project.name.clone(),
                repositories: project
                    .repositories
                    .iter()
                    .map(|repository| repository.id.clone())
                    .collect(),
            })
            .collect()
    }

    /// Why the file of `project`'s page does not apply. A problem at a repository the project
    /// does not have lies in the file as a whole, as no page shows that repository.
    #[must_use]
    pub fn project_problem(&self, project: &ProjectId) -> Option<ProjectProblem> {
        problem_in(&self.projects, project, self.project_page(project)?)
    }

    /// Whether `key` of `scope`'s section of `project`'s file can be edited now: everything
    /// the section may set while the file applies, only the setting its problem lies in while
    /// it does not, and nothing before it was read, while it cannot be read or while its
    /// problem lies in the file as a whole.
    #[must_use]
    pub fn project_editable(&self, project: &ProjectId, scope: &Scope, key: ProjectKey) -> bool {
        self.project_page(project)
            .is_some_and(|page| editable_in(&self.projects, project, page, scope, key))
    }

    /// What `field` of `scope`'s section falls back to while it is unset: on a repository
    /// page the project's own section, then `config.toml`, then the default; on the project
    /// page `config.toml`, then the default.
    #[must_use]
    pub fn project_fallback(
        &self,
        project: &ProjectId,
        scope: &Scope,
        field: SettingField,
    ) -> Fallback {
        let from_project = match scope {
            Scope::Repository(_) => text_of(
                self.project_page(project)
                    .and_then(ProjectPage::values)
                    .map(|values| &values.project),
                field,
            ),
            Scope::Project => None,
        };
        if let Some(value) = from_project {
            return Fallback {
                value,
                from: FallbackFrom::Project,
            };
        }
        let global = &self.global.layer;
        let configured = match field {
            SettingField::WorktreePath => global
                .worktree_path()
                .map(|pattern| pattern.as_str().to_owned()),
            SettingField::LinkOpener => global.link_opener().map(ToString::to_string),
            SettingField::FileOpener => global.file_opener().map(ToString::to_string),
        };
        match configured {
            Some(value) => Fallback {
                value,
                from: FallbackFrom::Config,
            },
            None => Fallback {
                value: default_text(field),
                from: FallbackFrom::Default,
            },
        }
    }

    /// The `notify` choice of `scope`'s section, the waiting edits included.
    #[must_use]
    pub fn project_notify(&self, project: &ProjectId, scope: &Scope) -> NotifyChoice {
        let page = self.project_page(project);
        if let Some(names) = page.and_then(|page| page.notify(scope)) {
            return NotifyChoice {
                inherited: false,
                events: named(&names),
            };
        }
        let from_project = match scope {
            Scope::Repository(_) => page.and_then(|page| page.notify(&Scope::Project)),
            Scope::Project => None,
        };
        let events = if let Some(names) = from_project {
            named(&names)
        } else {
            let global = self.global.layer.notify().cloned().unwrap_or_default();
            NotifyEvent::ALL
                .into_iter()
                .filter(|event| global.contains(*event))
                .collect()
        };
        NotifyChoice {
            inherited: true,
            events,
        }
    }

    /// Stores `value` as the draft of `field` in `scope`'s section of `project`'s page,
    /// without validating it.
    pub fn edit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: Scope,
        field: SettingField,
        value: String,
    ) {
        if let Some(page) = shown_page(&mut self.settings_dialog, project) {
            page.set_draft(scope, field, value);
        }
    }

    /// Validates the draft of `field` in `scope`'s section: an invalid one stays a draft with
    /// its reason, a valid one is written. An emptied field removes its key.
    pub fn commit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        field: SettingField,
    ) {
        let editable = self.project_editable(project, scope, ProjectKey::of(field));
        let Some(page) = shown_page(&mut self.settings_dialog, project).filter(|_| editable) else {
            return;
        };
        if let Some(edit) = page.commit_text(scope, field) {
            page.writes.push(ProjectWaiting::new(edit));
        }
        self.pump_project(project);
    }

    /// Switches `scope`'s section between the inherited events, which removes its `notify`,
    /// and chosen ones, which writes the inherited set as its list.
    pub fn set_project_notify_inherited(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        inherited: bool,
    ) {
        let choice = self.project_notify(project, scope);
        if choice.inherited == inherited {
            return;
        }
        let events = (!inherited).then(|| names_of(choice.events.iter().copied()));
        self.queue_notify(project, scope, events);
    }

    /// Turns `event` over in the events `scope`'s section chose and writes them in
    /// [`NotifyEvent::ALL`] order: every event writes the full list and none an empty one.
    /// A section that inherits its events is left alone.
    pub fn toggle_project_notify(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        event: NotifyEvent,
    ) {
        let choice = self.project_notify(project, scope);
        if choice.inherited {
            return;
        }
        let events = names_of(
            NotifyEvent::ALL
                .into_iter()
                .filter(|each| (*each == event) != choice.events.contains(each)),
        );
        self.queue_notify(project, scope, Some(events));
    }

    /// Reads `project`'s file again; its answer commits every draft afresh.
    pub fn reload_project_settings(&mut self, project: &ProjectId) {
        let Some(page) = shown_page(&mut self.settings_dialog, project) else {
            return;
        };
        let request = next_request(&mut self.next_config);
        page.reading = Some(request);
        self.project_files.read(request, project.clone());
    }

    /// Takes up the answer of a request made through the project settings port, as the
    /// module describes. An answer to a request no page waits for is ignored.
    pub fn apply_project_settings_event(&mut self, event: ProjectSettingsEvent) {
        let project = match event {
            ProjectSettingsEvent::Read {
                request,
                project,
                outcome,
            } => {
                self.project_read(request, &project, outcome);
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
        self.forget_closed_dialog();
    }

    /// Gives `project` a page and reads its file, while the dialog shows and has no page for
    /// it that shows.
    pub(crate) fn read_project_page(&mut self, project: &ProjectId) {
        if self
            .settings()
            .is_some_and(|dialog| dialog.project(project).is_none())
        {
            self.read_page(project);
        }
    }

    /// Reads the file of every open project into its page, as the dialog opens.
    pub(super) fn read_project_pages(&mut self) {
        let open: Vec<ProjectId> = self
            .projects
            .iter()
            .filter(|project| !project.closed)
            .map(|project| project.id.clone())
            .collect();
        for project in &open {
            self.read_page(project);
        }
    }

    /// Drops the drafts and waiting edits of a closed project's page; the page goes once its
    /// write in flight is answered.
    pub(crate) fn drop_project_page(&mut self, project: &ProjectId) {
        if let Some(page) = self
            .settings_dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        {
            page.close();
            drop(page.writes.take_waiting());
        }
        self.forget_closed_dialog();
    }

    /// The page of `project`, while it shows.
    fn project_page(&self, project: &ProjectId) -> Option<&ProjectPage> {
        self.settings().and_then(|dialog| dialog.project(project))
    }

    /// Gives `project` a page that shows, keeping the write in flight of one it had, and reads
    /// its file.
    fn read_page(&mut self, project: &ProjectId) {
        if let Some(dialog) = shown(&mut self.settings_dialog) {
            let request = next_request(&mut self.next_config);
            let page = dialog
                .projects
                .entry(project.clone())
                .or_insert_with(ProjectPage::new);
            page.open = true;
            page.reading = Some(request);
            self.project_files.read(request, project.clone());
        }
    }

    /// Queues the `notify` edit of `scope`'s section to `events`, when it can be edited.
    fn queue_notify(&mut self, project: &ProjectId, scope: &Scope, events: Option<Vec<String>>) {
        let editable = self.project_editable(project, scope, ProjectKey::Notify);
        let Some(page) = shown_page(&mut self.settings_dialog, project).filter(|_| editable) else {
            return;
        };
        page.writes.push(ProjectWaiting::new(ProjectEdit::Notify {
            scope: scope.clone(),
            events,
        }));
        self.pump_project(project);
    }

    /// Sends the next waiting edit of `project`'s page, when it can go out. An edit the file
    /// as the page has it no longer lets be made, as it waited across a read or a write that
    /// found the file broken, is dropped with the page's failure saying so.
    fn pump_project(&mut self, project: &ProjectId) {
        let Some(page) = self
            .settings_dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        else {
            return;
        };
        let fingerprint = page.snapshot.as_ref().map(|snapshot| snapshot.fingerprint);
        while let Some((waiting, fingerprint)) = page.writes.next(fingerprint) {
            if edit_allowed(&self.projects, project, page, &waiting.edit) {
                let request = next_request(&mut self.next_config);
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
        outcome: Result<ProjectSnapshot, ConfigFileError>,
    ) {
        let Some(page) = self
            .settings_dialog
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
            self.settings.insert(project.clone(), Ok(applied.clone()));
        }
        let refresh = applied.is_some();
        page.reading = None;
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
            .settings_dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(&snapshot.project))
        else {
            return;
        };
        if page.writes.answered(request).is_none() {
            return;
        }
        self.settings.insert(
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
            .settings_dialog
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

/// Whether `project`, among `projects`, has a section for `scope`: the project's own, or one
/// of its repositories'.
fn has_scope(projects: &[Project], project: &ProjectId, scope: &Scope) -> bool {
    match scope {
        Scope::Project => true,
        Scope::Repository(id) => projects
            .iter()
            .filter(|known| known.id == *project)
            .flat_map(|known| &known.repositories)
            .any(|repository| repository.id == *id),
    }
}

/// Why the file of `project`'s `page` does not apply, a problem at a repository the project
/// does not have counting as one of the file as a whole.
fn problem_in(
    projects: &[Project],
    project: &ProjectId,
    page: &ProjectPage,
) -> Option<ProjectProblem> {
    let problem = page.snapshot.as_ref()?.applied.as_ref().err()?;
    let shown = match &problem.at {
        ProjectProblemAt::Setting { scope, .. } => has_scope(projects, project, scope),
        ProjectProblemAt::File => true,
    };
    Some(if shown {
        problem.clone()
    } else {
        ProjectProblem {
            at: ProjectProblemAt::File,
            ..problem.clone()
        }
    })
}

/// Whether `key` of `scope`'s section can be edited in the file of `project`'s `page`, as
/// [`App::project_editable`] describes.
fn editable_in(
    projects: &[Project],
    project: &ProjectId,
    page: &ProjectPage,
    scope: &Scope,
    key: ProjectKey,
) -> bool {
    let allowed = *scope == Scope::Project || key.at_repository();
    if page.snapshot.is_none() || !allowed || !has_scope(projects, project, scope) {
        return false;
    }
    match problem_in(projects, project, page).map(|problem| problem.at) {
        None => true,
        Some(ProjectProblemAt::Setting { scope: at, key: of }) => at == *scope && of == key,
        Some(ProjectProblemAt::File) => false,
    }
}

/// Whether the file of `project`'s `page` lets `edit` be made.
fn edit_allowed(
    projects: &[Project],
    project: &ProjectId,
    page: &ProjectPage,
    edit: &ProjectEdit,
) -> bool {
    let editable = |scope: &Scope, key| editable_in(projects, project, page, scope, key);
    match edit {
        ProjectEdit::Text { scope, field, .. } => editable(scope, ProjectKey::of(*field)),
        ProjectEdit::Notify { scope, .. } => editable(scope, ProjectKey::Notify),
        ProjectEdit::Rules { .. } => {
            editable(&Scope::Project, ProjectKey::Backends)
                && editable(&Scope::Project, ProjectKey::Models)
        }
    }
}

/// The page of `project` in the dialog in `slot`, while both show.
fn shown_page<'a>(
    slot: &'a mut Option<SettingsDialog>,
    project: &ProjectId,
) -> Option<&'a mut ProjectPage> {
    shown(slot)
        .and_then(|dialog| dialog.projects.get_mut(project))
        .filter(|page| page.open)
}

/// What `layer` says for `field`.
fn text_of(layer: Option<&LayerValues>, field: SettingField) -> Option<String> {
    layer
        .and_then(|layer| match field {
            SettingField::WorktreePath => layer.worktree_path.as_ref(),
            SettingField::LinkOpener => layer.link_opener.as_ref(),
            SettingField::FileOpener => layer.file_opener.as_ref(),
        })
        .cloned()
}

/// The built-in default of `field`, as the dialog shows it.
fn default_text(field: SettingField) -> String {
    match field {
        SettingField::WorktreePath => WorktreePattern::default().as_str().to_owned(),
        SettingField::LinkOpener => LinkOpener::default().to_string(),
        SettingField::FileOpener => FileOpener::default().to_string(),
    }
}

/// The events `names` lists, in [`NotifyEvent::ALL`] order.
fn named(names: &[String]) -> Vec<NotifyEvent> {
    NotifyEvent::ALL
        .into_iter()
        .filter(|event| names.iter().any(|name| name == event.name()))
        .collect()
}

/// The names of `events`, as `notify` lists them.
fn names_of(events: impl Iterator<Item = NotifyEvent>) -> Vec<String> {
    events.map(|event| event.name().to_owned()).collect()
}

#[cfg(test)]
mod tests;
