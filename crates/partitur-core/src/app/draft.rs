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
//! Create adopts the warm session as the real one under the same id: it is saved, selected and,
//! once the agent has answered, attached with its options and the updates it reported so far
//! (a title among them names the session, as an agent's title does). The model and effort it
//! records are the wanted ones where the agent lists them, else the agent's current ones;
//! while a model change is still on its way, the wanted effort is kept and checked against the
//! new model's efforts once the agent reports them. Cancel closes the warm session and leaves
//! nothing behind: nothing is saved and every event it still reports is ignored.
//!
//! For a new branch, or an existing one that the main checkout switches to or that gets a new
//! worktree, Create first has git do that work, in the background, and the sheet waits for it,
//! frozen, with Cancel still offered. Only once git has done it is the session created; a
//! failed step, such as the switch to a branch deleted meanwhile, creates nothing and shows
//! git's reason in the sheet. Reusing the worktree an existing branch is checked out in already
//! needs no git work, and that session is created at once, as a Checked-out one is. Any session
//! whose workspace is a worktree, made for it or not, runs in that worktree: the warm session,
//! which started in the repository, is closed and a fresh session starts in the worktree. Every
//! other session adopts the warm session. Whatever git made or changed for a session that is
//! then not created, because it could not be saved or the sheet was cancelled meanwhile, is
//! undone; an existing branch is never deleted by that, and a main checkout switched to one
//! goes back to the head it had, a detached one included.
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

use std::path::{Path, PathBuf};

use super::folders::Owner;
use super::git_work::Work;
use super::ids::Ids;
use super::live::TranscriptState;
use super::workspace::{
    Branching, Context, Make, Planned, RepoState, Target, create_steps, workspace_of,
};
use super::{App, AppError, NEW_SESSION_TITLE, Request};
use crate::backend::{AgentUpdate, BackendEvent, ConfigCategory, ConfigOption};
use crate::files::FilesRequestId;
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::history_marks::HistoryMarks;
use crate::ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigId, ConfigValueId, GitRequestId, ProjectId,
    RequestId, SessionId,
};
use crate::orchestrator::{is_orchestrator, orchestrated_repositories};
use crate::project::{Project, Repository};
use crate::record::TranscriptRecord;
use crate::review::ReviewMode;
use crate::session::{
    BranchChoice, BranchKind, BranchMode, Folder, Role, Scope, Session, Status, Workspace,
};
use crate::tool_call::ToolRole;
use crate::transcript::Transcript;
use crate::view_model::{DraftChoice, DraftView, ScopeChoice, Warmup, option_view};

/// The new-session sheet: the session it prepares while it is open.
#[derive(Default)]
pub(super) struct Draft {
    /// What the open sheet holds, `None` while the sheet is closed.
    sheet: Option<Sheet>,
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
    /// The git request of the Create in flight, `None` while none is.
    creating: Option<GitRequestId>,
    /// The question whether the worktree's folder exists that the Create in flight asked
    /// when pressed, while it is unanswered.
    checking: Option<FilesRequestId>,
    /// The fresh reading of the repository the Create in flight got while `checking` was
    /// still unanswered: the request, the work pressed, git's answers and the hold that keeps
    /// the repository busy meanwhile.
    checked: Option<Checked>,
    /// Why the last Create failed.
    failure: Option<String>,
}

/// A fresh reading of a Create that waits for the folder it asked about: the request, the
/// work pressed, git's answers and the hold that keeps the repository busy meanwhile.
type Checked = (
    GitRequestId,
    Planned,
    Vec<Result<GitAnswer, GitError>>,
    GitRequestId,
);

/// What [`App::create_from_draft`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Created {
    /// The session was created and selected.
    Session(SessionId),
    /// Its git work is queued; the draft waits for it, and the session is created once git
    /// has made the branch.
    Pending,
}

/// What the sheet has chosen for the session, which carries over to a fresh warm-up.
struct Settings {
    project: ProjectId,
    scope: Scope,
    cwd: PathBuf,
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
    fn review_shares(&self) -> Option<String> {
        if self.orchestrator || !self.review_offered() {
            return None;
        }
        let view = self.branch.view();
        let folder = match view.mode {
            BranchMode::CheckedOut => Some(self.cwd.clone()),
            BranchMode::ExistingWorktree => view
                .existing_options
                .iter()
                .find(|option| Some(&option.name) == view.existing.as_ref())
                .and_then(|option| option.worktree.clone()),
            BranchMode::Worktree | BranchMode::NewBranch | BranchMode::ExistingBranch => None,
        };
        folder.map(|folder| folder.display().to_string())
    }
}

/// What depends on the scope of the session being prepared.
#[derive(Debug)]
pub(super) struct Place {
    /// The folder the session works in.
    pub(super) cwd: PathBuf,
    /// Whether the session is an orchestrator.
    pub(super) orchestrator: bool,
    /// The branch box, reading the scope's repositories.
    pub(super) branch: Branching,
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
    pub(super) cwd: PathBuf,
    /// Whether it gets the orchestrator's tools.
    pub(super) role: ToolRole,
}

/// What a discarded sheet leaves to undo: the warm session to forget and close, the hold that
/// kept its repository busy while its Create waited for the folder answer, and the git request
/// of its Create in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Discarded {
    /// The warm session.
    pub(super) warm: SessionId,
    /// The hold to release, when the Create waited for the folder answer.
    pub(super) hold: Option<GitRequestId>,
    /// The Create's git request still in flight, to abandon.
    pub(super) creating: Option<GitRequestId>,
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
    Backend(BackendId),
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
            creating: None,
            checking: None,
            checked: None,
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

    /// Closes the sheet and hands out what it leaves to undo; `None` when none was open.
    pub(super) fn discard(&mut self) -> Option<Discarded> {
        let sheet = self.sheet.take()?;
        Some(Discarded {
            warm: sheet.id,
            hold: sheet.checked.map(|(_, _, _, hold)| hold),
            creating: sheet.creating,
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
        if sheet.creating.is_some() {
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
            Rewarm::Backend(backend) => Settings {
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

    /// Applies `event` of the warm session and returns the model to set on it: the wanted
    /// one, when the agent answered the create on another model but lists the wanted one.
    /// Nothing happens without a sheet.
    pub(super) fn event(&mut self, event: BackendEvent) -> Option<ConfigValueId> {
        self.sheet.as_mut()?.apply(event)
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
            creating: sheet.creating.is_some(),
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

impl App {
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

    /// Applies the `answers` git gave to `request` to the branch box, when the session being
    /// prepared still waits for them.
    pub(super) fn draft_inspected(
        &mut self,
        request: GitRequestId,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        if let Some(draft) = self.draft.sheet.as_mut() {
            draft.settings.branch.answer(request, answers);
        }
    }

    /// Checks the branch box of the session being prepared again, against the sessions, the
    /// global settings and the repositories busy now.
    pub(super) fn refresh_draft(&mut self) {
        if let Some(mut draft) = self.draft.sheet.take() {
            self.refresh(&mut draft.settings.branch);
            self.draft.sheet = Some(draft);
        }
    }

    /// Creates the session being prepared and selects it, once git has done its work, if any.
    ///
    /// The session is titled "untitled" and starts [`Idle`](Status::Idle) with the chosen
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
    /// Returns [`AppError::NoDraft`] when no session is being prepared, [`AppError::Workspace`]
    /// while it is being created or with the reason the branch box blocks Create,
    /// [`AppError::DraftFailed`] when its agent could not start and [`AppError::Git`] when the git
    /// port cannot queue the work (in each of these cases the session is not created and the draft
    /// stays as it was), and afterwards [`AppError::Backend`] when a choice cannot be sent; the
    /// session is created and selected then all the same.
    pub fn create_from_draft(&mut self) -> Result<Created, AppError> {
        let draft = self.draft.editable_sheet()?;
        if matches!(draft.phase, Phase::Failed(_)) {
            return Err(AppError::DraftFailed);
        }
        let Some(planned) = self.planned()? else {
            return self
                .create_at_once(Workspace::CheckedOut)
                .map(Created::Session);
        };
        if let Make::Reuse { .. } = planned.make {
            return self
                .create_at_once(workspace_of(&planned))
                .map(Created::Session);
        }
        let worktree = planned.make.new_worktree().map(Path::to_path_buf);
        let read = vec![GitQuery::Inspect(planned.repository.path.clone())];
        let held = vec![planned.repository.path.clone()];
        let request = self.git_query_holding(Work::DraftCheck { planned }, read, held)?;
        let checking = worktree.map(|worktree| self.ask_folder_now(&worktree));
        if let Some(draft) = self.draft.sheet.as_mut() {
            draft.creating = Some(request);
            draft.checking = checking;
        }
        Ok(Created::Pending)
    }

    /// The hold the draft keeps on its repository while its Create waits for the answer
    /// about the worktree folder.
    #[cfg(test)]
    pub(super) fn draft_hold(&self) -> Option<GitRequestId> {
        self.draft
            .sheet
            .as_ref()
            .and_then(|draft| draft.checked.as_ref().map(|(_, _, _, hold)| *hold))
    }

    /// Checks the Create of the session being prepared against the fresh reading `answers`
    /// to `request`, and queues its git work when nothing blocks it, as
    /// [`create_from_draft`](Self::create_from_draft) describes; `pressed` is the work the
    /// sheet showed. A reading the draft no longer waits for is ignored.
    pub(super) fn draft_checked(
        &mut self,
        request: GitRequestId,
        pressed: &Planned,
        answers: Vec<Result<GitAnswer, GitError>>,
    ) {
        let Some(mut draft) = self
            .draft
            .sheet
            .take_if(|draft| draft.creating == Some(request))
        else {
            return;
        };
        if draft.checking.is_some() {
            let hold = self.git_hold(vec![pressed.repository.path.clone()]);
            draft.checked = Some((request, pressed.clone(), answers, hold));
            self.draft.sheet = Some(draft);
            return;
        }
        draft.creating = None;
        let read = draft.settings.branch.reread(answers);
        self.refresh(&mut draft.settings.branch);
        let fresh = read.map(|()| draft.settings.branch.planned());
        match fresh {
            Err(error) => draft.failure = Some(error),
            Ok(Ok(Some(fresh))) if fresh.same_work(pressed) => {
                let steps = create_steps(&fresh);
                let work = Work::DraftCreate { planned: fresh };
                match self.git_run(work, steps) {
                    Ok(run) => draft.creating = Some(run),
                    Err(error) => draft.failure = Some(error.to_string()),
                }
            }
            Ok(Ok(_)) => {
                draft.failure = Some(format!(
                    "{} changed meanwhile; check the branch settings and create again",
                    pressed.repository.name
                ));
            }
            // The box shows the blocker.
            Ok(Err(_)) => {}
        }
        self.draft.sheet = Some(draft);
    }

    /// Finishes the Create of the session being prepared, whose git work for `planned` ended
    /// with `result`, as [`create_from_draft`](Self::create_from_draft) describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Undo`] when the undo cannot be queued, and the
    /// [`AppError::Backend`] errors of starting the created session.
    pub(super) fn draft_created(
        &mut self,
        planned: &Planned,
        result: Result<(), GitError>,
    ) -> Result<(), AppError> {
        // Cancelling turns this work into abandoned work, so a draft is waiting for it.
        self.draft
            .sheet
            .take()
            .map_or(Ok(()), |draft| self.finish_create(draft, planned, result))
    }

    /// Creates the session `draft` prepared once git ran the steps of `planned` with
    /// `result`, or puts the draft back with the reason it failed.
    ///
    /// # Errors
    ///
    /// As [`draft_created`](Self::draft_created).
    fn finish_create(
        &mut self,
        mut draft: Sheet,
        planned: &Planned,
        result: Result<(), GitError>,
    ) -> Result<(), AppError> {
        draft.creating = None;
        if let Err(error) = result {
            draft.failure = Some(error.to_string());
            self.draft.sheet = Some(draft);
            return Ok(());
        }
        let workspace = workspace_of(planned);
        // The session cannot be built when its agent failed while git worked; the save itself
        // is queued and cannot fail here.
        match draft.session(workspace.clone(), self.clock.now()) {
            Ok(session) => self.launch(draft, session).1,
            Err(error) => {
                draft.failure = Some(error.to_string());
                self.draft.sheet = Some(draft);
                self.undo(&planned.repository, &workspace, &planned.before)
            }
        }
    }

    /// Saves `session`, which `draft` prepared, selects it and starts it, returning its id
    /// and the outcome of starting it: a session whose workspace is a worktree starts afresh
    /// there under a new id, as [`start_fresh`](Self::start_fresh) does, and any other
    /// session adopts the warm session.
    fn launch(&mut self, draft: Sheet, mut session: Session) -> (SessionId, Result<(), AppError>) {
        let fresh = session.workspace.worktree().is_some();
        if fresh {
            session.id = self.ids.session();
            session.backend_session = None;
        }
        let id = self.save_session(session);
        self.current = Some(id.clone());
        // Queued before the agent starts, so git reads the head before any turn can commit.
        let queued = self.queue_start_commit(&id);
        let started = if fresh {
            self.start_fresh(draft, id.clone())
        } else {
            self.adopt(draft)
        };
        (id, started.and(queued))
    }

    /// Starts the created session `id` afresh in its folder and selects it, closing the warm
    /// session of `draft` as [`discard_draft`](Self::discard_draft) does.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when the warm session cannot be closed or the fresh one
    /// cannot be requested; the session exists all the same.
    fn start_fresh(&mut self, draft: Sheet, id: SessionId) -> Result<(), AppError> {
        self.folders.hide(&Owner::Draft);
        self.forget(std::slice::from_ref(&draft.id));
        let closed = self.backend.close_session(draft.id);
        self.live_entry(&id).transcript = TranscriptState::Loaded(Transcript::default());
        self.current = Some(id.clone());
        let requested = self.request_backend_session(id);
        closed.map_err(AppError::from).and(requested)
    }

    /// Creates the session being prepared, which needs no git work, working in `workspace`,
    /// as [`create_from_draft`](Self::create_from_draft) describes.
    ///
    /// # Errors
    ///
    /// As [`create_from_draft`](Self::create_from_draft).
    fn create_at_once(&mut self, workspace: Workspace) -> Result<SessionId, AppError> {
        let draft = self.draft.sheet.as_ref().ok_or(AppError::NoDraft)?;
        let session = draft.session(workspace, self.clock.now())?;
        let draft = self.draft.sheet.take().ok_or(AppError::NoDraft)?;
        let (id, started) = self.launch(draft, session);
        started.map(|()| id)
    }

    /// Adds `session` to the session list and queues its save, returning its id.
    fn save_session(&mut self, session: Session) -> SessionId {
        let (id, project) = (session.id.clone(), session.project.clone());
        self.sessions.push(session);
        self.save_sessions(&project);
        self.refresh_tool_notes();
        id
    }

    /// The git work Create does for the session being prepared, checked again now.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] with the reason Create is blocked.
    fn planned(&mut self) -> Result<Option<Planned>, AppError> {
        let mut draft = self.draft.sheet.take().ok_or(AppError::NoDraft)?;
        self.refresh(&mut draft.settings.branch);
        let planned = draft.settings.branch.planned();
        self.draft.sheet = Some(draft);
        planned.map_err(AppError::Workspace)
    }

    /// Recomputes the view of `branch` against the sessions, the global settings, the
    /// repositories busy now and the worktree folders known to exist, and asks again whether
    /// the folder its worktree would go to exists.
    fn refresh(&mut self, branch: &mut Branching) {
        self.recompute(branch);
        let worktree = branch.view().worktree.clone();
        self.folders
            .show(Owner::Draft, worktree.iter().cloned().collect());
        if let Some(worktree) = worktree {
            self.ask_folder(&worktree, true);
        }
    }

    /// Recomputes the view of `branch` as [`refresh`](Self::refresh) does, asking nothing.
    fn recompute(&self, branch: &mut Branching) {
        let busy = |repository: &Path| self.git_queue.is_busy(repository);
        let exists = |folder: &Path| self.folders.exists(folder);
        branch.refresh(&Context {
            sessions: &self.sessions,
            global: self.settings.global(),
            busy: &busy,
            exists: &exists,
        });
    }

    /// Goes on with the Create in flight once `request`, the question it asked when pressed,
    /// is answered: the fresh reading it held is checked now.
    pub(super) fn draft_folder_checked(&mut self, request: FilesRequestId) {
        let Some(draft) = self
            .draft
            .sheet
            .as_mut()
            .filter(|draft| draft.checking == Some(request))
        else {
            return;
        };
        draft.checking = None;
        if let Some((read, pressed, answers, hold)) = draft.checked.take() {
            self.release(hold);
            self.draft_checked(read, &pressed, answers);
        }
    }

    /// Recomputes the branch box of the session being prepared with what arrived, asking
    /// nothing.
    pub(super) fn recheck_draft(&mut self) {
        if let Some(mut draft) = self.draft.sheet.take() {
            self.recompute(&mut draft.settings.branch);
            self.draft.sheet = Some(draft);
        }
    }

    /// Applies `change` to the branch box of the session being prepared and recomputes it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoDraft`] when no session is being prepared and
    /// [`AppError::Workspace`] while it is being created or with the reason `change` refused.
    fn change_branch(
        &mut self,
        change: impl FnOnce(&mut Branching) -> Result<(), String>,
    ) -> Result<(), AppError> {
        self.draft.editable()?;
        let mut draft = self.draft.sheet.take().ok_or(AppError::NoDraft)?;
        let changed = change(&mut draft.settings.branch);
        self.refresh(&mut draft.settings.branch);
        self.draft.sheet = Some(draft);
        changed.map_err(AppError::Workspace)
    }

    /// Where a session of `scope` in `project`, an orchestrator when `orchestrator` is set,
    /// works and how it uses git: its folder and its branch box starting from `choice`, whose
    /// repositories git is asked to read in the background.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] or [`AppError::UnknownRepository`] when `project`
    /// or the scope's repository does not exist; nothing is asked of git then.
    pub(super) fn place(
        &mut self,
        project: &ProjectId,
        scope: &Scope,
        orchestrator: bool,
        choice: BranchChoice,
    ) -> Result<Place, AppError> {
        let cwd = self.working_directory(project, scope)?;
        let found = self.project(project)?.clone();
        let target = Target::read(&found, scope, orchestrator, |queries| {
            match self.git_query(Work::DraftInspect, queries) {
                Ok(request) => RepoState::Loading(request),
                Err(error) => RepoState::Failed(error.to_string()),
            }
        });
        let settings = self
            .project_settings(project)
            .cloned()
            .map_err(|error| error.to_string());
        let mut branch = Branching::new(found, target, choice, settings);
        self.refresh(&mut branch);
        Ok(Place {
            cwd,
            orchestrator,
            branch,
        })
    }

    /// Takes over the created session's warm session, as
    /// [`create_from_draft`](Self::create_from_draft) describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when a choice cannot be sent.
    fn adopt(&mut self, draft: Sheet) -> Result<(), AppError> {
        self.folders.hide(&Owner::Draft);
        let id = draft.id;
        self.live_entry(&id).transcript = TranscriptState::Loaded(Transcript::default());
        match draft.phase {
            Phase::Ready {
                config, switching, ..
            } => {
                let model = config
                    .iter()
                    .find(|option| option.category == ConfigCategory::Model)
                    .map(|option| option.id.clone());
                self.store_config(&id, config);
                if let Some((model, running)) = model.zip(switching.clone()) {
                    self.live_entry(&id).unconfirmed.insert(model, running);
                }
                self.live_entry(&id).attached = true;
                for update in draft.held {
                    match update {
                        TranscriptRecord::Title(title) => self.apply_agent_title(&id, title)?,
                        update => self.apply_update(&id, &update)?,
                    }
                }
                self.reapply_choices(&id, switching.is_some())
            }
            Phase::Loading | Phase::Failed(_) => {
                self.requests
                    .pending
                    .insert(draft.request, (id, Request::Create));
                Ok(())
            }
        }
    }
}

impl Sheet {
    /// Applies `event` of the warm session, as [`App::apply_event`] describes, and returns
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
                self.phase = Phase::Failed(format!("connection to the agent closed: {error}"));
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
            | BackendEvent::SessionLoaded { .. } => {}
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
        Ok(Session {
            id: self.id.clone(),
            project: settings.project.clone(),
            scope: settings.scope.clone(),
            cwd: workspace
                .worktree()
                .map_or_else(|| settings.cwd.clone(), Path::to_path_buf),
            title: NEW_SESSION_TITLE.into(),
            backend_session,
            backend: settings.backend.clone(),
            model,
            effort,
            status: Status::Idle,
            role: if settings.orchestrator {
                Role::Orchestrator
            } else {
                Role::Plain
            },
            auto_allow: settings.auto_allow,
            instructions_injected: false,
            created_at,
            archived: None,
            workspace,
            child_defaults: settings
                .orchestrator
                .then(|| settings.branch.child_defaults()),
            first_prompt: String::new(),
            skill: None,
            title_source: crate::TitleSource::Derived,
            last_activity: 0,
            children: crate::Fold::Folded,
            workflow: None,
            question: None,
            wait_reported: None,
            seen_branch: None,
            pending_settings: None,
            review_note: false,
            unread: false,
            review: settings.review(),
            review_state: None,
            resolved_cwd: None,
            reported: Vec::new(),
            history: Some(HistoryMarks::default()),
        })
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
