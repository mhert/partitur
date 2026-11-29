//! The part of code review the app runs for a session: recording the commit it starts from.
//!
//! A session whose [`ReviewMode`](crate::ReviewMode) is not `None`, and that is not an
//! orchestrator, has the commit of its folder read through the git port once it launches
//! (a new session, or a child the user approved). The answer is recorded as the session's
//! `StartCommit` and sets its review state, which counts its reviews from there. An
//! orchestrator never records one: its mode is only the default of its children. A failed
//! reading is reported and leaves the session without a review state.

use super::git_work::Work;
use super::{App, AppError};
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::SessionId;
use crate::record::TranscriptRecord;
use crate::review::ReviewState;

impl App {
    /// Queues the reading of the commit `session` works from, when its review is on and it
    /// is no orchestrator; does nothing otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist and
    /// [`AppError::Git`] when the git port cannot queue the request.
    pub(super) fn queue_start_commit(&mut self, session: &SessionId) -> Result<(), AppError> {
        let found = self.session(session)?;
        if found.review.is_none() || found.role.is_orchestrator() {
            return Ok(());
        }
        let work = Work::StartCommit {
            session: session.clone(),
        };
        let queries = vec![GitQuery::Head(found.cwd.clone())];
        self.git_work.query(&*self.git, work, queries)?;
        Ok(())
    }

    /// Takes the `answer` to the reading of the commit `session` started from: records it as
    /// the session's start commit and starts its review state there. A session deleted
    /// meanwhile, and any answer that is not a commit, change nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Git`] when the reading failed; the session keeps no review state
    /// then.
    pub(super) fn start_commit_read(
        &mut self,
        session: &SessionId,
        answer: Result<GitAnswer, GitError>,
    ) -> Result<(), AppError> {
        let GitAnswer::Commit(sha) = answer? else {
            return Ok(());
        };
        if self.session(session).is_err() {
            return Ok(());
        }
        self.apply_update(session, &TranscriptRecord::StartCommit { sha: sha.clone() })?;
        self.change_session(session.clone(), |started| {
            started.review_state = Some(ReviewState::started(sha));
        })
    }
}

#[cfg(test)]
mod tests;
