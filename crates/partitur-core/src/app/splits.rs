//! The approval cards of proposed splits: what git answered about the repositories of each
//! undecided proposal's children, the rows its card checked last, and where its approval
//! stands.
//!
//! The approval card of a proposed split gives every child branch settings of its own, which
//! start from the orchestrator's. Each child is checked in its own repository, which offers it
//! every mode the new-session sheet offers a repository session, existing branches included:
//! the repositories of the children that do not work as they are are read once per proposal,
//! in the background, and read again after an approval ended. A Checked-out child needs no
//! reading. A repository busy with a changing request is not read until it is free, so the
//! reading shows what that request left; its children are loading meanwhile. A reading that
//! failed, or that git refused, is kept and shown until the user changes the card, which reads
//! it again, or until a changing request in its repository ends. An answer for a reading the
//! card no longer waits for, or for a card that is gone, changes nothing.
//!
//! The card is kept by proposal. Each reading out is kept by its git request, with the
//! proposal and the repositories it reads, so its answers reach the card that asked.
//!
//! Approving a split is all or nothing: the git work of every child runs first, as one
//! request, and only once all of it succeeded are the children started; when a step fails,
//! only what the approval made is undone, so a branch or worktree that existed before is left,
//! and the proposal stays undecided. A child that reuses a worktree, or works on the branch its
//! main checkout has, needs no git work; when no child needs any, the children start at once.
//! Otherwise the repositories are read again first, and the git work is planned from that fresh
//! reading; when the approval asked whether the new worktree folders exist, the fresh reading
//! waits for the last of those answers and is checked exactly once, whichever arrives first.
//! The one-row card of a session's proposed sibling works the same way.
//!
//! The card and the approval are kept apart. The card says whether an approval is in flight,
//! why the last one failed and which folder answers it waits for. The approval itself, while
//! its fresh reading or its run is out, is kept by that git request, with everything needed to
//! finish it, so its answer is handled the same whether the card still exists or not: a fresh
//! reading for a card that is gone is dropped, and a run whose card is gone still hands out
//! what it made, to be undone.
//!
//! Before it is recorded, a proposal is checked, whether an orchestrator made it with
//! `propose_children` or a session with `propose_session`: one without children is refused,
//! and so is one with a child in a repository that is not one an orchestrator in the project
//! works on, or with a blank prompt. A blank title is derived from the prompt. A refused
//! proposal records nothing. A `propose_session` call always proposes exactly one child.

use std::collections::HashMap;

use super::AppError;
use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::probes::ModelDemand;
use super::sessions::Sessions;
use super::settings::Settings;
use super::transcripts::Transcripts;
use super::undecided::pending_order;
use super::workspace::{
    CheckedChild, Context, Planned, RepoState, SplitChild, check_children, create_steps,
    is_loading, repo_state,
};
use crate::backend::ProposedChild;
use crate::files::FilesRequestId;
use crate::git::{GitAnswer, GitError, GitQuery, GitStep};
use crate::ids::{
    BackendId, ConfigValueId, GitRequestId, ProjectId, ProposalId, RepositoryId, SessionId,
};
use crate::machine_path::MachinePath;
use crate::orchestrator::orchestrated_repositories;
use crate::project::{Project, Repository};
use crate::proposal_settings::{Picked, Suggested};
use crate::review::ReviewMode;
use crate::session::{BranchChoice, BranchMode, TitleSource, title_from_prompt};
use crate::settings::ProjectSettings;
use crate::view_model::ApprovalView;

#[cfg(test)]
mod tests;

/// The answer to a `propose_children` call without children.
const NO_CHILDREN: &str = "propose_children needs at least one child";

/// Why a split cannot be approved while a child's repository has not been read yet.
const STILL_LOADING: &str = "the branches are still loading";

/// One child as the approval card leaves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildChoice {
    /// The repository the child works in.
    pub repository: RepositoryId,
    /// The child's first prompt.
    pub prompt: String,
    /// The child's display title; a blank one is derived from the prompt.
    pub title: String,
    /// Whether the child grants permission requests without asking.
    pub auto_allow: bool,
    /// When the child's commits are shown for review; the card starts it at the proposer's.
    pub review: ReviewMode,
    /// How the child uses its repository's git; the card starts it at the orchestrator's
    /// [`child_defaults`](crate::Session::child_defaults).
    pub branch: BranchChoice,
    /// The backend the child runs on.
    pub backend: BackendId,
    /// The model the child runs; `None` for its agent's default.
    pub model: Option<ConfigValueId>,
    /// The model's effort; `None` for its agent's default.
    pub effort: Option<ConfigValueId>,
    /// The settings the proposer suggested, as it named them.
    pub suggested: Suggested,
    /// Which settings the user picked on the card.
    pub picked: Picked,
}

/// What [`App::approve_proposal`](crate::App::approve_proposal) did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    /// The children were started, these sessions in order.
    Started(Vec<SessionId>),
    /// The git work of the children is queued; the children start once all of it succeeded.
    Pending,
}

/// An approval on its way: the split, its children as approved, and each child's git work,
/// `None` for a child that works in its main checkout as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Approving {
    /// The orchestrator.
    pub(super) session: SessionId,
    /// The proposal approved.
    pub(super) proposal: ProposalId,
    /// The children, blank titles derived from the prompts.
    pub(super) children: Vec<ChildChoice>,
    /// Where each child's title comes from, in child order.
    pub(super) titles: Vec<TitleSource>,
    /// The git work of each child, in child order.
    pub(super) plans: Vec<Option<Planned>>,
}

impl Approving {
    /// The repositories the children's git work happens in, each once, in child order; a
    /// reused worktree needs no git work.
    fn repositories(&self) -> Vec<MachinePath> {
        let mut repositories: Vec<MachinePath> = Vec::new();
        for planned in self.changes() {
            if !repositories.contains(&planned.repository.path) {
                repositories.push(planned.repository.path.clone());
            }
        }
        repositories
    }

    /// The git work of the children that makes or changes something, in child order.
    fn changes(&self) -> impl Iterator<Item = &Planned> {
        self.plans
            .iter()
            .flatten()
            .filter(|planned| planned.changes())
    }
}

/// The fresh reading an approval asks for: the reading, the repositories it keeps busy from
/// the press, and the new worktree folders to ask about now, in child order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApprovalAsk {
    /// The reading.
    pub(super) ask: GitAsk,
    /// The repositories it keeps busy.
    pub(super) held: Vec<MachinePath>,
    /// The worktree folders the approval makes, to ask whether they exist.
    pub(super) worktrees: Vec<MachinePath>,
}

/// What pressing Approve comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Approve {
    /// No child needs git work: start the children now.
    Start(Approving),
    /// Ask git for the fresh reading.
    Check(ApprovalAsk),
}

/// The git work of an approval: the steps to run under the id their outcome comes back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SplitRun {
    /// The id the outcome comes back under.
    pub(super) request: GitRequestId,
    /// The steps, run in this order: every fetch first, then each child's step.
    pub(super) steps: Vec<GitStep>,
}

/// What came of an approval's fresh reading.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CheckAnswered {
    /// No approval waits for the reading, or its card is gone: nothing to do.
    Nothing,
    /// The reading waits for the folder answers: hold `repositories` meanwhile and tell the
    /// hold with [`parked`](Splits::parked).
    Park {
        /// The reading.
        request: GitRequestId,
        /// The repositories to keep busy.
        repositories: Vec<MachinePath>,
    },
    /// The card of `proposal` took the reading: go on with the approval.
    Read {
        /// The proposal approved.
        proposal: ProposalId,
    },
}

/// An approval whose fresh reading may go on now, its last folder answer in: release `hold`,
/// when there is one, then go on with the approval of `proposal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ready {
    /// The proposal approved.
    pub(super) proposal: ProposalId,
    /// The hold that kept its repositories busy while the reading waited.
    pub(super) hold: Option<GitRequestId>,
}

/// What came of planning an approval again from its fresh reading.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Replanned {
    /// Run the git work.
    Run(SplitRun),
    /// The approval ended.
    Ended,
}

/// What came of an approval's git work: the approval, what the steps that ran made, in child
/// order, and whether a step failed.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ran {
    /// The approval, with the work planned from the fresh reading.
    pub(super) approving: Approving,
    /// What the steps that ran made, in child order.
    pub(super) made: Vec<Planned>,
    /// Whether a step failed.
    pub(super) failed: bool,
}

impl Ran {
    /// What follows the run, as one value: when a step failed, or the orchestrator is no
    /// longer [live](Sessions::is_live) in `sessions` (archived or gone), what the run made is
    /// undone; else the children start.
    pub(super) fn follow_up(self, sessions: &Sessions) -> AfterRun {
        if self.failed || !sessions.is_live(&self.approving.session) {
            return AfterRun::Undo(self.made);
        }
        AfterRun::Start(self.approving)
    }
}

/// What follows an approval's git work once it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AfterRun {
    /// Undo what the run made, in child order as given.
    Undo(Vec<Planned>),
    /// Start the children of the approval.
    Start(Approving),
}

/// Why the card of a split takes no decision while its approval is in flight
/// ([`Splits::is_approving`]).
pub(super) const BEING_APPROVED: &str = "the split is being approved";

/// The approval cards of the undecided proposals, and the readings their checks asked for.
#[derive(Debug, Default)]
pub(super) struct Splits {
    /// The card of each undecided proposal a check made one for, by proposal.
    cards: HashMap<ProposalId, Card>,
    /// The readings of the cards that git has not answered yet, by their request.
    readings: HashMap<GitRequestId, Reading>,
    /// The approvals whose fresh reading or run is out, or whose fresh reading waits to be
    /// planned from, by that git request.
    approvals: HashMap<GitRequestId, InFlight>,
}

/// The approval card state of one undecided proposal.
#[derive(Debug)]
struct Card {
    /// The session that proposed it.
    session: SessionId,
    /// What git answered about each child repository read so far, by folder.
    reads: HashMap<MachinePath, RepoState>,
    /// The git request of the approval's fresh reading, set when git accepted that reading and
    /// kept until the approval ends, `None` while no approval is in flight. While the run is
    /// out, under a request of its own that only `approvals` knows, it still names the
    /// reading's request, which no approval answers to any more; it then only says that the
    /// card is approving.
    approving: Option<GitRequestId>,
    /// Why the last approval failed.
    error: Option<String>,
    /// The questions whether the children's worktree folders exist that the approval in
    /// flight asked when pressed, while they are unanswered.
    checking: Vec<FilesRequestId>,
    /// The children of the last check that succeeded, whose model lists the card wants.
    rows: Vec<ChildChoice>,
}

impl Card {
    /// A card of `session` with nothing read and no approval.
    fn new(session: SessionId) -> Self {
        Self {
            session,
            reads: HashMap::new(),
            approving: None,
            error: None,
            checking: Vec::new(),
            rows: Vec::new(),
        }
    }

    /// Takes the fresh reading `answers` of `repositories`, in order.
    fn take_fresh(
        &mut self,
        repositories: Vec<MachinePath>,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let mut answers = answers.into_iter();
        for repository in repositories {
            self.reads.insert(repository, repo_state(answers.next()));
        }
    }
}

/// An approval whose fresh reading or run is out, or whose fresh reading waits.
#[derive(Debug)]
struct InFlight {
    /// The approval: as the card showed it until it is planned from the fresh reading.
    approving: Approving,
    /// How far it is.
    stage: Stage,
}

/// How far an approval in flight is.
#[derive(Debug)]
enum Stage {
    /// Its fresh reading was handed out; the router has not said yet whether git took it.
    Asked,
    /// Git took the fresh reading.
    Reading,
    /// The fresh reading arrived while folder answers were out.
    Parked {
        /// Git's answers.
        answers: Vec<Result<GitAnswer, GitError>>,
        /// The hold that keeps the repositories busy meanwhile, `None` until the router has
        /// drawn it.
        hold: Option<GitRequestId>,
    },
    /// The fresh reading is in and waits to be planned from.
    Read {
        /// Git's answers when the card has not taken them yet.
        answers: Option<Vec<Result<GitAnswer, GitError>>>,
    },
    /// The git work was handed out, or git took it.
    Run {
        /// How many fetch steps come before the steps that make something.
        fetches: usize,
    },
}

impl Stage {
    /// The hold of a parked reading, if any.
    fn hold(&self) -> Option<GitRequestId> {
        match self {
            Self::Parked { hold, .. } => *hold,
            Self::Asked | Self::Reading | Self::Read { .. } | Self::Run { .. } => None,
        }
    }
}

/// A reading of a card's repositories that git has not answered yet.
#[derive(Debug)]
struct Reading {
    /// The proposal whose card asked.
    proposal: ProposalId,
    /// The repositories read, in the order of the queries.
    repositories: Vec<MachinePath>,
}

impl Splits {
    /// Makes the card of `proposal`, proposed by `session`, when it has none, and returns the
    /// reading a check of `children` needs: with `retry` the readings that failed are dropped
    /// first; then the repositories of the children that are not Checked-out, not read or
    /// being read yet and not `busy` are collected, each once, in child order. When there are
    /// any, they are loading from now on, and one `Inspect` per repository is returned under a
    /// new id of `ids`; `None` when nothing needs reading.
    #[expect(
        clippy::too_many_arguments,
        reason = "the check of a card reads the proposal, its project and children, the retry \
                  wish, the busy repositories and the ids, none of which belong together"
    )]
    pub(super) fn unread(
        &mut self,
        session: &SessionId,
        proposal: &ProposalId,
        project: &Project,
        children: &[ChildChoice],
        retry: bool,
        busy: &dyn Fn(&MachinePath) -> bool,
        ids: &mut Ids,
    ) -> Option<GitAsk> {
        let card = self
            .cards
            .entry(proposal.clone())
            .or_insert_with(|| Card::new(session.clone()));
        if retry {
            card.reads
                .retain(|_, state| !matches!(state, RepoState::Failed(_)));
        }
        let mut unread: Vec<MachinePath> = Vec::new();
        for child in children
            .iter()
            .filter(|child| child.branch.mode != BranchMode::CheckedOut)
        {
            if let Some(repository) = child_repository(project, &child.repository)
                && !card.reads.contains_key(&repository.path)
                && !unread.contains(&repository.path)
                && !busy(&repository.path)
            {
                unread.push(repository.path.clone());
            }
        }
        if unread.is_empty() {
            return None;
        }
        let request = ids.git(GitOwner::SplitInspect);
        for repository in &unread {
            card.reads
                .insert(repository.clone(), RepoState::Loading(request));
        }
        let queries = unread.iter().cloned().map(GitQuery::Inspect).collect();
        self.readings.insert(
            request,
            Reading {
                proposal: proposal.clone(),
                repositories: unread,
            },
        );
        Some(GitAsk { request, queries })
    }

    /// Takes in that git refused `ask`, a reading [`unread`](Self::unread) returned: the
    /// repositories that still wait for it show `error` as their failure.
    pub(super) fn inspect_refused(&mut self, ask: &GitAsk, error: &str) {
        let Some(reading) = self.readings.remove(&ask.request) else {
            return;
        };
        let Some(card) = self.cards.get_mut(&reading.proposal) else {
            return;
        };
        for repository in reading.repositories {
            if card
                .reads
                .get(&repository)
                .is_some_and(|state| is_loading(state, ask.request))
            {
                card.reads
                    .insert(repository, RepoState::Failed(error.to_owned()));
            }
        }
    }

    /// Takes in the `answers` git gave to the reading `request`: each repository it read takes
    /// its answer where its card still waits for this request there. A reading nobody waits
    /// for, or whose card is gone, changes nothing.
    pub(super) fn inspected(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let Some(reading) = self.readings.remove(&request) else {
            return;
        };
        let Some(card) = self.cards.get_mut(&reading.proposal) else {
            return;
        };
        let mut answers = answers.into_iter();
        for repository in reading.repositories {
            let answer = answers.next();
            if card
                .reads
                .get(&repository)
                .is_some_and(|state| is_loading(state, request))
            {
                card.reads.insert(repository, repo_state(answer));
            }
        }
    }

    /// Checks every child of `children` with what the card of `proposal` has read so far, in
    /// `project` with its `settings`, against what `context` reads. Children may share the
    /// worktree an existing branch has, and each one's note names the other children and the
    /// sessions working there.
    pub(super) fn check(
        &self,
        proposal: &ProposalId,
        project: &Project,
        settings: &ProjectSettings,
        children: &[ChildChoice],
        context: &Context<'_>,
    ) -> Vec<CheckedChild> {
        let unread = HashMap::new();
        let reads = self.cards.get(proposal).map_or(&unread, |card| &card.reads);
        let children: Vec<SplitChild<'_>> = children
            .iter()
            .map(|child| SplitChild {
                id: &child.repository,
                repository: child_repository(project, &child.repository),
                choice: &child.branch,
                title: if child.title.trim().is_empty() {
                    title_from_prompt(&child.prompt)
                } else {
                    child.title.clone()
                },
            })
            .collect();
        check_children(project, settings, &children, reads, context)
    }

    /// Keeps `children`, which a card of `proposal` just checked, as the card's rows; a
    /// proposal without a card keeps none.
    pub(super) fn keep_rows(&mut self, proposal: &ProposalId, children: &[ChildChoice]) {
        if let Some(card) = self.cards.get_mut(proposal) {
            card.rows = children.to_vec();
        }
    }

    /// Forgets the failed readings of `freed`, repositories no changing request keeps busy any
    /// more, so the next check of a card reads them again.
    pub(super) fn forget_failed_reads(&mut self, freed: &[MachinePath]) {
        for card in self.cards.values_mut() {
            card.reads.retain(|repository, state| {
                !(matches!(state, RepoState::Failed(_)) && freed.contains(repository))
            });
        }
    }

    /// Drops the card of `proposal`, with the readings it waits for and its approval, and hands
    /// out the hold of the fresh reading its approval parked, to be released. A run is spared:
    /// the card does not name its request, so dropping the card's approval never reaches it,
    /// and a run whose card is gone still hands out what it made once it has run.
    pub(super) fn forget(&mut self, proposal: &ProposalId) -> Option<GitRequestId> {
        self.readings
            .retain(|_, reading| reading.proposal != *proposal);
        let card = self.cards.remove(proposal)?;
        self.drop_approval(card.approving)
    }

    /// Drops the cards of the sessions in `family`, with the readings they wait for, and hands
    /// out each card's proposal with the hold of the fresh reading its approval parked.
    pub(super) fn forget_of(
        &mut self,
        family: &[SessionId],
    ) -> Vec<(ProposalId, Option<GitRequestId>)> {
        let gone: Vec<ProposalId> = self
            .cards
            .iter()
            .filter(|(_, card)| family.contains(&card.session))
            .map(|(proposal, _)| proposal.clone())
            .collect();
        gone.into_iter()
            .map(|proposal| {
                let hold = self.forget(&proposal);
                (proposal, hold)
            })
            .collect()
    }

    /// Whether `proposal` has a card.
    #[cfg(test)]
    pub(super) fn has(&self, proposal: &ProposalId) -> bool {
        self.cards.contains_key(proposal)
    }

    /// Whether `session` proposed a card.
    #[cfg(test)]
    pub(super) fn any_of(&self, session: &SessionId) -> bool {
        self.cards.values().any(|card| card.session == *session)
    }

    /// Whether the approval of `proposal` is in flight.
    pub(super) fn is_approving(&self, proposal: &ProposalId) -> bool {
        self.cards
            .get(proposal)
            .is_some_and(|card| card.approving.is_some())
    }

    /// Those of `proposals` whose approval is not in flight, in their order.
    pub(super) fn not_approving(&self, proposals: Vec<ProposalId>) -> Vec<ProposalId> {
        proposals
            .into_iter()
            .filter(|proposal| !self.is_approving(proposal))
            .collect()
    }

    /// Where the approval of one of `session`'s proposals stands, when one is in flight or
    /// failed last; an approval in flight comes first.
    pub(super) fn approval_view(&self, session: &SessionId) -> Option<ApprovalView> {
        self.cards
            .iter()
            .filter(|(_, card)| {
                card.session == *session && (card.approving.is_some() || card.error.is_some())
            })
            .map(|(proposal, card)| ApprovalView {
                proposal: proposal.clone(),
                pending: card.approving.is_some(),
                error: card.error.clone(),
            })
            .max_by_key(|view| view.pending)
    }

    /// The holds the cards keep on their repositories while their approvals wait for the
    /// answers about the worktree folders.
    #[cfg(test)]
    pub(super) fn holds(&self) -> Vec<GitRequestId> {
        self.cards
            .values()
            .filter_map(|card| card.approving)
            .filter_map(|request| self.approvals.get(&request))
            .filter_map(|approval| approval.stage.hold())
            .collect()
    }

    /// Whether no proposal has a card and no reading or approval is in flight.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.cards.is_empty() && self.readings.is_empty() && self.approvals.is_empty()
    }

    /// How many approvals are in flight, whether or not their cards exist.
    #[cfg(test)]
    pub(super) fn approvals_out(&self) -> usize {
        self.approvals.len()
    }

    /// What the rows of the checked cards want, as [`demand`](Self::demand) orders and skips
    /// them: the session shown is the current one of `sessions`, the order of its proposals is
    /// the [pending order](pending_order) of its transcript in `transcripts`, `project_of` is
    /// [`Sessions::open_project_of`] and a backend is configured when `settings` has it on the
    /// machine the card's project is on.
    pub(super) fn card_demand(
        &self,
        sessions: &Sessions,
        transcripts: &Transcripts,
        settings: &Settings,
    ) -> Vec<ModelDemand> {
        let shown = sessions.current();
        let order = pending_order(shown.and_then(|session| transcripts.get(session)));
        self.demand(
            shown,
            &order,
            &|session| sessions.open_project_of(session).cloned(),
            &|project, backend| settings.has_backend(sessions.machine_of(project), backend),
        )
    }

    /// What the rows of the checked cards want: one [`ModelDemand`] per row, in the order the
    /// [`probes`](super::probes) module describes: the cards of `shown`, the session shown, in
    /// `order`, its undecided proposals, first, then the others by session and proposal.
    /// `project_of` gives the project of a proposer that exists in an open project; the cards
    /// of the others want nothing, nor do the rows on a backend that is not `configured` for their
    /// card's project.
    fn demand(
        &self,
        shown: Option<&SessionId>,
        order: &[&ProposalId],
        project_of: &dyn Fn(&SessionId) -> Option<ProjectId>,
        configured: &dyn Fn(&ProjectId, &BackendId) -> bool,
    ) -> Vec<ModelDemand> {
        let mut cards: Vec<(&ProposalId, &Card, ProjectId)> = self
            .cards
            .iter()
            .filter_map(|(proposal, card)| Some((proposal, card, project_of(&card.session)?)))
            .collect();
        cards.sort_by_cached_key(|(proposal, card, _)| {
            let current = Some(&card.session) == shown;
            // Only the current session's proposals are in `order`.
            let position = order.iter().position(|pending| pending == proposal);
            (
                !current,
                position.unwrap_or(usize::MAX),
                card.session.to_string(),
                proposal.to_string(),
            )
        });
        cards
            .into_iter()
            .flat_map(|(_, card, project)| {
                card.rows
                    .iter()
                    .filter(|row| configured(&project, &row.backend))
                    .map(|row| ModelDemand {
                        backend: row.backend.clone(),
                        project: project.clone(),
                        repository: row.repository.clone(),
                        model: row.model.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Presses Approve on the proposal `proposal` of `session`, whose `children`, titled from
    /// `titles`, the card checked as `checked`. A child with a problem, or one whose repository
    /// has not been read yet, refuses the approval. When no child needs git work, the approval
    /// starts at once; otherwise the fresh reading of the children's repositories is asked for,
    /// each once, in child order, under a new id of `ids`, and recorded as asked, so the card is
    /// approving only once git took it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::InvalidChildren`] with the first child's problem, or with `the
    /// branches are still loading`; nothing changes then.
    pub(super) fn approve(
        &mut self,
        session: SessionId,
        proposal: ProposalId,
        children: Vec<ChildChoice>,
        titles: Vec<TitleSource>,
        checked: Vec<CheckedChild>,
        ids: &mut Ids,
    ) -> Result<Approve, AppError> {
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
        let held = approving.repositories();
        if held.is_empty() {
            return Ok(Approve::Start(approving));
        }
        let worktrees = approving
            .plans
            .iter()
            .flatten()
            .filter_map(|planned| planned.make.new_worktree().cloned())
            .collect();
        let ask = GitAsk {
            request: ids.git(GitOwner::ApprovalCheck),
            queries: held.iter().cloned().map(GitQuery::Inspect).collect(),
        };
        self.approvals.insert(
            ask.request,
            InFlight {
                approving,
                stage: Stage::Asked,
            },
        );
        Ok(Approve::Check(ApprovalAsk {
            ask,
            held,
            worktrees,
        }))
    }

    /// Git took the fresh reading `ask`: the card is approving, its error is cleared, and it
    /// waits for the answers to the folder questions `checking`.
    pub(super) fn check_accepted(&mut self, ask: &GitAsk, checking: Vec<FilesRequestId>) {
        let Some(approval) = self
            .approvals
            .get_mut(&ask.request)
            .filter(|approval| matches!(approval.stage, Stage::Asked))
        else {
            return;
        };
        approval.stage = Stage::Reading;
        if let Some(card) = self.cards.get_mut(&approval.approving.proposal) {
            card.approving = Some(ask.request);
            card.error = None;
            card.checking = checking;
        }
    }

    /// Git refused the fresh reading `ask`: the approval is forgotten, and the proposal stays
    /// approvable.
    pub(super) fn check_refused(&mut self, ask: &GitAsk) {
        if self
            .approvals
            .get(&ask.request)
            .is_some_and(|approval| matches!(approval.stage, Stage::Asked))
        {
            self.approvals.remove(&ask.request);
        }
    }

    /// Takes git's `answers` to the fresh reading `request`. A reading no approval waits for
    /// gives nothing, and so does one whose card is gone, which drops the approval. While
    /// folder answers are out the reading is parked, its answers kept, and its repositories
    /// are to be held; otherwise the card takes the reading, and the approval goes on.
    pub(super) fn check_answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> CheckAnswered {
        let Some(approval) = self
            .approvals
            .get_mut(&request)
            .filter(|approval| matches!(approval.stage, Stage::Reading))
        else {
            return CheckAnswered::Nothing;
        };
        let proposal = approval.approving.proposal.clone();
        let Some(card) = self
            .cards
            .get_mut(&proposal)
            .filter(|card| card.approving == Some(request))
        else {
            self.approvals.remove(&request);
            return CheckAnswered::Nothing;
        };
        let repositories = approval.approving.repositories();
        if !card.checking.is_empty() {
            approval.stage = Stage::Parked {
                answers,
                hold: None,
            };
            return CheckAnswered::Park {
                request,
                repositories,
            };
        }
        card.take_fresh(repositories, answers);
        approval.stage = Stage::Read { answers: None };
        CheckAnswered::Read { proposal }
    }

    /// The router holds the repositories of the reading `request` parked with `hold`.
    pub(super) fn parked(&mut self, request: GitRequestId, hold: GitRequestId) {
        if let Some(InFlight {
            stage: Stage::Parked { hold: parked, .. },
            ..
        }) = self.approvals.get_mut(&request)
        {
            *parked = Some(hold);
        }
    }

    /// Takes the answer to the folder question `request`: every approval that asked it waits
    /// for it no more, and each whose last folder answer this was and that has a reading
    /// parked is handed out, with the hold of that reading, to go on. The card takes the
    /// reading when the approval is [planned again](Self::replan), once the hold is released.
    pub(super) fn folder_answered(&mut self, request: FilesRequestId) -> Vec<Ready> {
        let mut ready = Vec::new();
        for (proposal, card) in &mut self.cards {
            let asked = card.checking.contains(&request);
            card.checking.retain(|question| *question != request);
            if !asked || !card.checking.is_empty() {
                continue;
            }
            let Some(approval) = card
                .approving
                .and_then(|approving| self.approvals.get_mut(&approving))
            else {
                continue;
            };
            let stage = std::mem::replace(&mut approval.stage, Stage::Reading);
            approval.stage = match stage {
                Stage::Parked { answers, hold } => {
                    ready.push(Ready {
                        proposal: proposal.clone(),
                        hold,
                    });
                    Stage::Read {
                        answers: Some(answers),
                    }
                }
                other => other,
            };
        }
        ready
    }

    /// The session that proposed `proposal`, when it has a card.
    pub(super) fn proposer(&self, proposal: &ProposalId) -> Option<&SessionId> {
        self.cards.get(proposal).map(|card| &card.session)
    }

    /// Plans the approval of `proposal` again from its fresh reading, which the card takes now
    /// when it has not yet: every child is checked against it, in `project` with its
    /// `settings`, against what `context` reads. A problem, or work that differs from what the
    /// card showed, ends the approval with the reason; otherwise the git work is handed out
    /// under a new id of `ids`, every fetch first, and recorded as asked. Nothing changes for
    /// a proposal whose approval does not wait to be planned.
    pub(super) fn replan(
        &mut self,
        proposal: &ProposalId,
        project: &Project,
        settings: &ProjectSettings,
        context: &Context<'_>,
        ids: &mut Ids,
    ) -> Replanned {
        let Some(request) = self.cards.get(proposal).and_then(|card| card.approving) else {
            return Replanned::Ended;
        };
        if !self
            .approvals
            .get(&request)
            .is_some_and(|approval| matches!(approval.stage, Stage::Read { .. }))
        {
            return Replanned::Ended;
        }
        let Some(InFlight {
            approving: pressed,
            stage: Stage::Read { answers },
        }) = self.approvals.remove(&request)
        else {
            return Replanned::Ended;
        };
        if let Some(answers) = answers
            && let Some(card) = self.cards.get_mut(proposal)
        {
            card.take_fresh(pressed.repositories(), answers);
        }
        let checked = self.check(proposal, project, settings, &pressed.children, context);
        if let Some(problem) = checked.iter().find_map(|child| child.check.problem.clone()) {
            self.end(proposal, Some(problem));
            return Replanned::Ended;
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
        if let Some(repository) = changed {
            let reason = format!(
                "{repository} changed meanwhile; check the branch settings and approve again"
            );
            self.end(proposal, Some(reason));
            return Replanned::Ended;
        }
        let approving = Approving {
            plans: fresh,
            ..pressed
        };
        let (steps, fetches) = split_steps(&approving.plans);
        let request = ids.git(GitOwner::Approve);
        self.approvals.insert(
            request,
            InFlight {
                approving,
                stage: Stage::Run { fetches },
            },
        );
        Replanned::Run(SplitRun { request, steps })
    }

    /// Git refused `run`, for `error`: the approval ends with the reason.
    pub(super) fn run_refused(&mut self, run: &SplitRun, error: &str) {
        if let Some(approval) = self.approvals.remove(&run.request) {
            self.end(&approval.approving.proposal, Some(error.to_owned()));
        }
    }

    /// Takes the outcome `result` of the git work `request`, of which `done` steps ran, `None`
    /// for a request no run waits for. The approval ends on its card, when the card still
    /// exists, with git's error if any, and is handed out with what the steps that ran made:
    /// the fetches come first and make nothing.
    pub(super) fn ran(
        &mut self,
        request: GitRequestId,
        done: usize,
        result: Result<(), GitError>,
    ) -> Option<Ran> {
        let Stage::Run { fetches } = self.approvals.get(&request)?.stage else {
            return None;
        };
        let InFlight { approving, .. } = self.approvals.remove(&request)?;
        let made: Vec<Planned> = approving
            .changes()
            .take(done.saturating_sub(fetches))
            .cloned()
            .collect();
        let error = result.err().map(|error| error.to_string());
        let failed = error.is_some();
        self.end(&approving.proposal, error);
        Some(Ran {
            approving,
            made,
            failed,
        })
    }

    /// Ends the approval of `proposal` in flight, with the reason it failed, if any; the
    /// proposal's repositories are read again by the next check. The approval it drops must
    /// hold no parked reading: a hold leaves with [`folder_answered`](Self::folder_answered)
    /// or with [`forget`](Self::forget), and every caller ends an approval that is read, ran or
    /// is already gone. A newer approval of the same proposal cannot be parked when an older
    /// run ends: a card goes only with its deleted orchestrator
    /// ([`forget_of`](Self::forget_of)) or with a decided or superseded proposal
    /// ([`forget`](Self::forget)), and neither can be checked or approved again.
    pub(super) fn end(&mut self, proposal: &ProposalId, error: Option<String>) {
        let Some(card) = self.cards.get_mut(proposal) else {
            return;
        };
        let approving = card.approving.take();
        card.reads.clear();
        card.error = error;
        card.checking.clear();
        let hold = self.drop_approval(approving);
        debug_assert!(hold.is_none(), "an ended approval holds no parked reading");
    }

    /// Drops the approval `request` of a card that ends or goes; the hold of a parked reading
    /// is handed out. A run is spared: the card names the request of the approval's fresh
    /// reading, not the run's, so `request` never reaches a run, whose outcome still hands out
    /// what it made.
    fn drop_approval(&mut self, request: Option<GitRequestId>) -> Option<GitRequestId> {
        let request = request?;
        if matches!(self.approvals.get(&request)?.stage, Stage::Run { .. }) {
            return None;
        }
        self.approvals
            .remove(&request)
            .and_then(|approval| approval.stage.hold())
    }
}

/// The children the approval card left, `children`, with blank titles derived from the
/// prompts, and where each title comes from. A title comes from the prompt, and an agent's
/// title may replace it, when the proposal derived it and the card left it as it was, or the
/// card left it blank. A title the orchestrator gave that the card left as it was is
/// [chosen](TitleSource::Chosen); every title the user changed is [given](TitleSource::Given).
///
/// `proposed` are the children as the proposal recorded them. Each card row is matched to
/// the recorded child at the same position, so once the card removes or adds a child, a row
/// may be compared with another child. A mismatch costs only the title's source: a derived
/// title left on a row that moved reads as given, and an agent's title no longer replaces it;
/// a row whose title happens to equal the derived title recorded at its position reads as
/// derived, and an agent's title may replace it.
///
/// # Errors
///
/// Returns [`AppError::InvalidChildren`] when [`checked_children`] refuses them.
pub(super) fn titled_children(
    project: &Project,
    proposed: &[ProposedChild],
    children: Vec<ChildChoice>,
) -> Result<(Vec<ChildChoice>, Vec<TitleSource>), AppError> {
    let titles = children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            let left = proposed
                .get(index)
                .filter(|recorded| recorded.title == child.title)
                .map(|recorded| recorded.title_source);
            match left {
                _ if child.title.trim().is_empty() => TitleSource::Derived,
                Some(TitleSource::Derived) => TitleSource::Derived,
                Some(_) => TitleSource::Chosen,
                None => TitleSource::Given,
            }
        })
        .collect();
    let to_check = children
        .iter()
        .map(|child| ProposedChild {
            repository: child.repository.clone(),
            prompt: child.prompt.clone(),
            title: child.title.clone(),
            title_source: TitleSource::Given,
            base: None,
            suggested: Suggested::default(),
        })
        .collect();
    let checked = checked_children(project, to_check).map_err(AppError::InvalidChildren)?;
    let children = checked
        .into_iter()
        .zip(children)
        .map(|(checked, child)| ChildChoice {
            title: checked.title,
            ..child
        })
        .collect();
    Ok((children, titles))
}

/// The repository with the id `id` among those an orchestrator in `project` works on.
pub(super) fn child_repository<'a>(
    project: &'a Project,
    id: &RepositoryId,
) -> Option<&'a Repository> {
    orchestrated_repositories(project)
        .into_iter()
        .find(|repository| repository.id == *id)
}

/// The steps of a split's git work for `plans`, with how many fetches come first: one fetch
/// for each repository and remote wanted, then each child's step that makes its branch or
/// worktree, in child order.
pub(super) fn split_steps(plans: &[Option<Planned>]) -> (Vec<GitStep>, usize) {
    let mut steps: Vec<GitStep> = Vec::new();
    let mut makes = Vec::new();
    for planned in plans.iter().flatten() {
        let mut planned_steps = create_steps(planned);
        makes.extend(planned_steps.pop());
        for fetch in planned_steps {
            if !steps.contains(&fetch) {
                steps.push(fetch);
            }
        }
    }
    let fetches = steps.len();
    steps.extend(makes);
    (steps, fetches)
}

/// The proposed `children` as they are recorded, with blank titles derived from the prompts,
/// or the text that refuses them: there is no child, a child names a repository that is not
/// one an orchestrator in `project` works on, or a child's prompt is blank.
pub(super) fn checked_children(
    project: &Project,
    children: Vec<ProposedChild>,
) -> Result<Vec<ProposedChild>, String> {
    if children.is_empty() {
        return Err(NO_CHILDREN.to_owned());
    }
    let repositories = orchestrated_repositories(project);
    (1_usize..)
        .zip(children)
        .map(|(number, mut child)| {
            if !repositories
                .iter()
                .any(|repository| repository.id == child.repository)
            {
                let names: Vec<_> = repositories
                    .iter()
                    .map(|repository| repository.name.as_str())
                    .collect();
                return Err(format!(
                    "unknown repository \"{}\"; the repositories are: {}",
                    child.repository,
                    names.join(", ")
                ));
            }
            if child.prompt.trim().is_empty() {
                return Err(format!("child {number} has an empty prompt"));
            }
            child.title_source = if child.title.trim().is_empty() {
                child.title = title_from_prompt(&child.prompt);
                TitleSource::Derived
            } else {
                TitleSource::Given
            };
            Ok(child)
        })
        .collect()
}
