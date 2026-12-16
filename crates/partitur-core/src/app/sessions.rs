//! The projects, the sessions of every project, the one selected and the ones deleted in this
//! process.
//!
//! The projects and the sessions are held in the order they were added, which is the order they
//! are saved and shown in; a removed session is taken out and the rest keep their order. A
//! project or a session is looked up by its id through an index, never by a scan. When the store
//! held one id twice, both entries are kept, so the list is saved as it was loaded. A lookup or
//! a change by that id through the index ([`Sessions::get`], [`Sessions::update`],
//! [`Sessions::archive`], [`Sessions::project`], [`Sessions::update_project`]) reaches the first
//! entry only and leaves the later copies as loaded. [`Sessions::all`], [`Sessions::of`],
//! [`Sessions::family`] and [`Sessions::projects`] still list every copy, and
//! [`Sessions::forget`] removes every copy of an id. No project or session leaves here to be
//! changed: a change goes through [`Sessions::update_project`] or [`Sessions::update`], the
//! latter naming the project of the changed session so the caller can save its list. The
//! repository does not save.
//!
//! The sessions deleted in this process, and the warm sessions discarded, stay known as
//! deleted, so whatever arrives for them late is refused.
//!
//! A session is unread when an agent message arrived for it while it was not the selected
//! session, and stays so until it is selected. Only the agent's answer counts; its thoughts,
//! tool calls, plans and notices, and what Partitur records itself, do not. The selected session
//! never becomes unread, whichever tab is up. Children and orchestrators follow the same rule,
//! and the flag is kept on the stored [`Session`], so it survives a restart.

use std::collections::{HashMap, HashSet};

use crate::archive::Archived;
use crate::ids::{ProjectId, SessionId};
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::session::Session;

#[cfg(test)]
mod tests;

/// The projects and the sessions of every project, each in the order they were added with an
/// index by id, the selected session and the sessions deleted in this process.
#[derive(Debug, Default)]
pub(super) struct Sessions {
    /// The projects, open and closed, in the order they were first opened.
    projects: Vec<Project>,
    /// The position of each project in `projects`, by id; the first of an id held twice.
    project_index: HashMap<ProjectId, usize>,
    /// Every session, open project or closed, in the order they were added. A closed
    /// project's sessions stay here, so events that arrive after closing it still apply.
    list: Vec<Session>,
    /// The position of each session in `list`, by id; the first of an id held twice.
    index: HashMap<SessionId, usize>,
    /// The sessions deleted, and warm sessions discarded, in this process.
    deleted: HashSet<SessionId>,
    /// The selected session.
    current: Option<SessionId>,
}

impl Sessions {
    /// The project `id`, `None` when there is none.
    pub(super) fn project(&self, id: &ProjectId) -> Option<&Project> {
        let position = *self.project_index.get(id)?;
        self.projects.get(position)
    }

    /// Every project, open and closed, in the order they were added.
    pub(super) fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// Appends the new `project`. A project whose id is held already is refused, which never
    /// happens while ids are unique, and fails a debug build.
    pub(super) fn add_project(&mut self, project: Project) {
        debug_assert!(
            !self.project_index.contains_key(&project.id),
            "project {} added twice",
            project.id
        );
        if self.project_index.contains_key(&project.id) {
            return;
        }
        self.project_index
            .insert(project.id.clone(), self.projects.len());
        self.projects.push(project);
    }

    /// Appends the stored `projects` in their order. An id held twice keeps both entries and the
    /// index finds the first.
    pub(super) fn load_projects(&mut self, projects: Vec<Project>) {
        for project in projects {
            self.project_index
                .entry(project.id.clone())
                .or_insert(self.projects.len());
            self.projects.push(project);
        }
    }

    /// Applies `change` to the project `id` in place, returning what `change` returned; `None`
    /// for an unknown `id`, which leaves `change` uncalled. The id of a project never changes,
    /// which fails a debug build.
    pub(super) fn update_project<R>(
        &mut self,
        id: &ProjectId,
        change: impl FnOnce(&mut Project) -> R,
    ) -> Option<R> {
        let position = *self.project_index.get(id)?;
        let project = self.projects.get_mut(position)?;
        let returned = change(project);
        debug_assert!(
            &project.id == id,
            "an update changed the id of project {id}"
        );
        Some(returned)
    }

    /// Holds `projects` instead of every project held, in their order.
    #[cfg(test)]
    pub(super) fn replace_projects(&mut self, projects: Vec<Project>) {
        self.projects = projects;
        self.project_index = first_positions(&self.projects, |project| &project.id);
    }

    /// The session `id`, `None` when there is none.
    pub(super) fn get(&self, id: &SessionId) -> Option<&Session> {
        let position = *self.index.get(id)?;
        self.list.get(position)
    }

    /// Every session, in the order they were added.
    pub(super) fn all(&self) -> &[Session] {
        &self.list
    }

    /// The sessions of `project`, in the order they were added.
    pub(super) fn of(&self, project: &ProjectId) -> impl Iterator<Item = &Session> {
        self.list
            .iter()
            .filter(move |session| &session.project == project)
    }

    /// The sessions whose parent is `parent`, in the order they were added; their own children
    /// are not among them.
    pub(super) fn children(&self, parent: &SessionId) -> impl Iterator<Item = &Session> {
        self.list
            .iter()
            .filter(move |child| child.role.parent() == Some(parent))
    }

    /// The parent of the session `session`; `None` for an unknown session and for one that has no
    /// parent, a plain session or an orchestrator.
    pub(super) fn parent_of(&self, session: &SessionId) -> Option<&SessionId> {
        self.get(session)?.role.parent()
    }

    /// `id` and every session below it, `id` first, then each child with its own family,
    /// children in list order. An unknown `id` is its own family alone.
    pub(super) fn family(&self, id: &SessionId) -> Vec<SessionId> {
        let mut family = vec![id.clone()];
        for child in self.children(id) {
            family.extend(self.family(&child.id));
        }
        family
    }

    /// Appends the new `session`. A session whose id is held already is refused, which never
    /// happens while ids are unique, and fails a debug build.
    pub(super) fn add(&mut self, session: Session) {
        debug_assert!(
            !self.index.contains_key(&session.id),
            "session {} added twice",
            session.id
        );
        if self.index.contains_key(&session.id) {
            return;
        }
        self.index.insert(session.id.clone(), self.list.len());
        self.list.push(session);
    }

    /// Appends the stored `sessions` in their order. An id held twice keeps both entries and the
    /// index finds the first.
    pub(super) fn load(&mut self, sessions: Vec<Session>) {
        for session in sessions {
            self.index
                .entry(session.id.clone())
                .or_insert(self.list.len());
            self.list.push(session);
        }
    }

    /// Applies `change` to the session `id` in place, returning its project with what
    /// `change` returned; `None` for an unknown `id`, which leaves `change` uncalled. The id
    /// and the project of a session never change, which fails a debug build.
    pub(super) fn update<R>(
        &mut self,
        id: &SessionId,
        change: impl FnOnce(&mut Session) -> R,
    ) -> Option<(ProjectId, R)> {
        let position = *self.index.get(id)?;
        let session = self.list.get_mut(position)?;
        let project = session.project.clone();
        let returned = change(session);
        debug_assert!(
            &session.id == id && session.project == project,
            "an update changed the id or the project of session {id}"
        );
        Some((project, returned))
    }

    /// Sets the archive mark of every session in `family` to `mark`.
    pub(super) fn archive(&mut self, family: &[SessionId], mark: Option<Archived>) {
        for member in family {
            self.update(member, |session| session.archived = mark);
        }
    }

    /// Removes the sessions of `family`, deselects the current session when it is one of them
    /// and remembers them as deleted.
    pub(super) fn forget(&mut self, family: &[SessionId]) {
        let member = |session: &SessionId| family.contains(session);
        self.list.retain(|session| !member(&session.id));
        self.reindex();
        if self.current.as_ref().is_some_and(member) {
            self.current = None;
        }
        self.deleted.extend(family.iter().cloned());
    }

    /// Remembers `id` as deleted without holding it, as a warm session that was discarded.
    pub(super) fn mark_deleted(&mut self, id: SessionId) {
        self.deleted.insert(id);
    }

    /// Whether `id` was deleted, or discarded, in this process.
    pub(super) fn is_deleted(&self, id: &SessionId) -> bool {
        self.deleted.contains(id)
    }

    /// The selected session, if any.
    pub(super) fn current(&self) -> Option<&SessionId> {
        self.current.as_ref()
    }

    /// Selects `session`, or nothing.
    pub(super) fn select(&mut self, session: Option<SessionId>) {
        self.current = session;
    }

    /// Marks `session` unread when `record` is an agent message and the session is not the
    /// selected one; returns whether its flag changed.
    pub(super) fn agent_recorded(
        &mut self,
        session: &SessionId,
        record: &TranscriptRecord,
    ) -> bool {
        if !matches!(record, TranscriptRecord::AgentText(_)) || self.current() == Some(session) {
            return false;
        }
        self.set_unread(session, true)
    }

    /// Counts `session` read; returns whether its flag changed.
    pub(super) fn read(&mut self, session: &SessionId) -> bool {
        self.set_unread(session, false)
    }

    /// Sets the unread flag of `session` to `unread`; returns whether it changed.
    fn set_unread(&mut self, session: &SessionId, unread: bool) -> bool {
        self.update(session, |stored| {
            std::mem::replace(&mut stored.unread, unread) != unread
        })
        .is_some_and(|(_, changed)| changed)
    }

    /// Holds `sessions` instead of every session held, in their order.
    #[cfg(test)]
    pub(super) fn replace(&mut self, sessions: Vec<Session>) {
        self.list = sessions;
        self.reindex();
    }

    /// Builds the index of the sessions anew from the list.
    fn reindex(&mut self) {
        self.index = first_positions(&self.list, |session| &session.id);
    }
}

/// The position of each entry of `list` by its id, the first of an id held twice.
fn first_positions<T, Id>(list: &[T], id: impl Fn(&T) -> &Id) -> HashMap<Id, usize>
where
    Id: Clone + Eq + std::hash::Hash,
{
    let mut positions = HashMap::new();
    for (position, entry) in list.iter().enumerate() {
        positions.entry(id(entry).clone()).or_insert(position);
    }
    positions
}
