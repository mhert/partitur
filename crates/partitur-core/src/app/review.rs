//! The part of code review the app runs for a session: recording the commit it starts from.
//!
//! A session whose [`ReviewMode`](crate::ReviewMode) is not `None`, and that is not an
//! orchestrator, has the commit of its folder read through the git port once it launches
//! (a new session, or a child the user approved). The answer is recorded as the session's
//! `StartCommit` and sets its review state, which counts its reviews from there. An
//! orchestrator never records one: its mode is only the default of its children. A failed
//! reading is reported and leaves the session without a review state.
//!
//! `request_review` asks git, in the session's folder, for the head, the uncommitted changes and
//! the merge base of the head with the start of the round, and answers the agent's call late,
//! off the update loop. The call is refused when it comes too early (uncommitted changes, no
//! new commit) or when git fails, and nothing opens then. Otherwise the review opens over the
//! commits since the round's start, or since their merge base with it when history was
//! rewritten, and one that was still open is superseded. A newer request of a session answers
//! the older one that is still waiting for git with an error, and the older one's answer is
//! then ignored. A session whose state is unknown, because the reading of its start commit
//! failed, reviews its head commit alone.
//!
//! An open review waits for the user: the session's turn ends waiting for you, it takes no
//! generated prompt, and a child waits for the user rather than its orchestrator. The user
//! decides it: approving sends the fixed approval as the user's prompt and closes the review
//! as approved, a prompt that starts with the change prefix closes it as changes, and any
//! other user prompt as superseded. Each closes only once the backend has taken the prompt.

use std::sync::Arc;

use super::git_work::Work;
use super::tools::DELETED_SESSION;
use super::{App, AppError};
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ReviewId, SessionId};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewState};
use crate::tool_call::{ToolAnswer, ToolReply};
use crate::workflow::Decider;

/// What a user prompt that asks for changes to a reviewed range starts with; a prompt that
/// starts with it closes the open review as [`ReviewDecision::Changes`].
pub const REVIEW_CHANGES_PREFIX: &str = "Changes after review: ";

/// The prompt that approving a review sends the agent as the user's message.
pub const REVIEW_APPROVED: &str = "Review approved. Continue.";

/// The answer to `request_review` in a session that is not reviewed.
const REVIEWS_OFF: &str = "reviews are off for this session";

/// The answer to `request_review` while the session has uncommitted changes.
const UNCOMMITTED: &str = "commit or stash your changes first, then call request_review again";

/// The answer to `request_review` when nothing was committed since the last review.
const NO_NEW_COMMITS: &str = "no commits since the last review";

/// The answer to a `request_review` that a newer one of the session replaced.
const SUPERSEDED: &str = "superseded by a newer request_review";

/// The answer to a `request_review` that opened a review.
const REQUESTED: &str = "review requested; end your turn now and wait for the user's decision";

/// The answer to a `request_review` whose git answers do not fit its questions.
const UNEXPECTED: &str = "git gave an unexpected answer";

/// The instructions of a session that reviews after each unit.
const EACH_UNIT_INSTRUCTIONS: &str = "<partitur-review>Commit each finished, coherent piece of work, then call request_review with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

/// The instructions of a session that reviews at the end.
const AT_END_INSTRUCTIONS: &str = "<partitur-review>When all the work is done and committed, call request_review once with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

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
        if let Err(error) = self.git_work.query(&*self.git, work, queries) {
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
        self.change_session(session.clone(), |started| {
            started.review_state = Some(ReviewState::started(sha));
        })
    }

    /// `request_review`: asks git for the head, the uncommitted changes and the merge base of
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
        if found.review.is_none() || found.role.is_orchestrator() {
            return Ok(Some(Err(REVIEWS_OFF.to_owned())));
        }
        let folder = found.cwd.clone();
        // Without a state the start is unknown: the head commit alone is reviewed.
        let start = found
            .review_state
            .as_ref()
            .map_or_else(|| "HEAD^".to_owned(), |state| state.round_start.clone());
        let queries = vec![
            GitQuery::Head(folder.clone()),
            GitQuery::Changes(folder.clone()),
            GitQuery::MergeBase {
                folder,
                a: start,
                b: "HEAD".to_owned(),
            },
        ];
        let work = Work::ReviewRequest {
            session: session.clone(),
            summary,
        };
        let request = self.git_work.query(&*self.git, work, queries)?;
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
    /// review. An answer of a request a newer one replaced is ignored.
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
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Result<(), AppError> {
        let Some(pending) = self.review_requests.remove(session) else {
            return Ok(());
        };
        if pending.request != request {
            // A newer request of the session waits for its own answer.
            self.review_requests.insert(session.clone(), pending);
            return Ok(());
        }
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

    /// The open review of the selected session, when it can be approved now: the session is
    /// not archived and not in a turn. `None` otherwise, and when no session is selected.
    /// Cheap enough to ask on every frame.
    pub fn approvable_review(&self) -> Option<ReviewId> {
        let id = self.current.as_ref()?;
        let open = self.review_open(id)?;
        let free = self.session(id).ok()?.archived.is_none() && !self.in_turn(id).ok()?;
        free.then(|| open.id.clone())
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
