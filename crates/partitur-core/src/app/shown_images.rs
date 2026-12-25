//! The `show_image` tool: a session's agent shows the user a picture file, and Partitur keeps a
//! copy of it, so the picture can be shown again after the file changed or is gone.
//!
//! A blank path is refused at once, and nothing is asked. Otherwise one request to the files
//! port copies the file into the session's attachment folder, a relative path counting from the
//! session's folder, and the call is answered when the port has answered. A file that is no
//! picture, or cannot be copied, is refused with the port's words. A kept picture is recorded in
//! the session's transcript and shown as a drawing is. Several calls may wait at once, each for
//! its own request.
//!
//! [`ShownImages`] keeps the calls waiting for the port. It sees no port: it draws the id of
//! each request from [`Ids`] and returns the request as a [`FilesAsk`], which the router sends.
//! Taking the port's answers in returns a refusal to send, or the kept picture, which the router
//! records on the session and shows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::FilesAnswers;
use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use crate::drawing::{KeptImage, ToShow};
use crate::files::{FilesAnswer, FilesQuery, FilesRequestId};
use crate::ids::{ProjectId, SessionId};
use crate::machine_path::MachinePath;
use crate::session::Session;
use crate::tool_call::{ToolAnswer, ToolReply};

/// The answer to a call with a blank path.
const NO_PATH_GIVEN: &str = "show_image needs a path";

/// The answer to a call whose request came back without the copy.
const NO_ANSWER: &str = "the file system gave no answer";

/// A `show_image` call waiting for the copy of its picture.
#[derive(Debug)]
struct PendingImage {
    /// The project the session belongs to.
    project: ProjectId,
    /// The session that called the tool.
    session: SessionId,
    /// The picture file, on the session's machine.
    path: MachinePath,
    /// The attachment folder of the session, which the copy goes to.
    dir: PathBuf,
    /// Where the answer to the call goes.
    reply: Arc<dyn ToolReply>,
}

/// What a call that took the port's answers in asks the router to do.
#[derive(Debug)]
pub(super) enum ImageEffect {
    /// Send `answer` to the call.
    Reply {
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
        /// The answer.
        answer: ToolAnswer,
    },
    /// Record `image` in the transcript of `session`, show its copy and answer the call
    /// through `to`; a session deleted meanwhile is told so, and its data, which the copy is
    /// part of, is deleted again.
    Record {
        /// The project the session belongs to, or belonged to.
        project: ProjectId,
        /// The session that showed the picture.
        session: SessionId,
        /// The picture as the transcript keeps it.
        image: KeptImage,
        /// The copy, for the viewer.
        shown: ToShow,
        /// Where the answer to the call goes.
        to: Arc<dyn ToolReply>,
    },
}

/// The `show_image` calls waiting for the files port, by the request that serves each.
#[derive(Debug, Default)]
pub(super) struct ShownImages {
    /// The calls waiting, by request.
    pending: HashMap<FilesRequestId, PendingImage>,
}

impl ShownImages {
    /// Takes the `show_image` call of `session` for the picture at `path`, which counts from the
    /// session's folder when it is relative. The call waits, with `reply`, for the copy into
    /// `dir` that the returned request asks for, under the next files id drawn for the images.
    ///
    /// # Errors
    ///
    /// Returns the refusal of a blank path; no id is drawn then.
    pub(super) fn keep(
        &mut self,
        session: &Session,
        path: &Path,
        dir: PathBuf,
        reply: &Arc<dyn ToolReply>,
        ids: &mut Ids,
    ) -> Result<FilesAsk, &'static str> {
        if path.to_string_lossy().trim().is_empty() {
            return Err(NO_PATH_GIVEN);
        }
        let path = session.cwd.join(path);
        let request = ids.files(FilesOwner::Images);
        let queries = vec![FilesQuery::KeepImage {
            source: path.clone(),
            dir: dir.clone(),
        }];
        self.pending.insert(
            request,
            PendingImage {
                project: session.project.clone(),
                session: session.id.clone(),
                path,
                dir,
                reply: Arc::clone(reply),
            },
        );
        Ok(FilesAsk { request, queries })
    }

    /// Takes the port's `answers` to `request` and returns what the call waiting for it comes
    /// to: a refusal to send, or the kept picture to record. `None` when no call waits for
    /// `request`.
    pub(super) fn answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Option<ImageEffect> {
        let pending = self.pending.remove(&request)?;
        let refusal = match answers.into_iter().next() {
            Some(Ok(FilesAnswer::ImageKept(copy))) => {
                return Some(ImageEffect::Record {
                    project: pending.project,
                    session: pending.session,
                    shown: ToShow::Image(pending.dir.join(&copy)),
                    image: KeptImage {
                        path: pending.path.as_path().to_path_buf(),
                        copy,
                    },
                    to: pending.reply,
                });
            }
            Some(Err(error)) => error.to_string(),
            _ => NO_ANSWER.to_owned(),
        };
        Some(ImageEffect::Reply {
            to: pending.reply,
            answer: Err(refusal),
        })
    }
}

#[cfg(test)]
mod tests;
