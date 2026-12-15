//! Routes the reading of a session's start commit and the `request_review` tool: looks up the
//! session, hands it to [`ReviewFlow`], queues the readings it asks for at the git port, and
//! reports back whether the port took them. What a call comes to once git has answered is
//! performed here too. The load of the Review tab is routed the same way through
//! [`ReviewTab`]. The lookups that answer the questions about a session's reviews, the view of
//! the Review tab among them, call the pure functions of [`reviews`].
//!
//! An open review waits for the user: the session's turn ends waiting for you, it takes no
//! generated prompt, and a child waits for the user rather than its orchestrator. The user
//! decides it: approving sends the fixed approval as the user's prompt and closes the review
//! as approved, a prompt that starts with the change prefix closes it as changes, and any
//! other user prompt as superseded. Each closes only once the backend has taken the prompt.
//! The methods that do this (`approve_review`, `close_review` and the like) live in `app.rs`
//! until sessions become a component.
//!
//! [`ReviewFlow`]: crate::app::review_flow::ReviewFlow
//! [`ReviewTab`]: crate::app::review_tab::ReviewTab
//! [`reviews`]: crate::app::reviews

use std::sync::Arc;

use crate::app::git_ask::GitAsk;
use crate::app::review_flow::{Requested, ReviewEffect};
use crate::app::reviews::Found;
use crate::app::sessions::Sessions;
use crate::app::{App, AppError, reviews};
use crate::git::GitEvent;
use crate::ids::{ReviewId, SessionId};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewScope};
use crate::session::Session;
use crate::tool_call::{ToolAnswer, ToolReply};
use crate::transcript::Transcript;
use crate::view_model::{LiveState, ReviewView};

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
    pub(in crate::app) fn queue_start_commit(
        &mut self,
        session: &SessionId,
    ) -> Result<(), AppError> {
        let found = self
            .sessions
            .get(session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        let Some(ask) = self.review_flow.start(found, &mut self.ids) else {
            return Ok(());
        };
        if let Err(error) = self.perform_review(ReviewEffect::Ask(ask)) {
            let note =
                TranscriptRecord::Notice(format!("could not read the start commit: {error}"));
            self.apply_update(session, &note)?;
            return Err(error);
        }
        Ok(())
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
    pub(in crate::app) fn request_review(
        &mut self,
        session: &SessionId,
        summary: String,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        let found = self
            .sessions
            .get(session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        match self
            .review_flow
            .request(found, summary, reply, &mut self.ids)
        {
            Requested::Answer(answer) => Ok(Some(answer)),
            Requested::Ask(ask) => {
                self.perform_review(ReviewEffect::Ask(ask))?;
                Ok(None)
            }
        }
    }

    /// Performs what the review flow asks: sends a reply, queues a reading at the git port
    /// and reports back whether the port took it, or opens a review and answers the call.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Git`] when the git port cannot queue a reading; a call that waited
    /// for it is answered with the error's text. Returns the error that kept a review from
    /// being recorded; the call is answered with its text.
    pub(in crate::app) fn perform_review(&mut self, effect: ReviewEffect) -> Result<(), AppError> {
        match effect {
            ReviewEffect::Reply { to, answer } => {
                to.send(answer);
                Ok(())
            }
            ReviewEffect::Ask(ask) => {
                let request = ask.request;
                if let Err(error) = self.git.query(request, ask.queries.clone()) {
                    let error = AppError::Git(error);
                    if let Some(waiting) = self.review_flow.refused(&ask) {
                        waiting.send(Err(error.to_string()));
                    }
                    self.ids.forget_git(request);
                    return Err(error);
                }
                self.git_queue.started(request, Vec::new());
                match self.review_flow.accepted(&ask) {
                    Some(effect) => self.perform_review(effect),
                    None => Ok(()),
                }
            }
            ReviewEffect::Open {
                session,
                opening,
                to,
            } => self.open_review(&session, opening, &to),
        }
    }

    /// The Review tab of the selected session: the review its latest load is for, else the
    /// open one, else the latest, in the scope loaded. `None` when no session is selected or
    /// it has no review.
    #[must_use]
    pub fn review_view(&self) -> Option<ReviewView> {
        let id = self.sessions.current()?;
        let session = self.session(id).ok()?;
        reviews::view(session, self.transcript(id), self.review_tab.shown())
    }

    /// Whether the Review tab of the selected session shows a review that no load is for, so
    /// it would say `Loading` until one is asked: a review that opened, or a history that
    /// finished loading, after the tab last loaded. Cheap enough to ask after every message.
    #[must_use]
    pub fn review_needs_load(&self) -> bool {
        let Some(id) = self.sessions.current() else {
            return false;
        };
        self.session(id).is_ok_and(|session| {
            reviews::needs_load(session, self.transcript(id), self.review_tab.shown())
        })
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
        let id = self
            .sessions
            .current()
            .cloned()
            .ok_or(AppError::NoCurrentSession)?;
        let (session, found) = review_of(
            &self.sessions,
            self.live.transcript(&id),
            &id,
            review.as_ref(),
        )
        .ok_or_else(|| AppError::NoReview(id.clone()))?;
        let ask = self
            .review_tab
            .show(session, &found.review, scope, &mut self.ids);
        self.perform_review_load(&ask)
    }

    /// Asks again for what the Review tab shows, after a failed load.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoReview`] when nothing is shown for the selected session and
    /// [`AppError::Git`] when the git port cannot queue the request.
    pub fn retry_review(&mut self) -> Result<(), AppError> {
        let id = self
            .sessions
            .current()
            .cloned()
            .ok_or(AppError::NoCurrentSession)?;
        let (review, scope) = self
            .review_tab
            .shown()
            .filter(|shown| *shown.session == id)
            .map(|shown| (shown.review.clone(), shown.scope.clone()))
            .ok_or_else(|| AppError::NoReview(id.clone()))?;
        let (session, found) = review_of(
            &self.sessions,
            self.live.transcript(&id),
            &id,
            Some(&review),
        )
        .ok_or_else(|| AppError::NoReview(id.clone()))?;
        let ask = self
            .review_tab
            .show(session, &found.review, scope, &mut self.ids);
        self.perform_review_load(&ask)
    }

    /// Unfolds file `index` of the loaded diff the Review tab shows; anything else changes
    /// nothing.
    pub fn expand_review_file(&mut self, index: usize) {
        self.review_tab.expand(self.sessions.current(), index);
    }

    /// Applies `event` to the start commit reading its request was made for: records the
    /// commit read. A `Ran` event changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Git`] when the reading failed; the session keeps no review state
    /// then.
    pub(in crate::app) fn apply_start_commit(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Answered { request, answers } = event else {
            return Ok(());
        };
        match self.review_flow.start_answered(request, answers) {
            Ok(Some(start)) => self.record_start_commit(start),
            Ok(None) => Ok(()),
            Err(error) => Err(AppError::Git(error)),
        }
    }

    /// Applies `event` to the `request_review` call that waits for its request, and performs
    /// what the call comes to. A `Ran` event changes nothing.
    ///
    /// # Errors
    ///
    /// Returns what [`perform_review`](Self::perform_review) returns.
    pub(in crate::app) fn apply_review_request(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Answered { request, answers } = event else {
            return Ok(());
        };
        let session = self
            .review_flow
            .session_of(request)
            .and_then(|caller| self.sessions.get(caller));
        match self
            .review_flow
            .answered(request, answers, session, &mut self.ids)
        {
            Some(effect) => self.perform_review(effect),
            None => Ok(()),
        }
    }

    /// Applies `event` to the Review tab's load its request was made for, and queues the
    /// root-commit retry that comes of it. A `Ran` event changes nothing. A refused retry
    /// shows in the tab, so the event applies without an error.
    pub(in crate::app) fn apply_review_load(&mut self, event: GitEvent) {
        let GitEvent::Answered { request, answers } = event else {
            return;
        };
        // The session and the review of the load shown, for a root-commit retry; an answer
        // of any other load is dropped by the tab whatever is found here.
        let again = self.review_tab.shown().and_then(|shown| {
            review_of(
                &self.sessions,
                self.live.transcript(shown.session),
                shown.session,
                Some(shown.review),
            )
        });
        let again = again
            .as_ref()
            .map(|(session, found)| (*session, &found.review));
        if let Some(ask) = self
            .review_tab
            .answered(request, answers, again, &mut self.ids)
        {
            // What the refusal comes to shows in the tab.
            let _refused = self.perform_review_load(&ask);
        }
    }

    /// Queues `ask`, a load of the Review tab, at the git port and reports back to the tab
    /// whether the port took it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Git`] when the git port cannot queue the request; the tab is told
    /// the error's text.
    fn perform_review_load(&mut self, ask: &GitAsk) -> Result<(), AppError> {
        if let Err(error) = self.git.query(ask.request, ask.queries.clone()) {
            let error = AppError::Git(error);
            self.review_tab.refused(ask, &error.to_string());
            self.ids.forget_git(ask.request);
            return Err(error);
        }
        self.git_queue.started(ask.request, Vec::new());
        self.review_tab.accepted(ask);
        Ok(())
    }

    /// The open review of the selected session, when it can be approved now: it takes a user
    /// prompt, as [`approve_review`](Self::approve_review) requires. `None` otherwise, and when no session is selected.
    /// Cheap enough to ask on every frame.
    pub fn approvable_review(&self) -> Option<ReviewId> {
        let id = self.sessions.current()?;
        let open = self.review_open(id)?;
        self.check_promptable(id).is_ok().then(|| open.id.clone())
    }

    /// Whether the selected session has a Review tab: it is reviewed, or it has reviews
    /// from before. `false` when no session is selected and for an orchestrator, whose mode
    /// is only its children's default. Cheap enough to ask on every frame.
    #[must_use]
    pub fn has_reviews(&self) -> bool {
        self.sessions
            .current()
            .and_then(|id| self.session(id).ok())
            .is_some_and(reviews::has_tab)
    }

    /// Whether `session` waits for the user at a review rather than at a workflow gate: it
    /// has an open review and no open gate. `false` for a session that does not exist.
    #[must_use]
    pub fn waits_at_review(&self, session: &SessionId) -> bool {
        self.session(session).is_ok_and(reviews::waits_at_review)
    }

    /// The review `session` waits for, `None` when none is open or the session does not
    /// exist.
    pub(in crate::app) fn review_open(&self, session: &SessionId) -> Option<&OpenReview> {
        reviews::open_of(self.session(session).ok()?)
    }
}

/// The session `id` among `sessions` with its review `wanted` (its open one, else its latest,
/// when `None`), as its loaded `history` and its state know it; `None` when either is gone.
fn review_of<'a>(
    sessions: &'a Sessions,
    history: Option<&Transcript>,
    id: &SessionId,
    wanted: Option<&ReviewId>,
) -> Option<(&'a Session, Found)> {
    let session = sessions.get(id)?;
    reviews::find(session, history, wanted).map(|found| (session, found))
}

#[cfg(test)]
mod tests;
