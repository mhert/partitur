//! The projects, the sessions of every project, the one selected and the ones deleted in this
//! process.
//!
//! The projects and the sessions are held in the order they were added, which is the order they are
//! saved and shown in; a removed session is taken out and the rest keep their order. A project or a
//! session is looked up by its id through an index, never by a scan. When the store held one id
//! twice, both entries are kept, so the list is saved as it was loaded. A lookup or a change by
//! that id through the index ([`Sessions::get`], [`Sessions::update`], [`Sessions::archive`],
//! [`Sessions::project`], [`Sessions::update_project`], [`Sessions::open_project`],
//! [`Sessions::machine_of`], [`Sessions::machine_of_session`], [`Sessions::reopen`],
//! [`Sessions::deselect_in`], [`Sessions::heal_marks`], [`Sessions::recorded`],
//! [`Sessions::parent_of`] and [`Sessions::parent_title`]) reaches the first entry only and leaves
//! the later copies as loaded. [`Sessions::all`], [`Sessions::all_without`], [`Sessions::of`],
//! [`Sessions::of_without`], [`Sessions::live`], [`Sessions::children`], [`Sessions::family`],
//! [`Sessions::pending_settings`] and [`Sessions::projects`] still list every copy, and
//! [`Sessions::forget`] removes every copy of an id. [`Sessions::shows_any`] and
//! [`Sessions::is_current`] look up no entry, only the selected id. No project or session leaves
//! here to be changed: a change goes through [`Sessions::update_project`] or [`Sessions::update`],
//! the latter naming the project of the changed session so the caller can save its list. The
//! repository does not save.
//!
//! The sessions deleted in this process, and the warm sessions discarded, stay known as
//! deleted, so whatever arrives for them late is refused.
//!
//! A session is unread when an agent message arrived for it while it was not the selected
//! session, or its agent showed something then, and stays so until it is selected. Its
//! thoughts, other tool calls, plans and notices, and what Partitur records itself, do not
//! count. The selected session never becomes unread, whichever tab is up. Children and
//! orchestrators follow the same rule, and the flag is kept on the stored [`Session`], so it
//! survives a restart. What the agent showed then also waits to be shown: its marks are kept on
//! the session ([`Sessions::shown_unseen`]) until the app shows the newest
//! ([`Sessions::shown_at_last`]) or the agent shows something while the session is selected
//! ([`Sessions::nothing_waits`]).
//!
//! Two functions change one session's record, inside [`Sessions::update`], and answer whether
//! it changed, so the caller saves only then: [`resolve_into`], the folder git resolved the
//! session's folder to, and [`remember_into`], the first branch it saw.

use std::collections::{HashMap, HashSet};

use crate::archive::Archived;
use crate::child_settings::ChildSettings;
use crate::drawing::ShownMark;
use crate::files::ProjectListing;
use crate::history_marks::HistoryMarks;
use crate::ids::{ProjectId, SessionId};
use crate::machine_path::{Machine, MachinePath};
use crate::project::{Project, rescan};
use crate::record::TranscriptRecord;
use crate::session::{Session, Workspace};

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

    /// The project `id` when it is open, `None` when there is none or it is closed.
    pub(super) fn open_project(&self, id: &ProjectId) -> Option<&Project> {
        self.project(id).filter(|open| !open.closed)
    }

    /// The machine the project `id` is on, which runs its agents: the one of its root, closed or
    /// not. This computer for an unknown project, which the caller reports as such.
    pub(super) fn machine_of(&self, id: &ProjectId) -> &Machine {
        self.project(id)
            .map_or(&Machine::Local, |project| project.root.machine())
    }

    /// The machine the session `id` runs on, that of its project; this computer for an unknown
    /// session, which the caller reports as such.
    pub(super) fn machine_of_session(&self, id: &SessionId) -> &Machine {
        self.get(id)
            .map_or(&Machine::Local, |session| self.machine_of(&session.project))
    }

    /// Rescans the project `id` with `listing` and opens it again; returns whether it is known.
    pub(super) fn reopen(&mut self, id: &ProjectId, listing: &ProjectListing) -> bool {
        self.update_project(id, |found| {
            rescan(found, listing);
            found.closed = false;
        })
        .is_some()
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

    /// Whether the session `id` is live: it exists and is not archived.
    pub(super) fn is_live(&self, id: &SessionId) -> bool {
        self.get(id)
            .is_some_and(|session| session.archived.is_none())
    }

    /// The ids of the orchestrators, archived or not, of every project, in the order they were
    /// added.
    pub(super) fn orchestrators(&self) -> impl Iterator<Item = &SessionId> {
        self.list
            .iter()
            .filter(|session| session.role.is_orchestrator())
            .map(|session| &session.id)
    }

    /// The project of the session `id` when that project exists and is open; `None` for an
    /// unknown session and for one whose project is gone or closed.
    pub(super) fn open_project_of(&self, id: &SessionId) -> Option<&ProjectId> {
        let project = &self.get(id)?.project;
        self.open_project(project).map(|_| project)
    }

    /// The sessions of `project`, in the order they were added.
    pub(super) fn of(&self, project: &ProjectId) -> impl Iterator<Item = &Session> {
        self.list
            .iter()
            .filter(move |session| &session.project == project)
    }

    /// The sessions of `project` but those in `left_out`, in the order they were added.
    pub(super) fn of_without(&self, project: &ProjectId, left_out: &[SessionId]) -> Vec<Session> {
        self.of(project)
            .filter(|kept| !left_out.contains(&kept.id))
            .cloned()
            .collect()
    }

    /// The sessions of every project, open or closed and archived ones included, but those in
    /// `left_out`, in the order they were added.
    pub(super) fn all_without(&self, left_out: &[SessionId]) -> Vec<Session> {
        self.list
            .iter()
            .filter(|kept| !left_out.contains(&kept.id))
            .cloned()
            .collect()
    }

    /// The ids of the sessions that are not archived, of every project, in the order they were
    /// added.
    pub(super) fn live(&self) -> impl Iterator<Item = &SessionId> {
        self.list
            .iter()
            .filter(|session| session.archived.is_none())
            .map(|session| &session.id)
    }

    /// The sessions whose parent is `parent`, in the order they were added; their own children
    /// are not among them.
    pub(super) fn children(&self, parent: &SessionId) -> impl Iterator<Item = &Session> {
        self.list
            .iter()
            .filter(move |child| child.role.parent() == Some(parent))
    }

    /// The worktrees of the sessions whose parent is `parent`, in the order they were added; a
    /// child that works in no worktree of its own has none.
    pub(super) fn child_worktrees(&self, parent: &SessionId) -> Vec<&MachinePath> {
        self.children(parent)
            .filter_map(|child| child.workspace.worktree())
            .collect()
    }

    /// The parent of the session `session`; `None` for an unknown session and for one that has no
    /// parent, a plain session or an orchestrator.
    pub(super) fn parent_of(&self, session: &SessionId) -> Option<&SessionId> {
        self.get(session)?.role.parent()
    }

    /// The title of `session`'s parent; `None` for a session without a parent and for one whose
    /// parent is not held.
    pub(super) fn parent_title(&self, session: &Session) -> Option<&str> {
        let parent = session.role.parent()?;
        self.get(parent).map(|parent| parent.title.as_str())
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

    /// Each session that waits with settings to apply, with those settings, in the order of the
    /// session list.
    pub(super) fn pending_settings(&self) -> Vec<(SessionId, ChildSettings)> {
        self.list
            .iter()
            .filter_map(|session| {
                session
                    .pending_settings
                    .clone()
                    .map(|settings| (session.id.clone(), settings))
            })
            .collect()
    }

    /// The selected session, if any.
    pub(super) fn current(&self) -> Option<&SessionId> {
        self.current.as_ref()
    }

    /// Whether `id` is the selected session.
    pub(super) fn is_current(&self, id: &SessionId) -> bool {
        self.current() == Some(id)
    }

    /// Whether the selected session is one of `family`.
    pub(super) fn shows_any(&self, family: &[SessionId]) -> bool {
        self.current().is_some_and(|shown| family.contains(shown))
    }

    /// Selects `session`, or nothing.
    pub(super) fn select(&mut self, session: Option<SessionId>) {
        self.current = session;
    }

    /// Deselects the current session when it is a session of `project`. A current session that
    /// is unknown changes nothing, and its id is the error.
    pub(super) fn deselect_in(&mut self, project: &ProjectId) -> Result<(), SessionId> {
        let Some(current) = &self.current else {
            return Ok(());
        };
        let Some(selected) = self.get(current) else {
            return Err(current.clone());
        };
        if &selected.project == project {
            self.current = None;
        }
        Ok(())
    }

    /// Sets the [history marks](HistoryMarks) of the session `id` to `marks`; returns whether
    /// they differed, `false` for an unknown `id`.
    pub(super) fn heal_marks(&mut self, id: &SessionId, marks: HistoryMarks) -> bool {
        let marks = Some(marks);
        self.update(id, |session| {
            let stale = session.history != marks;
            if stale {
                session.history = marks;
            }
            stale
        })
        .is_some_and(|(_, stale)| stale)
    }

    /// Applies `record`, a record of the history of `session`, to the session's
    /// [history marks](HistoryMarks) when it has any, then to its unread flag as
    /// [`agent_recorded`](Self::agent_recorded) does; returns whether either changed.
    pub(super) fn recorded(&mut self, session: &SessionId, record: &TranscriptRecord) -> bool {
        let marked = self
            .update(session, |marked| {
                marked
                    .history
                    .as_mut()
                    .is_some_and(|marks| marks.apply(record))
            })
            .is_some_and(|(_, marked)| marked);
        let unread = self.agent_recorded(session, record);
        marked | unread
    }

    /// Marks `session` unread when `record` is an agent message and the session is not the
    /// selected one; returns whether its flag changed.
    fn agent_recorded(&mut self, session: &SessionId, record: &TranscriptRecord) -> bool {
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

    /// Notes that `session` showed what `mark` names and the user did not see it: the session is
    /// unread, and this waits as the newest, whether or not it waited before. Returns the
    /// project whose session list has to be saved, `None` when all was so already or for an
    /// unknown session.
    pub(super) fn shown_unseen(
        &mut self,
        session: &SessionId,
        mark: ShownMark,
    ) -> Option<ProjectId> {
        self.update(session, |stored| {
            let known = stored.unread && stored.shown_waiting.last() == Some(&mark);
            stored.unread = true;
            stored.shown_waiting.retain(|waiting| *waiting != mark);
            stored.shown_waiting.push(mark);
            !known
        })
        .and_then(|(project, changed)| changed.then_some(project))
    }

    /// Notes that the user now sees what `mark` names, which `session` showed: neither it nor
    /// anything older waits any longer. Returns the project whose session list has to be saved,
    /// `None` when it did not wait or for an unknown session.
    pub(super) fn shown_at_last(
        &mut self,
        session: &SessionId,
        mark: &ShownMark,
    ) -> Option<ProjectId> {
        self.update(session, |stored| {
            let waiting = &mut stored.shown_waiting;
            let seen = waiting.iter().position(|one| one == mark);
            seen.map(|at| waiting.drain(..=at).count()).is_some()
        })
        .and_then(|(project, waited)| waited.then_some(project))
    }

    /// Notes that nothing `session` showed waits any longer. Returns the project whose session
    /// list has to be saved, `None` when nothing waited or for an unknown session.
    pub(super) fn nothing_waits(&mut self, session: &SessionId) -> Option<ProjectId> {
        self.update(session, |stored| {
            !std::mem::take(&mut stored.shown_waiting).is_empty()
        })
        .and_then(|(project, waited)| waited.then_some(project))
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

/// Records `top` as the folder `session` resolves to, unless it is the session's own folder,
/// which leaves none recorded; returns whether that changed what was recorded.
pub(super) fn resolve_into(session: &mut Session, top: MachinePath) -> bool {
    let resolved = (top != session.cwd).then_some(top);
    let changed = session.resolved_cwd != resolved;
    session.resolved_cwd = resolved;
    changed
}

/// Records `name` as the first branch `session` saw, when it works in the repository as it was
/// checked out and has none yet; returns whether it was recorded.
pub(super) fn remember_into(session: &mut Session, name: String) -> bool {
    let unseen = session.workspace == Workspace::CheckedOut && session.seen_branch.is_none();
    if unseen {
        session.seen_branch = Some(name);
    }
    unseen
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
