//! Routes the new-session sheet's warm session and settings: looks up what [`Draft`] reads
//! (the project, the newest session, the configured backends), places a scope through the
//! branch box, starts and closes the warm sessions it hands out at the backend, and forgets the
//! old ones. The branch box and the Create are still `App` methods in the component's module.
//!
//! [`Draft`]: crate::app::draft::Draft

use crate::app::draft::{Discarded, Rewarm, Seed, Warm, newest, seed_branch};
use crate::app::folders::Owner;
use crate::app::{App, AppError};
use crate::backend::{BackendEvent, SessionSetup};
use crate::ids::{BackendId, ConfigValueId, ProjectId, SessionId};
use crate::orchestrator::is_orchestrator;
use crate::review::ReviewMode;
use crate::session::Scope;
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

#[cfg(test)]
mod tests;
