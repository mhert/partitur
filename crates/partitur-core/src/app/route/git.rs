//! Routes what comes back from the git port and the holds of the queue. An event first frees
//! the repositories its request kept busy in [`GitQueue`], then goes to the component that owns
//! its request, as [`Ids`] recorded it: each component's router takes it from there. A hold
//! keeps repositories busy in the queue with no request at the port, until it is released.
//!
//! [`Ids`]: crate::app::ids::Ids
//! [`GitQueue`]: crate::app::git_queue::GitQueue

use crate::app::ids::GitOwner;
use crate::app::{App, AppError};
use crate::git::GitEvent;
use crate::ids::GitRequestId;
use crate::machine_path::MachinePath;

impl App {
    /// Applies a git outcome to the component that asked for it, as the app recorded it; an
    /// outcome nothing waits for any more, and one of a hold or an unknown request, is
    /// ignored. An answer to:
    ///
    /// - the workspace reports fills them in and performs what they come to;
    /// - the start commit reading records the commit read for the session;
    /// - a `request_review` call opens the review, or asks the next reading, and answers the
    ///   call;
    /// - the Review tab's load shows the history, and a root-commit retry is queued when the
    ///   load needs one;
    /// - the reading of the session being prepared fills its branch box;
    /// - the fresh reading a Create asks for carries the create on, as
    ///   [`create_from_draft`](Self::create_from_draft) describes, and the outcome of its git
    ///   work launches the session, or undoes what git made for a create whose sheet was
    ///   cancelled; a failed run made nothing;
    /// - a split card's reading of a repository fills the card, and a failed reading of a
    ///   repository the request no longer keeps busy is forgotten, so the next check reads it
    ///   again;
    /// - the fresh reading of an approval plans its git work again and queues it, and the
    ///   outcome of that work starts the children or undoes what it made;
    /// - an undo changes nothing once it ran, and fails naming the repository of the step
    ///   that failed;
    /// - the reading of a delete sheet fills its cleanup lines;
    /// - the fresh reading of a deleted session's repository runs the removal checked there,
    ///   as [`delete`](Self::delete) describes, and the outcome of the removal fails naming
    ///   the repository when it failed;
    /// - the reading of the Env tab's Git card shows on the card while it is the latest of
    ///   its session, and what it found is saved for the session.
    ///
    /// Afterwards the branch box of the session being prepared is checked again, since the
    /// repositories busy may have changed.
    ///
    /// # Errors
    ///
    /// Returns what went wrong after the asking surface is gone or cannot show it:
    ///
    /// - [`AppError::Git`] when the reading of a start commit failed, when the git port cannot
    ///   queue a reading a review request goes on with, and when the session a finished Create
    ///   launches cannot queue the reading of its start commit; the children of an approval
    ///   ignore that last refusal;
    /// - [`AppError::Undo`] when an undo cannot be queued, or fails;
    /// - [`AppError::Cleanup`] when a removal cannot be queued or fails, and
    ///   [`AppError::CleanupKept`] when a checked worktree or branch was kept;
    /// - [`AppError::Backend`] when the backend cannot queue a command of a session started
    ///   (a created session, a child of an approved split, the wake of its orchestrator);
    /// - [`AppError::UnknownSession`] when a session an arm records on or starts is gone, which
    ///   a start commit, a review, a launch and the children of a split can meet;
    /// - [`AppError::UnknownProject`] and [`AppError::UnknownRepository`] when a child of an
    ///   approved split cannot find its project or repository;
    /// - [`AppError::Store`] when the history of the orchestrator of an approved split, or of
    ///   a child, could not be read at start and so a turn cannot be started.
    pub fn apply_git_event(&mut self, event: GitEvent) -> Result<(), AppError> {
        let request = event.request();
        if let Some(freed) = self.git_queue.finished(request) {
            self.splits.forget_failed_reads(&freed);
        }
        let applied = match self.ids.git_owner(request) {
            Some(GitOwner::EnvCheck) => {
                self.apply_env_check(event);
                Ok(())
            }
            Some(GitOwner::Reports) => {
                if let GitEvent::Answered { request, answers } = event
                    && let Some(effect) = self.workspace_reports.answered(request, answers)
                {
                    self.perform_reports(effect);
                }
                Ok(())
            }
            Some(GitOwner::StartCommit) => self.apply_start_commit(event),
            Some(GitOwner::ReviewRequest) => self.apply_review_request(event),
            Some(GitOwner::ReviewLoad) => {
                self.apply_review_load(event);
                Ok(())
            }
            Some(GitOwner::DraftInspect) => {
                if let GitEvent::Answered { request, answers } = event {
                    self.draft.inspected(request, answers);
                }
                Ok(())
            }
            Some(GitOwner::DraftCheck) => {
                self.apply_draft_check(event);
                Ok(())
            }
            Some(GitOwner::DraftCreate) => self.apply_draft_create(event),
            Some(GitOwner::SplitInspect) => {
                self.split_inspected(event);
                Ok(())
            }
            Some(GitOwner::ApprovalCheck) => {
                self.apply_approval_check(event);
                Ok(())
            }
            Some(GitOwner::Approve) => self.apply_approval_run(event),
            Some(GitOwner::Undo) => self.apply_undo(event),
            Some(GitOwner::CleanupCheck) => {
                self.apply_cleanup_check(event);
                Ok(())
            }
            Some(GitOwner::RemoveCheck) => self.apply_removal_check(event),
            Some(GitOwner::Remove) => self.apply_removal(event),
            Some(GitOwner::Hold) | None => Ok(()),
        };
        self.refresh_draft();
        applied
    }

    /// Keeps `repositories` busy, as the request it returns, until it is
    /// [released](Self::release); nothing is queued at the git port.
    pub(in crate::app) fn git_hold(&mut self, repositories: Vec<MachinePath>) -> GitRequestId {
        self.git_queue.hold(repositories, &mut self.ids)
    }

    /// Frees the repositories `hold` kept busy.
    pub(in crate::app) fn release(&mut self, hold: GitRequestId) {
        self.ids.forget_git(hold);
        if let Some(freed) = self.git_queue.finished(hold) {
            self.splits.forget_failed_reads(&freed);
        }
    }
}

#[cfg(test)]
mod tests;
