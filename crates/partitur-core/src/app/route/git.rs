//! Routes what comes back from the git port and the holds of the queue. An event first frees
//! the repositories its request kept busy in [`GitQueue`], then goes to the component that owns
//! its request, as [`Ids`] recorded it: each component's router takes it from there. A hold
//! keeps repositories busy in the queue with no request at the port, until it is released.
//!
//! [`Ids`]: crate::app::ids::Ids
//! [`GitQueue`]: crate::app::git_queue::GitQueue

use std::path::PathBuf;

use crate::app::ids::GitOwner;
use crate::app::{App, AppError};
use crate::git::GitEvent;
use crate::ids::GitRequestId;

impl App {
    /// Applies a git outcome to the surface that asked for it. The answer to the reading of
    /// the session being prepared fills its branch box. The fresh reading Create asks for,
    /// and then the outcome of its git work, carry the create on, as
    /// [`create_from_draft`](Self::create_from_draft) describes. A create whose sheet
    /// was cancelled is undone once it succeeded; a failed one made nothing. An answer nothing
    /// waits for any more is ignored. Afterwards the branch box of the session being prepared
    /// is checked again, since the repositories busy may have changed. The reading of a
    /// delete sheet fills its cleanup lines, and the fresh reading of a deleted session's
    /// repository runs the removal checked there, as [`delete`](Self::delete) describes.
    /// The reading of the Env tab's Git card shows on the card while it is the latest of its
    /// session. A split card's failed reading of a repository the request no longer keeps busy
    /// is forgotten, so the card's next check reads it again.
    ///
    /// # Errors
    ///
    /// Returns what went wrong after the asking surface is gone or cannot show it:
    /// [`AppError::Undo`] when an undo cannot be queued or fails, the
    /// [`AppError::Backend`] or [`AppError::Store`] errors of starting a created session,
    /// [`AppError::Cleanup`] when a removal cannot be queued or fails, and
    /// [`AppError::CleanupKept`] when a checked worktree or branch was kept.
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
    pub(in crate::app) fn git_hold(&mut self, repositories: Vec<PathBuf>) -> GitRequestId {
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
