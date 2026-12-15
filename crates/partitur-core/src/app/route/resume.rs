//! Resuming sessions that Partitur's close interrupted, without a prompt the user typed.
//!
//! Resuming a session sends [`RESUME_PROMPT`] as the user's own prompt, so the transcript
//! shows what went out and the turn runs like any other the user started. Only an
//! [`Interrupted`](crate::session::Status::Interrupted) session resumes, and only while nothing
//! of it waits for the user's answer: a gate, a question or a review it opened before Partitur
//! closed, or a proposal not decided yet, stays open for the user, since a prompt would close it
//! as if answered. Any other session is left as it is. Resuming all of them takes every interrupted
//! session that is not archived, of the projects that are open, in the order the app holds
//! them, and goes on past one that cannot resume. Which sessions can resume, and which were
//! interrupted, are queries of [`Standing`](crate::app::Standing).

use crate::app::{App, AppError};
use crate::ids::SessionId;

/// The prompt that resumes an interrupted session.
pub const RESUME_PROMPT: &str = "Continue where you left off.";

impl App {
    /// Whether `session` can be [resumed](Self::resume): it is
    /// [`Interrupted`](crate::session::Status::Interrupted) and no gate, question, review or
    /// proposal of it waits for the user's answer. An unknown session cannot.
    pub fn resumable(&self, session: &SessionId) -> bool {
        self.standing().resumable(session)
    }

    /// Resumes `session` with [`RESUME_PROMPT`] when it is [resumable](Self::resumable); any
    /// other session is left alone.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] for an unknown session, and the errors of
    /// [`submit_prompt`](Self::submit_prompt) when the prompt cannot go out, such as
    /// [`AppError::UnknownBackend`] for a session whose backend is no longer configured.
    pub fn resume(&mut self, session: &SessionId) -> Result<(), AppError> {
        self.session(session)?;
        if !self.resumable(session) {
            return Ok(());
        }
        self.check_promptable(session)?;
        self.start_user_turn(session, RESUME_PROMPT, Vec::new(), &[])
    }

    /// Resumes every interrupted session of the open projects that is not archived, as
    /// [`resume`](Self::resume) does for one.
    ///
    /// # Errors
    ///
    /// Returns the first error a session's resuming returned, after trying every other one.
    pub fn resume_all(&mut self) -> Result<(), AppError> {
        let interrupted = self.standing().interrupted();
        let mut first = None;
        for session in &interrupted {
            if let Err(error) = self.resume(session) {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }
}
