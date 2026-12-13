//! Routes the new-session sheet's warm session, settings and branch box: looks up what
//! [`Draft`] reads (the project, the newest session, the configured backends, and for the
//! branch box the sessions, the global settings, the busy repositories and the folders known
//! to exist), places a scope by asking git to read its repositories, starts and closes the
//! warm sessions it hands out at the backend, forgets the old ones, and shows the folder the
//! branch box's worktree would go to and asks whether it exists. The Create is still `App`
//! methods in the component's module.
//!
//! [`Draft`]: crate::app::draft::Draft

use std::path::Path;

use crate::app::draft::{Discarded, Place, Rewarm, Seed, Warm, Worktree, newest, seed_branch};
use crate::app::folders::{Folders, Owner};
use crate::app::git_queue::GitQueue;
use crate::app::ids::GitOwner;
use crate::app::settings::Settings;
use crate::app::workspace::{Branching, Context, RepoState, Target};
use crate::app::{App, AppError};
use crate::backend::{BackendEvent, SessionSetup};
use crate::git::GitQuery;
use crate::ids::{BackendId, ConfigValueId, ProjectId, SessionId};
use crate::orchestrator::is_orchestrator;
use crate::review::ReviewMode;
use crate::session::{BranchChoice, BranchKind, BranchMode, Folder, Scope, Session};
use crate::view_model::DraftView;

impl App {
    /// Prepares a session in `project` for the new-session sheet and starts its warm
    /// session, as the [module](crate::app::draft) describes. A session being prepared
    /// already is discarded first, as [`discard_draft`](Self::discard_draft) does.
    ///
    /// The warm session works in the project root or the repository's folder, and is an
    /// orchestrator when the session will be one. A warm-up the backend cannot queue does not
    /// fail the call: the draft shows the failure instead.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] or [`AppError::UnknownRepository`] when `project`
    /// or the scope's repository does not exist; nothing changes then.
    pub fn prepare_session(&mut self, project: ProjectId, scope: Scope) -> Result<(), AppError> {
        let choice = seed_branch(newest(&self.sessions, &project));
        let orchestrator = is_orchestrator(self.project(&project)?, &scope);
        let place = self.place(&project, &scope, orchestrator, choice)?;
        // The open draft is gone even when its close cannot be queued; only the outcome of
        // the new warm-up is reported, in the draft.
        drop(self.discard_draft());
        let newest = newest(&self.sessions, &project);
        let seed = Seed {
            default_backend: self.settings.default_backend(),
            newest,
            newest_configured: newest.is_some_and(|newest| self.is_configured(&newest.backend)),
        };
        let warm = self.draft.open(project, scope, place, &seed, &mut self.ids);
        self.warm_up(&warm);
        Ok(())
    }

    /// The session being prepared, or `None` when the sheet is closed.
    pub fn draft(&self) -> Option<DraftView> {
        let project = self.project(self.draft.project()?).ok()?;
        self.draft.view(project, self.settings.backends())
    }

    /// Moves the session being prepared to the configured backend `backend`: the warm
    /// session is closed and a fresh one, under a new id, starts on `backend`. The wanted
    /// model, effort and auto-allow stay, and the pickers wait for the new agent. Picking the
    /// backend the warm session runs on changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared,
    /// [`AppError::Workspace`] while it is being created, [`AppError::UnknownBackend`] when
    /// `backend` is not configured and [`AppError::Backend`] when the warm session cannot be
    /// closed; nothing changes then.
    pub fn draft_backend(&mut self, backend: BackendId) -> Result<(), AppError> {
        let configured = self.is_configured(&backend);
        let Some(warm) = self.draft.backend_change(&backend, configured)? else {
            return Ok(());
        };
        self.backend.close_session(warm)?;
        self.rewarm(Rewarm::Backend(backend));
        Ok(())
    }

    /// Moves the session being prepared to `scope`, the whole project or one of its
    /// repositories, as an orchestrator when `orchestrator` is set: the warm session is closed
    /// and a fresh one, under a new id, starts in the scope's folder. The branch box applies
    /// to the new scope's repositories and reads them again in the background; the mode, name
    /// and fetch wish picked stay where the new scope offers them (a mode it does not offer
    /// shows as Checked-out and comes back with a scope that does), but an existing branch
    /// picked is dropped when the scope changes, since it was the old scope's. The backend,
    /// the wanted model and effort, and auto-allow stay, and the pickers wait for the new
    /// agent. Picking the scope and orchestrator flag the draft has changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared,
    /// [`AppError::Workspace`] while it is being created, [`AppError::UnknownRepository`] when
    /// the scope's repository does not exist and [`AppError::Backend`] when the warm session
    /// cannot be closed; the draft stays as it was then.
    pub fn draft_scope(&mut self, scope: Scope, orchestrator: bool) -> Result<(), AppError> {
        let Some(change) = self.draft.scope_change(&scope, orchestrator)? else {
            return Ok(());
        };
        let place = self.place(&change.project, &scope, orchestrator, change.choice)?;
        self.backend.close_session(change.warm)?;
        self.rewarm(Rewarm::Scope { scope, place });
        Ok(())
    }

    /// Picks the model `value` for the session being prepared and sets it on the warm
    /// session at once, so the agent can report the efforts that model offers.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared,
    /// [`AppError::Workspace`] while it is being created, [`AppError::NoSuchConfig`] when its
    /// agent has not answered yet or offers no model, and [`AppError::Backend`] when the
    /// backend cannot queue the change; nothing changes then.
    pub fn draft_model(&mut self, value: ConfigValueId) -> Result<(), AppError> {
        self.draft.editable()?;
        self.set_draft_model(value)
    }

    /// Picks the reasoning effort `value` for the session being prepared; it is sent when
    /// the session is created.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created.
    pub fn draft_effort(&mut self, value: ConfigValueId) -> Result<(), AppError> {
        self.draft.set_effort(value)
    }

    /// Sets whether the session being prepared will grant permission requests without
    /// asking.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created.
    pub fn draft_auto_allow(&mut self, enabled: bool) -> Result<(), AppError> {
        self.draft.set_auto_allow(enabled)
    }

    /// Sets when the session being prepared has its commits shown for review. An
    /// orchestrator's mode is the default of its children.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created.
    pub fn draft_review(&mut self, mode: ReviewMode) -> Result<(), AppError> {
        self.draft.set_review(mode)
    }

    /// Discards the session being prepared: the draft is gone, every event its warm
    /// session still reports is ignored, and the warm session is closed. While Create reads
    /// the repository again, nothing has been queued that changes it, so nothing is undone.
    /// While its git work is in flight, the sheet still closes at once: what that work makes
    /// is undone once it has run, and the repository stays busy until then; work that failed
    /// made nothing to undo. An undo that fails is reported by
    /// [`apply_git_event`](Self::apply_git_event).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Backend`] when the close cannot be queued; the draft is gone either way.
    pub fn discard_draft(&mut self) -> Result<(), AppError> {
        let Discarded {
            warm,
            hold,
            creating,
        } = self.draft.discard().ok_or(AppError::NoDraft)?;
        self.folders.hide(&Owner::Draft);
        if let Some(hold) = hold {
            self.release(hold);
        }
        if let Some(request) = creating {
            self.git_work.abandon(request);
        }
        self.forget(std::slice::from_ref(&warm));
        self.backend.close_session(warm)?;
        Ok(())
    }

    /// Picks the branch mode of the session being prepared.
    ///
    /// Every `draft_*` change clears the reason the last Create failed. While the git work of
    /// a Create is in flight, each of them returns [`AppError::Workspace`] (`the session is
    /// being created`) and changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or when the session is not offered
    /// `mode`; nothing changes then.
    pub fn draft_mode(&mut self, mode: BranchMode) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_mode(mode))
    }

    /// Names the new branch of the session being prepared, as typed; surrounding spaces are
    /// ignored when it is checked and used.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created.
    pub fn draft_branch(&mut self, name: String) -> Result<(), AppError> {
        self.change_branch(|branch| {
            branch.set_branch(name);
            Ok(())
        })
    }

    /// Picks the branch the new branch of the session being prepared starts from.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or when `base` is not among the bases
    /// offered, as while git has not answered yet; nothing changes then.
    pub fn draft_base(&mut self, base: String) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_base(base))
    }

    /// Sets whether the base of the session being prepared is fetched first.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or when fetching is turned on for a
    /// loaded base without a remote counterpart; nothing changes then.
    pub fn draft_fetch(&mut self, fetch: bool) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_fetch(fetch))
    }

    /// Moves the session being prepared to `folder`, the main checkout or a worktree, keeping
    /// its branch kind; working as it is becomes a new branch in a worktree.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or when the session is not offered
    /// the mode that makes; nothing changes then.
    pub fn draft_folder(&mut self, folder: Folder) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_folder(folder))
    }

    /// Sets the branch kind of the session being prepared, as is, existing or new, in the
    /// folder it has.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created, for as is in a worktree, or when
    /// the session is not offered the mode that makes; nothing changes then.
    pub fn draft_kind(&mut self, kind: BranchKind) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_kind(kind))
    }

    /// Picks the existing branch `name` for the session being prepared, keeping its mode.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or when the box does not list
    /// `name` among the existing branches, as while git has not answered yet; nothing changes
    /// then.
    pub fn draft_existing(&mut self, name: String) -> Result<(), AppError> {
        self.change_branch(|branch| branch.set_existing(name))
    }

    /// Works on the existing branch the typed name of the new branch names instead, in the
    /// same folder, as the box's `use existing` link offers.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created, when the name names no existing
    /// branch, or when the session is not offered the mode that makes; nothing changes then.
    pub fn draft_use_existing(&mut self) -> Result<(), AppError> {
        self.change_branch(Branching::use_existing)
    }

    /// Checks the branch box of the session being prepared again, against the sessions, the
    /// global settings and the repositories busy now, and shows the folder its worktree would
    /// go to.
    pub(in crate::app) fn refresh_draft(&mut self) {
        let refreshed = branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| self.draft.refresh(context),
        );
        if let Some(shown) = refreshed {
            self.show_draft_worktree(shown);
        }
    }

    /// Recomputes the branch box of the session being prepared with what arrived, asking
    /// nothing.
    pub(in crate::app) fn recheck_draft(&mut self) {
        branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| self.draft.recheck(context),
        );
    }

    /// Applies `change` to the branch box of the session being prepared and recomputes it,
    /// showing what it shows, also when `change` refused.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or with the reason `change` refused.
    fn change_branch(
        &mut self,
        change: impl FnOnce(&mut Branching) -> Result<(), String>,
    ) -> Result<(), AppError> {
        let changed = branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| self.draft.change_branch(change, context),
        )?;
        self.show_draft_worktree(changed.shown);
        changed
            .refused
            .map_or(Ok(()), |reason| Err(AppError::Workspace(reason)))
    }

    /// Shows `shown`, the folder the branch box's worktree would go to, for the sheet, and
    /// asks again whether it exists, when there is one.
    pub(in crate::app) fn show_draft_worktree(&mut self, shown: Worktree) {
        let Worktree(worktree) = shown;
        self.folders
            .show(Owner::Draft, worktree.iter().cloned().collect());
        if let Some(worktree) = worktree {
            self.ask_folder(&worktree, true);
        }
    }

    /// Where a session of `scope` in `project`, an orchestrator when `orchestrator` is set,
    /// works and how it uses git: its folder and its branch box starting from `choice`, whose
    /// repositories git is asked to read in the background. A reading git refuses shows as
    /// failed in the box. The box is refreshed and what it shows is shown.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] or [`AppError::UnknownRepository`] when `project`
    /// or the scope's repository does not exist; nothing is asked of git then.
    fn place(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        orchestrator: bool,
        choice: BranchChoice,
    ) -> Result<Place, AppError> {
        let cwd = self.working_directory(project, scope)?;
        let found = self.project(project)?.clone();
        let target = Target::read(&found, scope, orchestrator, |queries| {
            self.query_draft_inspect(queries)
        });
        let settings = self
            .project_settings(project)
            .cloned()
            .map_err(|error| error.to_string());
        let mut place = Place::new(found, cwd, orchestrator, target, choice, settings);
        let shown = branch_context(
            &self.sessions,
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| place.refresh(context),
        );
        self.show_draft_worktree(shown);
        Ok(place)
    }

    /// Asks git to read the repositories `queries` name for the branch box, and returns the
    /// state they start in: loading until git answers, or failed with the reason git refused
    /// the request, whose id is then forgotten.
    fn query_draft_inspect(&mut self, queries: Vec<GitQuery>) -> RepoState {
        let request = self.ids.git(GitOwner::DraftInspect);
        match self.git.query(request, queries) {
            Ok(()) => {
                self.git_queue.started(request, Vec::new());
                RepoState::Loading(request)
            }
            Err(error) => {
                self.ids.forget_git(request);
                RepoState::Failed(error.to_string())
            }
        }
    }

    /// The warm session of the session being prepared and its project, `None` when the sheet
    /// is closed.
    pub(in crate::app) fn draft_session(&self) -> Option<(&SessionId, &ProjectId)> {
        self.draft.warm()
    }

    /// Whether `session` is the warm session of the session being prepared.
    pub(in crate::app) fn is_draft(&self, session: &SessionId) -> bool {
        self.draft.is_warm(session)
    }

    /// The backend the warm session `session` runs on, `None` when it is not the warm session.
    pub(in crate::app) fn draft_backend_of(&self, session: &SessionId) -> Option<&BackendId> {
        self.draft.backend_of(session)
    }

    /// Applies `event` of the warm session, as [`apply_event`](Self::apply_event) describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when the wanted model cannot be queued.
    pub(in crate::app) fn draft_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        match self.draft.event(event) {
            Some(model) => self.set_draft_model(model),
            None => Ok(()),
        }
    }

    /// Sets the model `value` on the warm session, as [`draft_model`](Self::draft_model)
    /// describes, also while the session is being created.
    ///
    /// # Errors
    ///
    /// As [`draft_model`](Self::draft_model), without [`AppError::Workspace`].
    fn set_draft_model(&mut self, value: ConfigValueId) -> Result<(), AppError> {
        let set = self.draft.model_change(value)?;
        self.backend
            .set_config(set.session.clone(), &set.option, &set.value)?;
        self.draft.model_changed(&set);
        Ok(())
    }

    /// Warms the draft up afresh with `to`, once its old warm session's close was queued:
    /// the old warm session is forgotten and the new one started.
    fn rewarm(&mut self, to: Rewarm) {
        if let Some(rewarmed) = self.draft.rewarm(to, &mut self.ids) {
            self.forget(std::slice::from_ref(&rewarmed.forget));
            self.warm_up(&rewarmed.warm);
        }
    }

    /// Starts the warm session `warm` at the backend; a create the backend cannot queue fails
    /// the draft.
    fn warm_up(&mut self, warm: &Warm) {
        let queued = self.backend.new_session(
            warm.request,
            warm.session.clone(),
            &warm.backend,
            &warm.cwd,
            SessionSetup::for_role(warm.role),
        );
        if let Err(error) = queued {
            self.draft.warm_refused(warm, &error.to_string());
        }
        self.refresh_tool_notes();
    }
}

/// Runs `read` with what the branch box of the sheet reads: `sessions`, the global layer of
/// `settings`, the repositories `git_queue` keeps busy and the folders `folders` knows to
/// exist. It takes the fields apart, so the caller may hold the draft mutably meanwhile.
pub(in crate::app) fn branch_context<R>(
    sessions: &[Session],
    settings: &Settings,
    git_queue: &GitQueue,
    folders: &Folders,
    read: impl FnOnce(&Context<'_>) -> R,
) -> R {
    let busy = |repository: &Path| git_queue.is_busy(repository);
    let exists = |folder: &Path| folders.exists(folder);
    read(&Context {
        sessions,
        global: settings.global(),
        busy: &busy,
        exists: &exists,
    })
}

#[cfg(test)]
mod tests;
