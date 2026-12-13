//! The git requests the app has queued and not seen answered yet, each with the surface that
//! asked for it.
//!
//! A request queued at the git port that no component owns yet is recorded here as the [`Work`]
//! it serves: the undo, the Env card's reading, the cleanup and remove checks and the remove.
//! When its [`GitEvent`](crate::GitEvent) arrives, [`GitWork::take`] hands that work back, so
//! the answer reaches the surface that asked. An answer whose request is not recorded, because
//! nothing waits for it any more, takes nothing and is ignored. Which repositories a request
//! keeps busy is [`GitQueue`](super::git_queue::GitQueue)'s to know.

use std::collections::HashMap;
use std::path::PathBuf;

use super::cleanup::Removal;
use crate::ids::{GitRequestId, ProjectId, SessionId};

#[cfg(test)]
mod tests;

/// What a queued git request was made for, so its answer reaches the surface that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Work {
    /// Undoing what a create or an approval made; a failure is reported.
    Undo {
        /// The name of the repository each step restores, in step order.
        repositories: Vec<String>,
    },
    /// Reading the repository of `session`, which works in `folder`, for the Env tab's Git
    /// card. The answer goes to the card only while it is the session's latest reading.
    EnvCheck {
        /// The session whose card asked.
        session: SessionId,
        /// The folder the session works in.
        folder: PathBuf,
    },
    /// Reading what the delete sheet of `session` offers to remove. The answer goes to the
    /// sheet only while it still waits for this request.
    CleanupCheck {
        /// The top-level session whose delete sheet asked.
        session: SessionId,
    },
    /// Reading a repository again when a delete removes what the user checked there, so the
    /// removal is planned from its current state; `removal` is what the sheet showed.
    RemoveCheck(Removal),
    /// Removing what the user checked in one repository; a failure is reported.
    Remove {
        /// The project the repository belongs to.
        project: ProjectId,
        /// The repository's name.
        repository: String,
    },
}

/// The git requests in flight, by request, with the work each serves.
#[derive(Debug, Default)]
pub(super) struct GitWork {
    pending: HashMap<GitRequestId, Work>,
}

impl GitWork {
    /// Records that `request`, queued at the git port, serves `work`.
    pub(super) fn record(&mut self, request: GitRequestId, work: Work) {
        self.pending.insert(request, work);
    }

    /// Takes the work `request` serves, `None` for a request nothing waits for.
    pub(super) fn take(&mut self, request: GitRequestId) -> Option<Work> {
        self.pending.remove(&request)
    }

    /// Whether a removal a delete asked for is in flight in one of `project`'s repositories,
    /// its fresh reading included.
    pub(super) fn cleaning(&self, project: &ProjectId) -> bool {
        self.pending.values().any(|work| match work {
            Work::RemoveCheck(removal) => removal.project == *project,
            Work::Remove {
                project: removing, ..
            } => removing == project,
            _ => false,
        })
    }

    /// Whether a reading for the Env tab's Git card or the delete sheet of `session` is in
    /// flight.
    #[cfg(test)]
    pub(super) fn reads_for(&self, session: &SessionId) -> bool {
        self.pending.values().any(|work| {
            matches!(work, Work::EnvCheck { session: asked, .. } | Work::CleanupCheck { session: asked }
                if asked == session)
        })
    }
}
