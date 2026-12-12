//! The git requests the app has queued and not seen answered yet, each with the surface that
//! asked for it.
//!
//! Every request queued at the git port is recorded here as the [`Work`] it serves. When its
//! [`GitEvent`](crate::GitEvent) arrives, [`GitWork::take`] hands that work back, so the
//! answer reaches the surface that asked. An answer whose request is not recorded, because
//! nothing waits for it any more, takes nothing and is ignored. Which repositories a request
//! keeps busy is [`GitQueue`](super::git_queue::GitQueue)'s to know.
//!
//! A create whose sheet is cancelled stays in flight as abandoned work, so what it made can
//! still be undone.

use std::collections::HashMap;
use std::path::PathBuf;

use super::cleanup::Removal;
use super::split::Approving;
use super::workspace::{Planned, workspace_of};
use crate::git::{GitAnswer, GitError, Head};
use crate::ids::{GitRequestId, ProjectId, ProposalId, SessionId};
use crate::project::Repository;
use crate::review::ReviewScope;
use crate::session::Workspace;

#[cfg(test)]
mod tests;

/// What a queued git request was made for, so its answer reaches the surface that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Work {
    /// Reading the repositories of the session being prepared. Its answer goes to the draft
    /// only while the draft still waits for this request.
    DraftInspect,
    /// Reading the repository again when Create is pressed, so the steps are planned from
    /// its current state; `planned` is what the sheet showed. Answered into the draft only
    /// while it still waits for this request.
    DraftCheck {
        /// The work as planned from the sheet's earlier reading.
        planned: Planned,
    },
    /// Making the branch or worktree of the session being prepared; answered into the draft
    /// that queued it.
    DraftCreate {
        /// What the request makes.
        planned: Planned,
    },
    /// A create whose sheet was cancelled: what it made is undone.
    Abandoned {
        /// The repository it works in.
        repository: Repository,
        /// What it makes there.
        workspace: Workspace,
        /// What the main checkout had checked out before.
        before: Head,
    },
    /// Reading the repositories of a proposed split's children for its approval card. The
    /// answer for each repository goes to the proposal only while it still waits for this
    /// request there.
    SplitInspect {
        /// The proposal whose card asked.
        proposal: ProposalId,
        /// The repositories read, in the order of the queries.
        repositories: Vec<PathBuf>,
    },
    /// Reading the repositories of an approved split again, so its git work is planned from
    /// their current state; the plans are what the card showed.
    ApprovalCheck(Approving),
    /// Making the branches and worktrees of an approved split, every fetch first.
    Approve {
        /// The approval, with the work planned from the fresh reading.
        approving: Approving,
        /// How many fetch steps come before the steps that make something.
        fetches: usize,
    },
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
    /// Reading the commit `session` starts from, where it works, once it has launched. The
    /// answer is recorded in the session.
    StartCommit {
        /// The session that was launched.
        session: SessionId,
    },
    /// Reading the head, the uncommitted changes and the merge base of `session`'s folder for
    /// its `request_review` call, which `summary` describes. The answer opens the review only
    /// while it is the latest request of the session.
    ReviewRequest {
        /// The session that called the tool.
        session: SessionId,
        /// The agent's summary of its commits.
        summary: String,
        /// The head and the changes a first reading gave, when this request asks only for
        /// the merge base again; empty for the first reading.
        earlier: Vec<Result<GitAnswer, GitError>>,
    },
    /// Reading the repository, and the folder of the worktree it names, that `session`'s
    /// `report_workspace` call reported. The answer goes to the call waiting for this request.
    WorkspaceReport {
        /// The session that called the tool.
        session: SessionId,
    },
    /// Reading the commits and the diff of a review's `scope` for `session`'s Review tab. The
    /// answer is shown only while it is the tab's latest load.
    ReviewLoad {
        /// The session whose tab asked.
        session: SessionId,
        /// The scope that was asked for.
        scope: ReviewScope,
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

    /// Turns the create `request` serves into abandoned work, because its sheet was closed:
    /// once it has run, what it made is undone. Any other request is left as it is.
    pub(super) fn abandon(&mut self, request: GitRequestId) {
        if let Some(work) = self.pending.get_mut(&request)
            && let Work::DraftCreate { planned } = work
        {
            *work = Work::Abandoned {
                repository: planned.repository.clone(),
                workspace: workspace_of(planned),
                before: planned.before.clone(),
            };
        }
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
