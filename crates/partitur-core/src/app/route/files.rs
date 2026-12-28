//! Routes the answers of the files port: each request id is drawn from [`Ids`] under the owner
//! that asks it, and the answer goes to that owner alone. An answer whose owner was taken
//! already, or whose id was never drawn, is dropped.
//!
//! [`Ids`]: crate::app::ids::Ids

use crate::app::files_ask::FilesAsk;
use crate::app::ids::FilesOwner;
use crate::app::opening::OpeningEffect;
use crate::app::{App, AppError, FilesAnswers};
use crate::files::{FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId};
use crate::ids::ProjectId;
use crate::machine_path::MachinePath;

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

    /// Starts opening the folder `root` as a project, in the background: the folder is
    /// scanned for its repositories through the files port, and the answer is applied by
    /// [`apply_files_event`](Self::apply_files_event). Until then the [`tree`](Self::tree)
    /// lists the folder among the ones being opened. A folder that is being opened already is
    /// not asked about again.
    ///
    /// The project is stored under the canonical form of `root`. A folder that is already
    /// known (compared by canonical path) is rescanned instead and keeps its id; a closed one is
    /// reopened with its sessions.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use partitur_core::testing::{
    ///     FixedClock, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, apply_files,
    ///     single_claude,
    /// };
    /// use partitur_core::{App, GlobalSettings, MachinePath};
    ///
    /// let files = MemoryFiles::new();
    /// files.add_folder("/work/shop/api/.git");
    /// let (backends, default) = single_claude();
    /// let store = MemoryStore::new();
    /// let mut app = App::load(
    ///     Box::new(RecordingBackend::new()),
    ///     Box::new(store.clone()),
    ///     Box::new(store),
    ///     Box::new(MemoryGit::new()),
    ///     Box::new(files.clone()),
    ///     backends,
    ///     default,
    ///     GlobalSettings::default(),
    ///     Box::new(FixedClock::default()),
    /// )?;
    ///
    /// app.open_project(&MachinePath::local("/work/shop"));
    /// assert_eq!(app.tree().opening[0].name, "shop");
    /// assert!(app.tree().projects.is_empty());
    ///
    /// // The scan, then the settings of the new project, arrive.
    /// assert!(apply_files(&mut app, &files).is_empty());
    /// assert!(app.tree().opening.is_empty());
    /// assert_eq!(app.tree().projects[0].repositories[0].name, "api");
    /// # Ok(())
    /// # }
    /// ```
    pub fn open_project(&mut self, root: &MachinePath) {
        let ask = self
            .openings
            .open(root, self.sessions.projects(), &mut self.ids);
        self.perform_files(ask);
    }

    /// Applies what the files port answered, and returns the project an opening ended with:
    /// one found again or one new, now in the [`tree`](Self::tree). The answer to the read of
    /// a session's files is kept for its prompts and its Env tab, and the prompts that waited
    /// for it go out. The paths an orchestrator's permission request names decide it once
    /// resolved, and its command is handed to a checker once the free folders are known. A
    /// `show_image` call is answered, and its picture recorded and shown, once the copy is kept. An
    /// answer to no request still waiting is dropped.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Files`] when the folder being opened could not be scanned, as when
    /// it is not a readable directory (a path that cannot be resolved is
    /// [`FilesError::NotADirectory`]); the folder is no longer being opened then. Returns
    /// [`AppError::Backend`] when a prompt that waited for a session's files, or the answer to
    /// a permission request decided on its resolved paths or its command, cannot be queued.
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
            FilesOwner::CheckFolders => {
                self.check_folders_read(request, answers)?;
            }
            FilesOwner::Cleanup => {
                self.cleanup_resolved(request, answers);
            }
            FilesOwner::Folders => {
                self.folder_answered(request, &answers);
            }
            FilesOwner::Lookups => self.lookups.answered(request, answers),
            FilesOwner::Opening => return self.opening_answered(request, answers),
            FilesOwner::Images => {
                if let Some(effect) = self.shown_images.answered(request, answers) {
                    self.perform_image(effect);
                }
            }
        }
        Ok(None)
    }

    /// Asks whether the folder `path` exists, unless that is on its way already; with
    /// `again` unset, only when it was never answered either.
    pub(in crate::app) fn ask_folder(&mut self, path: &MachinePath, again: bool) {
        let ask = self.folders.ask(path, again, &mut self.ids);
        self.perform_files(ask);
    }

    /// Asks whether the folder `path` exists, even while an answer is on its way; the
    /// question's request.
    pub(in crate::app) fn ask_folder_now(&mut self, path: &MachinePath) -> FilesRequestId {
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

    /// Takes the `answers` to `request` when a folder is being opened under it, and returns
    /// the project the opening ended with, as
    /// [`apply_files_event`](Self::apply_files_event) describes; an answer to no opening still
    /// waiting is dropped.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Files`] when the folder could not be scanned, or the scan was not
    /// answered.
    fn opening_answered(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Result<Option<ProjectId>, AppError> {
        let effects = self
            .openings
            .answered(request, answers, self.sessions.projects(), &mut self.ids)
            .map_err(AppError::Files)?;
        Ok(self.perform_opening(effects))
    }

    /// Performs what an opening returned, and returns the project it ended with, if any.
    fn perform_opening(&mut self, effects: Vec<OpeningEffect>) -> Option<ProjectId> {
        let mut ended = None;
        for effect in effects {
            match effect {
                OpeningEffect::Ask(ask) => self.perform_files([ask]),
                OpeningEffect::Reopen { project, listing } => {
                    self.reopen_project(&project, &listing);
                    self.read_project_page(&project);
                    ended = Some(project);
                }
                OpeningEffect::Add { project, settings } => {
                    let id = project.id.clone();
                    self.add_project(project, settings);
                    self.read_project_page(&id);
                    ended = Some(id);
                }
            }
        }
        ended
    }

    /// Sends each request in `asks` to the files port, in order.
    pub(in crate::app) fn perform_files(&mut self, asks: impl IntoIterator<Item = FilesAsk>) {
        for ask in asks {
            self.files.query(ask.request, ask.queries);
        }
    }
}

#[cfg(test)]
mod folders_tests;
#[cfg(test)]
mod lookups_tests;
