//! The sessions of every project, the one selected and the ones deleted in this process.
//!
//! The sessions are held in the order they were added, which is the order they are saved and
//! shown in; a removed session is taken out and the rest keep their order. A session is looked
//! up by its id through an index, never by a scan. No session leaves here to be changed: a
//! change goes through [`Sessions::update`], which names the project of the changed session so
//! the caller can save its list. The repository does not save.
//!
//! The sessions deleted in this process, and the warm sessions discarded, stay known as
//! deleted, so whatever arrives for them late is refused.

use std::collections::{HashMap, HashSet};

use crate::archive::Archived;
use crate::ids::{ProjectId, SessionId};
use crate::session::Session;

#[cfg(test)]
mod tests;

/// The sessions of every project, in the order they were added, with an index by id, the
/// selected session and the sessions deleted in this process.
#[derive(Debug, Default)]
pub(super) struct Sessions {
    /// Every session, open project or closed, in the order they were added. A closed
    /// project's sessions stay here, so events that arrive after closing it still apply.
    list: Vec<Session>,
    /// The position of each session in `list`, by id.
    index: HashMap<SessionId, usize>,
    /// The sessions deleted, and warm sessions discarded, in this process.
    deleted: HashSet<SessionId>,
    /// The selected session.
    current: Option<SessionId>,
}

impl Sessions {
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

    /// `id` and every session below it, `id` first, then each child with its own family,
    /// children in list order. An unknown `id` is its own family alone.
    pub(super) fn family(&self, id: &SessionId) -> Vec<SessionId> {
        let mut family = vec![id.clone()];
        for child in &self.list {
            if child.role.parent() == Some(id) {
                family.extend(self.family(&child.id));
            }
        }
        family
    }

    /// Appends `session`. A session whose id is held already is refused, which never happens
    /// while ids are unique, and fails a debug build.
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

    /// Appends `sessions` in their order, as [`add`](Self::add) does each of them.
    pub(super) fn load(&mut self, sessions: Vec<Session>) {
        for session in sessions {
            self.add(session);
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

    /// Holds `sessions` instead of every session held, in their order.
    #[cfg(test)]
    pub(super) fn replace(&mut self, sessions: Vec<Session>) {
        self.list = sessions;
        self.reindex();
    }

    /// Builds the index anew from the list.
    fn reindex(&mut self) {
        self.index = self
            .list
            .iter()
            .enumerate()
            .map(|(position, session)| (session.id.clone(), position))
            .collect();
    }
}
