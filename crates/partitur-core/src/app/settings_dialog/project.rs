//! The settings dialog's project pages: one per open project, for its `settings.toml`, read
//! and written through the project settings port. [`SettingsEditor`] returns the reads and
//! writes the router performs on that port, and the settings of a project to apply.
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
//! left, valid or not, through [`ConfigEffect::ApplyProject`], so new worktrees, link and file
//! clicks, notifications and proposals use it at once; running sessions are never touched. A
//! read replaces it only with a file that applies. A file that does not apply lets only the
//! setting its problem lies in be edited, and a file that cannot be read, or whose problem lies
//! in the file as a whole or in a repository the project does not have, none.
//!
//! A waiting edit that the file, as read or written meanwhile, no longer lets be made is
//! dropped instead of written, and the page's failure says so.
//!
//! Closing a project drops its page's drafts and waiting edits, even a `notify` change the
//! page already showed as made; the page goes at once, or once its write in flight is answered.
//! Closing the dialog drops every page's drafts; a page whose write is in flight stays until it
//! and the edits behind it are answered.
//!
//! [`App::open_settings`]: crate::App::open_settings
//! [`App::commit_project_setting`]: crate::App::commit_project_setting
//! [`App::reload_project_settings`]: crate::App::reload_project_settings

use std::path::{Path, PathBuf};

use super::{
    ConfigEffect, Draft, Held, SettingField, SettingsDialog, SettingsEditor, held, shown, typed,
};
use crate::app::ids::Ids;
use crate::app::settings::Settings;
use crate::config_file::{ConfigFileError, ConfigRequestId};
use crate::file_opener::FileOpener;
use crate::host::NotConnected;
use crate::ids::{BackendInfo, ProjectId, RepositoryId};
use crate::link_opener::LinkOpener;
use crate::machine_path::Machine;
use crate::notify_event::NotifyEvent;
use crate::project::Project;
use crate::project_settings_file::{
    LayerValues, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt, ProjectSnapshot,
    ProjectValues,
};
use crate::session::Scope;
use crate::settings::SettingsLayer;
use crate::worktree_path::WorktreePattern;

use super::rules::rules_problem;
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
    /// The path of the project's `settings.toml`, from the last read answered, also one that
    /// failed.
    path: Option<PathBuf>,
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
    pub(super) failure: Option<String>,
}

impl ProjectPage {
    /// A page that shows and has read nothing yet.
    fn new() -> Self {
        Self {
            open: true,
            reading: None,
            path: None,
            snapshot: None,
            file_error: None,
            drafts: Vec::new(),
            writes: WriteQueue::new(),
            failure: None,
        }
    }

    /// The path of the project's `settings.toml`, once a read of it was answered, also one
    /// that found the file unreadable.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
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
    ///
    /// [`App::reload_project_settings`]: crate::App::reload_project_settings
    #[must_use]
    pub fn conflict(&self) -> bool {
        self.writes.conflict()
    }

    /// Why the last change without a draft, of `notify`, `backends` or `models`, was not saved.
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

    /// Validates the draft of `field` in `scope`'s section: one the newest pending edit of
    /// that setting already writes needs nothing more, one the file holds while no edit of it
    /// is pending is dropped, an invalid one gets its reason, and a valid one gives the edit
    /// that writes it.
    fn commit_text(&mut self, scope: &Scope, field: SettingField) -> Option<ProjectEdit> {
        let at = self
            .drafts
            .iter()
            .position(|(at, each, _)| at == scope && *each == field)?;
        let value = typed(&self.drafts.get(at)?.2.value);
        let filed = text_of(self.values().and_then(|values| values.layer(scope)), field) == value;
        let pending = self.pending(|edit| match edit {
            ProjectEdit::Text {
                scope: at,
                field: each,
                value: written,
            } if at == scope && *each == field => Some(*written == value),
            _ => None,
        });
        let (_, _, draft) = self.drafts.get_mut(at)?;
        match held(pending, filed) {
            Held::Filed => {
                self.drafts.remove(at);
                return None;
            }
            Held::Pending => {
                draft.error = None;
                return None;
            }
            Held::Nowhere => {}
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

impl SettingsEditor {
    /// Stores `value` as the draft of `field` in `scope`'s section of `project`'s page,
    /// without validating it.
    pub(in crate::app) fn edit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: Scope,
        field: SettingField,
        value: String,
    ) -> Vec<ConfigEffect> {
        if let Some(page) = shown_page(&mut self.dialog, project) {
            page.set_draft(scope, field, value);
        }
        Vec::new()
    }

    /// Validates the draft of `field` in `scope`'s section: an invalid one stays a draft with
    /// its reason, a valid one is queued. An emptied field removes its key. Then sends the
    /// page's next waiting edit.
    pub(in crate::app) fn commit_project_setting(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        field: SettingField,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(page) = shown_page(&mut self.dialog, project).filter(|page| {
            editable_in(
                projects,
                backends_known(projects, settings, project).ok(),
                project,
                page,
                scope,
                ProjectKey::of(field),
            )
        }) else {
            return Vec::new();
        };
        if let Some(edit) = page.commit_text(scope, field) {
            page.writes.push(ProjectWaiting::new(edit));
        }
        self.pump_project(project, projects, settings, ids)
    }

    /// Switches `scope`'s section between the inherited events, which removes its `notify`,
    /// and chosen ones, which writes the inherited set as its list.
    pub(in crate::app) fn set_project_notify_inherited(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        inherited: bool,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let choice = notify_choice(self.project_page(project), settings.global(), scope);
        if choice.inherited == inherited {
            return Vec::new();
        }
        let events = (!inherited).then(|| names_of(choice.events.iter().copied()));
        self.queue_notify(project, scope, events, projects, settings, ids)
    }

    /// Turns `event` over in the events `scope`'s section chose and queues them in
    /// [`NotifyEvent::ALL`] order: every event writes the full list and none an empty one.
    /// A section that inherits its events is left alone.
    pub(in crate::app) fn toggle_project_notify(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        event: NotifyEvent,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let choice = notify_choice(self.project_page(project), settings.global(), scope);
        if choice.inherited {
            return Vec::new();
        }
        let events = names_of(
            NotifyEvent::ALL
                .into_iter()
                .filter(|each| (*each == event) != choice.events.contains(each)),
        );
        self.queue_notify(project, scope, Some(events), projects, settings, ids)
    }

    /// Reads `project`'s file again with the next config id, while its page shows; its answer
    /// commits every draft afresh.
    pub(in crate::app) fn reload_project_settings(
        &mut self,
        project: &ProjectId,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(page) = shown_page(&mut self.dialog, project) else {
            return Vec::new();
        };
        let request = ids.config();
        page.reading = Some(request);
        vec![ConfigEffect::ReadProject {
            request,
            project: project.clone(),
        }]
    }

    /// Gives `project` a page and reads its file, while the dialog shows and has no page for
    /// it that shows.
    pub(in crate::app) fn read_project_page(
        &mut self,
        project: &ProjectId,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        if self
            .shown()
            .is_some_and(|dialog| dialog.project(project).is_none())
        {
            self.read_page(project, ids).into_iter().collect()
        } else {
            Vec::new()
        }
    }

    /// Reads the file of every open project of `projects` into its page, in their order, as
    /// the dialog opens.
    pub(in crate::app) fn read_project_pages(
        &mut self,
        projects: &[Project],
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        projects
            .iter()
            .filter(|project| !project.closed)
            .filter_map(|project| self.read_page(&project.id, ids))
            .collect()
    }

    /// Drops the drafts and waiting edits of a closed project's page; the page goes once its
    /// write in flight is answered.
    pub(in crate::app) fn drop_project_page(&mut self, project: &ProjectId) -> Vec<ConfigEffect> {
        if let Some(page) = self
            .dialog
            .as_mut()
            .and_then(|dialog| dialog.projects.get_mut(project))
        {
            page.close();
            drop(page.writes.take_waiting());
        }
        self.forget_closed_dialog();
        Vec::new()
    }

    /// The page of `project`, while it shows.
    pub(in crate::app) fn project_page(&self, project: &ProjectId) -> Option<&ProjectPage> {
        self.shown().and_then(|dialog| dialog.project(project))
    }

    /// Gives `project` a page that shows, keeping the write in flight of one it had, and reads
    /// its file with the next config id, while the dialog shows.
    fn read_page(&mut self, project: &ProjectId, ids: &mut Ids) -> Option<ConfigEffect> {
        let dialog = shown(&mut self.dialog)?;
        let request = ids.config();
        let page = dialog
            .projects
            .entry(project.clone())
            .or_insert_with(ProjectPage::new);
        page.open = true;
        page.reading = Some(request);
        Some(ConfigEffect::ReadProject {
            request,
            project: project.clone(),
        })
    }

    /// Queues the `notify` edit of `scope`'s section to `events`, when it can be edited, then
    /// sends the page's next waiting edit.
    fn queue_notify(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        events: Option<Vec<String>>,
        projects: &[Project],
        settings: &Settings,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(page) = shown_page(&mut self.dialog, project).filter(|page| {
            editable_in(
                projects,
                backends_known(projects, settings, project).ok(),
                project,
                page,
                scope,
                ProjectKey::Notify,
            )
        }) else {
            return Vec::new();
        };
        page.writes.push(ProjectWaiting::new(ProjectEdit::Notify {
            scope: scope.clone(),
            events,
        }));
        self.pump_project(project, projects, settings, ids)
    }
}

/// The `notify` choice of `scope`'s section of `page`, the waiting edits included, over the
/// `global` settings, as [`App::project_notify`] describes.
///
/// [`App::project_notify`]: crate::App::project_notify
pub(in crate::app) fn notify_choice(
    page: Option<&ProjectPage>,
    global: &SettingsLayer,
    scope: &Scope,
) -> NotifyChoice {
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
        let global = global.notify().cloned().unwrap_or_default();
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

/// The machine `project`, one of `projects`, is on; this computer for one that is not there.
pub(in crate::app) fn machine_in<'a>(projects: &'a [Project], project: &ProjectId) -> &'a Machine {
    projects
        .iter()
        .find(|known| known.id == *project)
        .map_or(&Machine::Local, |known| known.root.machine())
}

/// The backends `settings` has for `project`, one of `projects`: those configured on its
/// machine, none while that is a host that is not connected.
pub(in crate::app) fn configured_for<'a>(
    projects: &[Project],
    settings: &'a Settings,
    project: &ProjectId,
) -> &'a [BackendInfo] {
    settings.backends(machine_in(projects, project))
}

/// The backends `project`'s rules are judged by: those [`configured_for`] it, where its machine
/// can tell them.
///
/// # Errors
///
/// Returns [`NotConnected`] while the project's machine is a host that is not connected.
pub(in crate::app) fn backends_known<'a>(
    projects: &[Project],
    settings: &'a Settings,
    project: &ProjectId,
) -> Result<&'a [BackendInfo], NotConnected> {
    settings
        .facts(machine_in(projects, project))
        .map(|facts| facts.backends.as_slice())
}

/// Why the file of `project`'s `page` does not apply, over the `known` backends, as
/// [`App::project_problem`] describes. While none are known, as the project's host is not
/// connected, nothing is said of the rules.
///
/// [`App::project_problem`]: crate::App::project_problem
pub(in crate::app) fn problem_in(
    projects: &[Project],
    known: Option<&[BackendInfo]>,
    project: &ProjectId,
    page: &ProjectPage,
) -> Option<ProjectProblem> {
    let problem = match &page.snapshot.as_ref()?.applied {
        Ok(settings) => return rules_problem(settings, known?),
        Err(problem) => problem,
    };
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
///
/// [`App::project_editable`]: crate::App::project_editable
pub(in crate::app) fn editable_in(
    projects: &[Project],
    known: Option<&[BackendInfo]>,
    project: &ProjectId,
    page: &ProjectPage,
    scope: &Scope,
    key: ProjectKey,
) -> bool {
    let allowed = *scope == Scope::Project || key.at_repository();
    if page.snapshot.is_none() || !allowed || !has_scope(projects, project, scope) {
        return false;
    }
    match problem_in(projects, known, project, page).map(|problem| problem.at) {
        None => true,
        Some(ProjectProblemAt::Setting { scope: at, key: of }) => {
            at == *scope && (of == key || (is_rules(of) && is_rules(key)))
        }
        Some(ProjectProblemAt::File) => false,
    }
}

/// Whether `key` is one of the two a [`ProjectEdit::Rules`] writes.
fn is_rules(key: ProjectKey) -> bool {
    matches!(key, ProjectKey::Backends | ProjectKey::Models)
}

/// Why `edit` cannot be made in the file of `project`'s `page`, over the `known` backends, or
/// `None` when it can: the file no longer lets it be made, or it changes the rules, which
/// nothing can judge while the project's host is not connected.
fn edit_refusal(
    projects: &[Project],
    known: &Result<&[BackendInfo], NotConnected>,
    project: &ProjectId,
    page: &ProjectPage,
    edit: &ProjectEdit,
) -> Option<String> {
    let backends = known.as_ref().ok().copied();
    let (scope, key) = match edit {
        ProjectEdit::Text { scope, field, .. } => (scope, ProjectKey::of(*field)),
        ProjectEdit::Notify { scope, .. } => (scope, ProjectKey::Notify),
        ProjectEdit::Rules { .. } => (&Scope::Project, ProjectKey::Backends),
    };
    if !editable_in(projects, backends, project, page, scope, key) {
        return Some(NOT_EDITABLE.to_owned());
    }
    let lost = known.as_ref().err().filter(|_| is_rules(key))?;
    Some(lost.to_string())
}

/// The page of `project` in the dialog in `slot`, while both show.
pub(super) fn shown_page<'a>(
    slot: &'a mut Option<SettingsDialog>,
    project: &ProjectId,
) -> Option<&'a mut ProjectPage> {
    shown(slot)
        .and_then(|dialog| dialog.projects.get_mut(project))
        .filter(|page| page.open)
}

/// What `layer` says for `field`.
pub(in crate::app) fn text_of(layer: Option<&LayerValues>, field: SettingField) -> Option<String> {
    layer
        .and_then(|layer| match field {
            SettingField::WorktreePath => layer.worktree_path.as_ref(),
            SettingField::LinkOpener => layer.link_opener.as_ref(),
            SettingField::FileOpener => layer.file_opener.as_ref(),
            SettingField::CommandCheckModel => layer.command_check_model.as_ref(),
        })
        .cloned()
}

/// The built-in default of `field`, as the dialog shows it.
pub(in crate::app) fn default_text(field: SettingField) -> String {
    match field {
        SettingField::WorktreePath => WorktreePattern::default().as_str().to_owned(),
        SettingField::LinkOpener => LinkOpener::default().to_string(),
        SettingField::FileOpener => FileOpener::default().to_string(),
        SettingField::CommandCheckModel => String::new(),
    }
}

/// The events `names` lists, in [`NotifyEvent::ALL`] order.
fn named(names: &[String]) -> Vec<NotifyEvent> {
    NotifyEvent::ALL
        .into_iter()
        .filter(|event| {
            names
                .iter()
                .any(|name| name.parse::<NotifyEvent>() == Ok(*event))
        })
        .collect()
}

/// The names of `events`, as `notify` lists them.
fn names_of(events: impl Iterator<Item = NotifyEvent>) -> Vec<String> {
    events.map(|event| event.name().to_owned()).collect()
}

mod events;
