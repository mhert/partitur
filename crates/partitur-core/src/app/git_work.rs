//! The git requests the app has queued and not seen answered yet, each with the surface that
//! asked for it.
//!
//! A request queued at the git port that no component owns yet is recorded here as the [`Work`]
//! it serves: the Env card's reading.
//! When its [`GitEvent`](crate::GitEvent) arrives, [`GitWork::take`] hands that work back, so
//! the answer reaches the surface that asked. An answer whose request is not recorded, because
//! nothing waits for it any more, takes nothing and is ignored. Which repositories a request
//! keeps busy is [`GitQueue`](super::git_queue::GitQueue)'s to know.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::ids::{GitRequestId, SessionId};

#[cfg(test)]
mod tests;

/// What a queued git request was made for, so its answer reaches the surface that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Work {
    /// Reading the repository of `session`, which works in `folder`, for the Env tab's Git
    /// card. The answer goes to the card only while it is the session's latest reading.
    EnvCheck {
        /// The session whose card asked.
        session: SessionId,
        /// The folder the session works in.
        folder: PathBuf,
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

    /// Whether a reading for the Env tab's Git card of `session` is in flight.
    #[cfg(test)]
    pub(super) fn reads_for(&self, session: &SessionId) -> bool {
        self.pending
            .values()
            .any(|work| matches!(work, Work::EnvCheck { session: asked, .. } if asked == session))
    }
}
