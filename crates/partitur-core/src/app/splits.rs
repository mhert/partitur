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
//! Before it is recorded, a proposal is checked, whether an orchestrator made it with
//! `propose_children` or a session with `propose_session`: one without children is refused,
//! and so is one with a child in a repository that is not one an orchestrator in the project
//! works on, or with a blank prompt. A blank title is derived from the prompt. A refused
//! proposal records nothing. A `propose_session` call always proposes exactly one child.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::AppError;
use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::probes::ModelDemand;
use super::split::Approving;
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

/// A fresh reading of an approval that waits for the folders it asked about: the approval,
/// git's answers and the hold that keeps its repositories busy meanwhile.
pub(super) type HeldApproval = (Approving, Vec<Result<GitAnswer, GitError>>, GitRequestId);

/// The approval cards of the undecided proposals, and the readings their checks asked for.
#[derive(Debug, Default)]
pub(super) struct Splits {
    /// The card of each undecided proposal a check made one for, by proposal.
    cards: HashMap<ProposalId, Card>,
    /// The readings of the cards that git has not answered yet, by their request.
    readings: HashMap<GitRequestId, Reading>,
}

/// The approval card state of one undecided proposal.
#[derive(Debug)]
struct Card {
    /// The session that proposed it.
    session: SessionId,
    /// What git answered about each child repository read so far, by folder.
    reads: HashMap<PathBuf, RepoState>,
    /// The git request of the approval in flight, `None` while none is.
    approving: Option<GitRequestId>,
    /// Why the last approval failed.
    error: Option<String>,
    /// The questions whether the children's worktree folders exist that the approval in
    /// flight asked when pressed, while they are unanswered.
    checking: Vec<FilesRequestId>,
    /// The fresh reading of the repositories the approval in flight got while `checking` was
    /// not empty: the approval, git's answers and the hold that keeps the repositories busy
    /// meanwhile.
    checked: Option<HeldApproval>,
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
            checked: None,
            rows: Vec::new(),
        }
    }

    /// The hold of the fresh reading the card parked, if any.
    fn hold(&self) -> Option<GitRequestId> {
        self.checked.as_ref().map(|(_, _, hold)| *hold)
    }
}

/// A reading of a card's repositories that git has not answered yet.
#[derive(Debug)]
struct Reading {
    /// The proposal whose card asked.
    proposal: ProposalId,
    /// The repositories read, in the order of the queries.
    repositories: Vec<PathBuf>,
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
        busy: &dyn Fn(&Path) -> bool,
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
        let mut unread: Vec<PathBuf> = Vec::new();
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
    /// `project` with its `settings`, against what `context` reads.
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
    pub(super) fn forget_failed_reads(&mut self, freed: &[PathBuf]) {
        for card in self.cards.values_mut() {
            card.reads.retain(|repository, state| {
                !(matches!(state, RepoState::Failed(_)) && freed.contains(repository))
            });
        }
    }

    /// Drops the card of `proposal`, with the readings it waits for, and hands out the hold
    /// of the fresh reading its approval parked, to be released.
    pub(super) fn forget(&mut self, proposal: &ProposalId) -> Option<GitRequestId> {
        self.readings
            .retain(|_, reading| reading.proposal != *proposal);
        self.cards.remove(proposal).and_then(|card| card.hold())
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
        self.cards.values().filter_map(Card::hold).collect()
    }

    /// Whether no proposal has a card.
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    /// What the rows of the checked cards want: one [`ModelDemand`] per row, in the order the
    /// [`probes`](super::probes) module describes: the cards of `shown`, the session shown, in
    /// `order`, its undecided proposals, first, then the others by session and proposal.
    /// `project_of` gives the project of a proposer that exists in an open project; the cards
    /// of the others want nothing, nor do the rows on a backend that is not `configured`.
    pub(super) fn demand(
        &self,
        shown: Option<&SessionId>,
        order: &[&ProposalId],
        project_of: &dyn Fn(&SessionId) -> Option<ProjectId>,
        configured: &dyn Fn(&BackendId) -> bool,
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
                    .filter(|row| configured(&row.backend))
                    .map(move |row| ModelDemand {
                        backend: row.backend.clone(),
                        project: project.clone(),
                        repository: row.repository.clone(),
                        model: row.model.clone(),
                    })
            })
            .collect()
    }

    /// The approval of `proposal` is in flight under `request`, its error is cleared, and it
    /// waits for the answers to `checking`. Kept for the approval in `split`
    /// until it moves here.
    pub(super) fn approval_started(
        &mut self,
        proposal: &ProposalId,
        request: GitRequestId,
        checking: Vec<FilesRequestId>,
    ) {
        if let Some(card) = self.cards.get_mut(proposal) {
            card.approving = Some(request);
            card.error = None;
            card.checking = checking;
        }
    }

    /// The approval of `proposal` is in flight under `request` now. Kept for the approval in
    /// `split` until it moves here.
    pub(super) fn set_approving(&mut self, proposal: &ProposalId, request: GitRequestId) {
        if let Some(card) = self.cards.get_mut(proposal) {
            card.approving = Some(request);
        }
    }

    /// Takes in the answer to the folder question `request`: every approval that asked it
    /// waits for it no more, and the fresh readings of those that wait for no other answer
    /// are handed out. Kept for the approval in `split`
    /// until it moves here.
    pub(super) fn folder_answered(&mut self, request: FilesRequestId) -> Vec<HeldApproval> {
        let mut ready = Vec::new();
        for card in self.cards.values_mut() {
            card.checking.retain(|asked| *asked != request);
            // A reading is held only while questions are unanswered.
            if card.checking.is_empty() {
                ready.extend(card.checked.take());
            }
        }
        ready
    }

    /// Whether the approval of `proposal` still waits for answers about its folders. Kept for the approval
    /// in `split` until it moves here.
    pub(super) fn waits_for_folders(&self, proposal: &ProposalId) -> bool {
        self.cards
            .get(proposal)
            .is_some_and(|card| !card.checking.is_empty())
    }

    /// Parks `held`, the fresh reading of the approval of `proposal`, until its folders are
    /// answered. Kept for the approval in `split`
    /// until it moves here.
    pub(super) fn park(&mut self, proposal: &ProposalId, held: HeldApproval) {
        if let Some(card) = self.cards.get_mut(proposal) {
            card.checked = Some(held);
        }
    }

    /// The card of `proposal` takes the fresh reading `answers` of `repositories`, in order.
    /// Kept for the approval in `split`
    /// until it moves here.
    pub(super) fn take_fresh(
        &mut self,
        proposal: &ProposalId,
        repositories: Vec<PathBuf>,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        if let Some(card) = self.cards.get_mut(proposal) {
            let mut answers = answers.into_iter();
            for repository in repositories {
                card.reads.insert(repository, repo_state(answers.next()));
            }
        }
    }

    /// Ends the approval of `proposal` in flight, with the reason it failed, if any; the
    /// proposal's repositories are read again by the next check, and the hold of a parked
    /// fresh reading is handed out. Kept for the approval in `split`
    /// until it moves here.
    pub(super) fn end(
        &mut self,
        proposal: &ProposalId,
        error: Option<String>,
    ) -> Option<GitRequestId> {
        let card = self.cards.get_mut(proposal)?;
        card.approving = None;
        card.reads.clear();
        card.error = error;
        card.checking.clear();
        card.checked.take().map(|(_, _, hold)| hold)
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
