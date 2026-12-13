//! The approval of a proposed split and the git work of approving it; the approval card
//! itself is [`Splits`](super::splits::Splits). A proposal is recorded in the proposer's
//! transcript and among the undecided proposals until the user approves or rejects it, and the
//! decision wakes the proposer. A prompt of the user, or a newer proposal of the same session,
//! supersedes it instead, without waking the proposer; one whose approval is in flight is left
//! to finish.
//!
//! Children may share the worktree an existing branch has, and each one's note names the other
//! children and the sessions working there. Approving a split is all or nothing: the git work
//! of every child runs first, as one request, and only once all of it succeeded are the
//! children started; when a step fails, only what the approval made is undone, so a branch or
//! worktree that existed before is left, and the proposal stays undecided. A child that reuses
//! a worktree, or works on the branch its main checkout has, needs no git work; when no child
//! needs any, the children start at once. The one-row card of a session's proposed sibling
//! works the same way.

use std::path::{Path, PathBuf};

use super::folders::Owner;
use super::git_work::Work;
use super::scheduler::Generated;
use super::splits::{ChildChoice, split_steps, titled_children};
use super::workspace::{Context, Planned, undo_steps, workspace_of};
use super::{App, AppError, Approval, SessionChoices};
use crate::backend::{ApprovedChild, Decision, ProposedChild};
use crate::child_settings::ProposedSettings;
use crate::files::FilesRequestId;
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{BackendId, ProposalId, SessionId};
use crate::orchestrator::{children_started_prompt, rejection_prompt};
use crate::peers::{session_started_prompt, sibling_note};
use crate::record::TranscriptRecord;
use crate::session::{Scope, Status, TitleSource, Workspace, split_skill};

/// Why a split cannot be approved while a child's repository has not been read yet.
const STILL_LOADING: &str = "the branches are still loading";

/// Why the card of a split takes no decision while its approval is in flight.
const BEING_APPROVED: &str = "the split is being approved";

/// An approval on its way: the split, its children as approved, and each child's git work,
/// `None` for a child that works in its main checkout as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Approving {
    /// The orchestrator.
    session: SessionId,
    /// The proposal approved.
    proposal: ProposalId,
    /// The children, blank titles derived from the prompts.
    children: Vec<ChildChoice>,
    /// Where each child's title comes from, in child order.
    titles: Vec<TitleSource>,
    /// The git work of each child, in child order.
    plans: Vec<Option<Planned>>,
}

impl Approving {
    /// The repositories the children's git work happens in, each once, in child order; a
    /// reused worktree needs no git work.
    fn repositories(&self) -> Vec<PathBuf> {
        let mut repositories: Vec<PathBuf> = Vec::new();
        for planned in self
            .plans
            .iter()
            .flatten()
            .filter(|planned| planned.changes())
        {
            if !repositories.contains(&planned.repository.path) {
                repositories.push(planned.repository.path.clone());
            }
        }
        repositories
    }
}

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
    /// workspace it works in; it is not selected. It is [`Running`](Status::Running) at once,
    /// and its prompt goes out, after its repository's instruction chain, as soon as its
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
        if let Some(problem) = checked.iter().find_map(|child| child.check.problem.clone()) {
            return Err(AppError::InvalidChildren(problem));
        }
        if checked.iter().any(|child| child.check.loading) {
            return Err(AppError::InvalidChildren(STILL_LOADING.into()));
        }
        let approving = Approving {
            session,
            proposal,
            children,
            titles,
            plans: checked.into_iter().map(|child| child.planned).collect(),
        };
        if approving.repositories().is_empty() {
            return self.start_children(approving).map(Approval::Started);
        }
        let read = approving
            .repositories()
            .into_iter()
            .map(GitQuery::Inspect)
            .collect();
        let proposal = approving.proposal.clone();
        let held = approving.repositories();
        let worktrees: Vec<PathBuf> = approving
            .plans
            .iter()
            .flatten()
            .filter_map(|planned| planned.make.new_worktree().map(Path::to_path_buf))
            .collect();
        let request = self.git_query_holding(Work::ApprovalCheck(approving), read, held)?;
        let checking = worktrees
            .iter()
            .map(|worktree| self.ask_folder_now(worktree))
            .collect();
        self.splits.approval_started(&proposal, request, checking);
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

    /// The backend the children of the orchestrator `session` run on, and the one a session
    /// `session` proposes runs on unless it suggests another: its own when it is configured,
    /// else the default.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub(super) fn child_backend(&self, session: &SessionId) -> Result<BackendId, AppError> {
        let backend = &self.session(session)?.backend;
        if self.is_configured(backend) {
            Ok(backend.clone())
        } else {
            Ok(self.settings.default_backend().clone())
        }
    }

    /// Fails unless the session is live and its loaded transcript has the undecided proposal
    /// `proposal`, of a split or of settings.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::Archived`] when it is archived and [`AppError::UnknownProposal`] when the
    /// proposal is not undecided there.
    fn check_undecided(&self, session: &SessionId, proposal: &ProposalId) -> Result<(), AppError> {
        if self.is_archived(session)? {
            return Err(AppError::Archived(session.clone()));
        }
        let undecided = self.transcript(session).is_some_and(|transcript| {
            transcript.pending_proposal(proposal).is_some()
                || transcript.pending_settings_proposal(proposal).is_some()
        });
        if undecided {
            Ok(())
        } else {
            Err(AppError::UnknownProposal(proposal.clone()))
        }
    }

    /// Fails unless the session exists and its loaded transcript has the undecided proposal
    /// `proposal`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProposal`] when the proposal is not undecided there.
    pub(super) fn check_proposed(
        &self,
        session: &SessionId,
        proposal: &ProposalId,
    ) -> Result<(), AppError> {
        self.session(session)?;
        let undecided = self
            .transcript(session)
            .and_then(|transcript| transcript.pending_proposal(proposal))
            .is_some();
        if undecided {
            Ok(())
        } else {
            Err(AppError::UnknownProposal(proposal.clone()))
        }
    }

    /// Fails while the approval of `proposal` is in flight.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Workspace`] (`the split is being approved`) then.
    fn check_not_approving(&self, proposal: &ProposalId) -> Result<(), AppError> {
        if self.splits.is_approving(proposal) {
            return Err(AppError::Workspace(BEING_APPROVED.into()));
        }
        Ok(())
    }

    /// Goes on with every approval in flight that waited for `request`, a question asked
    /// when it was pressed, once all of its questions are answered: the fresh reading it held
    /// is checked now.
    pub(super) fn split_folder_checked(&mut self, request: FilesRequestId) {
        for (pressed, answers, hold) in self.splits.folder_answered(request) {
            self.release(hold);
            self.approval_checked(pressed, answers);
        }
    }

    /// Checks the approval `pressed` against the fresh reading `answers` of its
    /// repositories, and queues its git work when nothing stops it, as
    /// [`approve_proposal`](Self::approve_proposal) describes. An approval whose orchestrator
    /// was deleted meanwhile is gone; one whose orchestrator was archived ends.
    pub(super) fn approval_checked(
        &mut self,
        pressed: Approving,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let proposal = pressed.proposal.clone();
        if !self.splits.has(&proposal) {
            return;
        }
        if self.splits.waits_for_folders(&proposal) {
            let hold = self.git_hold(pressed.repositories());
            self.splits.park(&proposal, (pressed, answers, hold));
            return;
        }
        self.splits
            .take_fresh(&proposal, pressed.repositories(), answers);
        if self.is_archived(&pressed.session).unwrap_or(true) {
            self.end_approval(&proposal, None);
            return;
        }
        let fresh = match self.fresh_plans(&pressed) {
            Ok(fresh) => fresh,
            Err(error) => {
                self.end_approval(&proposal, Some(error));
                return;
            }
        };
        let approving = Approving {
            plans: fresh,
            ..pressed
        };
        let (steps, fetches) = split_steps(&approving.plans);
        let work = Work::Approve { approving, fetches };
        match self.git_run(work, steps) {
            Ok(request) => {
                self.splits.set_approving(&proposal, request);
            }
            Err(error) => self.end_approval(&proposal, Some(error.to_string())),
        }
    }

    /// The git work of `pressed`, planned again from the proposal's reading as it is now.
    ///
    /// # Errors
    ///
    /// Returns why the approval cannot go on: the settings cannot be read, a child has a
    /// problem, or a child's work differs from what the card showed.
    fn fresh_plans(&self, pressed: &Approving) -> Result<Vec<Option<Planned>>, String> {
        let project = self
            .session(&pressed.session)
            .and_then(|session| self.project(&session.project))
            .map_err(|error| error.to_string())?;
        let settings = self
            .project_settings(&project.id)
            .map_err(|error| error.to_string())?;
        let busy = |repository: &Path| self.git_queue.is_busy(repository);
        let exists = |folder: &Path| self.folders.exists(folder);
        let context = Context {
            sessions: &self.sessions,
            global: self.settings.global(),
            busy: &busy,
            exists: &exists,
        };
        let checked = self.splits.check(
            &pressed.proposal,
            project,
            settings,
            &pressed.children,
            &context,
        );
        if let Some(problem) = checked.iter().find_map(|child| child.check.problem.clone()) {
            return Err(problem);
        }
        let fresh: Vec<Option<Planned>> = checked.into_iter().map(|child| child.planned).collect();
        let changed =
            pressed
                .plans
                .iter()
                .zip(&fresh)
                .find_map(|(shown, now)| match (shown, now) {
                    (Some(shown), Some(now)) if shown.same_work(now) => None,
                    (Some(shown), _) => Some(shown.repository.name.clone()),
                    (None, _) => None,
                });
        match changed {
            Some(repository) => Err(format!(
                "{repository} changed meanwhile; check the branch settings and approve again"
            )),
            None => Ok(fresh),
        }
    }

    /// Finishes the approval `approving`, whose git work ran `done` steps, `fetches` of them
    /// fetches first, with `result`, as [`approve_proposal`](Self::approve_proposal)
    /// describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when an undo cannot be queued, and the
    /// [`AppError::Backend`] or [`AppError::Store`] errors of starting the children.
    pub(super) fn approval_ran(
        &mut self,
        approving: Approving,
        fetches: usize,
        done: usize,
        result: Result<(), GitError>,
    ) -> Result<(), AppError> {
        let made: Vec<Planned> = approving
            .plans
            .iter()
            .flatten()
            .filter(|planned| planned.changes())
            .take(done.saturating_sub(fetches))
            .cloned()
            .collect();
        let error = result.err().map(|error| error.to_string());
        let failed = error.is_some();
        self.end_approval(&approving.proposal, error);
        let live = self
            .session(&approving.session)
            .is_ok_and(|session| session.archived.is_none());
        if failed || !live {
            return self.undo_split(&made);
        }
        self.start_children(approving).map(drop)
    }

    /// Ends the approval of `proposal` in flight, with the reason it failed, if any; the
    /// proposal's repositories are read again by the next check.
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
    fn undo_split(&mut self, made: &[Planned]) -> Result<(), AppError> {
        let mut steps = Vec::new();
        let mut repositories = Vec::new();
        for planned in made.iter().rev() {
            let undo = undo_steps(
                &planned.repository.path,
                &workspace_of(planned),
                &planned.before,
            );
            repositories.extend(undo.iter().map(|_| planned.repository.name.clone()));
            steps.extend(undo);
        }
        if steps.is_empty() {
            return Ok(());
        }
        self.queue_undo(steps, repositories)
    }

    /// Starts the children of `approving` with their workspaces, records the decision and wakes the
    /// orchestrator, as [`approve_proposal`](Self::approve_proposal) describes; returns the
    /// children's sessions in order. A session that is no orchestrator proposed one sibling, and is
    /// woken with the `session started` prompt instead. When a child cannot be started, what git
    /// made for the children not created yet is undone.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator does not exist and
    /// [`AppError::Backend`] when the backend cannot queue a command.
    fn start_children(&mut self, approving: Approving) -> Result<Vec<SessionId>, AppError> {
        let Approving {
            session,
            proposal,
            children,
            titles,
            plans,
        } = approving;
        let mut created = 0;
        let approved = match self.start_each(&session, &children, &titles, &plans, &mut created) {
            Ok(approved) => approved,
            Err(error) => {
                let unmade: Vec<Planned> = plans.into_iter().skip(created).flatten().collect();
                // The failure that is returned matters more than whether its undo queued.
                drop(self.undo_split(&unmade));
                return Err(error);
            }
        };
        let started = approved.iter().map(|child| child.session.clone()).collect();
        let wake = match approved.as_slice() {
            [sibling] if !self.session(&session)?.role.is_orchestrator() => {
                session_started_prompt(sibling)
            }
            _ => children_started_prompt(&approved),
        };
        self.decide(session, proposal, Decision::Approved(approved), wake)?;
        Ok(started)
    }

    /// Creates and prompts each of `children` as a child of `session`, titled from `titles`
    /// and working in the workspace its plan in `plans` makes; `created` counts the sessions
    /// created so far. Each child's proposed prompt starts its first turn, so it becomes the
    /// child's first prompt. When `session` is no orchestrator, each is a top-level session
    /// instead, whose first prompt is the proposed one after the note that names `session`.
    ///
    /// # Errors
    ///
    /// As [`start_children`](Self::start_children).
    fn start_each(
        &mut self,
        session: &SessionId,
        children: &[ChildChoice],
        titles: &[TitleSource],
        plans: &[Option<Planned>],
        created: &mut usize,
    ) -> Result<Vec<ApprovedChild>, AppError> {
        let project = self.session(session)?.project.clone();
        let proposer = self.session(session)?;
        let sibling =
            (!proposer.role.is_orchestrator()).then(|| sibling_note(&proposer.title, session));
        let mut approved = Vec::new();
        for ((child, title_source), planned) in children.iter().zip(titles).zip(plans) {
            let workspace = planned.as_ref().map_or(Workspace::CheckedOut, workspace_of);
            // A backend no longer configured gives way to the default, whose agent does not
            // know the ids of the other's models and efforts.
            let (backend, model, effort) = if self.is_configured(&child.backend) {
                (
                    child.backend.clone(),
                    child.model.clone(),
                    child.effort.clone(),
                )
            } else {
                (self.settings.default_backend().clone(), None, None)
            };
            let id = self.create_session(
                project.clone(),
                Scope::Repository(child.repository.clone()),
                sibling.is_none().then(|| session.clone()),
                child.title.clone(),
                SessionChoices {
                    backend,
                    model,
                    effort,
                    auto_allow: child.auto_allow,
                    review: child.review,
                    title_source: *title_source,
                },
                workspace.clone(),
            )?;
            *created += 1;
            // Queued before the first prompt, so git reads the head before any turn can
            // commit. A refusal is noted in the child's transcript and must not stop the
            // split, whose other children still start.
            drop(self.queue_start_commit(&id));
            let cwd = self.session(&id)?.cwd.clone();
            let first = match &sibling {
                Some(note) => Generated::Wake(format!("{note}\n\n{}", child.prompt)),
                None => Generated::FromOrchestrator(child.prompt.clone()),
            };
            self.start_generated(&id, &first)?;
            if sibling.is_some() {
                // The turn text starts with the note, so the skill is the prompt's own.
                let skill = split_skill(&child.prompt).0;
                self.change_session(id.clone(), |started| started.skill = skill)?;
            }
            approved.push(ApprovedChild {
                session: id,
                repository: child.repository.clone(),
                prompt: child.prompt.clone(),
                title: child.title.clone(),
                auto_allow: child.auto_allow,
                mode: workspace.mode(),
                branch: workspace.branch().map(str::to_owned),
                cwd,
            });
        }
        Ok(approved)
    }

    /// Records `decision` on the orchestrator `session`'s proposal `proposal` and wakes it
    /// with `wake`. An orchestrator that waited only for its proposals, not at a gate, becomes
    /// [`Idle`](Status::Idle) first, so the wake goes out now; when older generated prompts
    /// wait for an orchestrator that is free, the oldest goes out instead and the wake queues
    /// behind them.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and [`AppError::Backend`]
    /// when the backend cannot queue the prompt.
    pub(super) fn decide(
        &mut self,
        session: SessionId,
        proposal: ProposalId,
        decision: Decision,
        wake: String,
    ) -> Result<(), AppError> {
        let decided = TranscriptRecord::ProposalDecided {
            id: proposal.clone(),
            decision,
        };
        self.apply_update(&session, &decided)?;
        if let Some(hold) = self.splits.forget(&proposal) {
            self.release(hold);
        }
        self.settings_cards.remove(&proposal);
        self.folders.hide(&Owner::Proposal(proposal.clone()));
        self.sync_probes();
        let undecided = (session, proposal);
        if let Some(live) = self.live_mut(&undecided.0) {
            live.proposals.remove(&undecided.1);
            live.configurations.remove(&undecided.1);
        }
        let (session, _) = undecided;
        let waited_for_proposals = self.session(&session)?.status == Status::WaitingForYou
            && self.waiting_permissions(&session).is_empty()
            && !self.awaits_decision(&session)
            && self.gate_open(&session).is_none();
        if waited_for_proposals {
            self.set_status(session.clone(), Status::Idle)?;
        }
        if !self.deliver(&session, Generated::Wake(wake))? && !self.in_turn(&session)? {
            self.deliver_next(&session)?;
        }
        Ok(())
    }

    /// Closes the undecided proposals of `session` as [superseded](Decision::Superseded),
    /// oldest first, without waking it: a prompt of the user or a newer proposal replaced
    /// them. A proposal whose approval is in flight is left to finish.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn supersede_proposals(&mut self, session: &SessionId) -> Result<(), AppError> {
        let Some(live) = self.live(session) else {
            return Ok(());
        };
        let mut undecided: Vec<ProposalId> = live.proposals.keys().cloned().collect();
        if let Some(transcript) = self.transcript(session) {
            let order: Vec<&ProposalId> =
                transcript.pending_proposals().map(|(id, _)| id).collect();
            undecided.sort_by_key(|id| order.iter().position(|pending| *pending == id));
        }
        for proposal in undecided {
            if self.check_not_approving(&proposal).is_err() {
                continue;
            }
            let superseded = TranscriptRecord::ProposalDecided {
                id: proposal.clone(),
                decision: Decision::Superseded,
            };
            self.apply_update(session, &superseded)?;
            if let Some(hold) = self.splits.forget(&proposal) {
                self.release(hold);
            }
            self.folders.hide(&Owner::Proposal(proposal.clone()));
            self.sync_probes();
            if let Some(live) = self.live_mut(session) {
                live.proposals.remove(&proposal);
            }
        }
        Ok(())
    }

    /// Records the proposal of the checked `children` in `session`'s transcript and among the
    /// undecided proposals; it supersedes the session's older undecided ones.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn record_proposal(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedChild>,
    ) -> Result<(), AppError> {
        self.supersede_proposals(session)?;
        let id = self.ids.proposal();
        let proposal = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: children.clone(),
        };
        self.apply_update(session, &proposal)?;
        self.live_entry(session).proposals.insert(id, children);
        Ok(())
    }

    /// Records the proposal of the checked new settings of `children` in `session`'s
    /// transcript and among the undecided proposals.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn record_settings_proposal(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedSettings>,
    ) -> Result<ProposalId, AppError> {
        let id = self.ids.proposal();
        let proposal = TranscriptRecord::SettingsProposed {
            id: id.clone(),
            children: children.clone(),
        };
        self.apply_update(session, &proposal)?;
        self.live_entry(session)
            .configurations
            .insert(id.clone(), children);
        Ok(id)
    }

    /// Whether the session has a proposal the user has not decided yet.
    pub(super) fn awaits_decision(&self, session: &SessionId) -> bool {
        self.live(session)
            .is_some_and(|live| !live.proposals.is_empty() || !live.configurations.is_empty())
    }
}
