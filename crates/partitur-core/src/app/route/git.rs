//! Routes the requests to the git port: each id is drawn from [`Ids`], the request is queued at
//! the port, and only a request the port accepted is told to [`GitQueue`], with the
//! repositories it keeps busy, and recorded in [`GitWork`] as the work it serves. A refused
//! request leaves neither behind. Holds keep repositories busy in the queue with no request at
//! the port.
//!
//! [`Ids`]: crate::app::ids::Ids
//! [`GitQueue`]: crate::app::git_queue::GitQueue
//! [`GitWork`]: crate::app::git_work::GitWork

use std::path::PathBuf;

use crate::app::App;
use crate::app::git_queue::GitQueue;
use crate::app::git_work::Work;
use crate::app::ids::GitOwner;
use crate::git::{GitError, GitQuery, GitStep};
use crate::ids::GitRequestId;

impl App {
    /// Queues read-only `queries` at the git port for `work`; nothing becomes busy.
    ///
    /// # Errors
    ///
    /// Returns the port's error when it cannot queue the request; nothing is recorded then.
    pub(in crate::app) fn git_query(
        &mut self,
        work: Work,
        queries: Vec<GitQuery>,
    ) -> Result<GitRequestId, GitError> {
        self.git_query_holding(work, queries, Vec::new())
    }

    /// Queues read-only `queries` at the git port for `work`, and keeps `held` busy until the
    /// answer arrives, for the changing work queued from it.
    ///
    /// # Errors
    ///
    /// Returns the port's error when it cannot queue the request; nothing is recorded then.
    pub(in crate::app) fn git_query_holding(
        &mut self,
        work: Work,
        queries: Vec<GitQuery>,
        held: Vec<PathBuf>,
    ) -> Result<GitRequestId, GitError> {
        let request = self.ids.git(GitOwner::Work);
        if let Err(refused) = self.git.query(request, queries) {
            self.ids.forget_git(request);
            return Err(refused);
        }
        self.git_queue.started(request, held);
        self.git_work.record(request, work);
        Ok(request)
    }

    /// Queues `steps` at the git port for `work`, and keeps every repository the steps change
    /// busy until the request's [`Ran`](crate::GitEvent::Ran) arrives.
    ///
    /// # Errors
    ///
    /// Returns the port's error when it cannot queue the request; nothing is recorded then.
    pub(in crate::app) fn git_run(
        &mut self,
        work: Work,
        steps: Vec<GitStep>,
    ) -> Result<GitRequestId, GitError> {
        let request = self.ids.git(GitOwner::Work);
        let repositories = GitQueue::changed_by(&steps);
        if let Err(refused) = self.git.run(request, steps) {
            self.ids.forget_git(request);
            return Err(refused);
        }
        self.git_queue.started(request, repositories);
        self.git_work.record(request, work);
        Ok(request)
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
