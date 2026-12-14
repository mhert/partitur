//! Routes the undo and the delete sheet of [`Workspaces`]: builds the undo of what a create or
//! an approval made and queues it at the git port, telling the queue which repositories it
//! keeps busy, and maps a refused or failed undo to the error that names its repositories. For
//! the delete sheet it gathers the family and the sessions outside it, builds the lines, queues
//! the reading the component hands out at the git port and the resolution of the worktrees at
//! the files port, hands a reading the port refused back, and passes the answers of both ports
//! on. It shows the sheet with the repositories that are busy.
//!
//! [`Workspaces`]: crate::app::workspaces::Workspaces

use crate::GitEvent;
use crate::app::git_queue::GitQueue;
use crate::app::workspace::{Planned, Undo};
use crate::app::workspaces::sheet::line;
use crate::app::{App, AppError};
use crate::files::{FilesAnswer, FilesError, FilesRequestId};
use crate::git::Head;
use crate::ids::SessionId;
use crate::project::Repository;
use crate::session::{Session, Workspace};
use crate::view_model::CleanupView;

impl App {
    /// The cleanup lines of the latest [`delete_summary`](Self::delete_summary) for
    /// `session`, as far as git has answered; empty when it has no line or none was asked.
    pub fn cleanup(&self, session: &SessionId) -> Vec<CleanupView> {
        let busy = |path: &std::path::Path| self.git_queue.is_busy(path);
        self.workspaces.view(session, &busy)
    }

    /// Makes the delete sheet of the top-level `session` and queues the reading of its
    /// lines, as [`delete_summary`](Self::delete_summary) describes.
    pub(in crate::app) fn read_cleanup(&mut self, session: &SessionId) {
        let family = self.family(session);
        let mut lines = Vec::new();
        for member in &family {
            if let Ok(member) = self.session(member)
                && let Ok(project) = self.project(&member.project)
            {
                let outsiders: Vec<&Session> = self
                    .sessions
                    .iter()
                    .filter(|other| other.project == member.project && !family.contains(&other.id))
                    .collect();
                lines.extend(line(project, member, &outsiders));
            }
        }
        let Some(ask) = self.workspaces.open(session, lines, &mut self.ids) else {
            return;
        };
        if self.git.query(ask.request, ask.queries.clone()).is_err() {
            self.workspaces.open_refused(&ask);
            self.ids.forget_git(ask.request);
            return;
        }
        self.git_queue.started(ask.request, Vec::new());
        if let Some(files) = self.workspaces.open_accepted(&ask, &mut self.ids) {
            self.files.query(files.request, files.queries);
        }
    }

    /// Hands the worktrees the files port resolved for `request` to the delete sheet waiting
    /// for them.
    pub(in crate::app) fn cleanup_resolved(
        &mut self,
        request: FilesRequestId,
        answers: Vec<Result<FilesAnswer, FilesError>>,
    ) {
        self.workspaces.resolved(request, answers);
    }

    /// Hands git's answer to the reading of a delete sheet to the sheet waiting for it.
    pub(in crate::app) fn apply_cleanup_check(&mut self, event: GitEvent) {
        if let GitEvent::Answered { request, answers } = event {
            self.workspaces.read(request, answers);
        }
    }

    /// Takes the outcome of an undo; an undo nothing waits for, or one that ran, changes
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`], naming the repository of the failed step, when it failed.
    pub(in crate::app) fn apply_undo(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Ran {
            request,
            done,
            result,
        } = event
        else {
            return Ok(());
        };
        match (self.workspaces.undone(request, done), result) {
            (Some(repository), Err(error)) => Err(AppError::Undo { repository, error }),
            _ => Ok(()),
        }
    }

    /// Queues the undo of `workspace`, which a create made in `repository` while its main
    /// checkout had `before` checked out; the repository stays busy until it has run. A
    /// workspace that made nothing queues nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when the git port cannot queue it.
    pub(in crate::app) fn undo(
        &mut self,
        repository: &Repository,
        workspace: &Workspace,
        before: &Head,
    ) -> Result<(), AppError> {
        self.queue_undo(Undo::of(repository, workspace, before))
    }

    /// Queues the undo of what the git work of `made` made, the last first, as one request.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when the git port cannot queue it.
    pub(in crate::app) fn undo_split(&mut self, made: &[Planned]) -> Result<(), AppError> {
        self.queue_undo(Undo::of_all(made))
    }

    /// Queues `undo`, whose repositories stay busy until it has run; an empty one queues
    /// nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`], naming every repository the steps restore, when the git
    /// port cannot queue it.
    fn queue_undo(&mut self, undo: Undo) -> Result<(), AppError> {
        if undo.is_empty() {
            return Ok(());
        }
        let named = undo.named();
        let run = self.workspaces.undo(undo, &mut self.ids);
        let repositories = GitQueue::changed_by(&run.steps);
        match self.git.run(run.request, run.steps.clone()) {
            Ok(()) => {
                self.git_queue.started(run.request, repositories);
                Ok(())
            }
            Err(error) => {
                self.workspaces.undo_refused(&run);
                self.ids.forget_git(run.request);
                Err(AppError::Undo {
                    repository: named,
                    error,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests;
