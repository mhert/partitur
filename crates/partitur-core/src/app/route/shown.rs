//! Routes what an agent shows the user: `show_svg` and `show_html`, whose drawing is checked and
//! handed to [`Drawings`], and `show_image`, whose call is handed to [`ShownImages`] and whose
//! copy is asked of the files port. A kept picture is recorded in the transcript here and then
//! handed to [`Drawings`] too.
//!
//! What a session shows while the user looks at another one waits: the session keeps a mark that
//! names it, and once the session is selected and its transcript is loaded, the newest waiting
//! thing the transcript holds goes to [`Drawings`], and it and everything older waits no longer.
//! A drawing the transcript does not hold keeps its mark: its call may be reported only after
//! the tool was called, and it opens then; one whose report cannot be read never opens, and
//! neither does anything the user has already seen in its place. What a session shows while it
//! is selected is seen at once, so nothing older waits after it. The marks are stored, so they
//! survive a restart, a load that fails and a user who leaves before the transcript arrived.
//!
//! [`Drawings`]: crate::app::drawings::Drawings
//! [`ShownImages`]: crate::app::shown_images::ShownImages

use std::path::Path;
use std::sync::Arc;

use crate::app::shown_images::ImageEffect;
use crate::app::tools::{DELETED_SESSION, checked_drawing};
use crate::app::{App, AppError};
use crate::drawing::{Drawing, ToShow};
use crate::ids::SessionId;
use crate::record::TranscriptRecord;
use crate::store::StoreCommand;
use crate::tool_call::{ToolAnswer, ToolReply};

impl App {
    /// Handles `show_svg` and `show_html`: a blank or oversized drawing is refused
    /// ([`checked_drawing`]); otherwise it is shown and answered as [`hand_over`] tells.
    ///
    /// [`hand_over`]: Self::hand_over
    pub(in crate::app) fn show(&mut self, session: &SessionId, drawing: Drawing) -> ToolAnswer {
        checked_drawing(&drawing).map_err(str::to_owned)?;
        Ok(self.hand_over(session, ToShow::Drawing(drawing)))
    }

    /// `show_image`: refuses a blank path at once, and otherwise asks the files port to keep a
    /// copy of the picture at `path` and answers through `reply` once it has; returns `None`
    /// then.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the caller does not exist and
    /// [`AppError::Store`] when the store cannot name its attachment folder.
    pub(in crate::app) fn show_image(
        &mut self,
        session: &SessionId,
        path: &Path,
        reply: &Arc<dyn ToolReply>,
    ) -> Result<Option<ToolAnswer>, AppError> {
        let dir = self.attachment_dir(session)?;
        // This repeats `App::session`: it borrows the whole `App`, while `ids` and
        // `shown_images` are borrowed mutably here.
        let caller = self
            .sessions
            .get(session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        match self
            .shown_images
            .keep(caller, path, dir, reply, &mut self.ids)
        {
            Ok(ask) => {
                self.perform_files([ask]);
                Ok(None)
            }
            Err(refusal) => Ok(Some(Err(refusal.to_owned()))),
        }
    }

    /// Performs what a `show_image` call that took the port's answers in comes to: sends a
    /// refusal, or records the kept picture in its session's transcript, shows it and answers.
    /// A session deleted meanwhile is told so, and its data is deleted again, since the copy
    /// may have been written after the first deletion.
    pub(in crate::app) fn perform_image(&mut self, effect: ImageEffect) {
        match effect {
            ImageEffect::Reply { to, answer } => to.send(answer),
            ImageEffect::Record {
                project,
                session,
                image,
                shown,
                to,
            } => {
                let recorded = self.apply_update(&session, &TranscriptRecord::ImageShown(image));
                to.send(if recorded.is_ok() {
                    Ok(self.hand_over(&session, shown))
                } else {
                    self.queue.send(StoreCommand::Delete { project, session });
                    Err(DELETED_SESSION.to_owned())
                });
            }
        }
    }

    /// Hands `shown` of `session` to [`Drawings::show`](crate::app::drawings::Drawings::show),
    /// told whether the session is the selected one, and returns the answer to its call. When
    /// it is not, `shown` waits, for [`show_what_waits`](Self::show_what_waits); when it is,
    /// nothing older waits any longer.
    fn hand_over(&mut self, session: &SessionId, shown: ToShow) -> String {
        let selected = self.sessions.is_current(session);
        let changed = if selected {
            self.sessions.nothing_waits(session)
        } else {
            self.sessions.shown_unseen(session, shown.mark())
        };
        if let Some(project) = changed {
            self.save_sessions(&project);
        }
        self.drawings.show(shown, selected).to_owned()
    }

    /// Queues the newest thing that waits for the user in the selected session. Does nothing
    /// while the transcript is not loaded or holds nothing that waits; the arrival of the
    /// transcript, or of a tool call in it, calls this again.
    pub(in crate::app) fn show_what_waits(&mut self) {
        if let Some(shown) = self.take_what_waits() {
            self.drawings.show(shown, true);
        }
    }

    /// The newest waiting thing the selected session's transcript holds, when that is loaded;
    /// it waits no longer then, nor does anything older, which is saved.
    fn take_what_waits(&mut self) -> Option<ToShow> {
        let session = self.sessions.current()?.clone();
        let dir = self.attachment_dir(&session).ok()?;
        let waiting = &self.sessions.get(&session)?.shown_waiting;
        let newest = self.transcript(&session)?.newest_waiting(waiting, &dir)?;
        let project = self.sessions.shown_at_last(&session, &newest.mark())?;
        self.save_sessions(&project);
        Some(newest)
    }
}

#[cfg(test)]
mod tests;
