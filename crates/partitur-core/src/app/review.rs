//! The part of code review the app runs for a session: recording the commit it starts from.
//!
//! A session whose [`ReviewMode`](crate::ReviewMode) is not `None`, and that is not an
//! orchestrator, has the commit of its folder read through the git port once it launches
//! (a new session, or a child the user approved). The answer is recorded as the session's
//! `StartCommit` and sets its review state, which counts its reviews from there. An
//! orchestrator never records one: its mode is only the default of its children. A failed
//! reading is reported and leaves the session without a review state.
//!
//! `request_review` asks git, in the session's folder, for the head, the uncommitted changes of
//! tracked files (untracked files never count) and the merge base of the head with the start
//! of the round, and answers the agent's call late, off the update loop. The call is refused
//! when it comes too early (uncommitted changes, no new commit), when the open review already
//! ends at the head, or when git fails, and nothing opens then. Otherwise the review opens over
//! the commits since the round's start, or since their merge base with it when history was
//! rewritten, and one that was still open is superseded. When git cannot find that merge base
//! at all, as when the start was collected after a rebase, it is asked once more for the merge
//! base with the head's parent, so the head commit alone is reviewed as rewritten history. A
//! newer request of a session answers the older one that is still waiting for git with an
//! error, and the older one's answer is then ignored. A session whose state is unknown,
//! because the reading of its start commit failed, reviews its head commit alone, and a
//! reading that arrives after a review was requested keeps the state that request started.
//!
//! The Review tab is offered for a session that is reviewed or has reviews from before, never
//! for an orchestrator. Its content is loaded off the update loop, and the UI asks
//! `review_needs_load` whether the review shown has a load yet (it may open, or the history
//! that holds it finish loading, while the tab shows). `show_review` queues the commits and
//! the diff of a scope: the review's own range, everything since the last approval (the open
//! review only; any other review shows its own range), or one commit's diff against its
//! parent (against the empty tree when that fails, as for a root commit) with the commits of
//! the review's range kept beside it. Only the latest load counts: an answer of a load that
//! another scope, review, session or retry replaced is dropped. A file of over 5 000 changed
//! lines starts folded, and every file does when the diff has over 20 000. The reviews of a
//! session are listed from its loaded history, newest first.
//!
//! An open review waits for the user: the session's turn ends waiting for you, it takes no
//! generated prompt, and a child waits for the user rather than its orchestrator. The user
//! decides it: approving sends the fixed approval as the user's prompt and closes the review
//! as approved, a prompt that starts with the change prefix closes it as changes, and any
//! other user prompt as superseded. Each closes only once the backend has taken the prompt.

use std::collections::HashSet;
use std::sync::Arc;

use super::git_work::Work;
use super::tools::DELETED_SESSION;
use super::{App, AppError};
use crate::git::{Diff, GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ReviewId, SessionId};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewScope, ReviewState};
use crate::session::Status;
use crate::tool_call::{ToolAnswer, ToolReply};
use crate::tools::REVIEWS_OFF;
use crate::transcript::{ReviewEvent, Transcript};
use crate::view_model::{PastReview, ReviewContent, ReviewView};
use crate::workflow::Decider;

/// What a user prompt that asks for changes to a reviewed range starts with; a prompt that
/// starts with it closes the open review as [`ReviewDecision::Changes`].
pub const REVIEW_CHANGES_PREFIX: &str = "Changes after review: ";

/// The prompt that approving a review sends the agent as the user's message.
pub const REVIEW_APPROVED: &str = "Review approved. Continue.";

/// The answer to `request_review` while tracked files of the session have uncommitted changes.
const UNCOMMITTED: &str = "commit or stash your changes first, then call request_review again";

/// The answer to `request_review` when the open review already ends at the head.
const ALREADY_OPEN: &str = "a review of these commits is already open";

/// The start of the range when the round's start is unknown or gone: the head's parent, so
/// the head commit alone is reviewed.
const HEAD_PARENT: &str = "HEAD^";

/// The answer to `request_review` when nothing was committed since the last review.
const NO_NEW_COMMITS: &str = "no commits since the last review";

/// The answer to a `request_review` that a newer one of the session replaced.
const SUPERSEDED: &str = "superseded by a newer request_review";

/// The answer to a `request_review` that opened a review.
const REQUESTED: &str = "review requested; end your turn now and wait for the user's decision";

/// The answer to a `request_review` whose git answers do not fit its questions.
const UNEXPECTED: &str = "git gave an unexpected answer";

/// A file with more changed lines than this starts folded in the Review tab.
const COLLAPSE_FILE_LINES: usize = 5_000;

/// When the diff has more changed lines than this, every file starts folded.
const COLLAPSE_DIFF_LINES: usize = 20_000;

/// The instructions of a session that reviews after each unit.
const EACH_UNIT_INSTRUCTIONS: &str = "<partitur-review>Commit each finished, coherent piece of work, then call request_review with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

/// The instructions of a session that reviews at the end.
const AT_END_INSTRUCTIONS: &str = "<partitur-review>When all the work is done and committed, call request_review once with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

/// What the next prompt of a session whose reviews were turned off after its instructions
/// went out starts with.
pub(crate) const REVIEWS_OFF_NOTE: &str = "<partitur-review>Reviews are off for this session now: do not call request_review.</partitur-review>";

/// What the next prompt of a session whose review mode changed to `mode` after its
/// instructions went out starts with: the instructions of the new mode, or
/// [`REVIEWS_OFF_NOTE`].
pub(super) fn review_note(mode: ReviewMode) -> &'static str {
    review_instructions(mode).unwrap_or(REVIEWS_OFF_NOTE)
}

/// The instructions a session reviewed as `mode` gets with its first prompt; `None` when it
/// is not reviewed.
#[must_use]
pub fn review_instructions(mode: ReviewMode) -> Option<&'static str> {
    match mode {
        ReviewMode::None => None,
        ReviewMode::EachUnit => Some(EACH_UNIT_INSTRUCTIONS),
        ReviewMode::AtEnd => Some(AT_END_INSTRUCTIONS),
    }
}

/// A `request_review` call waiting for git: the git request that serves it and where its
/// answer goes.
pub(super) struct PendingReview {
    /// The request whose answer opens the review; an answer of any other is stale.
    request: GitRequestId,
    /// Where the answer to the call goes.
    reply: Arc<dyn ToolReply>,
}

/// The load of the Review tab: what it was asked for, the git request that serves it and what
/// it shows meanwhile.
pub(super) struct ReviewLoad {
    /// The session whose tab asked.
    session: SessionId,
    /// The review shown.
    review: ReviewId,
    /// The scope shown.
    scope: ReviewScope,
    /// The request whose answer fills the tab; an answer of any other is stale.
    request: GitRequestId,
    /// Whether a one-commit scope already asked again as a root commit.
    as_root: bool,
    /// What the tab shows.
    content: ReviewContent,
}

/// A review of a session with what the tab shows of it.
struct Found {
    review: OpenReview,
    number: u32,
    open: bool,
    decision: Option<(ReviewDecision, Decider)>,
}

impl App {
    /// Queues the reading of the commit `session` works from, when its review is on and it
    /// is no orchestrator; does nothing otherwise.
    ///
    /// Callers queue it before the session's agent gets its first prompt, and the git port
    /// runs the reading at once on a thread of its own, so it reads the head before any turn
    /// of the agent can commit. A refusal is also noted in the session's transcript, so it is
    /// never lost even when the caller cannot report the returned error.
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
        if let Err(error) = self
            .git_work
            .query(&*self.git, &mut self.ids, work, queries)
        {
            let note =
                TranscriptRecord::Notice(format!("could not read the start commit: {error}"));
            self.apply_update(session, &note)?;
            return Err(error.into());
        }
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
        // A review requested before this answer already started the state: it stays.
        self.change_session(session.clone(), |started| {
            started
                .review_state
                .get_or_insert_with(|| ReviewState::started(sha));
        })
    }

    /// `request_review`: asks git for the head, the tracked changes and the merge base of
    /// `session`'s folder and answers through `reply` once the answers arrive; returns `None`
    /// then. A session that is not reviewed is refused at once, and nothing is asked. A request
    /// still waiting for git when a newer one comes is answered with an error.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist and
    /// [`AppError::Git`] when the git port cannot queue the request.
    pub(super) fn request_review(
        &mut self,
        session: &SessionId,
        summary: String,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        let found = self.session(session)?;
        if found.review.is_none() {
            return Ok(Some(Err(REVIEWS_OFF.to_owned())));
        }
        let folder = found.cwd.clone();
        // Without a state the start is unknown: the head commit alone is reviewed.
        let start = found
            .review_state
            .as_ref()
            .map_or_else(|| HEAD_PARENT.to_owned(), |state| state.round_start.clone());
        let queries = vec![
            GitQuery::Head(folder.clone()),
            GitQuery::TrackedChanges(folder.clone()),
            merge_base(folder, start),
        ];
        let work = Work::ReviewRequest {
            session: session.clone(),
            summary,
            earlier: Vec::new(),
        };
        let request = self
            .git_work
            .query(&*self.git, &mut self.ids, work, queries)?;
        let pending = PendingReview {
            request,
            reply: Arc::clone(reply),
        };
        if let Some(older) = self.review_requests.insert(session.clone(), pending) {
            older.reply.send(Err(SUPERSEDED.to_owned()));
        }
        Ok(None)
    }

    /// Takes the `answers` of git to the `request_review` of `session` that `request` served,
    /// whose summary is `summary`, and answers the call: with a refusal, or after opening the
    /// review. An answer of a request a newer one replaced is ignored. `earlier` holds the
    /// head and the changes a first reading gave when this request asks only for the merge
    /// base again.
    ///
    /// When git fails to find the merge base with the round's start, which a rebase whose old
    /// commits were collected or a repository of one commit cause, it is asked once more for
    /// the merge base with the head's parent; when that fails too, the call is answered with
    /// the error.
    ///
    /// # Errors
    ///
    /// Returns the error that kept the review from being recorded; the call is answered with
    /// its text.
    pub(super) fn review_request_read(
        &mut self,
        session: &SessionId,
        request: GitRequestId,
        summary: String,
        earlier: Vec<Result<GitAnswer, GitError>>,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Result<(), AppError> {
        let Some(mut pending) = self.review_requests.remove(session) else {
            return Ok(());
        };
        if pending.request != request {
            // A newer request of the session waits for its own answer.
            self.review_requests.insert(session.clone(), pending);
            return Ok(());
        }
        let mut answers = answers;
        if earlier.is_empty()
            && matches!(answers.get(2), Some(Err(GitError::Failed { .. })))
            && let Ok(found) = self.session(session)
        {
            let query = merge_base(found.cwd.clone(), HEAD_PARENT.to_owned());
            answers.truncate(2);
            let work = Work::ReviewRequest {
                session: session.clone(),
                summary,
                earlier: answers,
            };
            return match self
                .git_work
                .query(&*self.git, &mut self.ids, work, vec![query])
            {
                Ok(request) => {
                    pending.request = request;
                    self.review_requests.insert(session.clone(), pending);
                    Ok(())
                }
                Err(error) => {
                    let error = AppError::from(error);
                    pending.reply.send(Err(error.to_string()));
                    Err(error)
                }
            };
        }
        let answers = earlier.into_iter().chain(answers).collect();
        match self.open_review(session, summary, answers) {
            Ok(answer) => {
                pending.reply.send(answer);
                Ok(())
            }
            Err(error) => {
                pending.reply.send(Err(error.to_string()));
                Err(error)
            }
        }
    }

    /// Opens the review of the commits `answers` describe, or says why it does not open.
    fn open_review(
        &mut self,
        session: &SessionId,
        summary: String,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Result<ToolAnswer, AppError> {
        let Ok(found) = self.session(session) else {
            return Ok(Err(DELETED_SESSION.to_owned()));
        };
        let known = found
            .review_state
            .as_ref()
            .map(|state| state.round_start.clone());
        let (head, changes, base) = match review_read(answers) {
            Ok(read) => read,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if changes > 0 {
            return Ok(Err(UNCOMMITTED.to_owned()));
        }
        if self
            .review_open(session)
            .is_some_and(|open| open.to == head)
        {
            return Ok(Err(ALREADY_OPEN.to_owned()));
        }
        let round_start = known.unwrap_or_else(|| base.clone());
        if head == round_start {
            return Ok(Err(NO_NEW_COMMITS.to_owned()));
        }
        let rewritten = base != round_start;
        self.close_review(session, ReviewDecision::Superseded, Decider::User)?;
        let review = OpenReview {
            id: ReviewId::new(),
            from: base,
            to: head,
            summary,
            requested_at: self.clock.now(),
            rewritten,
        };
        let record = TranscriptRecord::ReviewRequested {
            review: review.clone(),
        };
        self.apply_update(session, &record)?;
        self.change_session(session.clone(), |reviewed| {
            reviewed
                .review_state
                .get_or_insert_with(|| ReviewState::started(round_start))
                .open(review);
        })?;
        Ok(Ok(REQUESTED.to_owned()))
    }

    /// Approves the review `session` waits for: the session is prompted with
    /// [`REVIEW_APPROVED`] as the user's message, as [`submit_prompt`](Self::submit_prompt)
    /// would send it, and the review closes as approved by the user once the backend has taken
    /// the command, which moves both starts to the review's end. The prompt closes an open gate
    /// and answers an open question as any user prompt does.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Archived`]
    /// when it is archived, [`AppError::UnknownBackend`] when its backend is no longer
    /// configured, [`AppError::TurnInProgress`] when it is in a turn, [`AppError::NoReview`] when
    /// no review is open and [`AppError::Backend`] when the backend cannot queue the command
    /// (nothing changes in these cases, and the review stays open).
    pub fn approve_review(&mut self, session: SessionId) -> Result<(), AppError> {
        self.check_promptable(&session)?;
        if self.review_open(&session).is_none() {
            return Err(AppError::NoReview(session));
        }
        self.start_user_turn_closing(
            &session,
            REVIEW_APPROVED,
            Vec::new(),
            &[],
            ReviewDecision::Approved,
        )
    }

    /// The open review of the selected session, when it can be approved now: it takes a user
    /// prompt, as [`approve_review`](Self::approve_review) requires. `None` otherwise, and when no session is selected.
    /// Cheap enough to ask on every frame.
    pub fn approvable_review(&self) -> Option<ReviewId> {
        let id = self.current.as_ref()?;
        let open = self.review_open(id)?;
        self.check_promptable(id).is_ok().then(|| open.id.clone())
    }

    /// Whether the selected session has a Review tab: it is reviewed, or it has reviews
    /// from before. `false` when no session is selected and for an orchestrator, whose mode
    /// is only its children's default. Cheap enough to ask on every frame.
    #[must_use]
    pub fn has_reviews(&self) -> bool {
        self.current
            .as_ref()
            .and_then(|id| self.session(id).ok())
            .is_some_and(|session| {
                !session.role.is_orchestrator()
                    && (!session.review.is_none() || session.review_state.is_some())
            })
    }

    /// Whether `session` waits for the user at a review rather than at a workflow gate: it
    /// has an open review and no open gate. `false` for a session that does not exist.
    #[must_use]
    pub fn waits_at_review(&self, session: &SessionId) -> bool {
        self.session(session).is_ok_and(|found| {
            found
                .workflow
                .as_ref()
                .is_none_or(|view| view.gate.is_none())
                && found
                    .review_state
                    .as_ref()
                    .is_some_and(|state| state.open.is_some())
        })
    }

    /// Whether the review of its commits is all `session` waits for you for: it waits for
    /// you with a review open, and no gate, question, undecided proposal or permission
    /// request of it waits as well. `false` for a session that does not exist.
    #[must_use]
    pub fn awaits_review(&self, session: &SessionId) -> bool {
        self.session(session)
            .is_ok_and(|found| found.status == Status::WaitingForYou)
            && self.review_open(session).is_some()
            && self.gate_open(session).is_none()
            && !self.question_open(session)
            && !self.awaits_decision(session)
            && !self.has_waiting_permission(session)
    }

    /// The sessions that [wait only at a review](Self::awaits_review).
    pub(super) fn reviewing(&self) -> HashSet<SessionId> {
        self.sessions
            .iter()
            .map(|session| &session.id)
            .filter(|session| self.awaits_review(session))
            .cloned()
            .collect()
    }

    /// The review `session` waits for, `None` when none is open or the session does not
    /// exist.
    pub(super) fn review_open(&self, session: &SessionId) -> Option<&OpenReview> {
        self.session(session)
            .ok()?
            .review_state
            .as_ref()?
            .open
            .as_ref()
    }

    /// Closes the open review of `session`, if it has one, as `decision` by `decider`: records
    /// it and moves the starts of its state. A session with no open review keeps all as it is.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    pub(super) fn close_review(
        &mut self,
        session: &SessionId,
        decision: ReviewDecision,
        decider: Decider,
    ) -> Result<(), AppError> {
        self.session(session)?;
        let Some(id) = self.review_open(session).map(|open| open.id.clone()) else {
            return Ok(());
        };
        let record = TranscriptRecord::ReviewClosed {
            id,
            decision,
            decider,
        };
        self.apply_update(session, &record)?;
        self.change_session(session.clone(), |reviewed| {
            if let Some(state) = reviewed.review_state.as_mut() {
                state.close(decision);
            }
        })
    }
}

impl App {
    /// The Review tab of the selected session: the review its latest load is for, else the
    /// open one, else the latest, in the scope loaded. `None` when no session is selected or
    /// it has no review.
    #[must_use]
    pub fn review_view(&self) -> Option<ReviewView> {
        let session = self.current.as_ref()?;
        let (found, load) = self.shown_review(session)?;
        let (scope, content) = load
            .filter(|load| load.review == found.review.id)
            .map_or((ReviewScope::Round, ReviewContent::Loading), |load| {
                (load.scope.clone(), load.content.clone())
            });
        let state = self.session(session).ok()?.review_state.as_ref();
        let offers_since_approval =
            found.open && state.is_some_and(|state| state.approved_start != found.review.from);
        Some(ReviewView {
            number: found.number,
            open: found.open,
            decision: found.decision,
            offers_since_approval,
            past: self.past_reviews(session),
            review: found.review,
            scope,
            content,
        })
    }

    /// Whether the Review tab of the selected session shows a review that no load is for, so
    /// it would say `Loading` until one is asked: a review that opened, or a history that
    /// finished loading, after the tab last loaded. Cheap enough to ask after every message.
    #[must_use]
    pub fn review_needs_load(&self) -> bool {
        let Some(session) = self.current.as_ref() else {
            return false;
        };
        self.shown_review(session)
            .is_some_and(|(found, load)| load.is_none_or(|load| load.review != found.review.id))
    }

    /// The review the Review tab of `session` shows, with the tab's load when it is for
    /// `session`: the review that load is for, else the open one, else the latest.
    fn shown_review(&self, session: &SessionId) -> Option<(Found, Option<&ReviewLoad>)> {
        let load = self
            .review_load
            .as_ref()
            .filter(|load| &load.session == session);
        let found = load
            .and_then(|load| self.find_review(session, Some(&load.review)))
            .or_else(|| self.find_review(session, None))?;
        Some((found, load))
    }

    /// Shows `review` (the open one, else the latest, when `None`) of the selected session in
    /// `scope`: its commits and diff are asked of git, and the tab shows `Loading` until the
    /// answer arrives. A load still waiting for another scope or review is dropped.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoCurrentSession`] when no session is selected,
    /// [`AppError::NoReview`] when the session has no such review and [`AppError::Git`] when
    /// the git port cannot queue the request.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the UI hands over the id of the review it shows"
    )]
    pub fn show_review(
        &mut self,
        review: Option<ReviewId>,
        scope: ReviewScope,
    ) -> Result<(), AppError> {
        let session = self.current.clone().ok_or(AppError::NoCurrentSession)?;
        let found = self
            .find_review(&session, review.as_ref())
            .ok_or_else(|| AppError::NoReview(session.clone()))?;
        self.load_review(session, found.review, scope, false)
    }

    /// Asks again for what the Review tab shows, after a failed load.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoReview`] when nothing is shown for the selected session and
    /// [`AppError::Git`] when the git port cannot queue the request.
    pub fn retry_review(&mut self) -> Result<(), AppError> {
        let session = self.current.clone().ok_or(AppError::NoCurrentSession)?;
        let load = self
            .review_load
            .as_ref()
            .filter(|load| load.session == session)
            .ok_or_else(|| AppError::NoReview(session.clone()))?;
        let (id, scope) = (load.review.clone(), load.scope.clone());
        let found = self
            .find_review(&session, Some(&id))
            .ok_or_else(|| AppError::NoReview(session.clone()))?;
        self.load_review(session, found.review, scope, false)
    }

    /// Unfolds file `index` of the loaded diff the Review tab shows; anything else changes
    /// nothing.
    pub fn expand_review_file(&mut self, index: usize) {
        let shown = self.current.as_ref();
        if let Some(ReviewContent::Loaded { collapsed, .. }) = self
            .review_load
            .as_mut()
            .filter(|load| Some(&load.session) == shown)
            .map(|load| &mut load.content)
            && let Some(folded) = collapsed.get_mut(index)
        {
            *folded = false;
        }
    }

    /// Queues the reading of `review` in `scope` for `session` and makes it the tab's load.
    /// `as_root` asks for a one-commit scope as a commit without a parent.
    fn load_review(
        &mut self,
        session: SessionId,
        review: OpenReview,
        scope: ReviewScope,
        as_root: bool,
    ) -> Result<(), AppError> {
        let found = self.session(&session)?;
        let folder = found.cwd.clone();
        // Only the open review has an approval range of its own to widen to.
        let approved = found
            .review_state
            .as_ref()
            .filter(|state| state.open.as_ref().is_some_and(|open| open.id == review.id))
            .map_or_else(|| review.from.clone(), |state| state.approved_start.clone());
        let (from, to) = (review.from.clone(), review.to.clone());
        let queries = match &scope {
            ReviewScope::Round => range_queries(folder, from, to),
            ReviewScope::SinceApproval => range_queries(folder, approved, to),
            // The commits stay those of the review's range, so the list outlives a click.
            ReviewScope::Commit(sha) => vec![
                GitQuery::Log {
                    folder: folder.clone(),
                    from,
                    to,
                },
                GitQuery::Diff {
                    from: (!as_root).then(|| format!("{sha}^")),
                    to: sha.clone(),
                    folder,
                },
            ],
        };
        let work = Work::ReviewLoad {
            session: session.clone(),
            scope: scope.clone(),
        };
        let request = self
            .git_work
            .query(&*self.git, &mut self.ids, work, queries)?;
        self.review_load = Some(ReviewLoad {
            session,
            review: review.id,
            scope,
            request,
            as_root,
            content: ReviewContent::Loading,
        });
        Ok(())
    }

    /// Takes the `answers` of git to the Review tab's load `request` of `session` in
    /// `scope`; an answer of any other load is stale and ignored. A one-commit scope whose
    /// diff failed is asked once more as a root commit, which has no parent to compare with.
    pub(super) fn review_load_read(
        &mut self,
        session: &SessionId,
        scope: &ReviewScope,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let Some(load) = self.review_load.as_mut().filter(|load| {
            &load.session == session && &load.scope == scope && load.request == request
        }) else {
            return;
        };
        let mut answers = answers.into_iter();
        let mut next = || {
            answers
                .next()
                .unwrap_or_else(|| Err(GitError::Unavailable("git gave no answer".into())))
        };
        let commits = next()
            .map_err(|error| error.to_string())
            .and_then(|answer| match answer {
                GitAnswer::Log(commits) => Ok(commits),
                _ => Err(UNEXPECTED.to_owned()),
            });
        let diff = next();
        if matches!(scope, ReviewScope::Commit(_))
            && !load.as_root
            && matches!(diff, Err(GitError::Failed { .. }))
        {
            let (review, scope) = (load.review.clone(), load.scope.clone());
            let Some(found) = self.find_review(session, Some(&review)) else {
                self.fail_review_load("the review is gone");
                return;
            };
            if let Err(error) = self.load_review(session.clone(), found.review, scope, true) {
                self.fail_review_load(&error.to_string());
            }
            return;
        }
        load.content = match (commits, diff.map_err(|error| error.to_string())) {
            (Ok(commits), Ok(GitAnswer::Diff(diff))) => {
                let collapsed = collapsed_files(&diff);
                ReviewContent::Loaded {
                    commits: commits.into(),
                    diff: Arc::new(diff),
                    collapsed,
                }
            }
            (Err(error), _) | (_, Err(error)) => ReviewContent::Failed(error),
            (Ok(_), Ok(_)) => ReviewContent::Failed(UNEXPECTED.to_owned()),
        };
    }

    /// Makes the tab's load a failure with `text`.
    fn fail_review_load(&mut self, text: &str) {
        if let Some(load) = self.review_load.as_mut() {
            load.content = ReviewContent::Failed(text.to_owned());
        }
    }

    /// The review `wanted` of `session`, or its open one, else its latest.
    fn find_review(&self, session: &SessionId, wanted: Option<&ReviewId>) -> Option<Found> {
        let state = self.session(session).ok()?.review_state.as_ref();
        let open = state.and_then(|state| state.open.as_ref());
        let events = self.transcript(session).map(Transcript::reviews);
        let from_history = events.and_then(|events| {
            let requested: Vec<&OpenReview> = events
                .iter()
                .filter_map(|event| match event {
                    ReviewEvent::Requested(review) => Some(review),
                    ReviewEvent::Closed { .. } => None,
                })
                .collect();
            // An open review the history does not hold is the state's, found below.
            let index = match (wanted, open) {
                (Some(id), _) => requested.iter().position(|review| review.id == *id)?,
                (None, Some(open)) => requested.iter().position(|review| review.id == open.id)?,
                (None, None) => requested.len().checked_sub(1)?,
            };
            let review = (*requested.get(index)?).clone();
            Some(Found {
                number: number_of(index),
                open: open.is_some_and(|open| open.id == review.id),
                decision: decision_of(events, &review.id),
                review,
            })
        });
        // Without the history (still loading, or not holding the review) only the state's
        // open review is known.
        from_history.or_else(|| {
            let review = open.filter(|open| wanted.is_none_or(|id| *id == open.id))?;
            Some(Found {
                review: review.clone(),
                number: state.map_or(1, |state| state.rounds),
                open: true,
                decision: None,
            })
        })
    }

    /// Every review of `session`, newest first; none while its history loads.
    fn past_reviews(&self, session: &SessionId) -> Vec<PastReview> {
        let Some(events) = self.transcript(session).map(Transcript::reviews) else {
            return Vec::new();
        };
        let mut past: Vec<PastReview> = events
            .iter()
            .filter_map(|event| match event {
                ReviewEvent::Requested(review) => Some(review),
                ReviewEvent::Closed { .. } => None,
            })
            .enumerate()
            .map(|(index, review)| PastReview {
                id: review.id.clone(),
                number: number_of(index),
                from: review.from.clone(),
                to: review.to.clone(),
                decision: decision_of(events, &review.id),
            })
            .collect();
        past.reverse();
        past
    }
}

/// The query for the merge base of `start` and the head in `folder`.
fn merge_base(folder: std::path::PathBuf, start: String) -> GitQuery {
    GitQuery::MergeBase {
        folder,
        a: start,
        b: "HEAD".to_owned(),
    }
}

/// The queries for the commits and the diff of the range `from` to `to`.
fn range_queries(folder: std::path::PathBuf, from: String, to: String) -> Vec<GitQuery> {
    vec![
        GitQuery::Log {
            folder: folder.clone(),
            from: from.clone(),
            to: to.clone(),
        },
        GitQuery::Diff {
            folder,
            from: Some(from),
            to,
        },
    ]
}

/// The number of the review at `index` among a session's reviews: from 1.
fn number_of(index: usize) -> u32 {
    u32::try_from(index).map_or(u32::MAX, |index| index.saturating_add(1))
}

/// How and by whom the review `id` closed, when it did.
fn decision_of(events: &[ReviewEvent], id: &ReviewId) -> Option<(ReviewDecision, Decider)> {
    events.iter().find_map(|event| match event {
        ReviewEvent::Closed {
            id: closed,
            decision,
            decider,
        } if closed == id => Some((*decision, *decider)),
        _ => None,
    })
}

/// Which files of `diff` start folded: the large ones, or all of them when the diff is huge.
fn collapsed_files(diff: &Diff) -> Vec<bool> {
    let lines = |file: &crate::git::FileDiff| file.added.saturating_add(file.removed);
    let total = diff
        .files
        .iter()
        .fold(0_usize, |sum, file| sum.saturating_add(lines(file)));
    let huge = total > COLLAPSE_DIFF_LINES;
    diff.files
        .iter()
        .map(|file| huge || lines(file) > COLLAPSE_FILE_LINES)
        .collect()
}

/// The head, the number of uncommitted changes and the merge base the answers of a
/// `request_review` give, or the text of the first failure.
fn review_read(
    answers: Vec<Result<GitAnswer, GitError>>,
) -> Result<(String, usize, String), String> {
    let mut answers = answers.into_iter();
    let mut next = || {
        answers
            .next()
            .unwrap_or_else(|| Err(GitError::Unavailable("git gave no answer".into())))
            .map_err(|error| error.to_string())
    };
    let (head, changes, base) = (next()?, next()?, next()?);
    match (head, changes, base) {
        (GitAnswer::Commit(head), GitAnswer::Changes(changes), GitAnswer::Commit(base)) => {
            Ok((head, changes, base))
        }
        _ => Err(UNEXPECTED.to_owned()),
    }
}

#[cfg(test)]
mod tests;
