//! Routes what an agent shows the user: `show_svg` and `show_html`, whose drawing is checked and
//! handed to [`Drawings`], and `show_image`, whose call is handed to [`ShownImages`] and whose
//! copy is asked of the files port. A kept picture is recorded in the transcript here and then
//! handed to [`Drawings`] too.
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
    /// A session deleted meanwhile is told so.
    pub(in crate::app) fn perform_image(&mut self, effect: ImageEffect) {
        match effect {
            ImageEffect::Reply { to, answer } => to.send(answer),
            ImageEffect::Record {
                session,
                image,
                shown,
                to,
            } => {
                let recorded = self.apply_update(&session, &TranscriptRecord::ImageShown(image));
                to.send(match recorded {
                    Ok(()) => Ok(self.hand_over(&session, shown)),
                    Err(_) => Err(DELETED_SESSION.to_owned()),
                });
            }
        }
    }

    /// Hands `shown` of `session` to [`Drawings::show`](crate::app::drawings::Drawings::show),
    /// told whether the session is the selected one, and returns the answer to its call.
    fn hand_over(&mut self, session: &SessionId, shown: ToShow) -> String {
        let selected = self.sessions.is_current(session);
        self.drawings.show(shown, selected).to_owned()
    }
}

#[cfg(test)]
mod tests;
