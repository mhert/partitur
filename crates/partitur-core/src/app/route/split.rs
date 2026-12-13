//! Routes the approval cards of proposed splits and their approvals: looks up the proposal's
//! project and its settings, hands the check of a card to [`Splits`], queues the reading of
//! the repositories it asks for at the git port and hands back a reading the port refused,
//! shows the worktree folders the card shows and asks whether they exist, and passes the
//! card's rows on to the probes. It also hands git's answers to the readings back, drops the
//! cards of deleted orchestrators with the holds they kept, and works out what the cards want
//! of the probes.
//!
//! For an approval it checks the proposal can be decided, queues the fresh reading and the git
//! work [`Splits`] hands out at the git port, tells the queue which repositories they keep
//! busy, asks whether the new worktree folders exist, holds and releases the repositories
//! while a fresh reading waits for those answers, looks up whether the orchestrator is still
//! live, and starts the children or queues the undo of what the run made.
//!
//! [`Splits`]: crate::app::splits::Splits

use std::path::{Path, PathBuf};

use super::draft::branch_context;
use crate::GitEvent;
use crate::app::folders::Owner;
use crate::app::git_queue::GitQueue;
use crate::app::probes::ModelDemand;
use crate::app::splits::{
    Approval, ApprovalAsk, Approve, CheckAnswered, ChildChoice, Ran, Replanned, Splits,
    titled_children,
};
use crate::app::workspace::{CheckedChild, Planned};
use crate::app::{App, AppError};
use crate::backend::Decision;
use crate::files::FilesRequestId;
use crate::ids::{ProjectId, ProposalId, SessionId};
use crate::orchestrator::rejection_prompt;
use crate::view_model::{ApprovalView, ChildCheck};

/// Why the card of a split takes no decision while its approval is in flight.
const BEING_APPROVED: &str = "the split is being approved";

impl App {
    /// Approves the undecided proposal `proposal` of the orchestrator `session` with
    /// `children` as the approval card leaves them.
    ///
    /// Approval goes in this order:
    ///
    /// 1. The proposal must be undecided and not being approved already, and the children
    ///    valid: at least one, each in one of the project's repositories with a prompt.
    /// 2. The children are checked as [`check_split`](Self::check_split) checks them; a child
    ///    with a problem, or one whose repository has not been read yet, refuses the approval.
    /// 3. When no child needs git work, as when each works as it is, on the branch its main
    ///    checkout has or in the worktree its existing branch has, the children start at once
    ///    and [`Approval::Started`] is returned.
    /// 4. Otherwise [`Approval::Pending`] is returned, and the proposal is being approved
    ///    from now on: its card takes neither another approval nor a rejection, and its
    ///    repositories are busy until the approval ends, its undo included. The
    ///    children's repositories are read again, and the children checked against that
    ///    fresh reading: a problem, or work that differs from what the card showed, ends the
    ///    approval with the reason. Otherwise one git request runs, keeping its repositories
    ///    busy: a fetch for each repository and remote wanted, then each child's branch,
    ///    worktree or switch, in child order. A step that fails ends the approval with its
    ///    error, and what the approval made so far is undone, the last first: a new worktree
    ///    is removed, a switched main checkout goes back to its head, and only a new branch is
    ///    deleted. Once every step succeeded,
    ///    the children start; when the orchestrator was deleted or archived meanwhile, what
    ///    the approval made is undone instead and nothing starts. The heads the undo returns
    ///    to come from the fresh reading.
    ///
    /// An approval that ended without starting the children leaves the proposal undecided,
    /// with the reason in [`SessionViewModel::approval`](crate::SessionViewModel::approval),
    /// and the repositories are read again for the next check. The next approval clears the
    /// reason.
    ///
    /// The children start one by one. Each is a new session in its repository, or in its
    /// worktree, a child of `session` running on the backend with the model, effort and review
    /// mode the card chose for it (on the [default backend](Self::default_backend), with neither
    /// model nor effort, when its backend is no longer configured, since that agent does not
    /// know the other's ids), titled as chosen (a blank title is derived from
    /// the prompt), granting permissions without asking when chosen and recording the
    /// workspace it works in; it is not selected. It is [`Running`](crate::Status::Running) at
    /// once, and its prompt goes out, after its repository's instruction chain, as soon as its
    /// backend session is created. Once every child is started, the decision goes into the
    /// orchestrator's transcript, and the orchestrator is woken with the started children:
    /// their session ids, modes, branches and folders. It is woken at once when it is idle or
    /// was waiting only for its proposals, else once its turn ends, and always after child
    /// results that arrived before the decision.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Archived`]
    /// when it is archived, [`AppError::UnknownProposal`] when the session's loaded transcript has
    /// no undecided proposal `proposal`, [`AppError::Workspace`] (`the split is being approved`)
    /// while its approval is in flight, [`AppError::InvalidChildren`] when `children` is empty,
    /// names a repository that is not one of the project's, has a blank prompt, a child with a
    /// problem, or one still loading (`the branches are still loading`), [`AppError::Git`] when the
    /// git port cannot queue the reading, and [`AppError::Store`] when the settings cannot be read
    /// (nothing changes in these cases). Starting the children returns [`AppError::Backend`] when
    /// the backend cannot queue a command: the children started so far stay in place with their
    /// workspaces, what git made for the others is undone, and the proposal stays undecided, so
    /// approving it again starts those children a second time. After a pending approval, these
    /// errors come from [`apply_git_event`](Self::apply_git_event).
    pub fn approve_proposal(
        &mut self,
        session: SessionId,
        proposal: ProposalId,
        children: Vec<ChildChoice>,
    ) -> Result<Approval, AppError> {
        if !self.session(&session)?.role.is_orchestrator() && children.len() != 1 {
            return Err(AppError::InvalidChildren(
                "a proposed session has one row".into(),
            ));
        }
        self.check_undecided(&session, &proposal)?;
        self.check_proposed(&session, &proposal)?;
        self.check_not_approving(&proposal)?;
        let project = self.session(&session)?.project.clone();
        let recorded = self
            .live(&session)
            .and_then(|live| live.proposals.get(&proposal))
            .map_or(&[][..], Vec::as_slice);
        let (children, titles) = titled_children(self.project(&project)?, recorded, children)?;
        let checked = self.split_checked(&session, &proposal, &children, true)?;
        let approve =
            self.splits
                .approve(session, proposal, children, titles, checked, &mut self.ids)?;
        let ApprovalAsk {
            ask,
            held,
            worktrees,
        } = match approve {
            Approve::Start(approving) => {
                return self.start_children(approving).map(Approval::Started);
            }
            Approve::Check(check) => check,
        };
        if let Err(refused) = self.git.query(ask.request, ask.queries.clone()) {
            self.splits.check_refused(&ask);
            self.ids.forget_git(ask.request);
            return Err(AppError::Git(refused));
        }
        self.git_queue.started(ask.request, held);
        let checking = worktrees
            .iter()
            .map(|worktree| self.ask_folder_now(worktree))
            .collect();
        self.splits.check_accepted(&ask, checking);
        Ok(Approval::Pending)
    }

    /// Rejects the undecided proposal `proposal` of the orchestrator `session`, of a split or
    /// of settings, with the user's `note` (a blank one counts as none). The rejection goes
    /// into the orchestrator's transcript and wakes it with the note, as
    /// [`approve_proposal`](Self::approve_proposal) wakes it with the started children.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Archived`]
    /// when it is archived, [`AppError::UnknownProposal`] when the session's loaded transcript has
    /// no undecided proposal `proposal`, [`AppError::Workspace`] (`the split is being approved`)
    /// while its approval is in flight (nothing changes in these cases) and [`AppError::Backend`]
    /// when the backend cannot queue the prompt.
    pub fn reject_proposal(
        &mut self,
        session: SessionId,
        proposal: ProposalId,
        note: Option<String>,
    ) -> Result<(), AppError> {
        self.check_undecided(&session, &proposal)?;
        self.check_not_approving(&proposal)?;
        let note = note.filter(|note| !note.trim().is_empty());
        let wake = rejection_prompt(note.as_deref());
        self.decide(session, proposal, Decision::Rejected { note }, wake)
    }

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
    fn split_checked(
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

    /// Fails while the approval of `proposal` is in flight.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Workspace`] (`the split is being approved`) then.
    pub(in crate::app) fn check_not_approving(
        &self,
        proposal: &ProposalId,
    ) -> Result<(), AppError> {
        if self.splits.is_approving(proposal) {
            return Err(AppError::Workspace(BEING_APPROVED.into()));
        }
        Ok(())
    }

    /// Goes on with every approval in flight that waited for `request`, a question asked
    /// when it was pressed, once all of its questions are answered: the hold of its fresh
    /// reading is released, and the reading is checked now.
    pub(in crate::app) fn split_folder_checked(&mut self, request: FilesRequestId) {
        for ready in self.splits.folder_answered(request) {
            if let Some(hold) = ready.hold {
                self.release(hold);
            }
            self.approval_read(&ready.proposal);
        }
    }

    /// Applies `event`, the answer to the fresh reading of an approval, as
    /// [`approve_proposal`](Self::approve_proposal) describes: a reading that waits for the
    /// folder answers holds its repositories meanwhile; any other is checked now. A reading
    /// no approval waits for, or whose card is gone, is dropped.
    pub(in crate::app) fn apply_approval_check(&mut self, event: GitEvent) {
        let GitEvent::Answered { request, answers } = event else {
            return;
        };
        match self.splits.check_answered(request, answers) {
            CheckAnswered::Nothing => {}
            CheckAnswered::Park {
                request,
                repositories,
            } => {
                let hold = self.git_hold(repositories);
                self.splits.parked(request, hold);
            }
            CheckAnswered::Read { proposal } => self.approval_read(&proposal),
        }
    }

    /// Applies `event`, the outcome of the git work of an approval, as
    /// [`approve_proposal`](Self::approve_proposal) describes. An outcome no approval waits
    /// for is ignored.
    ///
    /// # Errors
    ///
    /// Returns what [`approval_ran`](Self::approval_ran) returns.
    pub(in crate::app) fn apply_approval_run(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Ran {
            request,
            done,
            result,
        } = event
        else {
            return Ok(());
        };
        match self.splits.ran(request, done, result) {
            Some(ran) => self.approval_ran(ran),
            None => Ok(()),
        }
    }

    /// Goes on with the approval of `proposal`, whose fresh reading is in: an approval whose
    /// orchestrator was archived or is gone ends without a reason, and one whose project or
    /// settings cannot be read ends with the reason. Otherwise it is planned again from the
    /// fresh reading, and its git work queued when nothing stops it, as
    /// [`approve_proposal`](Self::approve_proposal) describes. A run git cannot queue ends the
    /// approval with the reason. Every hold handed out is released.
    fn approval_read(&mut self, proposal: &ProposalId) {
        let session = self.splits.proposer(proposal).cloned();
        let Some(session) = session.filter(|session| !self.is_archived(session).unwrap_or(true))
        else {
            self.end_approval(proposal, None);
            return;
        };
        let project = match self
            .session(&session)
            .and_then(|session| self.project(&session.project))
        {
            Ok(project) => project.clone(),
            Err(error) => {
                self.end_approval(proposal, Some(error.to_string()));
                return;
            }
        };
        let settings = match self.project_settings(&project.id) {
            Ok(settings) => settings.clone(),
            Err(error) => {
                self.end_approval(proposal, Some(error.to_string()));
                return;
            }
        };
        let replanned = branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| {
                self.splits
                    .replan(proposal, &project, &settings, context, &mut self.ids)
            },
        );
        let run = match replanned {
            Replanned::Run(run) => run,
            Replanned::Ended { hold } => {
                if let Some(hold) = hold {
                    self.release(hold);
                }
                return;
            }
        };
        let repositories = GitQueue::changed_by(&run.steps);
        match self.git.run(run.request, run.steps.clone()) {
            Ok(()) => {
                self.git_queue.started(run.request, repositories);
                self.splits.run_accepted(&run);
            }
            Err(refused) => {
                self.ids.forget_git(run.request);
                if let Some(hold) = self.splits.run_refused(&run, &refused.to_string()) {
                    self.release(hold);
                }
            }
        }
    }

    /// Finishes the approval `ran` hands out once its git work has run, as
    /// [`approve_proposal`](Self::approve_proposal) describes: the hold it hands out is
    /// released; when a step failed, or the orchestrator was deleted or archived meanwhile,
    /// what the run made is undone, else the children start.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when an undo cannot be queued, and the
    /// [`AppError::Backend`] or [`AppError::Store`] errors of starting the children.
    fn approval_ran(&mut self, ran: Ran) -> Result<(), AppError> {
        let Ran {
            approving,
            made,
            failed,
            hold,
        } = ran;
        if let Some(hold) = hold {
            self.release(hold);
        }
        let live = self
            .session(&approving.session)
            .is_ok_and(|session| session.archived.is_none());
        if failed || !live {
            return self.undo_split(&made);
        }
        self.start_children(approving).map(drop)
    }

    /// Ends the approval of `proposal` in flight, with the reason it failed, if any, and
    /// releases the hold it hands out; the proposal's repositories are read again by the next
    /// check.
    fn end_approval(&mut self, proposal: &ProposalId, error: Option<String>) {
        if let Some(hold) = self.splits.end(proposal, error) {
            self.release(hold);
        }
    }

    /// Queues the undo of what the git work of `made` made, the last first, as one request.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when the git port cannot queue it.
    pub(in crate::app) fn undo_split(&mut self, made: &[Planned]) -> Result<(), AppError> {
        let (steps, repositories) = Splits::undo_of(made);
        if steps.is_empty() {
            return Ok(());
        }
        self.queue_undo(steps, repositories)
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
