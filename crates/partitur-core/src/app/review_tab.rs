//! The load of the Review tab: the commits and the diff of one review of a session, in one
//! scope.
//!
//! Its content is loaded off the update loop. `show` asks for the commits and the diff of a
//! scope: the review's own range, everything
//! since the last approval (the open review only; any other review shows its own range), or one
//! commit's diff against its parent with the commits of the review's range kept beside it, so
//! the list outlives a click. When the diff of one commit fails, it is asked once more against
//! the empty tree, as for a root commit. A file of over 5 000 changed lines starts folded, and
//! every file does when the diff has over 20 000.
//!
//! Only the latest load counts. A load becomes the tab's once git took its request, so a
//! refused one leaves the load shown as it was; an answer of a load that another scope, review,
//! session or retry replaced is dropped.
//!
//! [`ReviewTab`] sees no port: it draws the id of each request from [`Ids`] and returns the
//! request as a [`GitAsk`], which the router queues and reports back through
//! [`ReviewTab::accepted`] or [`ReviewTab::refused`].

use std::collections::HashMap;
use std::sync::Arc;

use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::reviews::{self, UNEXPECTED};
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ReviewId, SessionId};
use crate::machine_path::MachinePath;
use crate::review::{OpenReview, ReviewScope};
use crate::session::Session;
use crate::view_model::ReviewContent;

/// What the tab shows when the review of a root-commit retry cannot be found any more.
const GONE: &str = "the review is gone";

/// A load of the Review tab: what it was asked for, the git request that serves it and what it
/// shows meanwhile.
#[derive(Debug)]
struct Load {
    /// The session whose tab asked.
    session: SessionId,
    /// The review shown.
    review: ReviewId,
    /// The scope shown.
    scope: ReviewScope,
    /// The request whose answer fills the tab, `None` once that arrived; an answer of any
    /// other is stale, and so is the answer that arrives twice.
    request: Option<GitRequestId>,
    /// Whether a one-commit scope is asked as a commit without a parent, after its diff
    /// against the parent failed.
    as_root: bool,
    /// What the tab shows.
    content: ReviewContent,
}

/// The tab's load as the view reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shown<'a> {
    /// The session whose tab asked.
    pub(super) session: &'a SessionId,
    /// The review the load is for.
    pub(super) review: &'a ReviewId,
    /// The scope loaded.
    pub(super) scope: &'a ReviewScope,
    /// What the tab shows of it.
    pub(super) content: &'a ReviewContent,
}

/// The load of the Review tab, the latest one only, and the loads asked of git that it has not
/// taken or refused yet.
#[derive(Debug, Default)]
pub(super) struct ReviewTab {
    /// The loads git has not taken or refused yet, by request.
    asked: HashMap<GitRequestId, Load>,
    /// The load the tab shows.
    load: Option<Load>,
}

impl ReviewTab {
    /// Asks for the commits and the diff of `review` of `session` in `scope`, under the next
    /// git id drawn for the Review tab. The load shows once git [accepted](Self::accepted) it.
    pub(super) fn show(
        &mut self,
        session: &Session,
        review: &OpenReview,
        scope: ReviewScope,
        ids: &mut Ids,
    ) -> GitAsk {
        self.ask(session, review, scope, false, ids)
    }

    /// Takes note that git accepted `ask`: its load becomes the tab's, showing `Loading`, and
    /// the load it replaces is dropped.
    pub(super) fn accepted(&mut self, ask: &GitAsk) {
        if let Some(load) = self.asked.remove(&ask.request) {
            self.load = Some(load);
        }
    }

    /// Forgets the load `ask` was for, which git refused. The load shown stays as it is, except
    /// when the refused ask was the root-commit retry of that load: then it shows that it
    /// failed with `error`.
    pub(super) fn refused(&mut self, ask: &GitAsk, error: &str) {
        let Some(refused) = self.asked.remove(&ask.request) else {
            return;
        };
        // A root-commit retry is asked from `answered` of the load shown, and the router
        // reports back at once, so the load shown is the one it retried.
        if refused.as_root
            && let Some(load) = self.load.as_mut()
        {
            load.content = ReviewContent::Failed(error.to_owned());
        }
    }

    /// The tab's load; `None` before git accepted any.
    pub(super) fn shown(&self) -> Option<Shown<'_>> {
        self.load.as_ref().map(|load| Shown {
            session: &load.session,
            review: &load.review,
            scope: &load.scope,
            content: &load.content,
        })
    }

    /// The tab's load when it is for `session`; `None` before git accepted any and while the
    /// load is another session's.
    pub(super) fn shown_for(&self, session: &SessionId) -> Option<Shown<'_>> {
        self.shown().filter(|shown| shown.session == session)
    }

    /// Takes git's `answers` to `request`; an answer of any request but the shown load's
    /// changes nothing, and so does its answer that arrives a second time. The load shows the
    /// commits and the diff, or why they failed.
    ///
    /// A one-commit scope whose diff failed, and that was not asked as a root commit yet, is
    /// asked once more as a commit without a parent, under the next git id drawn for the Review
    /// tab, when `again` gives the session and the review of the load; the returned ask is that
    /// request. When `again` is `None`, because the session or its review is gone, the load
    /// shows so and nothing is asked.
    pub(super) fn answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
        again: Option<(&Session, &OpenReview)>,
        ids: &mut Ids,
    ) -> Option<GitAsk> {
        // Request ids are unique, so the request alone tells the shown load's answer from the
        // answer of a load another scope, review or session replaced.
        let load = self
            .load
            .as_mut()
            .filter(|load| load.request == Some(request))?;
        load.request = None;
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
        if matches!(load.scope, ReviewScope::Commit(_))
            && !load.as_root
            && matches!(diff, Err(GitError::Failed { .. }))
        {
            let Some((session, review)) = again else {
                load.content = ReviewContent::Failed(GONE.to_owned());
                return None;
            };
            let scope = load.scope.clone();
            return Some(self.ask(session, review, scope, true, ids));
        }
        load.content = match (commits, diff.map_err(|error| error.to_string())) {
            (Ok(commits), Ok(GitAnswer::Diff(diff))) => {
                let collapsed = reviews::collapsed_files(&diff);
                ReviewContent::Loaded {
                    commits: commits.into(),
                    diff: Arc::new(diff),
                    collapsed,
                }
            }
            (Err(error), _) | (_, Err(error)) => ReviewContent::Failed(error),
            (Ok(_), Ok(_)) => ReviewContent::Failed(UNEXPECTED.to_owned()),
        };
        None
    }

    /// Unfolds file `index` of the loaded diff the tab shows, when its load is for `session`;
    /// anything else changes nothing.
    pub(super) fn expand(&mut self, session: Option<&SessionId>, index: usize) {
        if let Some(ReviewContent::Loaded { collapsed, .. }) = self
            .load
            .as_mut()
            .filter(|load| Some(&load.session) == session)
            .map(|load| &mut load.content)
            && let Some(folded) = collapsed.get_mut(index)
        {
            *folded = false;
        }
    }

    /// Asks for `review` of `session` in `scope` under the next git id drawn for the Review
    /// tab, and records the load as asked. `as_root` asks for a one-commit scope as a commit
    /// without a parent.
    fn ask(
        &mut self,
        session: &Session,
        review: &OpenReview,
        scope: ReviewScope,
        as_root: bool,
        ids: &mut Ids,
    ) -> GitAsk {
        let queries = queries(session, review, &scope, as_root);
        let request = ids.git(GitOwner::ReviewLoad);
        self.asked.insert(
            request,
            Load {
                session: session.id.clone(),
                review: review.id.clone(),
                scope,
                request: Some(request),
                as_root,
                content: ReviewContent::Loading,
            },
        );
        GitAsk { request, queries }
    }
}

/// The queries for the commits and the diff of `review` of `session` in `scope`. `as_root`
/// diffs a one-commit scope against the empty tree.
fn queries(
    session: &Session,
    review: &OpenReview,
    scope: &ReviewScope,
    as_root: bool,
) -> Vec<GitQuery> {
    let folder = session.cwd.clone();
    // Only the open review has an approval range of its own to widen to.
    let approved = session
        .review_state
        .as_ref()
        .filter(|state| state.open.as_ref().is_some_and(|open| open.id == review.id))
        .map_or_else(|| review.from.clone(), |state| state.approved_start.clone());
    let (from, to) = (review.from.clone(), review.to.clone());
    match scope {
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
    }
}

/// The queries for the commits and the diff of the range `from` to `to`.
fn range_queries(folder: MachinePath, from: String, to: String) -> Vec<GitQuery> {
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

#[cfg(test)]
mod tests;
