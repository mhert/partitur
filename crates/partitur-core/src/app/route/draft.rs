//! Routes the new-session sheet's warm session, settings, branch box and Create: looks up what
//! [`Draft`] reads (the project, the newest session, the backends configured on the project's
//! machine, and for the branch box the sessions, the global settings, the home folder on that
//! machine, the busy repositories and the folders known to exist), places a scope by asking git to
//! read its repositories, starts and closes the warm sessions it hands out at the backend, forgets
//! the old ones, and shows the folder the branch box's worktree would go to and asks whether it
//! exists. For a Create it reads the clock, queues the fresh reading and the git work the component
//! hands out at the git port, tells the queue which repositories they keep busy, holds and releases
//! the repository while the fresh reading waits for the folder answer, and launches or undoes what
//! the component hands out once git has run.
//!
//! [`Draft`]: crate::app::draft::Draft

use crate::GitEvent;
use crate::app::draft::{
    CheckOutcome, Created, Discarded, FolderAnswered, Place, Press, Ran, Rewarm, Seed, Warm,
    Worktree, newest, seed_branch,
};
use crate::app::folders::{Folders, Owner};
use crate::app::git_queue::GitQueue;
use crate::app::ids::GitOwner;
use crate::app::settings::Settings;
use crate::app::workspace::{Branching, Context, RepoState, Target};
use crate::app::{App, AppError};
use crate::backend::{BackendEvent, SessionSetup};
use crate::files::FilesRequestId;
use crate::git::GitQuery;
use crate::ids::{BackendId, ConfigValueId, ProjectId, SessionId};
use crate::machine_path::{Machine, MachinePath};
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
    /// or the scope's repository does not exist and [`AppError::NotConnected`] while the
    /// project's machine is a host that is not connected; nothing changes then.
    pub fn prepare_session(&mut self, project: ProjectId, scope: Scope) -> Result<(), AppError> {
        let choice = seed_branch(newest(self.sessions.all(), &project));
        let target = self.project(&project)?;
        let machine = target.root.machine().clone();
        let default = self.settings.facts(&machine)?.default.clone();
        let orchestrator = is_orchestrator(target, &scope);
        let place = self.place(&project, &scope, orchestrator, choice)?;
        // The open draft is gone even when its close cannot be queued; only the outcome of
        // the new warm-up is reported, in the draft.
        drop(self.discard_draft());
        let newest = newest(self.sessions.all(), &project);
        let seed = Seed::of(&default, newest, |backend| {
            self.settings.has_backend(&machine, backend)
        });
        let warm = self.draft.open(project, scope, place, &seed, &mut self.ids);
        self.warm_up(&warm);
        Ok(())
    }

    /// The session being prepared, or `None` when the sheet is closed.
    pub fn draft(&self) -> Option<DraftView> {
        let project = self.project(self.draft.project()?).ok()?;
        self.draft
            .view(project, self.settings.backends(project.root.machine()))
    }

    /// The home folder of the machine the session is prepared on, by which its paths are
    /// shortened; `None` while that is not known and when the sheet is closed.
    pub fn draft_home(&self) -> Option<&MachinePath> {
        self.home_on(self.sessions.machine_of(self.draft.project()?))
    }

    /// Moves the session being prepared to the configured backend `backend`: the warm
    /// session is closed and a fresh one, under a new id, starts on `backend`. The wanted
    /// model, effort and auto-allow stay, and the pickers wait for the new agent. Picking the
    /// backend the warm session runs on changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared,
    /// [`AppError::NotConnected`] while its project's machine is a host that is not connected,
    /// [`AppError::Workspace`] while it is being created, [`AppError::UnknownBackend`] when
    /// `backend` is not configured on that machine and [`AppError::Backend`] when the warm
    /// session cannot be closed; nothing changes then.
    pub fn draft_backend(&mut self, backend: BackendId) -> Result<(), AppError> {
        let machine = self.connected_draft_machine()?;
        let configured = self.settings.has_backend(machine, &backend);
        let Some(warm) = self.draft.backend_change(&backend, configured)? else {
            return Ok(());
        };
        self.backend.close_session(warm)?;
        self.rewarm(Rewarm::OnBackend(backend));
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
        let Discarded { warm, hold } = self.draft.discard().ok_or(AppError::NoDraft)?;
        self.folders.hide(&Owner::Draft);
        if let Some(hold) = hold {
            self.release(hold);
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

    /// Creates the session being prepared and selects it, once git has done its work, if any.
    ///
    /// The session is titled "untitled" and starts [`Idle`] with the chosen
    /// backend and auto-allow. Unless it works in a worktree it adopts the warm session and
    /// keeps its id: once the agent has answered, the session is attached with the agent's
    /// backend id and options, records the wanted model and effort where the agent lists them
    /// (else the agent's current ones), gets the updates the agent reported so far, and the
    /// values that differ from the agent's current ones are sent. Before the agent has
    /// answered, the session records the wanted values as they are, and they are applied when
    /// the answer arrives.
    ///
    /// Create goes in this order:
    ///
    /// 1. The draft must exist, must not be creating already, and its agent must have started.
    /// 2. The branch box is checked again, against the sessions, settings, folders and busy
    ///    repositories as they are now; a reason that blocks Create fails it.
    /// 3. Checked-out mode, the existing branch the main checkout has already, and an
    ///    orchestrator need no git work: the session is created at once, working in the
    ///    repository as it is checked out, adopting the warm session, and
    ///    [`Created::Session`] is returned. An orchestrator records the branch settings for its
    ///    children, with the name trimmed.
    /// 4. Reusing the worktree an existing branch is checked out in needs no git work either,
    ///    and the repository is not read again: the session is created at once from what the
    ///    sheet shows, records that worktree as its workspace
    ///    ([`Workspace::ExistingWorktree`]), runs in it and starts afresh there under a new id,
    ///    the warm session closed as [`discard_draft`](Self::discard_draft) closes it, and
    ///    [`Created::Session`] is returned.
    /// 5. Worktree and New branch mode, and an existing branch the main checkout switches to
    ///    or that gets a new worktree, read the repository again, and [`Created::Pending`] is
    ///    returned; the draft is creating and frozen from now on, and the repository is busy
    ///    from the press until the git work has run. When the fresh reading arrives it
    ///    replaces the earlier one in the box, and the box is checked against it:
    ///    a new branch must not exist and its base must, an existing branch must still be one
    ///    of the repository, and the work must be the same as the sheet showed (the same
    ///    fetch, for one). A reason that blocks Create, or a reading that failed, ends the
    ///    creating state and shows in the box. Otherwise the git work is queued, which keeps
    ///    the repository busy until it has run: for a new branch the fetch when wanted, then
    ///    the branch or worktree, made from `<remote>/<base>` when fetching, else from
    ///    `<base>`; for an existing branch the switch of the main checkout to it, or the new
    ///    worktree on it. A run git cannot queue ends the creating state with the reason.
    ///
    /// The head the main checkout returns to on an undo comes from that fresh reading. A
    /// switch made outside Partitur between that reading and the git work is not seen.
    ///
    /// When git reports back through [`apply_git_event`](Self::apply_git_event), a failed step
    /// made nothing: the draft stays and shows git's reason, as for an existing branch deleted
    /// after the fresh reading. Otherwise, when its agent failed meanwhile, the session is not
    /// created, what git made or changed is undone (a switched main checkout goes back to the
    /// head the fresh reading saw, and an existing branch is never deleted), and the draft
    /// stays and shows why. Otherwise the session records its workspace
    /// ([`Workspace::NewBranch`], [`Workspace::Worktree`], [`Workspace::ExistingBranch`] or
    /// [`Workspace::WorktreeOnExisting`]) and its save is queued; a save that then fails
    /// leaves the session in place and arrives through
    /// [`apply_store_event`](Self::apply_store_event). Otherwise a session in the main
    /// checkout adopts the warm session in the repository, and a session in a new worktree
    /// starts afresh there, under a new id: the warm session is closed as
    /// [`discard_draft`](Self::discard_draft) closes it, and every event it still reports is
    /// ignored. The draft is gone and the session selected. A backend error of starting it is
    /// returned from `apply_git_event`; the session exists all the same.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared, [`AppError::NotConnected`]
    /// while its project's machine is a host that is not connected, [`AppError::Workspace`]
    /// while it is being created or with the reason the branch box blocks Create,
    /// [`AppError::DraftFailed`] when its agent could not start and [`AppError::Git`] when the git
    /// port cannot queue the work (in each of these cases the session is not created and the draft
    /// stays as it was), and afterwards [`AppError::Backend`] when a choice cannot be sent; the
    /// session is created and selected then all the same.
    ///
    /// [`Idle`]: crate::session::Status::Idle
    /// [`Workspace::ExistingWorktree`]: crate::session::Workspace::ExistingWorktree
    /// [`Workspace::NewBranch`]: crate::session::Workspace::NewBranch
    /// [`Workspace::Worktree`]: crate::session::Workspace::Worktree
    /// [`Workspace::ExistingBranch`]: crate::session::Workspace::ExistingBranch
    /// [`Workspace::WorktreeOnExisting`]: crate::session::Workspace::WorktreeOnExisting
    pub fn create_from_draft(&mut self) -> Result<Created, AppError> {
        self.connected_draft_machine()?;
        let now = self.clock.now();
        let pressed = branch_context(
            self.sessions.all(),
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| self.draft.press(context, now, &mut self.ids),
        )?;
        self.show_draft_worktree(pressed.shown);
        let check = match pressed.next? {
            Press::Launch(launch) => {
                let (id, started) = self.launch(launch);
                return started.map(|()| Created::Session(id));
            }
            Press::Check(check) => check,
        };
        if let Err(refused) = self.git.query(check.ask.request, check.ask.queries.clone()) {
            self.draft.check_refused(&check.ask);
            self.ids.forget_git(check.ask.request);
            return Err(AppError::Git(refused));
        }
        self.git_queue.started(check.ask.request, check.held);
        let checking = check
            .worktree
            .map(|worktree| self.ask_folder_now(&worktree));
        self.draft.check_accepted(&check.ask, checking);
        Ok(Created::Pending)
    }

    /// Goes on with the Create in flight once `request`, the question it asked when pressed,
    /// is answered: the fresh reading it held is checked now.
    pub(in crate::app) fn draft_folder_checked(&mut self, request: FilesRequestId) {
        let FolderAnswered::Resume { hold } = self.draft.folder_answered(request) else {
            return;
        };
        if let Some(hold) = hold {
            self.release(hold);
        }
        let resumed = branch_context(
            self.sessions.all(),
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| self.draft.resume(context, &mut self.ids),
        );
        if let Some(outcome) = resumed {
            self.perform_check(outcome);
        }
    }

    /// Applies `event`, the answer to the fresh reading of a Create, as
    /// [`create_from_draft`](Self::create_from_draft) describes. A reading the draft no longer
    /// waits for is ignored.
    pub(in crate::app) fn apply_draft_check(&mut self, event: GitEvent) {
        let GitEvent::Answered { request, answers } = event else {
            return;
        };
        let checked = branch_context(
            self.sessions.all(),
            &self.settings,
            &self.git_queue,
            &self.folders,
            |context| {
                self.draft
                    .check_answered(request, answers, context, &mut self.ids)
            },
        );
        if let Some(outcome) = checked {
            self.perform_check(outcome);
        }
    }

    /// Applies `event`, the outcome of the git work of a Create, as
    /// [`create_from_draft`](Self::create_from_draft) describes: the session is launched, or
    /// what git made for a session that is not created is undone. A create whose sheet was
    /// cancelled is undone once it succeeded; a failed one made nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when the undo cannot be queued, and the
    /// [`AppError::Backend`] errors of starting the created session.
    pub(in crate::app) fn apply_draft_create(&mut self, event: GitEvent) -> Result<(), AppError> {
        let GitEvent::Ran {
            request, result, ..
        } = event
        else {
            return Ok(());
        };
        let now = self.clock.now();
        match self.draft.ran(request, result, now) {
            Some(Ran::Launch(launch)) => self.launch(launch).1,
            Some(Ran::Undo {
                repository,
                workspace,
                before,
            }) => self.undo(&repository, &workspace, &before),
            None => Ok(()),
        }
    }

    /// Performs `outcome` of a Create's fresh reading: a parked reading holds its repository
    /// until the folder answer arrives; a checked one shows the folder the box shows and
    /// queues the git work, which keeps every repository its steps change busy until it has
    /// run. A run git cannot queue ends the creating state with the reason.
    fn perform_check(&mut self, outcome: CheckOutcome) {
        match outcome {
            CheckOutcome::Park { repositories } => {
                let hold = self.git_hold(repositories);
                self.draft.parked(hold);
            }
            CheckOutcome::Checked { shown, run } => {
                self.show_draft_worktree(shown);
                let Some(run) = run else {
                    return;
                };
                let repositories = GitQueue::changed_by(&run.steps);
                match self.git.run(run.request, run.steps.clone()) {
                    Ok(()) => {
                        self.git_queue.started(run.request, repositories);
                        self.draft.run_accepted(&run);
                    }
                    Err(refused) => {
                        self.ids.forget_git(run.request);
                        self.draft.run_refused(&run, &refused.to_string());
                    }
                }
            }
        }
    }

    /// Checks the branch box of the session being prepared again, against the sessions, the
    /// global settings and the repositories busy now, and shows the folder its worktree would
    /// go to.
    pub(in crate::app) fn refresh_draft(&mut self) {
        let refreshed = branch_context(
            self.sessions.all(),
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
            self.sessions.all(),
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
            self.sessions.all(),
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
            self.sessions.all(),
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

    /// The machine the session being prepared will run on, once it is known to be connected.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::NotConnected`] while the machine is a host that is not connected.
    fn connected_draft_machine(&self) -> Result<&Machine, AppError> {
        let project = self.draft.project().ok_or(AppError::NoDraft)?;
        let machine = self.sessions.machine_of(project);
        self.settings.connected(machine)?;
        Ok(machine)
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
/// `settings` and the home folder on each machine, the repositories `git_queue` keeps busy and
/// the folders `folders` knows to exist. It takes the fields apart, so the caller may hold the
/// draft mutably meanwhile.
pub(super) fn branch_context<R>(
    sessions: &[Session],
    settings: &Settings,
    git_queue: &GitQueue,
    folders: &Folders,
    read: impl FnOnce(&Context<'_>) -> R,
) -> R {
    let busy = |repository: &MachinePath| git_queue.is_busy(repository);
    let exists = |folder: &MachinePath| folders.exists(folder);
    let home = |machine: &Machine| settings.home(machine).cloned();
    read(&Context {
        sessions,
        global: settings.global(),
        home: &home,
        busy: &busy,
        exists: &exists,
    })
}

#[cfg(test)]
mod tests;
