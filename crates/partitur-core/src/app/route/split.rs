//! Routes the approval cards of proposed splits: looks up the proposal's project and its
//! settings, hands the check of a card to [`Splits`], queues the reading of the repositories it
//! asks for at the git port and hands back a reading the port refused, shows the worktree
//! folders the card shows and asks whether they exist, and passes the card's rows on to the
//! probes. It also hands git's answers to the readings back, drops the cards of deleted
//! orchestrators with the holds they kept, and works out what the cards want of the probes.
//!
//! [`Splits`]: crate::app::splits::Splits

use std::path::{Path, PathBuf};

use super::draft::branch_context;
use crate::GitEvent;
use crate::app::folders::Owner;
use crate::app::probes::ModelDemand;
use crate::app::splits::ChildChoice;
use crate::app::workspace::CheckedChild;
use crate::app::{App, AppError};
use crate::ids::{ProjectId, ProposalId, SessionId};
use crate::view_model::{ApprovalView, ChildCheck};

impl App {
    /// Checks the children of the undecided proposal `proposal` of the orchestrator `session`
    /// as the approval card leaves them, `children`, and returns one check per child, in
    /// order.
    ///
    /// The project's settings are read again on every call. Each child is checked in its own
    /// repository as the new-session sheet checks one, with what git answered about it: a
    /// base the repository lacks, or none, becomes the branch checked out there. Two children
    /// may not make one new branch name in one repository, nor two children one new worktree
    /// folder, and a child that switches its main checkout's branch (a new branch, or an
    /// existing one the main checkout does not have) may not share that checkout with a live
    /// session or with another child that works there. Children on one existing worktree share
    /// it, each one's note naming the others.
    ///
    /// The children of a check that succeeded are kept as the card's rows, and the app
    /// fetches the model lists they lack with a background agent until the proposal is
    /// decided or superseded or `session` goes; a check that fails keeps the rows of the last
    /// one.
    ///
    /// A Checked-out child needs no reading. The first call for a proposal, and the first
    /// after its approval ended, queues one read-only git request with an `Inspect` of every
    /// other child repository not read yet; its children are loading until the answer arrives
    /// through [`apply_git_event`](Self::apply_git_event). A repository busy with a changing
    /// request, such as the undo of a failed approval, is not read until it is free, so the
    /// reading shows what that request left; its children are loading meanwhile. A reading
    /// that failed is kept and shown until the user changes the card, which calls this again
    /// and reads it again, or until a changing request in its repository ends. An answer for
    /// a reading the proposal no longer waits for is ignored.
    ///
    /// This is the check of a change the user made to the card; checks of the card that only
    /// take in what git answered and how the sessions changed use
    /// [`recheck_split`](Self::recheck_split).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::UnknownProposal`] when its loaded transcript has no undecided proposal
    /// `proposal`, [`AppError::Store`] when the project's settings cannot be read and
    /// [`AppError::ProjectRules`] with the reason when its `backends` or `models` setting cannot
    /// be used; nothing is read then.
    pub fn check_split(
        &mut self,
        session: &SessionId,
        proposal: &ProposalId,
        children: &[ChildChoice],
    ) -> Result<Vec<ChildCheck>, AppError> {
        let checked = self.split_checked(session, proposal, children, true)?;
        self.keep_rows(proposal, children);
        Ok(checked.into_iter().map(|child| child.check).collect())
    }

    /// Checks the children of the undecided proposal `proposal` of the orchestrator `session`
    /// as [`check_split`](Self::check_split) does, but keeps the readings that failed, so
    /// checking the card after every git answer and every change of the sessions never reads
    /// a repository again that git just failed to read.
    ///
    /// # Errors
    ///
    /// As [`check_split`](Self::check_split).
    pub fn recheck_split(
        &mut self,
        session: &SessionId,
        proposal: &ProposalId,
        children: &[ChildChoice],
    ) -> Result<Vec<ChildCheck>, AppError> {
        let checked = self.split_checked(session, proposal, children, false)?;
        self.keep_rows(proposal, children);
        Ok(checked.into_iter().map(|child| child.check).collect())
    }

    /// Reads the repositories of `children` the proposal has not read yet, as
    /// [`check_split`](Self::check_split) describes, and checks every child; with `retry`, the
    /// readings that failed are read again first. A reading git refuses shows as failed for
    /// its repositories. The worktree folders of the children are shown for the proposal and
    /// asked about.
    ///
    /// # Errors
    ///
    /// As [`check_split`](Self::check_split).
    pub(in crate::app) fn split_checked(
        &mut self,
        session: &SessionId,
        proposal: &ProposalId,
        children: &[ChildChoice],
        retry: bool,
    ) -> Result<Vec<CheckedChild>, AppError> {
        self.check_proposed(session, proposal)?;
        let project = self.project(&self.session(session)?.project)?.clone();
        let settings = self.project_settings(&project.id)?.clone();
        self.proposal_rules(&project.id)
            .map_err(AppError::ProjectRules)?;
        let busy = |repository: &Path| self.git_queue.is_busy(repository);
        let unread = self.splits.unread(
            session,
            proposal,
            &project,
            children,
            retry,
            &busy,
            &mut self.ids,
        );
        if let Some(ask) = unread {
            match self.git.query(ask.request, ask.queries.clone()) {
                Ok(()) => self.git_queue.started(ask.request, Vec::new()),
                Err(refused) => {
                    self.splits.inspect_refused(&ask, &refused.to_string());
                    self.ids.forget_git(ask.request);
                }
            }
        }
        let checked = branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| {
                self.splits
                    .check(proposal, &project, &settings, children, context)
            },
        );
        let worktrees: Vec<PathBuf> = checked
            .iter()
            .filter_map(|child| child.check.worktree.clone())
            .collect();
        self.folders
            .show(Owner::Proposal(proposal.clone()), worktrees.clone());
        for worktree in &worktrees {
            self.ask_folder(worktree, retry);
        }
        Ok(checked)
    }

    /// Keeps `children`, which a card of `proposal` just checked, as the card's rows, and
    /// syncs the probes with them; an approval's own check keeps none, so a proposal no card
    /// checked wants no model lists.
    fn keep_rows(&mut self, proposal: &ProposalId, children: &[ChildChoice]) {
        self.splits.keep_rows(proposal, children);
        self.sync_probes();
    }

    /// Drops the split cards of the orchestrators in `family`: the repositories an approval
    /// held busy while it waited for its folders are freed, and the folders the cards showed
    /// are no longer kept.
    pub(in crate::app) fn forget_splits(&mut self, family: &[SessionId]) {
        for (proposal, hold) in self.splits.forget_of(family) {
            if let Some(hold) = hold {
                self.release(hold);
            }
            self.folders.hide(&Owner::Proposal(proposal));
        }
        self.sync_probes();
    }

    /// Hands `event`, the answer to a card's reading, to the cards; only an answer is of use.
    pub(in crate::app) fn split_inspected(&mut self, event: GitEvent) {
        if let GitEvent::Answered { request, answers } = event {
            self.splits.inspected(request, answers);
        }
    }

    /// What the rows of the checked cards want: one [`ModelDemand`] per row, in the order
    /// the [`probes`](crate::app::probes) module describes, without the rows of a card whose
    /// proposer is gone or in a closed project, or on a backend that is not configured.
    pub(in crate::app) fn card_demand(&self) -> Vec<ModelDemand> {
        let shown = self.current.as_ref();
        let order: Vec<&ProposalId> = shown
            .and_then(|session| self.transcript(session))
            .map(|transcript| transcript.pending_proposals().map(|(id, _)| id).collect())
            .unwrap_or_default();
        let project_of = |session: &SessionId| -> Option<ProjectId> {
            let project = &self.session(session).ok()?.project;
            let open = self.project(project).is_ok_and(|project| !project.closed);
            open.then(|| project.clone())
        };
        self.splits.demand(shown, &order, &project_of, &|backend| {
            self.is_configured(backend)
        })
    }

    /// Where the approval of one of the orchestrator `session`'s proposals stands, when one
    /// is in flight or failed last; an approval in flight comes first.
    pub(in crate::app) fn approval_view(&self, session: &SessionId) -> Option<ApprovalView> {
        self.splits.approval_view(session)
    }

    /// The holds the split cards keep on their repositories while their approvals wait for
    /// the answers about the worktree folders.
    #[cfg(test)]
    pub(in crate::app) fn split_holds(&self) -> Vec<crate::ids::GitRequestId> {
        self.splits.holds()
    }
}

#[cfg(test)]
mod tests;
