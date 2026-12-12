//! Routes the answers of the files port: each request id is drawn from [`Ids`] under the owner
//! that asks it, and the answer goes to that owner alone. An answer whose owner was taken
//! already, or whose id was never drawn, is dropped.
//!
//! [`Ids`]: crate::app::ids::Ids

use std::path::Path;

use crate::app::files_ask::FilesAsk;
use crate::app::ids::FilesOwner;
use crate::app::{App, AppError, FilesAnswers};
use crate::files::{FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId};
use crate::ids::ProjectId;

impl App {
    /// Queues `queries` at the files port for the caller and returns the request, which the
    /// answers are handed out under by [`take_files_answers`](Self::take_files_answers).
    pub fn ask_files(&mut self, queries: Vec<FilesQuery>) -> FilesRequestId {
        let ask = self.lookups.ask(queries, &mut self.ids);
        let request = ask.request;
        self.perform_files([ask]);
        request
    }

    /// Hands out the answers to the requests of [`ask_files`](Self::ask_files) that arrived
    /// since the last call, in the order they arrived.
    pub fn take_files_answers(&mut self) -> Vec<(FilesRequestId, FilesAnswers)> {
        self.lookups.take()
    }

    /// Applies what the files port answered, and returns the project an opening ended with:
    /// one found again or one new, now in the [`tree`](Self::tree). The answer to the read of
    /// a session's files is kept for its prompts and its Env tab, and the prompts that waited
    /// for it go out. The paths an orchestrator's permission request names decide it once
    /// resolved. An answer to no request still waiting is dropped.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Files`] when the folder being opened could not be scanned, as when
    /// it is not a readable directory (a path that cannot be resolved is
    /// [`FilesError::NotADirectory`]); the folder is no longer being opened then. Returns
    /// [`AppError::Backend`] when a prompt that waited for a session's files, or the answer to
    /// a permission request decided on its resolved paths, cannot be queued.
    ///
    /// [`FilesError::NotADirectory`]: crate::files::FilesError::NotADirectory
    pub fn apply_files_event(&mut self, event: FilesEvent) -> Result<Option<ProjectId>, AppError> {
        let FilesEvent::Answered { request, answers } = event;
        let Some(owner) = self.ids.files_owner(request) else {
            return Ok(None);
        };
        // An owner that no longer waits for the answer hands it back; it is dropped then.
        match owner {
            FilesOwner::Context => {
                self.context_answered(request, answers)?;
            }
            FilesOwner::Paths => {
                self.paths_resolved(request, answers)?;
            }
            FilesOwner::Cleanup => {
                self.cleanup_resolved(request, answers);
            }
            FilesOwner::Folders => {
                self.folder_answered(request, &answers);
            }
            FilesOwner::Lookups => self.lookups.answered(request, answers),
            FilesOwner::Opening => return self.opening_answered(request, answers),
        }
        Ok(None)
    }

    /// The id of the next request to the files port, which `owner` asks; its answer is
    /// routed to `owner` by [`apply_files_event`](Self::apply_files_event).
    pub(in crate::app) fn files_request(&mut self, owner: FilesOwner) -> FilesRequestId {
        self.ids.files(owner)
    }

    /// Asks whether the folder `path` exists, unless that is on its way already; with
    /// `again` unset, only when it was never answered either.
    pub(in crate::app) fn ask_folder(&mut self, path: &Path, again: bool) {
        let ask = self.folders.ask(path, again, &mut self.ids);
        self.perform_files(ask);
    }

    /// Asks whether the folder `path` exists, even while an answer is on its way; the
    /// question's request.
    pub(in crate::app) fn ask_folder_now(&mut self, path: &Path) -> FilesRequestId {
        let ask = self.folders.ask_now(path, &mut self.ids);
        let request = ask.request;
        self.perform_files([ask]);
        request
    }

    /// Takes the answer to the question `request` asked about a folder, kept while the folder
    /// is shown, and checks the branch box of the session being prepared again, without
    /// asking anything; a Create or an approval that waited for the answer goes on. Answers
    /// no question waits for are dropped. A folder the port could not tell about counts as
    /// missing.
    pub(in crate::app) fn folder_answered(
        &mut self,
        request: FilesRequestId,
        answers: &[Result<FilesAnswer, FilesError>],
    ) {
        if !self.folders.answered(request, answers) {
            return;
        }
        self.recheck_draft();
        self.draft_folder_checked(request);
        self.split_folder_checked(request);
        self.folders.forget_unshown();
    }

    /// Sends each request in `asks` to the files port, in order.
    fn perform_files(&mut self, asks: impl IntoIterator<Item = FilesAsk>) {
        for ask in asks {
            self.files.query(ask.request, ask.queries);
        }
    }
}

#[cfg(test)]
mod folders_tests;
#[cfg(test)]
mod lookups_tests;
