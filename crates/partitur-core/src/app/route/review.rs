//! Routes the reading of a session's start commit and the `request_review` tool: looks up the
//! session, hands it to [`ReviewFlow`], queues the readings it asks for at the git port, and
//! reports back whether the port took them. What a call comes to once git has answered is
//! performed here too. The lookups that answer the questions about a session's reviews call the
//! pure functions of [`reviews`].
//!
//! An open review waits for the user: the session's turn ends waiting for you, it takes no
//! generated prompt, and a child waits for the user rather than its orchestrator. The user
//! decides it: approving sends the fixed approval as the user's prompt and closes the review
//! as approved, a prompt that starts with the change prefix closes it as changes, and any
//! other user prompt as superseded. Each closes only once the backend has taken the prompt.
//!
//! [`ReviewFlow`]: crate::app::review_flow::ReviewFlow
//! [`reviews`]: crate::app::reviews

use std::sync::Arc;

use crate::app::review_flow::{Requested, ReviewEffect};
use crate::app::{App, AppError, reviews};
use crate::ids::{ReviewId, SessionId};
use crate::record::TranscriptRecord;
use crate::review::OpenReview;
use crate::tool_call::{ToolAnswer, ToolReply};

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
        // This repeats `App::session`: it borrows the whole `App`, while `ids` and
        // `review_flow` are borrowed mutably here.
        let found = self
            .sessions
            .iter()
            .find(|found| &found.id == session)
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
        // This repeats `App::session`: it borrows the whole `App`, while `ids` and
        // `review_flow` are borrowed mutably here.
        let found = self
            .sessions
            .iter()
            .find(|found| &found.id == session)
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

#[cfg(test)]
mod tests;
