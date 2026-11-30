//! Resuming sessions that Partitur's close interrupted, without a prompt the user typed.
//!
//! Resuming a session sends [`RESUME_PROMPT`] as the user's own prompt, so the transcript
//! shows what went out and the turn runs like any other the user started. Only an
//! [`Interrupted`](Status::Interrupted) session resumes; any other is left as it is. Resuming
//! all of them takes every interrupted session that is not archived, of the projects that are
//! open, in the order the app holds them, and goes on past one that cannot resume.

use super::{App, AppError};
use crate::ids::SessionId;
use crate::session::Status;

/// The prompt that resumes an interrupted session.
pub const RESUME_PROMPT: &str = "Continue where you left off.";

impl App {
    /// Resumes `session` with [`RESUME_PROMPT`] when it is
    /// [`Interrupted`](Status::Interrupted); a session in any other status is left alone.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] for an unknown session, and the errors of
    /// [`submit_prompt`](Self::submit_prompt) when the prompt cannot go out, such as
    /// [`AppError::UnknownBackend`] for a session whose backend is no longer configured.
    pub fn resume(&mut self, session: &SessionId) -> Result<(), AppError> {
        if self.session(session)?.status != Status::Interrupted {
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
        let open = |app: &Self, session: &crate::session::Session| {
            app.project(&session.project)
                .is_ok_and(|project| !project.closed)
        };
        let interrupted: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|session| {
                session.status == Status::Interrupted
                    && session.archived.is_none()
                    && open(self, session)
            })
            .map(|session| session.id.clone())
            .collect();
        let mut first = None;
        for session in &interrupted {
            if let Err(error) = self.resume(session) {
                first.get_or_insert(error);
            }
        }
        first.map_or(Ok(()), Err)
    }
}
