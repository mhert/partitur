//! What the app asks git for a session's code review, and what the answers come to: the commit
//! a session starts from, and the `request_review` tool.
//!
//! A session whose [`ReviewMode`](crate::ReviewMode) is not `None`, and that is not an
//! orchestrator, has the commit of its folder read once it launches (a new session, or a child
//! the user approved). The answer is recorded as the session's `StartCommit` and sets its review
//! state, which counts its reviews from there. An orchestrator never records one: its mode is
//! only the default of its children. A failed reading is reported and leaves the session without
//! a review state.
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
//! [`ReviewFlow`] keeps the readings and the calls waiting for git. It sees no port and no
//! clock: it draws the id of each request from [`Ids`] and returns the request as a [`GitAsk`],
//! which the router queues and reports back through [`ReviewFlow::accepted`] or
//! [`ReviewFlow::refused`]. A first `request_review` changes what waits only once git took its
//! request, so a refused one leaves an older call waiting. Taking git's answers in returns the
//! start commit to record, or a reply, a second reading or a review to open, which the router
//! records on the session with the time and answers.

use std::collections::HashMap;
use std::sync::Arc;

use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::reviews::{self, UNEXPECTED};
use super::tools::DELETED_SESSION;
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ReviewId, SessionId};
use crate::machine_path::MachinePath;
use crate::session::Session;
use crate::tool_call::{ToolAnswer, ToolReply};
use crate::tools::REVIEWS_OFF;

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
pub(super) const REQUESTED: &str =
    "review requested; end your turn now and wait for the user's decision";

/// A `request_review` call: who called, with what summary, and where its answer goes.
#[derive(Debug)]
struct Call {
    /// The session that called the tool.
    session: SessionId,
    /// The agent's summary of its commits.
    summary: String,
    /// Where the answer to the call goes.
    reply: Arc<dyn ToolReply>,
}

/// A `request_review` call waiting for git: the request whose answer opens the review, and the
/// call.
#[derive(Debug)]
struct PendingReview {
    /// The request whose answer opens the review; an answer of any other is stale.
    request: GitRequestId,
    /// The head and the changes a first reading gave, when `request` asks only for the merge
    /// base again; empty while the first reading waits.
    earlier: Vec<Result<GitAnswer, GitError>>,
    /// The call.
    call: Call,
}

/// What a `request_review` call comes to at once.
#[derive(Debug)]
pub(super) enum Requested {
    /// The call is answered with this, and nothing is asked.
    Answer(ToolAnswer),
    /// Queue this request at git; the call is answered once git has answered.
    Ask(GitAsk),
}

/// A start commit git read, to be recorded on the session it was read for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StartCommit {
    /// The session that launched.
    pub(super) session: SessionId,
    /// The commit its folder was at.
    pub(super) sha: String,
}

/// A review to open, as git's answers to a `request_review` describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Opening {
    /// The id of the review.
    pub(super) id: ReviewId,
    /// The commit the review's range starts after.
    pub(super) from: String,
    /// The commit the review's range ends at: the head.
    pub(super) to: String,
    /// The agent's summary of its commits.
    pub(super) summary: String,
    /// Whether the range starts at a merge base other than the round's start.
    pub(super) rewritten: bool,
    /// The start of the round, for a session that has no review state yet.
    pub(super) round_start: String,
}

/// What a `request_review` that took git's answers in, or whose request git accepted or
/// refused, asks the router to do.
#[derive(Debug)]
pub(super) enum ReviewEffect {
    /// Send `answer` to the call.
    Reply {
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
        /// The answer.
        answer: ToolAnswer,
    },
    /// Queue this reading at git: a start commit reading, the first reading of a call, or its
    /// second, for which the call goes on waiting.
    Ask(GitAsk),
    /// Close an open review of `session` as superseded by the user, open `opening` with the
    /// time, and answer the call through `to` that it was requested.
    Open {
        /// The session that requested the review.
        session: SessionId,
        /// The review to open.
        opening: Opening,
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
    },
}

/// The readings of start commits and the `request_review` calls waiting for git.
#[derive(Debug, Default)]
pub(super) struct ReviewFlow {
    /// The readings of start commits waiting for git, by request: the session each is for.
    starts: HashMap<GitRequestId, SessionId>,
    /// The first readings of `request_review` calls git has not taken or refused yet, by
    /// request.
    asked: HashMap<GitRequestId, Call>,
    /// The `request_review` calls waiting for git, by session: the latest of each.
    waiting: HashMap<SessionId, PendingReview>,
}

impl ReviewFlow {
    /// Asks for the commit `session` works from, when its review is on and it is no
    /// orchestrator, under the next git id drawn for start commits; `None`, and no id drawn,
    /// otherwise.
    pub(super) fn start(&mut self, session: &Session, ids: &mut Ids) -> Option<GitAsk> {
        if session.review.is_none() || session.role.is_orchestrator() {
            return None;
        }
        let request = ids.git(GitOwner::StartCommit);
        self.starts.insert(request, session.id.clone());
        Some(GitAsk {
            request,
            queries: vec![GitQuery::Head(session.cwd.clone())],
        })
    }

    /// Takes git's `answers` to the start commit reading `request`: the start commit to
    /// record. `None` for an answer that is not a commit and for a request no reading waits
    /// for.
    ///
    /// # Errors
    ///
    /// Returns git's error when the reading failed, or gave no answer at all.
    pub(super) fn start_answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) -> Result<Option<StartCommit>, GitError> {
        let Some(session) = self.starts.remove(&request) else {
            return Ok(None);
        };
        let answer = answers
            .into_iter()
            .next()
            .unwrap_or(Err(GitError::Unavailable("git gave no answer".into())));
        let GitAnswer::Commit(sha) = answer? else {
            return Ok(None);
        };
        Ok(Some(StartCommit { session, sha }))
    }

    /// Takes the `request_review` call of `session` with `summary`, answered through `reply`.
    /// A session that is not reviewed is refused at once, and nothing is asked. Otherwise the
    /// head, the tracked changes and the merge base of its folder are asked under the next git
    /// id drawn for review requests; the call waits for them once git
    /// [accepted](Self::accepted) the request.
    pub(super) fn request(
        &mut self,
        session: &Session,
        summary: String,
        reply: &Arc<dyn ToolReply>,
        ids: &mut Ids,
    ) -> Requested {
        if session.review.is_none() {
            return Requested::Answer(Err(REVIEWS_OFF.to_owned()));
        }
        let folder = session.cwd.clone();
        // Without a state the start is unknown: the head commit alone is reviewed.
        let start = session
            .review_state
            .as_ref()
            .map_or_else(|| HEAD_PARENT.to_owned(), |state| state.round_start.clone());
        let queries = vec![
            GitQuery::Head(folder.clone()),
            GitQuery::TrackedChanges(folder.clone()),
            merge_base(folder, start),
        ];
        let request = ids.git(GitOwner::ReviewRequest);
        self.asked.insert(
            request,
            Call {
                session: session.id.clone(),
                summary,
                reply: Arc::clone(reply),
            },
        );
        Requested::Ask(GitAsk { request, queries })
    }

    /// Takes note that git accepted `ask`: a first reading of a `request_review` becomes the
    /// one its session waits for. When an older call of that session still waited, it is
    /// forgotten and answered as superseded. `None` for a start commit reading and for a
    /// second reading, which waits already.
    pub(super) fn accepted(&mut self, ask: &GitAsk) -> Option<ReviewEffect> {
        let call = self.asked.remove(&ask.request)?;
        let pending = PendingReview {
            request: ask.request,
            earlier: Vec::new(),
            call,
        };
        let older = self.waiting.insert(pending.call.session.clone(), pending)?;
        Some(ReviewEffect::Reply {
            to: older.call.reply,
            answer: Err(SUPERSEDED.to_owned()),
        })
    }

    /// Forgets what `ask`, which git refused, was asked for. Returns where the answer of the
    /// call goes only when the call was waiting already, its second reading refused; a first
    /// reading and a start commit reading give `None`, and an older call of the session goes
    /// on waiting.
    pub(super) fn refused(&mut self, ask: &GitAsk) -> Option<Arc<dyn ToolReply>> {
        if self.starts.remove(&ask.request).is_some() || self.asked.remove(&ask.request).is_some() {
            return None;
        }
        let session = self.session_of(ask.request)?.clone();
        self.waiting
            .remove(&session)
            .map(|pending| pending.call.reply)
    }

    /// The session whose `request_review` call waits for exactly `request`.
    pub(super) fn session_of(&self, request: GitRequestId) -> Option<&SessionId> {
        self.waiting
            .iter()
            .find(|(_, pending)| pending.request == request)
            .map(|(session, _)| session)
    }

    /// Takes git's `answers` to `request` and returns what the call waiting for it comes to;
    /// `session` is the caller, `None` when it was deleted meanwhile. `None` when no call
    /// waits for `request`.
    ///
    /// When git failed to find the merge base with the round's start, which a rebase whose old
    /// commits were collected or a repository of one commit cause, the merge base with the
    /// head's parent is asked once more under the next git id drawn for review requests, and
    /// the call waits for that. Otherwise the call is refused when the session is gone, git
    /// failed or answered what was not asked, tracked files have uncommitted changes, the open
    /// review already ends at the head or nothing was committed since the round's start; else
    /// the review opens, under the next review id drawn.
    pub(super) fn answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
        session: Option<&Session>,
        ids: &mut Ids,
    ) -> Option<ReviewEffect> {
        let caller = self.session_of(request)?.clone();
        let mut pending = self.waiting.remove(&caller)?;
        let mut answers = answers;
        if pending.earlier.is_empty()
            && matches!(answers.get(2), Some(Err(GitError::Failed { .. })))
            && let Some(found) = session
        {
            let query = merge_base(found.cwd.clone(), HEAD_PARENT.to_owned());
            answers.truncate(2);
            pending.request = ids.git(GitOwner::ReviewRequest);
            pending.earlier = answers;
            let ask = GitAsk {
                request: pending.request,
                queries: vec![query],
            };
            self.waiting.insert(caller, pending);
            return Some(ReviewEffect::Ask(ask));
        }
        let answers = pending.earlier.into_iter().chain(answers).collect();
        let call = pending.call;
        Some(match opening(session, answers) {
            Ok(opened) => ReviewEffect::Open {
                session: call.session,
                opening: Opening {
                    id: ids.review(),
                    from: opened.base,
                    to: opened.head,
                    summary: call.summary,
                    rewritten: opened.rewritten,
                    round_start: opened.round_start,
                },
                to: call.reply,
            },
            Err(refusal) => ReviewEffect::Reply {
                to: call.reply,
                answer: Err(refusal),
            },
        })
    }
}

/// The range of a review that may open, as git's answers describe it.
struct Opened {
    /// The head.
    head: String,
    /// The merge base of the head with the round's start.
    base: String,
    /// The start of the round: the session's, else the merge base.
    round_start: String,
    /// Whether the merge base is not the round's start.
    rewritten: bool,
}

/// The range of the review that git's `answers` describe for `session`, or why it does not
/// open.
fn opening(
    session: Option<&Session>,
    answers: Vec<Result<GitAnswer, GitError>>,
) -> Result<Opened, String> {
    let Some(found) = session else {
        return Err(DELETED_SESSION.to_owned());
    };
    let known = found
        .review_state
        .as_ref()
        .map(|state| state.round_start.clone());
    let (head, changes, base) = review_read(answers)?;
    if changes > 0 {
        return Err(UNCOMMITTED.to_owned());
    }
    if reviews::open_of(found).is_some_and(|open| open.to == head) {
        return Err(ALREADY_OPEN.to_owned());
    }
    let round_start = known.unwrap_or_else(|| base.clone());
    if head == round_start {
        return Err(NO_NEW_COMMITS.to_owned());
    }
    let rewritten = base != round_start;
    Ok(Opened {
        head,
        base,
        round_start,
        rewritten,
    })
}

/// The query for the merge base of `start` and the head in `folder`.
fn merge_base(folder: MachinePath, start: String) -> GitQuery {
    GitQuery::MergeBase {
        folder,
        a: start,
        b: "HEAD".to_owned(),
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
