//! The Review tab of a session: the commits and the diff of one of its reviews.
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

use std::sync::Arc;

use super::git_work::Work;
use super::reviews::{self, Found, UNEXPECTED};
use super::{App, AppError};
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ReviewId, SessionId};
use crate::review::{OpenReview, ReviewScope};
use crate::view_model::{PastReview, ReviewContent, ReviewView};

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
        let request = self.git_query(work, queries)?;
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
    }

    /// Makes the tab's load a failure with `text`.
    fn fail_review_load(&mut self, text: &str) {
        if let Some(load) = self.review_load.as_mut() {
            load.content = ReviewContent::Failed(text.to_owned());
        }
    }

    /// The review `wanted` of `session`, or its open one, else its latest.
    fn find_review(&self, session: &SessionId, wanted: Option<&ReviewId>) -> Option<Found> {
        let found = self.session(session).ok()?;
        reviews::find(found, self.transcript(session), wanted)
    }

    /// Every review of `session`, newest first; none while its history loads.
    fn past_reviews(&self, session: &SessionId) -> Vec<PastReview> {
        reviews::past(self.transcript(session))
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

#[cfg(test)]
mod tests;
