//! Routes the undo and the delete sheet of [`Workspaces`]: builds the undo of what a create or
//! an approval made and queues it at the git port, telling the queue which repositories it
//! keeps busy, and maps a refused or failed undo to the error that names its repositories. For
//! the delete sheet it gathers the family and the sessions outside it, builds the lines, queues
//! the reading the component hands out at the git port and the resolution of the worktrees at
//! the files port, hands a reading the port refused back, and passes the answers of both ports
//! on. It shows the sheet with the repositories that are busy. For the removal after a delete
//! it hands in who works in or on what now and which repositories are busy, queues each fresh
//! reading holding its repository and each removal with the repositories it changes, hands
//! what the port refused back, and makes the errors that report what was kept or failed.
//!
//! [`Workspaces`]: crate::app::workspaces::Workspaces

use crate::GitEvent;
use crate::app::git_queue::GitQueue;
use crate::app::workspace::{Planned, Undo};
use crate::app::workspaces::sheet::line;
use crate::app::workspaces::{Confirmed, RemovalRead, Removals, Users};
use crate::app::{App, AppError};
use crate::files::{FilesAnswer, FilesError, FilesRequestId};
use crate::git::Head;
use crate::ids::{ProjectId, SessionId};
use crate::project::{Project, Repository};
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
                    .all()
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

    /// Queues the fresh reading of every repository where `confirmed` removes something in
    /// `project`, for the removal that follows; returns why something checked was kept, in line
    /// order, then the errors of queueing the readings.
    pub(in crate::app) fn remove_checked(
        &mut self,
        project: &ProjectId,
        confirmed: Confirmed,
    ) -> Vec<AppError> {
        let busy = |path: &std::path::Path| self.git_queue.is_busy(path);
        let users = users(self.sessions.all(), self.sessions.projects(), Some(project));
        let Removals { kept, asks } =
            self.workspaces
                .remove(project, confirmed, &users, &busy, &mut self.ids);
        let mut failures: Vec<AppError> = kept
            .into_iter()
            .map(|kept| AppError::CleanupKept {
                repository: kept.repository,
                reason: kept.reason,
            })
            .collect();
        for asked in asks {
            match self.git.query(asked.ask.request, asked.ask.queries.clone()) {
                Ok(()) => self.git_queue.started(asked.ask.request, asked.held),
                Err(error) => {
                    self.workspaces.removal_refused(&asked.ask);
                    self.ids.forget_git(asked.ask.request);
                    failures.push(AppError::Cleanup {
                        repository: asked.repository,
                        error,
                    });
                }
            }
        }
        failures
    }

    /// Hands git's fresh reading for a removal to the removal waiting for it, with who works
    /// in or on what now, and queues the removal of what still is what the sheet showed. An
    /// event of another kind forgets the removal.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Cleanup`] when the git port cannot queue the removal and nothing
    /// was kept, and [`AppError::CleanupKept`] when something checked was kept, its reasons
    /// ending in the port's error when the removal of the rest could not be queued either.
    pub(in crate::app) fn apply_removal_check(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Answered { request, answers } = event else {
            self.workspaces.drop_request(event.request());
            return Ok(());
        };
        let project = self.workspaces.cleaned_by(request).cloned();
        let users = users(
            self.sessions.all(),
            self.sessions.projects(),
            project.as_ref(),
        );
        let Some(read) = self
            .workspaces
            .removal_read(request, answers, &users, &mut self.ids)
        else {
            return Ok(());
        };
        let RemovalRead {
            repository,
            mut kept,
            run,
        } = read;
        if let Some(run) = run {
            let repositories = GitQueue::changed_by(&run.steps);
            match self.git.run(run.request, run.steps.clone()) {
                Ok(()) => self.git_queue.started(run.request, repositories),
                Err(error) => {
                    self.workspaces.run_refused(&run);
                    self.ids.forget_git(run.request);
                    if kept.is_empty() {
                        return Err(AppError::Cleanup { repository, error });
                    }
                    kept.push(format!("nothing else was removed: {error}"));
                }
            }
        }
        if kept.is_empty() {
            Ok(())
        } else {
            Err(AppError::CleanupKept {
                repository,
                reason: kept.join("; "),
            })
        }
    }

    /// Takes the outcome of a removal; one nothing waits for, or one that ran, changes
    /// nothing, and an event of another kind forgets it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Cleanup`], naming the repository, when the removal failed.
    pub(in crate::app) fn apply_removal(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Ran {
            request, result, ..
        } = event
        else {
            self.workspaces.drop_request(event.request());
            return Ok(());
        };
        match (self.workspaces.removed(request), result) {
            (Some(repository), Err(error)) => Err(AppError::Cleanup { repository, error }),
            _ => Ok(()),
        }
    }

    /// Takes the outcome of an undo; an undo nothing waits for, or one that ran, changes
    /// nothing, and an event of another kind forgets it.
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
            self.workspaces.drop_request(event.request());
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

/// The sessions there are, as those who may work in or on what a removal in `project`
/// removes, with the project while it is known.
fn users<'a>(
    sessions: &'a [Session],
    projects: &'a [Project],
    project: Option<&ProjectId>,
) -> Users<'a> {
    Users {
        sessions,
        project: project.and_then(|id| projects.iter().find(|known| known.id == *id)),
    }
}

#[cfg(test)]
mod tests;
