//! The session the new-session sheet prepares before it exists.
//!
//! Opening the sheet starts a warm session: a backend session on the seeded backend, in the folder
//! and with the orchestrator flag the real session will have, so the agent reports the models and
//! efforts it offers before anything is created. The newest session of the project seeds the
//! backend, model, effort, auto-allow and review mode; a seed whose backend is no longer configured
//! gives only its auto-allow and review mode, and a project without sessions starts on the default
//! backend with the agent's own choices and auto-allow off. While the sheet is open the warm
//! session lives outside the session list and the store. The wanted model is set on the warm
//! session as soon as its agent answers, where the agent lists it, and picking a model sets it at
//! once, so the Effort list the agent reports next is the wanted model's. When the agent rejects
//! the change, the model it runs becomes the wanted one again. Effort and auto-allow are only
//! recorded, and picking another backend closes the warm session and warms up a fresh one under a
//! new id.
//!
//! The sheet offers the scopes the session can have: the whole project first, as the
//! orchestrator when the project has at least two repositories below its root, then each of
//! those repositories by name. A project with exactly one repository, below its root or the
//! root itself, offers an orchestrator for that repository last, after the plain project
//! session, which stays the default. A project with at least two repositories offers, last, a
//! plain session of the whole project, `session · for the whole project`, which works in the
//! project folder; the orchestrator stays the default there. Picking another scope, or the
//! orchestrator instead of the plain project session or back, also closes the warm session
//! and warms up a fresh one under a new id, in the new scope's folder and as an orchestrator
//! when the session will be one; the branch box then applies to the new scope's repositories,
//! which git reads again in the background. The backend, model, effort and auto-allow picked stay.
//!
//! Create hands out the session the sheet prepared, under the warm session's id, with the warm
//! session it takes over: the agent's options once it has answered, and the updates it reported
//! so far. The model and effort the session records are the wanted ones where the agent lists
//! them, else the agent's current ones; while a model change is still on its way, the wanted
//! effort is kept and checked against the new model's efforts once the agent reports them.
//! Cancel closes the sheet and hands out the warm session to close; nothing is saved, and every
//! event it still reports is ignored.
//!
//! For a new branch, or an existing one that the main checkout switches to or that gets a new
//! worktree, Create first has git do that work, in the background, and the sheet waits for it,
//! frozen, with Cancel still offered. Create reads the repository again first, under an id of
//! its own, and keeps it busy from the press; when the worktree's folder was asked about when
//! pressed and is not answered yet, the fresh reading waits for that answer, and is checked
//! exactly once, whichever arrives first. Only once git has done the work is the session
//! created; a failed step, such as the switch to a branch deleted meanwhile, creates nothing
//! and shows git's reason in the sheet. Reusing the worktree an existing branch is checked out
//! in already needs no git work, and that session is created at once, as a Checked-out one is.
//! Any session whose workspace is a worktree, made for it or not, runs in that worktree, which
//! is its folder. Whatever git made or changed for a session that is then not created, because
//! it could not be saved or the sheet was cancelled meanwhile, is handed out to be undone; an
//! existing branch is never deleted by that, and a main checkout switched to one goes back to
//! the head it had, a detached one included. The work of a sheet that was cancelled is matched
//! by its request, so its answer never touches a sheet opened since.
//!
//! The branch box shows how the session will use git: the folder it works in (the main
//! checkout or a worktree) and the branch there (as is, an existing one or a new one), the
//! new branch's name or the existing branch picked, the base a new branch starts from, whether
//! that base is fetched first, where a worktree would go, and why Create cannot be pressed.
//! When the name typed for a new branch names an existing one, the box can switch to working
//! on that one instead. The newest session of the project seeds the mode and the fetch wish
//! (an orchestrator's from the defaults it keeps for its children), an existing branch
//! remembered as a new one in the same folder, since a picked branch belongs to one session;
//! without one the box starts Checked-out with fetching on. The name always starts empty, no
//! existing branch is picked, and the base starts at the branch checked out now. The worktree
//! folder follows the most specific settings layer that sets `worktree_path`.
//!
//! Opening the sheet reads the session's repositories in the background, through the git port,
//! and returns at once. Until git answers, the box shows that it is loading: it lists no
//! bases and no existing branches, every mode but Checked-out waits for the answer, and
//! Checked-out can be created already. A name typed, a folder or branch kind picked or a fetch
//! wish set meanwhile is kept. An answer for a sheet that was closed
//! is ignored.

use std::convert::Infallible;

use super::AppError;
use super::git_ask::GitAsk;
use super::ids::{GitOwner, Ids};
use super::prompting::closed_notice;
use super::workspace::{Branching, Context, Planned, Target, create_steps, workspace_of};
use crate::backend::{AgentUpdate, BackendEvent, ConfigCategory, ConfigOption};
use crate::files::FilesRequestId;
use crate::git::{GitAnswer, GitError, GitQuery, GitStep, Head};
use crate::ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigId, ConfigValueId, GitRequestId, ProjectId,
    RequestId, SessionId,
};
use crate::machine_path::MachinePath;
use crate::orchestrator::{is_orchestrator, orchestrated_repositories};
use crate::project::{Project, Repository};
use crate::record::TranscriptRecord;
use crate::review::ReviewMode;
use crate::session::{
    BranchChoice, BranchMode, NEW_SESSION_TITLE, Role, Scope, Session, SessionChoices,
    SessionStart, TitleSource, Workspace,
};
use crate::settings::ProjectSettings;
use crate::tool_call::ToolRole;
use crate::view_model::{DraftChoice, DraftView, ScopeChoice, Warmup, option_view};

/// The new-session sheet: the session it prepares while it is open, and the git work of the
/// Creates of sheets that were discarded while it ran.
#[derive(Default)]
pub(super) struct Draft {
    /// What the open sheet holds, `None` while the sheet is closed.
    sheet: Option<Sheet>,
    /// The runs of discarded sheets still in flight, by request, with the work each does:
    /// what a run that worked made is handed out to be undone.
    abandoned: Vec<(GitRequestId, Planned)>,
}

/// The session being prepared: what the sheet has chosen and how far its warm session is.
struct Sheet {
    /// The warm session's id, which the created session keeps unless it starts afresh in a
    /// worktree.
    id: SessionId,
    /// The request that started the warm session.
    request: RequestId,
    /// What the created session will be.
    settings: Settings,
    /// How far the warm session has started.
    phase: Phase,
    /// The updates the warm session reported, in arrival order, applied on create: a title
    /// names the session, as an agent's title does, and every other update goes to the
    /// transcript.
    held: Vec<TranscriptRecord>,
    /// The Create in flight, `None` while none is.
    create: Option<Create>,
    /// Why the last Create failed.
    failure: Option<String>,
}

/// A Create in flight: the git request it waits for, the work it does and how far it is.
struct Create {
    /// The fresh reading or the run.
    request: GitRequestId,
    /// The work: as the sheet showed it when pressed while the fresh reading is out, as
    /// planned from the fresh reading once it runs.
    planned: Planned,
    /// How far it is.
    stage: Stage,
}

/// How far a Create in flight is.
enum Stage {
    /// Its request was handed out; the router has not said yet whether git took it. The
    /// sheet is not creating yet.
    Asked,
    /// The fresh reading is out: `checking` is the question whether the worktree's folder
    /// exists that the Create asked when pressed, while it is unanswered, and `parked` the
    /// reading that arrived before that answer.
    Reading {
        /// The folder question, while it is unanswered.
        checking: Option<FilesRequestId>,
        /// The fresh reading that waits for the folder answer.
        parked: Option<Parked>,
    },
    /// The git work runs.
    Running,
}

/// A fresh reading that waits for the answer about the worktree's folder: git's answers and
/// the hold that keeps the repository busy meanwhile.
struct Parked {
    /// Git's answers.
    answers: Vec<Result<GitAnswer, GitError>>,
    /// The hold, `None` until the router has drawn it.
    hold: Option<GitRequestId>,
}

/// What `create_from_draft` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    /// The session was created and selected.
    Session(SessionId),
    /// Its git work is queued; the draft waits for it, and the session is created once git
    /// has made the branch.
    Pending,
}

/// A session to launch: the session the sheet prepared, and the warm session it takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Launch {
    /// The session, under the warm session's id.
    pub(super) session: Session,
    /// The warm session.
    pub(super) warm: WarmSession,
}

/// How a launched session starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LaunchStart {
    /// Afresh in its worktree, closing the warm session, which started in the repository.
    Fresh,
    /// By adopting the warm session.
    Adopt,
}

impl Launch {
    /// The session to save, the warm session and how the session starts: a session whose
    /// workspace is a worktree, made for it or not, starts [afresh](LaunchStart::Fresh) under
    /// the id `fresh_id` draws and without a backend session; any other
    /// [adopts](LaunchStart::Adopt) the warm session under its id, and draws none.
    pub(super) fn start(
        self,
        fresh_id: impl FnOnce() -> SessionId,
    ) -> (Session, WarmSession, LaunchStart) {
        let Self { mut session, warm } = self;
        if session.workspace.worktree().is_none() {
            return (session, warm, LaunchStart::Adopt);
        }
        session.id = fresh_id();
        session.backend_session = None;
        (session, warm, LaunchStart::Fresh)
    }
}

/// The warm session of a sheet that was created: what the created session takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WarmSession {
    /// Its id.
    pub(super) id: SessionId,
    /// The request that started it.
    pub(super) request: RequestId,
    /// What its agent answered, `None` while the agent has not answered.
    pub(super) agent: Option<Agent>,
    /// The updates it reported, in arrival order.
    pub(super) held: Vec<TranscriptRecord>,
}

/// What the agent of a warm session answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Agent {
    /// Its options.
    pub(super) config: Vec<ConfigOption>,
    /// The model it runs while a model change it has not answered yet is on its way.
    pub(super) switching: Option<ConfigValueId>,
}

impl Agent {
    /// The change of its model option still on its way: the id of its first model option and
    /// the model it runs meanwhile, `None` when no change is on its way or it offers no model
    /// option.
    pub(super) fn model_change(&self) -> Option<(ConfigId, ConfigValueId)> {
        let model = self
            .config
            .iter()
            .find(|option| option.category == ConfigCategory::Model)
            .map(|option| option.id.clone());
        model.zip(self.switching.clone())
    }
}

/// The fresh reading a Create asks for: the reading, the repositories it keeps busy until its
/// answer arrives, and the worktree folder to ask about now, when the Create makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckAsk {
    /// The reading.
    pub(super) ask: GitAsk,
    /// The repositories it keeps busy.
    pub(super) held: Vec<MachinePath>,
    /// The worktree folder to ask about.
    pub(super) worktree: Option<MachinePath>,
}

/// The git work of a Create: the steps to run under the id their outcome comes back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DraftRun {
    /// The id the outcome comes back under.
    pub(super) request: GitRequestId,
    /// The steps, run in this order.
    pub(super) steps: Vec<GitStep>,
}

/// What pressing Create did: the folder the refreshed box shows, and what comes next, or the
/// reason the box blocks Create.
#[must_use]
#[derive(Debug)]
pub(super) struct Pressed {
    /// The folder the box's worktree would go to now.
    pub(super) shown: Worktree,
    /// What comes next, or [`AppError::Workspace`] with the reason the box blocks Create.
    pub(super) next: Result<Press, AppError>,
}

/// What comes of pressing Create.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a press lives only from the press to its launch or its reading, one at a time, so \
              a box would only add a step"
)]
pub(super) enum Press {
    /// The session needs no git work: launch it.
    Launch(Launch),
    /// Ask git for the fresh reading.
    Check(CheckAsk),
}

/// What the answer to a folder question means for the Create.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FolderAnswered {
    /// The Create did not wait for this answer, or no reading is parked.
    Nothing,
    /// The awaited answer arrived and a reading is parked: release `hold` when there is one,
    /// then resume the reading.
    Resume {
        /// The hold of the parked reading, `None` when it was never recorded.
        hold: Option<GitRequestId>,
    },
}

/// What came of a fresh reading.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CheckOutcome {
    /// The reading waits for the folder answer: hold `repositories` meanwhile.
    Park {
        /// The repositories to keep busy.
        repositories: Vec<MachinePath>,
    },
    /// The reading was checked: show the folder the box shows, and run the git work, when
    /// there is one.
    Checked {
        /// The folder the box's worktree would go to now.
        shown: Worktree,
        /// The git work to queue.
        run: Option<DraftRun>,
    },
}

/// What came of a Create's git work.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "an outcome lives only from the run's answer to its launch or its undo, one at a \
              time, so a box would only add a step"
)]
pub(super) enum Ran {
    /// The session is created: launch it.
    Launch(Launch),
    /// Undo `workspace`, which the run made in `repository` while its main checkout had
    /// `before` checked out.
    Undo {
        /// The repository the run worked in.
        repository: Repository,
        /// What it made there.
        workspace: Workspace,
        /// What the main checkout had checked out before.
        before: Head,
    },
}

/// What the sheet has chosen for the session, which carries over to a fresh warm-up.
struct Settings {
    project: ProjectId,
    scope: Scope,
    cwd: MachinePath,
    orchestrator: bool,
    backend: BackendId,
    /// The model wanted, kept where the agent lists it.
    model: Option<ConfigValueId>,
    /// The effort wanted, kept where the agent lists it.
    effort: Option<ConfigValueId>,
    auto_allow: bool,
    /// When the session's commits are shown for review.
    review: ReviewMode,
    /// The branch box.
    branch: Branching,
}

impl Settings {
    /// Whether the session can be reviewed: a folder that is no repository, or one git could
    /// not read, offers only the main checkout as it is, which is where the branch box
    /// disables itself.
    fn review_offered(&self) -> bool {
        self.branch.view().modes != [BranchMode::CheckedOut]
    }

    /// The review the session gets: the chosen mode where review is offered, else `None`.
    fn review(&self) -> ReviewMode {
        if self.review_offered() {
            self.review
        } else {
            ReviewMode::None
        }
    }

    /// The folder the session would share with other sessions, when it works in a checkout
    /// that other sessions may use too: the main checkout as it is now, or a worktree that
    /// exists already. Not an orchestrator, whose children pick their own, and not outside a
    /// repository.
    fn review_shares(&self) -> Option<MachinePath> {
        if self.orchestrator || !self.review_offered() {
            return None;
        }
        let view = self.branch.view();
        match view.mode {
            BranchMode::CheckedOut => Some(self.cwd.clone()),
            BranchMode::ExistingWorktree => view
                .existing_options
                .iter()
                .find(|option| Some(&option.name) == view.existing.as_ref())
                .and_then(|option| option.worktree.clone()),
            BranchMode::Worktree | BranchMode::NewBranch | BranchMode::ExistingBranch => None,
        }
    }
}

/// What depends on the scope of the session being prepared.
#[derive(Debug)]
pub(super) struct Place {
    /// The folder the session works in.
    pub(super) cwd: MachinePath,
    /// Whether the session is an orchestrator.
    pub(super) orchestrator: bool,
    /// The branch box, reading the scope's repositories.
    pub(super) branch: Branching,
}

impl Place {
    /// The place of a session of `project` working in `cwd`, an orchestrator when
    /// `orchestrator` is set, whose branch box applies to `target`, starts from `choice` and
    /// reads the project's `settings`. The box shows nothing until it is
    /// [refreshed](Self::refresh).
    pub(super) fn new(
        project: Project,
        cwd: MachinePath,
        orchestrator: bool,
        target: Target,
        choice: BranchChoice,
        settings: Result<ProjectSettings, String>,
    ) -> Self {
        Self {
            cwd,
            orchestrator,
            branch: Branching::new(project, target, choice, settings),
        }
    }

    /// Recomputes the branch box against `context` and returns the folder its worktree would
    /// go to, for the router to show.
    pub(super) fn refresh(&mut self, context: &Context<'_>) -> Worktree {
        refresh(&mut self.branch, context)
    }
}

/// The folder the branch box's worktree would go to, `None` when the box makes no worktree:
/// the router shows it for the sheet and, when there is one, asks whether it exists.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Worktree(pub(super) Option<MachinePath>);

/// What a change of the branch box did: the folder the refreshed box shows, and why the
/// change was refused, `None` when it was taken.
#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BranchChanged {
    /// The folder the box's worktree would go to now.
    pub(super) shown: Worktree,
    /// Why the change was refused.
    pub(super) refused: Option<String>,
}

/// Recomputes `branch` against `context` and returns the folder its worktree would go to.
fn refresh(branch: &mut Branching, context: &Context<'_>) -> Worktree {
    branch.refresh(context);
    Worktree(branch.view().worktree.clone())
}

/// What seeds a sheet besides its place: the default backend, the newest session of the
/// project, and whether that session's backend is still configured.
pub(super) struct Seed<'a> {
    /// The backend a project without sessions starts on.
    pub(super) default_backend: &'a BackendId,
    /// The newest session of the project, as [`newest`] finds it.
    pub(super) newest: Option<&'a Session>,
    /// Whether the backend of `newest` is configured.
    pub(super) newest_configured: bool,
}

impl<'a> Seed<'a> {
    /// The seed of a sheet on `default_backend` whose project's newest session is `newest`,
    /// `configured` telling whether its backend is still configured; asked only when there is
    /// a newest session.
    pub(super) fn of(
        default_backend: &'a BackendId,
        newest: Option<&'a Session>,
        configured: impl FnOnce(&BackendId) -> bool,
    ) -> Self {
        Self {
            default_backend,
            newest,
            newest_configured: newest.is_some_and(|newest| configured(&newest.backend)),
        }
    }
}

/// Start this warm session: the backend request that creates it, on `backend`, in `cwd`, with
/// the tools of `role`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Warm {
    /// The request that creates it.
    pub(super) request: RequestId,
    /// Its id.
    pub(super) session: SessionId,
    /// The backend it runs on.
    pub(super) backend: BackendId,
    /// The folder it works in.
    pub(super) cwd: MachinePath,
    /// Whether it gets the orchestrator's tools.
    pub(super) role: ToolRole,
}

/// What a discarded sheet leaves to undo: the warm session to forget and close, and the hold
/// that kept its repository busy while its Create waited for the folder answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Discarded {
    /// The warm session.
    pub(super) warm: SessionId,
    /// The hold to release, when the Create waited for the folder answer.
    pub(super) hold: Option<GitRequestId>,
}

/// What the router needs to place a sheet in another scope: its project, the warm session to
/// close, and the branch box's choice to start from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScopeChange {
    /// The sheet's project.
    pub(super) project: ProjectId,
    /// The warm session to close.
    pub(super) warm: SessionId,
    /// What the branch box starts from in the new scope, the existing branch dropped when the
    /// scope differs.
    pub(super) choice: BranchChoice,
}

/// What changes when a sheet warms up afresh.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "a change lives only from the accepted close to the rewarm, one at a time, so a box \
              would only add a step"
)]
pub(super) enum Rewarm {
    /// Another backend.
    OnBackend(BackendId),
    /// Another scope, placed already.
    Scope {
        /// The new scope.
        scope: Scope,
        /// Where a session of it works and its branch box.
        place: Place,
    },
}

/// A sheet warmed up afresh: the old warm session to forget, and the new one to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rewarmed {
    /// The old warm session.
    pub(super) forget: SessionId,
    /// The new warm session.
    pub(super) warm: Warm,
}

/// Set the model `value` of `option` on the warm session `session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SetModel {
    /// The warm session.
    pub(super) session: SessionId,
    /// The agent's model option.
    pub(super) option: ConfigId,
    /// The model picked.
    pub(super) value: ConfigValueId,
}

/// How far a warm session has started.
enum Phase {
    /// The create is on its way.
    Loading,
    /// The agent answered with its backend id and options.
    Ready {
        backend_session: BackendSessionId,
        config: Vec<ConfigOption>,
        /// The model the agent runs while a model change it has not answered yet is on its
        /// way, so `config` still lists that model's efforts.
        switching: Option<ConfigValueId>,
    },
    /// The agent could not start, for this reason.
    Failed(String),
}

impl Draft {
    /// Opens the sheet for a session of `scope` in `project`, working where `place` says,
    /// with the settings `seed` gives as the [module](self) describes, and returns the warm
    /// session to start under a new id. The warm session is loading until its agent answers.
    pub(super) fn open(
        &mut self,
        project: ProjectId,
        scope: Scope,
        place: Place,
        seed: &Seed<'_>,
        ids: &mut Ids,
    ) -> Warm {
        let mut settings = Settings {
            project,
            scope,
            cwd: place.cwd,
            orchestrator: place.orchestrator,
            backend: seed.default_backend.clone(),
            model: None,
            effort: None,
            auto_allow: false,
            review: ReviewMode::None,
            branch: place.branch,
        };
        if let Some(newest) = seed.newest {
            settings.auto_allow = newest.auto_allow;
            settings.review = newest.review;
            if seed.newest_configured {
                settings.backend = newest.backend.clone();
                settings.model.clone_from(&newest.model);
                settings.effort.clone_from(&newest.effort);
            }
        }
        self.start(settings, ids)
    }

    /// Makes a sheet with `settings` under a new session and request id, loading, and returns
    /// the warm session to start.
    fn start(&mut self, settings: Settings, ids: &mut Ids) -> Warm {
        let session = ids.session();
        let request = ids.request();
        let warm = Warm {
            request,
            session: session.clone(),
            backend: settings.backend.clone(),
            cwd: settings.cwd.clone(),
            role: if settings.orchestrator {
                ToolRole::Orchestrator
            } else {
                ToolRole::Plain
            },
        };
        self.sheet = Some(Sheet {
            id: session,
            request,
            settings,
            phase: Phase::Loading,
            held: Vec::new(),
            create: None,
            failure: None,
        });
        warm
    }

    /// The warm-up of `warm` could not be queued, for `error`: the sheet shows the failure,
    /// when `warm` is still its warm session.
    pub(super) fn warm_refused(&mut self, warm: &Warm, error: &str) {
        if let Some(sheet) = self.sheet.as_mut().filter(|sheet| sheet.id == warm.session) {
            sheet.phase = Phase::Failed(error.to_owned());
        }
    }

    /// Closes the sheet and hands out what it leaves to undo; `None` when none was open. A
    /// fresh reading in flight is forgotten, so its answer is ignored; git work in flight is
    /// remembered as abandoned, so what it made is [handed out](Self::ran) to be undone once it
    /// has run.
    pub(super) fn discard(&mut self) -> Option<Discarded> {
        let sheet = self.sheet.take()?;
        let mut hold = None;
        if let Some(create) = sheet.create {
            match create.stage {
                Stage::Reading { parked, .. } => hold = parked.and_then(|parked| parked.hold),
                Stage::Running => self.abandoned.push((create.request, create.planned)),
                Stage::Asked => {}
            }
        }
        Some(Discarded {
            warm: sheet.id,
            hold,
        })
    }

    /// Checks that the sheet may change: it is open and its Create is not in flight. The
    /// reason the last Create failed is cleared.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no sheet is open and [`AppError::Workspace`] while
    /// its session is being created.
    pub(super) fn editable(&mut self) -> Result<(), AppError> {
        self.editable_sheet().map(|_| ())
    }

    /// The open sheet, when it may change, as [`editable`](Self::editable) checks.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable).
    fn editable_sheet(&mut self) -> Result<&mut Sheet, AppError> {
        let sheet = self.sheet.as_mut().ok_or(AppError::NoDraft)?;
        if sheet.creating() {
            return Err(AppError::Workspace("the session is being created".into()));
        }
        sheet.failure = None;
        Ok(sheet)
    }

    /// Whether picking `backend`, configured when `configured` is set, needs a fresh warm
    /// session: the warm session to close, or `None` when the sheet runs on `backend` already.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable), then [`AppError::UnknownBackend`] when `backend` is not
    /// configured; nothing but the failure changes then.
    pub(super) fn backend_change(
        &mut self,
        backend: &BackendId,
        configured: bool,
    ) -> Result<Option<SessionId>, AppError> {
        let sheet = self.editable_sheet()?;
        if !configured {
            return Err(AppError::UnknownBackend(backend.clone()));
        }
        if sheet.settings.backend == *backend {
            return Ok(None);
        }
        Ok(Some(sheet.id.clone()))
    }

    /// Whether picking `scope`, as an orchestrator when `orchestrator` is set, needs a fresh
    /// warm session: what the router needs to place the new scope, or `None` when the sheet has
    /// that scope and flag already. An existing branch picked is dropped when the scope differs,
    /// since it was the old scope's.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable).
    pub(super) fn scope_change(
        &mut self,
        scope: &Scope,
        orchestrator: bool,
    ) -> Result<Option<ScopeChange>, AppError> {
        let sheet = self.editable_sheet()?;
        let settings = &sheet.settings;
        if settings.scope == *scope && settings.orchestrator == orchestrator {
            return Ok(None);
        }
        let mut choice = settings.branch.choice();
        // A picked branch belongs to the old scope's repository.
        if settings.scope != *scope {
            choice.existing = None;
        }
        Ok(Some(ScopeChange {
            project: settings.project.clone(),
            warm: sheet.id.clone(),
            choice,
        }))
    }

    /// Replaces the sheet by one with the settings `to` changes, under a new session and
    /// request id, loading; the wanted model and effort, auto-allow and review stay. Called
    /// once the old warm session's close was queued. `None` when no sheet is open.
    pub(super) fn rewarm(&mut self, to: Rewarm, ids: &mut Ids) -> Option<Rewarmed> {
        let Sheet { id, settings, .. } = self.sheet.take()?;
        let settings = match to {
            Rewarm::OnBackend(backend) => Settings {
                backend,
                ..settings
            },
            Rewarm::Scope { scope, place } => Settings {
                scope,
                cwd: place.cwd,
                orchestrator: place.orchestrator,
                branch: place.branch,
                ..settings
            },
        };
        let warm = self.start(settings, ids);
        Some(Rewarmed { forget: id, warm })
    }

    /// The model change to send for picking the model `value`; nothing changes until
    /// [`model_changed`](Self::model_changed) says the backend took it. A Create in flight
    /// does not stop it: the agent's answer sets the wanted model also while git works.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no sheet is open and [`AppError::NoSuchConfig`] when
    /// its agent has not answered yet or offers no model.
    pub(super) fn model_change(&self, value: ConfigValueId) -> Result<SetModel, AppError> {
        let sheet = self.sheet.as_ref().ok_or(AppError::NoDraft)?;
        let missing = AppError::NoSuchConfig(ConfigCategory::Model);
        let Phase::Ready { config, .. } = &sheet.phase else {
            return Err(missing);
        };
        let option = config
            .iter()
            .find(|option| option.category == ConfigCategory::Model)
            .ok_or(missing)?;
        Ok(SetModel {
            session: sheet.id.clone(),
            option: option.id.clone(),
            value,
        })
    }

    /// The backend took `set`: the model picker shows the new model, which becomes the wanted
    /// one, and the model the agent runs is kept until the agent reports the new model's
    /// options. A change for another warm session changes nothing.
    pub(super) fn model_changed(&mut self, set: &SetModel) {
        let Some(sheet) = self.sheet.as_mut().filter(|sheet| sheet.id == set.session) else {
            return;
        };
        let Phase::Ready {
            config, switching, ..
        } = &mut sheet.phase
        else {
            return;
        };
        let Some(option) = config
            .iter_mut()
            .find(|option| option.category == ConfigCategory::Model && option.id == set.option)
        else {
            return;
        };
        switching.get_or_insert_with(|| option.current.clone());
        option.current = set.value.clone();
        sheet.settings.model = Some(set.value.clone());
    }

    /// Picks the reasoning effort `value`; it is sent when the session is created.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable).
    pub(super) fn set_effort(&mut self, value: ConfigValueId) -> Result<(), AppError> {
        self.editable_sheet()?.settings.effort = Some(value);
        Ok(())
    }

    /// Sets whether the session will grant permission requests without asking.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable).
    pub(super) fn set_auto_allow(&mut self, enabled: bool) -> Result<(), AppError> {
        self.editable_sheet()?.settings.auto_allow = enabled;
        Ok(())
    }

    /// Sets when the session has its commits shown for review.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable).
    pub(super) fn set_review(&mut self, mode: ReviewMode) -> Result<(), AppError> {
        self.editable_sheet()?.settings.review = mode;
        Ok(())
    }

    /// Applies `change` to the branch box and recomputes the box against `context`, also when
    /// `change` refused, as the [module](self) describes.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable); `change` is not run then. The reason `change` refused
    /// is not an error here but [`BranchChanged::refused`].
    pub(super) fn change_branch(
        &mut self,
        change: impl FnOnce(&mut Branching) -> Result<(), String>,
        context: &Context<'_>,
    ) -> Result<BranchChanged, AppError> {
        let branch = &mut self.editable_sheet()?.settings.branch;
        let refused = change(branch).err();
        let shown = refresh(branch, context);
        Ok(BranchChanged { shown, refused })
    }

    /// Recomputes the branch box against `context` and returns the folder its worktree would
    /// go to; `None` when no sheet is open.
    pub(super) fn refresh(&mut self, context: &Context<'_>) -> Option<Worktree> {
        let sheet = self.sheet.as_mut()?;
        Some(refresh(&mut sheet.settings.branch, context))
    }

    /// Recomputes the branch box against `context` with what arrived, showing nothing new.
    pub(super) fn recheck(&mut self, context: &Context<'_>) {
        if let Some(sheet) = self.sheet.as_mut() {
            sheet.settings.branch.refresh(context);
        }
    }

    /// Applies the `answers` git gave to `request` to the branch box, when the box still waits
    /// for them; the box shows them once it is recomputed.
    pub(super) fn inspected(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        if let Some(sheet) = self.sheet.as_mut() {
            sheet.settings.branch.answer(request, answers);
        }
    }

    /// Applies `event` of the warm session and returns the model to set on it: the wanted
    /// one, when the agent answered the create on another model but lists the wanted one.
    /// Nothing happens without a sheet.
    pub(super) fn event(&mut self, event: BackendEvent) -> Option<ConfigValueId> {
        self.sheet.as_mut()?.apply(event)
    }

    /// Presses Create, at `now`, as the router's `create_from_draft` describes: the box is
    /// refreshed against `context`, and a session that needs no git work is handed out to
    /// launch, the sheet taken; any other asks for the fresh reading under an id from `ids`,
    /// recorded as asked, so the sheet is creating only once git took it.
    ///
    /// # Errors
    ///
    /// As [`editable`](Self::editable), then [`AppError::DraftFailed`] when the agent could not
    /// start; nothing is refreshed then. The reason the box blocks Create is not an error here
    /// but [`Pressed::next`].
    pub(super) fn press(
        &mut self,
        context: &Context<'_>,
        now: u64,
        ids: &mut Ids,
    ) -> Result<Pressed, AppError> {
        let sheet = self.editable_sheet()?;
        if matches!(sheet.phase, Phase::Failed(_)) {
            return Err(AppError::DraftFailed);
        }
        let shown = refresh(&mut sheet.settings.branch, context);
        let planned = match sheet.settings.branch.planned() {
            Ok(planned) => planned,
            Err(reason) => {
                return Ok(Pressed {
                    shown,
                    next: Err(AppError::Workspace(reason)),
                });
            }
        };
        let planned = match planned {
            None => return Ok(self.launch_now(shown, Workspace::CheckedOut, now)),
            Some(planned) if !planned.changes() => {
                return Ok(self.launch_now(shown, workspace_of(&planned), now));
            }
            Some(planned) => planned,
        };
        let path = planned.repository.path.clone();
        let check = CheckAsk {
            ask: GitAsk {
                request: ids.git(GitOwner::DraftCheck),
                queries: vec![GitQuery::Inspect(path.clone())],
            },
            held: vec![path],
            worktree: planned.make.new_worktree().cloned(),
        };
        sheet.create = Some(Create {
            request: check.ask.request,
            planned,
            stage: Stage::Asked,
        });
        Ok(Pressed {
            shown,
            next: Ok(Press::Check(check)),
        })
    }

    /// The press that launches the session at once, working in `workspace`, created at
    /// `now`, the sheet taken; the box shows `shown`.
    fn launch_now(&mut self, shown: Worktree, workspace: Workspace, now: u64) -> Pressed {
        let next = match self.sheet.take() {
            Some(sheet) => match sheet.session(workspace, now) {
                Ok(session) => Ok(Press::Launch(sheet.launch(session))),
                Err(error) => {
                    self.sheet = Some(sheet);
                    Err(error)
                }
            },
            None => Err(AppError::NoDraft),
        };
        Pressed { shown, next }
    }

    /// Git took the fresh reading `ask`: the sheet is creating and waits for its answer and,
    /// when `checking` is given, for the answer to that folder question.
    pub(super) fn check_accepted(&mut self, ask: &GitAsk, checking: Option<FilesRequestId>) {
        if let Some(create) = self.create_for(ask.request)
            && matches!(create.stage, Stage::Asked)
        {
            create.stage = Stage::Reading {
                checking,
                parked: None,
            };
        }
    }

    /// Git refused the fresh reading `ask`: it is forgotten, and the sheet stays editable.
    pub(super) fn check_refused(&mut self, ask: &GitAsk) {
        if let Some(sheet) = self.sheet.as_mut()
            && sheet
                .create
                .as_ref()
                .is_some_and(|create| create.request == ask.request)
        {
            sheet.create = None;
        }
    }

    /// Takes git's `answers` to the fresh reading `request`, `None` when the sheet does not
    /// wait for it. While the folder answer is out the reading is parked, its answers kept;
    /// otherwise it is checked now against `context`, as [`resume`](Self::resume) describes.
    pub(super) fn check_answered(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
        context: &Context<'_>,
        ids: &mut Ids,
    ) -> Option<CheckOutcome> {
        let create = self.create_for(request)?;
        let Stage::Reading {
            checking,
            parked: parked @ None,
        } = &mut create.stage
        else {
            return None;
        };
        if checking.is_some() {
            *parked = Some(Parked {
                answers,
                hold: None,
            });
            return Some(CheckOutcome::Park {
                repositories: vec![create.planned.repository.path.clone()],
            });
        }
        self.check(answers, context, ids)
    }

    /// The router holds the repository of the parked reading with `hold` meanwhile.
    pub(super) fn parked(&mut self, hold: GitRequestId) {
        if let Some(Create {
            stage:
                Stage::Reading {
                    parked: Some(parked),
                    ..
                },
            ..
        }) = self.sheet.as_mut().and_then(|sheet| sheet.create.as_mut())
        {
            parked.hold = Some(hold);
        }
    }

    /// Takes the answer to the folder question `request`: when the Create waited for it, it
    /// waits no more, and when a reading is parked meanwhile, it is to be
    /// [resumed](Self::resume) after its hold, if one was recorded, is released.
    pub(super) fn folder_answered(&mut self, request: FilesRequestId) -> FolderAnswered {
        let Some(create) = self.sheet.as_mut().and_then(|sheet| sheet.create.as_mut()) else {
            return FolderAnswered::Nothing;
        };
        let Stage::Reading { checking, parked } = &mut create.stage else {
            return FolderAnswered::Nothing;
        };
        if *checking != Some(request) {
            return FolderAnswered::Nothing;
        }
        *checking = None;
        match parked {
            Some(parked) => FolderAnswered::Resume { hold: parked.hold },
            None => FolderAnswered::Nothing,
        }
    }

    /// Checks the parked reading now, against `context`, once the folder answer arrived:
    /// the creating state ends, the box takes the fresh reading and is refreshed, and the git
    /// work is handed out under an id from `ids` when the fresh plan is the same work as
    /// pressed; otherwise the failure or the blocker shows. `None` when no reading is parked
    /// or the folder answer is still out.
    pub(super) fn resume(&mut self, context: &Context<'_>, ids: &mut Ids) -> Option<CheckOutcome> {
        let create = self.sheet.as_mut()?.create.as_mut()?;
        let Stage::Reading {
            checking: None,
            parked,
        } = &mut create.stage
        else {
            return None;
        };
        let answers = parked.take()?.answers;
        self.check(answers, context, ids)
    }

    /// Checks the Create in flight against the fresh reading `answers`, as
    /// [`resume`](Self::resume) describes.
    fn check(
        &mut self,
        answers: Vec<Result<GitAnswer, GitError>>,
        context: &Context<'_>,
        ids: &mut Ids,
    ) -> Option<CheckOutcome> {
        let sheet = self.sheet.as_mut()?;
        let pressed = sheet.create.take()?.planned;
        let branch = &mut sheet.settings.branch;
        let read = branch.reread(answers);
        let shown = refresh(branch, context);
        let fresh = read.map(|()| branch.planned());
        let mut run = None;
        match fresh {
            Err(error) => sheet.failure = Some(error),
            Ok(Ok(Some(fresh))) if fresh.same_work(&pressed) => {
                let request = ids.git(GitOwner::DraftCreate);
                run = Some(DraftRun {
                    request,
                    steps: create_steps(&fresh),
                });
                sheet.create = Some(Create {
                    request,
                    planned: fresh,
                    stage: Stage::Asked,
                });
            }
            Ok(Ok(_)) => {
                sheet.failure = Some(format!(
                    "{} changed meanwhile; check the branch settings and create again",
                    pressed.repository.name
                ));
            }
            // The box shows the blocker.
            Ok(Err(_)) => {}
        }
        Some(CheckOutcome::Checked { shown, run })
    }

    /// Git took `run`: the sheet is creating and waits for its outcome.
    pub(super) fn run_accepted(&mut self, run: &DraftRun) {
        if let Some(create) = self.create_for(run.request)
            && matches!(create.stage, Stage::Asked)
        {
            create.stage = Stage::Running;
        }
    }

    /// Git refused `run`, for `error`: the creating state ends and the failure shows.
    pub(super) fn run_refused(&mut self, run: &DraftRun, error: &str) {
        if let Some(sheet) = self.sheet.as_mut()
            && sheet
                .create
                .as_ref()
                .is_some_and(|create| create.request == run.request)
        {
            sheet.create = None;
            sheet.failure = Some(error.to_owned());
        }
    }

    /// Takes the outcome `result` of the git work `request`, at `now`. For the run the sheet
    /// waits for, a failed run made nothing and shows git's reason; a run that worked hands
    /// the session out to launch, the sheet taken, or, when the agent failed meanwhile, shows
    /// why and hands out what the run made to undo. For the run of a sheet that was
    /// discarded, what a run that worked made is handed out to undo; a failed one made
    /// nothing. `None` for any other request.
    pub(super) fn ran(
        &mut self,
        request: GitRequestId,
        result: Result<(), GitError>,
        now: u64,
    ) -> Option<Ran> {
        if let Some(at) = self
            .abandoned
            .iter()
            .position(|(abandoned, _)| *abandoned == request)
        {
            let (_, planned) = self.abandoned.swap_remove(at);
            return result.ok().map(|()| undo(&planned));
        }
        let mut sheet = self.sheet.take()?;
        let waits = sheet.create.as_ref().is_some_and(|create| {
            create.request == request && matches!(create.stage, Stage::Running)
        });
        let Some(create) = sheet.create.take_if(|_| waits) else {
            self.sheet = Some(sheet);
            return None;
        };
        if let Err(error) = result {
            sheet.failure = Some(error.to_string());
            self.sheet = Some(sheet);
            return None;
        }
        let workspace = workspace_of(&create.planned);
        // The session cannot be built when its agent failed while git worked.
        match sheet.session(workspace, now) {
            Ok(session) => Some(Ran::Launch(sheet.launch(session))),
            Err(error) => {
                sheet.failure = Some(error.to_string());
                self.sheet = Some(sheet);
                Some(undo(&create.planned))
            }
        }
    }

    /// The Create in flight of the open sheet when it is the one of `request`.
    fn create_for(&mut self, request: GitRequestId) -> Option<&mut Create> {
        self.sheet
            .as_mut()?
            .create
            .as_mut()
            .filter(|create| create.request == request)
    }

    /// The hold the sheet keeps on its repository while its Create waits for the answer
    /// about the worktree folder.
    #[cfg(test)]
    pub(super) fn hold(&self) -> Option<GitRequestId> {
        match &self.sheet.as_ref()?.create.as_ref()?.stage {
            Stage::Reading {
                parked: Some(parked),
                ..
            } => parked.hold,
            Stage::Reading { parked: None, .. } | Stage::Asked | Stage::Running => None,
        }
    }

    /// The view of the sheet in `project`, offering `backends`; `None` when no sheet is open.
    pub(super) fn view(&self, project: &Project, backends: &[BackendInfo]) -> Option<DraftView> {
        let sheet = self.sheet.as_ref()?;
        let settings = &sheet.settings;
        let repository = match &settings.scope {
            Scope::Project => None,
            Scope::Repository(id) => project
                .repositories
                .iter()
                .find(|repository| &repository.id == id)
                .map(|repository| repository.name.clone()),
        };
        Some(DraftView {
            project: project.name.clone(),
            repository,
            repositories: project.repositories.len(),
            scope: settings.scope.clone(),
            scopes: scope_choices(project),
            orchestrator: settings.orchestrator,
            backend: settings.backend.clone(),
            backends: backends.to_vec(),
            model: sheet.choice(&ConfigCategory::Model, settings.model.as_ref()),
            effort: sheet.choice(&ConfigCategory::Effort, settings.effort.as_ref()),
            auto_allow: settings.auto_allow,
            review: settings.review(),
            review_offered: settings.review_offered(),
            review_shares: settings.review_shares(),
            warmup: sheet.warmup(),
            branch: settings.branch.view().clone(),
            creating: sheet.creating(),
            failure: sheet.failure.clone(),
        })
    }

    /// The project of the open sheet.
    pub(super) fn project(&self) -> Option<&ProjectId> {
        self.sheet.as_ref().map(|sheet| &sheet.settings.project)
    }

    /// The warm session of the open sheet and its project.
    pub(super) fn warm(&self) -> Option<(&SessionId, &ProjectId)> {
        self.sheet
            .as_ref()
            .map(|sheet| (&sheet.id, &sheet.settings.project))
    }

    /// Whether `session` is the warm session of the open sheet.
    pub(super) fn is_warm(&self, session: &SessionId) -> bool {
        self.sheet
            .as_ref()
            .is_some_and(|sheet| &sheet.id == session)
    }

    /// The backend the warm session `session` runs on, `None` when it is not the warm session.
    pub(super) fn backend_of(&self, session: &SessionId) -> Option<&BackendId> {
        self.sheet
            .as_ref()
            .filter(|sheet| &sheet.id == session)
            .map(|sheet| &sheet.settings.backend)
    }
}

/// The newest session of `project` among `sessions`. Of sessions created in the same second,
/// the later one counts as newer.
pub(super) fn newest<'a>(sessions: &'a [Session], project: &ProjectId) -> Option<&'a Session> {
    sessions
        .iter()
        .filter(|session| session.project == *project)
        .max_by_key(|session| session.created_at)
}

/// The branch mode and fetch wish `newest`, the newest session of the project, seeds, as the
/// [module](self) describes.
pub(super) fn seed_branch(newest: Option<&Session>) -> BranchChoice {
    let (mode, fetch) = match newest {
        Some(Session {
            child_defaults: Some(defaults),
            ..
        }) => (defaults.mode.remembered(), defaults.fetch),
        Some(newest) => (
            newest.workspace.mode().remembered(),
            newest.workspace.fetched().unwrap_or(true),
        ),
        None => (BranchMode::CheckedOut, true),
    };
    BranchChoice {
        mode,
        fetch,
        ..BranchChoice::default()
    }
}

/// What `planned` made, handed out to undo.
fn undo(planned: &Planned) -> Ran {
    Ran::Undo {
        repository: planned.repository.clone(),
        workspace: workspace_of(planned),
        before: planned.before.clone(),
    }
}

impl Sheet {
    /// Whether the sheet's Create is in flight: git took its fresh reading or its run.
    fn creating(&self) -> bool {
        self.create
            .as_ref()
            .is_some_and(|create| !matches!(create.stage, Stage::Asked))
    }

    /// The launch of `session`, which this sheet prepared, taking over its warm session.
    fn launch(self, session: Session) -> Launch {
        let agent = match self.phase {
            Phase::Ready {
                config, switching, ..
            } => Some(Agent { config, switching }),
            Phase::Loading | Phase::Failed(_) => None,
        };
        Launch {
            session,
            warm: WarmSession {
                id: self.id,
                request: self.request,
                agent,
                held: self.held,
            },
        }
    }

    /// Applies `event` of the warm session, as the router's `apply_event` describes, and returns
    /// the model to set on the warm session: the wanted one, when the agent answered the create
    /// on another model but lists the wanted one.
    fn apply(&mut self, event: BackendEvent) -> Option<ConfigValueId> {
        match event {
            BackendEvent::SessionCreated {
                request,
                backend_session,
                config,
                ..
            } if request == self.request => {
                let model = model_to_set(&config, self.settings.model.as_ref());
                self.phase = Phase::Ready {
                    backend_session,
                    config,
                    switching: None,
                };
                return model;
            }
            BackendEvent::RequestFailed { request, error, .. } if request == self.request => {
                self.phase = Phase::Failed(error.to_string());
            }
            BackendEvent::SessionClosed { error, .. } => {
                self.phase = Phase::Failed(closed_notice(&error.to_string()));
            }
            BackendEvent::Update {
                update: AgentUpdate::ConfigOptions(options),
                ..
            } => {
                if let Phase::Ready {
                    config, switching, ..
                } = &mut self.phase
                {
                    *config = options;
                    *switching = None;
                }
            }
            BackendEvent::Update {
                update:
                    AgentUpdate::ConfigRejected {
                        option,
                        value,
                        error,
                    },
                ..
            } => {
                self.reject_model(&option, &value);
                self.held.push(TranscriptRecord::ConfigRejected {
                    option,
                    value,
                    error,
                });
            }
            BackendEvent::Update { update, .. } => self.held.push(update.into()),
            BackendEvent::SessionCreated { .. }
            | BackendEvent::RequestFailed { .. }
            | BackendEvent::SessionLoaded { .. }
            | BackendEvent::ToolReported { .. } => {}
        }
        None
    }

    /// Puts the model back to the one the agent runs when the agent rejected the change of
    /// `option`, the agent's model option, to `value`, the latest model picked, while a model
    /// change is on its way: the agent's efforts are that model's, and the wanted effort is
    /// checked against them. The rejection of an earlier pick leaves the latest one on its
    /// way.
    fn reject_model(&mut self, option: &ConfigId, value: &ConfigValueId) {
        if let Phase::Ready {
            config, switching, ..
        } = &mut self.phase
            && let Some(model) = config
                .iter_mut()
                .find(|candidate| candidate.category == ConfigCategory::Model)
            && model.id == *option
            && model.current == *value
            && let Some(running) = switching.take()
        {
            model.current = running.clone();
            self.settings.model = Some(running);
        }
    }

    /// The session creating this draft makes, working in `workspace`: in a worktree, the
    /// worktree is its folder, and `created_at` is its creation time. An orchestrator records
    /// the branch settings for its children.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::DraftFailed`] when the warm session could not start.
    fn session(&self, workspace: Workspace, created_at: u64) -> Result<Session, AppError> {
        let settings = &self.settings;
        let (backend_session, model, effort) = match &self.phase {
            Phase::Failed(_) => return Err(AppError::DraftFailed),
            Phase::Loading => (None, settings.model.clone(), settings.effort.clone()),
            Phase::Ready {
                backend_session,
                config,
                switching,
            } => (
                Some(backend_session.clone()),
                selection(config, &ConfigCategory::Model, settings.model.as_ref()),
                if switching.is_some() {
                    settings.effort.clone()
                } else {
                    selection(config, &ConfigCategory::Effort, settings.effort.as_ref())
                },
            ),
        };
        let Ok(cwd) = workspace.folder(|| Ok::<_, Infallible>(settings.cwd.clone()));
        let mut session = Session::new(SessionStart {
            id: self.id.clone(),
            project: settings.project.clone(),
            scope: settings.scope.clone(),
            cwd,
            title: NEW_SESSION_TITLE.into(),
            role: if settings.orchestrator {
                Role::Orchestrator
            } else {
                Role::Plain
            },
            choices: SessionChoices {
                backend: settings.backend.clone(),
                model,
                effort,
                auto_allow: settings.auto_allow,
                review: settings.review(),
                title_source: TitleSource::Derived,
            },
            workspace,
            created_at,
        });
        session.backend_session = backend_session;
        session.child_defaults = settings
            .orchestrator
            .then(|| settings.branch.child_defaults());
        Ok(session)
    }

    /// The picker of `category`, showing `wanted` where the agent lists it.
    fn choice(&self, category: &ConfigCategory, wanted: Option<&ConfigValueId>) -> DraftChoice {
        let Phase::Ready { config, .. } = &self.phase else {
            return DraftChoice::Waiting(wanted.cloned());
        };
        let option = config.iter().find(|option| &option.category == category);
        match (option, selection(config, category, wanted)) {
            (Some(option), Some(current)) => DraftChoice::Offered(option_view(option, current)),
            _ => DraftChoice::NotOffered,
        }
    }

    /// How far the warm session has started.
    fn warmup(&self) -> Warmup {
        match &self.phase {
            Phase::Loading => Warmup::Loading,
            Phase::Ready { .. } => Warmup::Ready,
            Phase::Failed(error) => Warmup::Failed(error.clone()),
        }
    }
}

/// The label of the orchestrator the sheet offers in a project with a single repository.
const SINGLE_ORCHESTRATOR: &str = "orchestrator · for this repository";

/// The label of the plain session of the whole project the sheet offers in a project whose
/// project session is an orchestrator.
const WHOLE_PROJECT_SESSION: &str = "session · for the whole project";

/// The scopes the sheet offers for a session in `project`, as [`DraftView::scopes`] lists
/// them.
fn scope_choices(project: &Project) -> Vec<ScopeChoice> {
    let repositories: Vec<&Repository> = project
        .repositories
        .iter()
        .filter(|repository| !repository.is_root)
        .collect();
    let orchestrates = is_orchestrator(project, &Scope::Project);
    let whole = if orchestrates {
        format!("orchestrator · all {} repos", repositories.len())
    } else {
        project.name.clone()
    };
    let single = (orchestrated_repositories(project).len() == 1).then(|| ScopeChoice {
        scope: Scope::Project,
        orchestrator: true,
        label: SINGLE_ORCHESTRATOR.to_owned(),
    });
    let plain = orchestrates.then(|| ScopeChoice {
        scope: Scope::Project,
        orchestrator: false,
        label: WHOLE_PROJECT_SESSION.to_owned(),
    });
    let each = repositories.into_iter().map(|repository| {
        let mut label = repository.name.clone();
        for file in &repository.instruction_files {
            label.push_str(" · ");
            label.push_str(file);
        }
        ScopeChoice {
            scope: Scope::Repository(repository.id.clone()),
            orchestrator: false,
            label,
        }
    });
    std::iter::once(ScopeChoice {
        scope: Scope::Project,
        orchestrator: orchestrates,
        label: whole,
    })
    .chain(each)
    .chain(single)
    .chain(plain)
    .collect()
}

/// The value of the first option of `category` in `config` a session records: `wanted` when
/// the option lists it among its choices, else the option's current value. `None` when no
/// option has the category.
fn selection(
    config: &[ConfigOption],
    category: &ConfigCategory,
    wanted: Option<&ConfigValueId>,
) -> Option<ConfigValueId> {
    let option = config.iter().find(|option| &option.category == category)?;
    let listed = wanted.filter(|wanted| option.choices.iter().any(|choice| choice.id == **wanted));
    Some(listed.unwrap_or(&option.current).clone())
}

/// The `wanted` model when `config` lists it but runs another one.
fn model_to_set(config: &[ConfigOption], wanted: Option<&ConfigValueId>) -> Option<ConfigValueId> {
    let model = config
        .iter()
        .find(|option| option.category == ConfigCategory::Model)?;
    selection(config, &ConfigCategory::Model, wanted).filter(|wanted| *wanted != model.current)
}

#[cfg(test)]
mod tests;
