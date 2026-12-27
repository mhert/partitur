//! The fixtures and helpers that more than one of the app's test suites use. A `Fixture`
//! holds an `App` loaded over the in-memory fakes, together with the fakes it was given, so
//! a test can drive the app and then look at what reached the backend, the store and git.
//! The other helpers build stored sessions and project folders, attach sessions, feed the
//! app backend updates and read back the prompts, closes and tree nodes that resulted. The
//! orchestration helpers build a `Family` of an orchestrator and its child, call its tools,
//! end its children's turns at gates and questions, and read back the child results and
//! waits it was sent.

#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::MachinePath;
use crate::testing::{at, at_host};
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;

use crate::GitEvent;
use crate::Role;
use crate::app::generated::Generated;
use crate::app::{App, AppError, Approval, ChildChoice};
use crate::backend::AgentUpdate;
use crate::backend::{
    BackendEvent, ChildOutcome, ChildState, ConfigCategory, ConfigChoice, ConfigOption, Decision,
    OrchestratorTool, PermissionKind, PermissionOption, PromptContent, ProposedChild, StopReason,
    TitleProposal, ToolKind, TurnOrigin,
};
use crate::host::{HostEvent, HostFacts};
use crate::ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigId, ConfigValueId, GitRequestId, PermissionId,
    PermissionOptionId, ProjectId, ProposalId, RepositoryId, RequestId, SessionId, ToolCallId,
};
use crate::orchestrator::{child_result_prompt, title_proposal_prompt};
use crate::project::Project;
use crate::session::{BranchChoice, Scope, Session, Status, TitleSource, Workspace};
use crate::settings::GlobalSettings;
use crate::store::Store as _;
use crate::testing::{
    Call, FixedClock, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, RecordingReply,
    single_claude,
};
use crate::tool_call::{PartiturTool, SessionTool, ToolCall};
use crate::transcript::{Entry, Transcript};
use crate::view_model::SessionNode;
use crate::workflow::{RECORDED, bmad_v6_12};

/// Draws the next id of the git request sequence of `app` without queueing anything, to tell
/// where the sequence stands. A test that expects one request to be refused calls this before it,
/// and expects the request after the refused one to carry the id two past the one returned,
/// because the refused request drew the one in between.
pub(crate) fn next_git_id(app: &mut App) -> GitRequestId {
    let request = app.git_queue.hold(Vec::new(), &mut app.ids);
    app.git_queue.finished(request);
    app.ids.forget_git(request);
    request
}

/// The id of the one request `events` answer, the way a test reads the id the fake recorded for
/// a request it queued.
pub(crate) fn only_request(events: &[GitEvent]) -> GitRequestId {
    let [event] = events else {
        panic!("expected the answer to one request: {events:?}");
    };
    event.request()
}

/// An app over the in-memory fakes, with the fakes it was loaded with.
pub(crate) struct Fixture {
    pub(crate) app: App,
    pub(crate) backend: RecordingBackend,
    pub(crate) store: MemoryStore,
    pub(crate) git: MemoryGit,
    pub(crate) files: MemoryFiles,
    pub(crate) clock: FixedClock,
    _drained: Drained,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        assert_nothing_stranded(&self.app);
    }
}

/// Fails the test when a session of `app` still has a prompt waiting for its files, a permission
/// request waiting for its paths or a checker's verdict, or work waiting behind a load of its
/// transcript, unless the test fails already: the files port and the store answer in the real app,
/// so a test that ends there fed the agent's events to a prompt that never went out, or checked a
/// request or a turn nothing decided yet. Every fixture and every [`Guarded`] app checks this when
/// it ends.
pub(crate) fn assert_nothing_stranded(app: &App) {
    if std::thread::panicking() {
        return;
    }
    let mut loading: Vec<&SessionId> = app.transcripts.stranded();
    let queued: Vec<&SessionId> = app
        .agents
        .sessions()
        .filter(|session| app.agents.has_queued(session) && app.transcripts.loading(session))
        .filter(|session| !loading.contains(session))
        .collect();
    loading.extend(queued);
    assert!(
        loading.is_empty(),
        "work still waits for a transcript load: {loading:?}; let the store answer it"
    );
    let waiting: Vec<&SessionId> = app
        .agents
        .sessions()
        .filter(|session| app.agents.has_queued(session) && app.awaits_context(session))
        .collect();
    assert!(
        waiting.is_empty(),
        "prompts still wait for their files: {waiting:?}; answer them with answer_files"
    );
    // Every session the app knows, and every one it keeps a turn's state or an agent's link for.
    let mut sessions: Vec<&SessionId> = app.sessions.all().iter().map(|s| &s.id).collect();
    for held in app.turns.sessions().chain(app.agents.sessions()) {
        if app.sessions.get(held).is_none() && !sessions.contains(&held) {
            sessions.push(held);
        }
    }
    let resolving: Vec<_> = sessions
        .into_iter()
        .flat_map(|session| {
            app.permissions
                .resolving_of(session)
                .into_iter()
                .map(move |permission| (session, permission))
        })
        .collect();
    assert!(
        resolving.is_empty(),
        "permission requests still wait for their paths: {resolving:?}; answer them with answer_files"
    );
    let checking: Vec<_> = app
        .sessions
        .all()
        .iter()
        .flat_map(|session| {
            app.permissions
                .checking_of(&session.id)
                .into_iter()
                .map(move |permission| (&session.id, permission))
        })
        .collect();
    assert!(
        checking.is_empty(),
        "permission requests still wait for a checker's verdict: {checking:?}; let the checker answer"
    );
}

impl Fixture {
    /// Opens `root` as a project and answers its scan and settings at once; the project's id.
    pub(crate) fn open(&mut self, root: &MachinePath) -> ProjectId {
        crate::testing::open_project(&mut self.app, &self.files, root).unwrap()
    }
}

/// Checks, when the fixture ends, that every write its store failed was drained by the test
/// that caused it.
pub(crate) struct Drained(MemoryStore);

impl Drop for Drained {
    fn drop(&mut self) {
        self.0.assert_drained();
    }
}

pub(crate) fn fixture() -> Fixture {
    fixture_with(MemoryStore::new())
}

pub(crate) fn fixture_with(store: MemoryStore) -> Fixture {
    let (backends, default) = single_claude();
    fixture_on(store, backends, default)
}

/// A fixture whose app knows `backends` and gives new sessions `default`.
pub(crate) fn fixture_on(
    store: MemoryStore,
    backends: Vec<BackendInfo>,
    default: BackendId,
) -> Fixture {
    fixture_global(store, backends, default, GlobalSettings::default())
}

/// A fixture like [`fixture_on`] whose app has the `global` settings.
pub(crate) fn fixture_global(
    store: MemoryStore,
    backends: Vec<BackendInfo>,
    default: BackendId,
    global: GlobalSettings,
) -> Fixture {
    let backend = RecordingBackend::new();
    let git = MemoryGit::new();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let clock = FixedClock::default();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        global,
        Box::new(clock.clone()),
    )
    .unwrap();
    Fixture {
        app,
        backend,
        _drained: Drained(store.clone()),
        store,
        git,
        files,
        clock,
    }
}

/// An app a test built itself, with the checks a [`Fixture`] makes when it ends: nothing is
/// stranded, and every write its store failed was drained.
pub(crate) struct Guarded {
    app: App,
    _drained: Drained,
}

/// Guards `app`, loaded over `store`.
pub(crate) fn guarded(app: App, store: &MemoryStore) -> Guarded {
    Guarded {
        app,
        _drained: Drained(store.clone()),
    }
}

impl std::ops::Deref for Guarded {
    type Target = App;

    fn deref(&self) -> &App {
        &self.app
    }
}

impl std::ops::DerefMut for Guarded {
    fn deref_mut(&mut self) -> &mut App {
        &mut self.app
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        assert_nothing_stranded(&self.app);
    }
}

/// An app over `store` and `backend`, with fresh git and files fakes and one Claude backend.
pub(crate) fn app_on(store: &MemoryStore, backend: &RecordingBackend) -> Guarded {
    app_and_files_on(store, backend).0
}

/// An app like [`app_on`], with the files fake it was loaded with, which answers from the
/// disk and takes the settings from `store`.
pub(crate) fn app_and_files_on(
    store: &MemoryStore,
    backend: &RecordingBackend,
) -> (Guarded, MemoryFiles) {
    let (backends, default) = single_claude();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(crate::testing::FixedClock::default()),
    )
    .unwrap();
    (guarded(app, store), files)
}

/// What loading an app over `store` answers, for a test of a load that may fail.
pub(crate) fn try_load_on(store: &MemoryStore) -> Result<Guarded, AppError> {
    try_load_over(Box::new(store.clone()), store)
}

/// Loads an app that reads its saved lists from `lists` and the rest from `store`; a loaded
/// app is guarded like every other.
fn try_load_over(
    lists: Box<dyn crate::store::Store>,
    store: &MemoryStore,
) -> Result<Guarded, AppError> {
    let (backends, default) = single_claude();
    App::load(
        Box::new(RecordingBackend::new()),
        lists,
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(MemoryFiles::on_disk().with_settings_from(store.clone())),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(FixedClock::default()),
    )
    .map(|app| guarded(app, store))
}

/// A store over `MemoryStore` whose saved lists keep no history marks, as a store that could
/// not fill them in leaves them.
pub(crate) struct Unmarked(pub(crate) MemoryStore);

impl crate::store::Store for Unmarked {
    fn load_projects(&self) -> Result<Vec<Project>, crate::store::StoreError> {
        self.0.load_projects()
    }

    fn save_projects(&self, projects: &[Project]) -> Result<(), crate::store::StoreError> {
        self.0.save_projects(projects)
    }

    fn load_sessions(&self, project: ProjectId) -> Result<Vec<Session>, crate::store::StoreError> {
        let mut sessions = self.0.load_sessions(project)?;
        for session in &mut sessions {
            session.history = None;
        }
        Ok(sessions)
    }

    fn save_sessions(
        &self,
        project: ProjectId,
        sessions: &[Session],
    ) -> Result<(), crate::store::StoreError> {
        self.0.save_sessions(project, sessions)
    }

    fn append_record(
        &self,
        project: ProjectId,
        session: SessionId,
        record: &crate::record::TranscriptRecord,
    ) -> Result<(), crate::store::StoreError> {
        self.0.append_record(project, session, record)
    }

    fn load_records(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<Vec<crate::record::TranscriptRecord>, crate::store::StoreError> {
        self.0.load_records(project, session)
    }

    fn delete_records(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<(), crate::store::StoreError> {
        self.0.delete_records(project, session)
    }

    fn attachment_dir(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<PathBuf, crate::store::StoreError> {
        self.0.attachment_dir(project, session)
    }

    fn load_settings(
        &self,
        project: ProjectId,
    ) -> Result<crate::settings::ProjectSettings, crate::store::StoreError> {
        self.0.load_settings(project)
    }

    fn load_dismissed_update(&self) -> Result<Option<String>, crate::store::StoreError> {
        self.0.load_dismissed_update()
    }

    fn save_dismissed_update(&self, version: &str) -> Result<(), crate::store::StoreError> {
        self.0.save_dismissed_update(version)
    }

    fn load_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
    ) -> Result<crate::prompt_draft::PromptDraft, crate::store::StoreError> {
        self.0.load_prompt_draft(project, session)
    }

    fn save_prompt_draft(
        &self,
        project: ProjectId,
        session: SessionId,
        draft: &crate::prompt_draft::PromptDraft,
    ) -> Result<(), crate::store::StoreError> {
        self.0.save_prompt_draft(project, session, draft)
    }
}

/// What loading an app over the saved lists of `store` without their history marks answers.
pub(crate) fn try_load_unmarked_on(store: &MemoryStore) -> Result<Guarded, AppError> {
    try_load_over(Box::new(Unmarked(store.clone())), store)
}

pub(crate) fn backend_id(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

/// Two configured backends, `a` and `b`.
pub(crate) fn backends_a_and_b() -> Vec<BackendInfo> {
    ["a", "b"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect()
}

/// Two configured backends, `claude-work` and `copilot-private`.
pub(crate) fn work_and_private() -> Vec<BackendInfo> {
    ["claude-work", "copilot-private"]
        .into_iter()
        .map(|name| BackendInfo {
            id: backend_id(name),
            name: name.into(),
            command: format!("agent-{name}"),
        })
        .collect()
}

/// Project settings whose `[project]` sets `backends` and `models` where given.
pub(crate) fn proposal_settings(
    backends: Option<&[&str]>,
    models: Option<&[&str]>,
) -> crate::settings::ProjectSettings {
    let list = |items: &[&str]| {
        items
            .iter()
            .map(|&item| item.to_owned())
            .collect::<Vec<_>>()
    };
    let mut settings = crate::settings::ProjectSettings::default();
    for (key, items) in [("backends", backends), ("models", models)] {
        if let Some(items) = items {
            settings
                .project
                .set_list(crate::settings::Level::Project, key, &list(items))
                .unwrap();
        }
    }
    settings
}

/// An empty temporary folder whose path is already canonical, so a test can compare it with
/// the canonical paths the app stores: macOS resolves the temp folder through `/private`, and
/// Windows may name it by its short `RUNNER~1` form.
pub(crate) fn canonical_tempdir() -> TempDir {
    TempDir::new_in(partitur_process::canonical(std::env::temp_dir()).unwrap()).unwrap()
}

/// A project folder whose children named in `repositories` are git repositories.
pub(crate) fn project_dir(repositories: &[&str]) -> TempDir {
    let dir = canonical_tempdir();
    for name in repositories {
        fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    dir
}

/// An open project named `name` whose root is `root`, with no repositories and no instruction
/// files.
pub(crate) fn project_at(root: &str, name: &str) -> Project {
    Project {
        id: ProjectId::new(),
        root: at(root),
        name: name.into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: crate::session::Fold::Open,
    }
}

/// `path` on the host `host`, absolute there on every platform: a bare `/w` has no drive on
/// Windows.
pub(crate) fn on_host(path: &str) -> MachinePath {
    let drive = if cfg!(windows) { "C:" } else { "" };
    at_host("host", format!("{drive}{path}"))
}

/// An open project on `host` at `/w` with the repositories `api` and `web`.
pub(crate) fn remote_project() -> Project {
    let root = on_host("/w");
    let repositories = ["api", "web"]
        .into_iter()
        .map(|name| crate::project::Repository {
            id: repository(name),
            path: root.join(name),
            name: name.into(),
            instruction_files: Vec::new(),
            is_root: false,
        })
        .collect();
    Project {
        root,
        repositories,
        ..project_at("/w", "w")
    }
}

/// Lets `host` connect, offering `backends`, the first of them its default, with the home folder
/// `/home/host` and the temporary folder `/scratch`. An app without a host is given `host` first.
pub(crate) fn connect_host_offering(app: &mut App, backends: &[&str]) {
    let the_host = crate::testing::host("host");
    if app.hosts().is_empty() {
        let links = crate::testing::RecordingHostLinks::new();
        app.set_hosts(Box::new(links), vec![host_config()]);
    }
    app.connect_host(&the_host);
    let link = app.host_states.link(&the_host).unwrap();
    app.apply_host_event(HostEvent::Connected {
        link,
        host: crate::testing::host("host"),
        facts: HostFacts {
            config_error: None,
            home: Some(on_host("/home/host")),
            temp_dirs: vec![on_host("/scratch")],
            backends: backends
                .iter()
                .map(|name| BackendInfo {
                    id: backend_id(name),
                    name: (*name).into(),
                    command: format!("host-{name}"),
                })
                .collect(),
            default: backend_id(backends[0]),
        },
    });
}

/// The host `host` as the configuration names it.
pub(crate) fn host_config() -> crate::config_file::HostConfig {
    crate::config_file::HostConfig {
        host: crate::testing::host("host"),
        address: "host.test".parse().unwrap(),
        file_opener: None,
    }
}

/// Lets the connection to `host`, which there is, go.
pub(crate) fn lose_host(app: &mut App) {
    let the_host = crate::testing::host("host");
    app.apply_host_event(HostEvent::Lost {
        link: app.host_states.link(&the_host).unwrap(),
        host: the_host,
        reason: "the connection to host was lost".into(),
    });
}

/// An app with the one local backend `claude` and one project, [`remote_project`], whose host
/// `host` is connected and offers the backend `remote`; the project's id.
pub(crate) fn remote_app() -> (Fixture, ProjectId) {
    remote_app_with(GlobalSettings::default())
}

/// [`remote_app`] with the `global` settings of this computer.
pub(crate) fn remote_app_with(global: GlobalSettings) -> (Fixture, ProjectId) {
    let project = remote_project();
    let (backends, default) = single_claude();
    let mut fixture = fixture_global(store_with(&project, &[]), backends, default, global);
    connect_host_offering(&mut fixture.app, &["remote"]);
    (fixture, project.id)
}

/// An idle project session of `project` titled `title`, as the store holds it, on the
/// `claude` backend and created at `created_at`.
pub(crate) fn stored_session(project: &Project, title: &str, created_at: u64) -> Session {
    Session {
        id: SessionId::new(),
        project: project.id.clone(),
        scope: Scope::Project,
        cwd: project.root.clone(),
        title: title.into(),
        backend_session: Some(BackendSessionId::new(format!("backend-{title}"))),
        backend: backend_id("claude"),
        model: None,
        effort: None,
        status: Status::Idle,
        role: Role::Plain,
        auto_allow: false,
        instructions_injected: false,
        created_at,
        archived: None,
        workspace: Workspace::CheckedOut,
        child_defaults: None,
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
        shown_waiting: Vec::new(),
        review: crate::ReviewMode::None,
        review_state: None,
        resolved_cwd: None,
        reported: Vec::new(),
        history: None,
    }
}

/// A session of `project` as the store holds it, on `backend`, created at `created_at`.
pub(crate) fn stored_on(project: &Project, backend: &str, created_at: u64) -> Session {
    let mut session = stored_session(project, &format!("created at {created_at}"), created_at);
    session.backend = backend_id(backend);
    session.backend_session = Some(BackendSessionId::new(format!("backend-{created_at}")));
    session
}

/// The config value `id`.
pub(crate) fn value(id: &str) -> ConfigValueId {
    ConfigValueId::new(id)
}

/// An option of `category` whose current value is `current`, offering `choices`.
pub(crate) fn option(
    id: &str,
    category: ConfigCategory,
    current: &str,
    choices: &[&str],
) -> ConfigOption {
    ConfigOption {
        id: ConfigId::new(id),
        name: id.into(),
        category,
        current: value(current),
        choices: choices
            .iter()
            .map(|choice| ConfigChoice {
                id: value(choice),
                name: (*choice).into(),
            })
            .collect(),
    }
}

/// The model option `model`, running `current` and offering `choices`.
pub(crate) fn model(current: &str, choices: &[&str]) -> ConfigOption {
    option("model", ConfigCategory::Model, current, choices)
}

/// The effort option `effort`, at `current` and offering `choices`.
pub(crate) fn effort(current: &str, choices: &[&str]) -> ConfigOption {
    option("effort", ConfigCategory::Effort, current, choices)
}

/// A store holding `project` with `sessions`.
pub(crate) fn store_with(project: &Project, sessions: &[Session]) -> MemoryStore {
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(project)).unwrap();
    store.save_sessions(project.id.clone(), sessions).unwrap();
    store
}

/// The session `session` of `project` as `store` holds it.
pub(crate) fn saved(store: &MemoryStore, project: &ProjectId, session: &SessionId) -> Session {
    store
        .load_sessions(project.clone())
        .unwrap()
        .into_iter()
        .find(|saved| &saved.id == session)
        .unwrap()
}

/// The request, session and folder of the last `new_session` call; a probe's close may
/// come after it.
pub(crate) fn new_session_request(
    backend: &RecordingBackend,
) -> (RequestId, SessionId, MachinePath) {
    let calls = backend.calls();
    let (request, session, cwd) = calls.iter().rev().find_map(Call::as_new_session).unwrap();
    (request, session.clone(), cwd.clone())
}

/// Creates a session in `scope` and attaches it, as though its instructions were already
/// sent, so its prompts reach the backend as given.
pub(crate) fn attached_session(
    fixture: &mut Fixture,
    project: &ProjectId,
    scope: Scope,
) -> SessionId {
    let session = fixture.app.new_session(project.clone(), scope).unwrap();
    let calls = fixture.backend.calls();
    let (request, _, _) = calls.last().unwrap().as_new_session().unwrap();
    fixture
        .app
        .apply_event(BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new(format!("b-{session}")),
            config: Vec::new(),
        })
        .unwrap();
    fixture
        .app
        .change_session(session.clone(), |attached| {
            attached.instructions_injected = true;
        })
        .unwrap();
    session
}

/// Feeds the app `update` from the backend session of `session`.
pub(crate) fn send(fixture: &mut Fixture, session: &SessionId, update: AgentUpdate) {
    fixture
        .app
        .apply_event(BackendEvent::Update {
            session: session.clone(),
            update,
        })
        .unwrap();
}

/// The texts of the prompts `session` was sent, oldest first.
pub(crate) fn prompts(backend: &RecordingBackend, session: &SessionId) -> Vec<String> {
    backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::Prompt {
                session: prompted,
                content,
            } if &prompted == session => Some(
                content
                    .into_iter()
                    .filter_map(|part| match part {
                        PromptContent::Text(text) => Some(text),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// The text of the last prompt `session` was sent.
pub(crate) fn last_prompt(backend: &RecordingBackend, session: &SessionId) -> String {
    prompts(backend, session).pop().expect("no prompt was sent")
}

/// The sessions the backend was asked to close, in order.
pub(crate) fn closed(backend: &RecordingBackend) -> Vec<SessionId> {
    backend
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::CloseSession { session } => Some(session),
            _ => None,
        })
        .collect()
}

/// The tree node of `session`, searched through every project and every level.
pub(crate) fn tree_node(app: &App, session: &SessionId) -> SessionNode {
    fn find(nodes: &[SessionNode], session: &SessionId) -> Option<SessionNode> {
        nodes.iter().find_map(|node| {
            (node.id == *session)
                .then(|| node.clone())
                .or_else(|| find(&node.children, session))
        })
    }
    app.tree()
        .projects
        .iter()
        .find_map(|project| find(&project.sessions, session))
        .unwrap()
}

/// The choice of a child in the repository `name` with `prompt` and `title`, on the
/// default branch, on the `claude` backend with its agent's default model and effort.
pub(crate) fn choice(name: &str, prompt: &str, title: &str, auto_allow: bool) -> ChildChoice {
    ChildChoice {
        repository: RepositoryId::try_from(name).unwrap(),
        prompt: prompt.into(),
        title: title.into(),
        auto_allow,
        review: crate::ReviewMode::None,
        branch: BranchChoice::default(),
        backend: backend_id("claude"),
        model: None,
        effort: None,
        suggested: crate::Suggested::default(),
        picked: crate::Picked::default(),
    }
}

/// `choices` with the backend, model, effort and review the card of `session` starts each
/// with, as for a child in its repository that suggests nothing.
pub(crate) fn from_card(
    app: &App,
    session: &SessionId,
    choices: Vec<ChildChoice>,
) -> Vec<ChildChoice> {
    choices
        .into_iter()
        .map(|choice| {
            let start = app
                .proposal_start(
                    session,
                    &ProposedChild {
                        repository: choice.repository.clone(),
                        ..proposed("api", "", "")
                    },
                )
                .unwrap();
            ChildChoice {
                backend: start.backend,
                model: start.model,
                effort: start.effort,
                review: start.review,
                ..choice
            }
        })
        .collect()
}

/// The update that reports the agent refused to set `option` to `value`.
pub(crate) fn rejected(option: &str, value: &str) -> AgentUpdate {
    AgentUpdate::ConfigRejected {
        option: ConfigId::new(option),
        value: ConfigValueId::new(value),
        error: "refused".into(),
    }
}

pub(crate) fn repository(name: &str) -> RepositoryId {
    RepositoryId::try_from(name).unwrap()
}

/// An attached child of `parent` working in `repository`, titled `title`.
pub(crate) fn attached_child(
    fixture: &mut Fixture,
    project: &ProjectId,
    parent: &SessionId,
    name: &str,
    title: &str,
) -> SessionId {
    let child = attached_session(fixture, project, Scope::Repository(repository(name)));
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
            spawned.title = title.into();
        })
        .unwrap();
    child
}

/// An open two-repository project with an attached, idle orchestrator and an attached
/// child of it in `api` titled "API endpoint".
pub(crate) struct Family {
    pub(crate) dir: TempDir,
    pub(crate) fixture: Fixture,
    pub(crate) project: ProjectId,
    pub(crate) parent: SessionId,
    pub(crate) child: SessionId,
}

pub(crate) fn family() -> Family {
    family_on(MemoryStore::new())
}

/// [`family`] over `store`, which the project is opened on.
pub(crate) fn family_on(store: MemoryStore) -> Family {
    family_in(fixture_with(store))
}

/// [`family`] with the `global` settings.
pub(crate) fn family_global(global: GlobalSettings) -> Family {
    let (backends, default) = single_claude();
    family_in(fixture_global(
        MemoryStore::new(),
        backends,
        default,
        global,
    ))
}

/// A project of `api` and `web` opened on `fixture`, with its orchestrator and a child.
fn family_in(mut fixture: Fixture) -> Family {
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(&at(dir.path()));
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    assert!(fixture.app.session(&parent).unwrap().role.is_orchestrator());
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    Family {
        dir,
        fixture,
        project,
        parent,
        child,
    }
}

/// Starts a turn of `child` as its orchestrator would.
pub(crate) fn orchestrate(fixture: &mut Fixture, child: &SessionId) {
    fixture
        .app
        .deliver(
            child,
            Generated::FromOrchestrator("Add the endpoint".into()),
        )
        .unwrap();
}

/// A child of `parent` in `api` titled "API endpoint" whose backend session is still
/// being created, with the id of the create request.
pub(crate) fn unattached_child(
    fixture: &mut Fixture,
    project: &ProjectId,
    parent: &SessionId,
) -> (SessionId, RequestId) {
    let child = fixture
        .app
        .new_session(project.clone(), Scope::Repository(repository("api")))
        .unwrap();
    let calls = fixture.backend.calls();
    let (request, _, _) = calls.last().unwrap().as_new_session().unwrap();
    fixture
        .app
        .change_session(child.clone(), |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
            spawned.title = "API endpoint".into();
        })
        .unwrap();
    (child, request)
}

/// Lets `child` finish a turn its orchestrator started with the answer `answer`.
pub(crate) fn finish(fixture: &mut Fixture, child: &SessionId, answer: &str) {
    orchestrate(fixture, child);
    send(fixture, child, AgentUpdate::AgentText(answer.into()));
    send(fixture, child, AgentUpdate::TurnEnded(StopReason::EndTurn));
}

pub(crate) fn deferred(app: &App, session: &SessionId) -> usize {
    app.turns.deferred(session).count()
}

pub(crate) fn status(app: &App, session: &SessionId) -> Status {
    app.session(session).unwrap().status
}

pub(crate) fn result_text(
    child: &SessionId,
    origin: TurnOrigin,
    outcome: &ChildOutcome,
    text: &str,
) -> String {
    child_result_prompt(
        child,
        &repository("api"),
        "API endpoint",
        origin,
        outcome,
        &ChildState::default(),
        None,
        text,
    )
}

pub(crate) fn proposed(name: &str, prompt: &str, title: &str) -> ProposedChild {
    ProposedChild {
        suggested: crate::Suggested::default(),
        repository: repository(name),
        prompt: prompt.into(),
        title: title.into(),
        title_source: TitleSource::Given,
        base: None,
    }
}

/// Lets `session` call `tool` and returns the single answer its reply was given.
pub(crate) fn call_tool(
    fixture: &mut Fixture,
    session: &SessionId,
    tool: OrchestratorTool,
) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: tool.into(),
            reply: reply.clone(),
        })
        .unwrap();
    if reply.answers().is_empty() {
        // The call waits for a transcript to load.
        settle_store(fixture);
    }
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

pub(crate) fn call_propose(
    fixture: &mut Fixture,
    session: &SessionId,
    children: Vec<ProposedChild>,
) -> Result<String, String> {
    call_tool(
        fixture,
        session,
        OrchestratorTool::ProposeChildren(children),
    )
}

pub(crate) fn call_send_to_child(
    fixture: &mut Fixture,
    session: &SessionId,
    child: &SessionId,
    prompt: &str,
) -> Result<String, String> {
    call_tool(
        fixture,
        session,
        OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: prompt.into(),
            decision: None,
        },
    )
}

impl App {
    /// The holds the split cards keep on their repositories while their approvals wait for
    /// the answers about the worktree folders.
    pub(in crate::app) fn split_holds(&self) -> Vec<crate::ids::GitRequestId> {
        self.splits.holds()
    }

    /// The hold the draft keeps on its repository while its Create waits for the answer
    /// about the worktree folder.
    pub(in crate::app) fn draft_hold(&self) -> Option<crate::ids::GitRequestId> {
        self.draft.hold()
    }

    /// Whether a model change of `session` waits for the agent's answer.
    pub(crate) fn effort_pending(&self, session: &SessionId) -> bool {
        self.agents.effort_pending(session)
    }

    /// Whether anything `App` keeps per session still mentions `session`: the session list, its
    /// entry in `Agents` and its entry in `Turns` (each true from the first change recorded for it,
    /// even when every value is back to empty), its transcript, its context and the read of it on
    /// its way, its undecided proposals and settings proposals, the requests, permissions and
    /// splits made for it, whether `EnvCards` still keeps its Env tab's Git card (asked through
    /// `EnvCards::reads_for`, true while the card exists, checking or read), whether `Workspaces`
    /// still keeps a delete sheet of it (asked through `Workspaces::reads_for`, true while the
    /// sheet exists, loading or read), the draft whose warm session it is, its unsent prompt, and
    /// the shown session. What a forgotten split leaves behind no longer names its session, so
    /// it counts for every session: worktree folders still shown for a proposal no split is
    /// left for, and a hold that keeps repositories busy for no waiting Create or approval.
    /// Whether it is known as deleted is left out on purpose: a forgotten session stays known
    /// as deleted, so its late events, loads and reads are refused.
    pub(crate) fn holds_anything_for(&self, session: &SessionId) -> bool {
        let owned_holds: Vec<crate::ids::GitRequestId> = self
            .split_holds()
            .into_iter()
            .chain(self.draft_hold())
            .collect();
        self.sessions.get(session).is_some()
            || self.agents.holds(session)
            || self.turns.holds(session)
            || self.transcripts.opened(session)
            || self.contexts.holds(session)
            || self.undecided.holds(session)
            || self.requests.any_for(session)
            || self.permissions.holds(session)
            || self.splits.any_of(session)
            || self.env_cards.reads_for(session)
            || self.workspaces.reads_for(session)
            || self.is_draft(session)
            || self.prompt_drafts.holds(session)
            || self.settings_cards.holds(session)
            || self.sessions.current() == Some(session)
            || self
                .folders
                .proposals()
                .any(|proposal| !self.splits.has(proposal))
            || self
                .git_queue
                .holds()
                .any(|hold| !owned_holds.contains(&hold))
    }

    /// The loaded transcript of `session`.
    pub(crate) fn loaded(&self, session: &SessionId) -> &Transcript {
        self.transcript(session).unwrap()
    }

    /// Drops the loaded transcript of `session`, as if it had never been opened.
    pub(crate) fn unload(&mut self, session: &SessionId) {
        self.transcripts.unload(session);
    }

    /// Whether no session has an undecided proposal.
    pub(crate) fn no_proposals(&self) -> bool {
        self.undecided.is_empty()
    }

    /// Whether no prompt is deferred for any session.
    pub(crate) fn nothing_deferred(&self) -> bool {
        self.turns.nothing_deferred()
    }

    /// Whether no prompt waits for any session to be attached.
    pub(crate) fn nothing_queued(&self) -> bool {
        self.agents.nothing_queued()
    }

    /// Whether no session has config options.
    pub(crate) fn no_config(&self) -> bool {
        self.agents.no_options()
    }

    /// Whether the session has a proposal the user has not decided yet; it mirrors
    /// `Waits::proposal`.
    pub(crate) fn awaits_decision(&self, session: &SessionId) -> bool {
        self.undecided.any_of(session)
    }
}

/// The id of the session's only undecided proposal.
pub(crate) fn proposal_id(app: &App, session: &SessionId) -> ProposalId {
    let ids = app.undecided.proposals_of(session);
    assert_eq!(ids.len(), 1);
    ids[0].clone()
}

/// Lets `session` report `event` about its workflow and returns the answer.
pub(crate) fn call_report(
    fixture: &mut Fixture,
    session: &SessionId,
    event: impl Into<crate::workflow::ModuleEvent>,
) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PartiturTool::Workflow(event.into()),
            reply: reply.clone(),
        })
        .unwrap();
    if reply.answers().is_empty() {
        // The call waits for a transcript to load.
        settle_store(fixture);
    }
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

/// The BMAD build plan of story `1.2` at `plans/1.2.md`, waiting for the user's approval.
pub(crate) fn build_plan_gate() -> bmad_v6_12::Event {
    bmad_v6_12::Event::RequestBuildPlanApproval {
        story: "1.2".into(),
        path: "plans/1.2.md".into(),
    }
}

/// Lets `child` run a turn its orchestrator started in which it asks for approval of its
/// build plan and answers `answer`.
pub(crate) fn turn_at_build_plan(fixture: &mut Fixture, child: &SessionId, answer: &str) {
    orchestrate(fixture, child);
    assert_eq!(
        call_report(fixture, child, build_plan_gate()).map(|_| ()),
        Ok(())
    );
    send(fixture, child, AgentUpdate::AgentText(answer.into()));
    send(fixture, child, AgentUpdate::TurnEnded(StopReason::EndTurn));
}

/// A request to read `main.rs`, which an orchestrator asks the user about.
pub(crate) fn read_request() -> AgentUpdate {
    AgentUpdate::PermissionRequested {
        id: PermissionId(1),
        tool_call_id: ToolCallId::new("t-1"),
        title: "Read main.rs".into(),
        kind: ToolKind::Read,
        options: vec![PermissionOption {
            id: PermissionOptionId::new("allow"),
            name: "Allow".into(),
            kind: PermissionKind::AllowOnce,
        }],
        name: None,
        locations: Vec::new(),
        partitur_tool: false,
        command: None,
    }
}

/// Lets the orchestrator `parent` propose `children` and returns the proposal's id.
pub(crate) fn propose_now(
    fixture: &mut Fixture,
    parent: &SessionId,
    children: Vec<ProposedChild>,
) -> ProposalId {
    call_propose(fixture, parent, children).unwrap();
    proposal_id(&fixture.app, parent)
}

/// The two children the tests propose by default.
pub(crate) fn two_children() -> Vec<ProposedChild> {
    vec![
        proposed("api", "Add the endpoint", "API endpoint"),
        proposed("web", "Add the page", "Web page"),
    ]
}

/// The decision recorded on the proposal `id` in the session's transcript.
pub(crate) fn decision(app: &App, session: &SessionId, id: &ProposalId) -> Option<Decision> {
    app.loaded(session)
        .entries()
        .iter()
        .find_map(|entry| match entry {
            Entry::Proposal {
                id: existing,
                decision,
                ..
            } if existing == id => Some(decision.clone()),
            _ => None,
        })
        .flatten()
}

/// Lets the orchestrator `parent` start a turn, propose `children` and end the turn, so it
/// waits for the decision; returns the proposal's id.
pub(crate) fn waiting_on_the_card(
    fixture: &mut Fixture,
    parent: &SessionId,
    children: Vec<ProposedChild>,
) -> ProposalId {
    fixture.app.select_session(parent.clone()).unwrap();
    fixture.app.submit_prompt("Plan it").unwrap();
    let id = propose_now(fixture, parent, children);
    send(fixture, parent, AgentUpdate::TurnEnded(StopReason::EndTurn));
    assert_eq!(status(&fixture.app, parent), Status::WaitingForYou);
    id
}

/// The text of an [`AppError::InvalidChildren`] without its prefix.
pub(crate) fn refusal(result: Result<Approval, AppError>) -> String {
    match result {
        Err(AppError::InvalidChildren(text)) => text,
        other => panic!("{other:?}"),
    }
}

/// Lets `session` call the session tool `tool` and returns the single answer its reply was
/// given.
pub(crate) fn call_session_tool(
    fixture: &mut Fixture,
    session: &SessionId,
    tool: SessionTool,
) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: tool.into(),
            reply: reply.clone(),
        })
        .unwrap();
    if reply.answers().is_empty() {
        // The call waits for a transcript to load.
        settle_store(fixture);
    }
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

pub(crate) fn call_propose_title(
    fixture: &mut Fixture,
    session: &SessionId,
    title: &str,
) -> Result<String, String> {
    call_session_tool(
        fixture,
        session,
        SessionTool::ProposeTitle {
            title: title.into(),
        },
    )
}

pub(crate) fn api_proposal(child: &SessionId, proposed: &str, by_user: bool) -> TitleProposal {
    TitleProposal {
        child: child.clone(),
        repository: repository("api"),
        title: "API endpoint".into(),
        proposed: proposed.into(),
        by_user,
    }
}

pub(crate) fn proposal_text(child: &SessionId, proposed: &str, by_user: bool) -> String {
    title_proposal_prompt(&api_proposal(child, proposed, by_user))
}

/// The superpowers report `event`, as a workflow report.
pub(crate) fn superpowers(event: crate::SuperpowersV7Event) -> crate::workflow::ModuleEvent {
    event.into()
}

/// Lets `child` report that it executes its plan inline and works on task 4.
pub(crate) fn at_task_four(fixture: &mut Fixture, child: &SessionId) {
    for event in [
        crate::SuperpowersV7Event::StartExecution {
            mode: crate::ExecutionMode::Inline,
        },
        crate::SuperpowersV7Event::StartTask { n: 4, note: None },
    ] {
        assert_eq!(
            call_report(fixture, child, superpowers(event)),
            Ok(RECORDED.to_owned())
        );
    }
}

/// Lets `child` stop at its checkpoint after task 4.
pub(crate) fn reach_checkpoint(fixture: &mut Fixture, child: &SessionId) {
    call_report(
        fixture,
        child,
        superpowers(crate::SuperpowersV7Event::ReachCheckpoint { after_task: 4 }),
    )
    .unwrap();
}

/// Lets `child` ask the user "Merge or PR?", with the options Merge and PR.
pub(crate) fn ask_merge_or_pr(fixture: &mut Fixture, child: &SessionId) {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: child.clone(),
            tool: PartiturTool::AskUser(merge_or_pr()),
            reply: reply.clone(),
        })
        .unwrap();
    assert_eq!(reply.answers().len(), 1);
}

pub(crate) fn merge_or_pr() -> crate::question::Question {
    crate::question::Question {
        text: "Merge or PR?".into(),
        options: ["Merge", "PR"]
            .into_iter()
            .map(|label| crate::question::QuestionOption {
                label: label.into(),
                description: None,
            })
            .collect(),
    }
}

/// Lets `child` end its turn with the answer `answer`.
pub(crate) fn end_with(fixture: &mut Fixture, child: &SessionId, answer: &str) {
    send(fixture, child, AgentUpdate::AgentText(answer.into()));
    send(fixture, child, AgentUpdate::TurnEnded(StopReason::EndTurn));
}

/// The step the tree shows for a superpowers child at its checkpoint after task 4.
pub(crate) const CHECKPOINT: &str = "execute · checkpoint";

pub(crate) const GATE_FOOTER: &str = "Decide with send_to_child(session_id, decision: \"approve\" or \"changes\", prompt). Ask the user with ask_user first when the user should make this decision.";

/// Lets the orchestrator `parent` call `send_to_child` for `child` with `prompt` and
/// `decision`, and returns the answer.
pub(crate) fn call_decide(
    fixture: &mut Fixture,
    parent: &SessionId,
    child: &SessionId,
    prompt: &str,
    decision: Option<crate::GateDecision>,
) -> Result<String, String> {
    call_tool(
        fixture,
        parent,
        OrchestratorTool::SendToChild {
            child: child.clone(),
            prompt: prompt.into(),
            decision,
        },
    )
}

/// Lets `child` run a turn its orchestrator started that ends at its checkpoint after task 4.
pub(crate) fn ended_at_checkpoint(fixture: &mut Fixture, child: &SessionId) {
    orchestrate(fixture, child);
    at_task_four(fixture, child);
    reach_checkpoint(fixture, child);
    end_with(fixture, child, "Task 4 is done.");
}

/// Lets `child` run a turn its orchestrator started that ends with "Merge or PR?" open.
pub(crate) fn ended_with_question(fixture: &mut Fixture, child: &SessionId) {
    orchestrate(fixture, child);
    ask_merge_or_pr(fixture, child);
    end_with(fixture, child, "Tests pass.");
}

/// The children whose `child waits` prompts the orchestrator `parent` has queued, in order.
pub(crate) fn queued_waits<'a>(app: &'a App, parent: &SessionId) -> Vec<&'a SessionId> {
    app.turns
        .deferred(parent)
        .filter_map(|generated| match generated {
            Generated::ChildResult { child, state, .. } if state.waits.is_some() => Some(child),
            _ => None,
        })
        .collect()
}

/// What a prompt of Partitur's own with the text `text`, such as a wake, is sent as: `text`
/// between the tags of a `<partitur-event>` block.
pub(crate) fn event(text: &str) -> String {
    format!("<partitur-event>\n{text}\n</partitur-event>")
}

/// The event that reports a child's turn: `lines`, the child's `message` between its tags, and
/// `footer` on a line of its own when the child waits.
pub(crate) fn child_event(lines: &str, message: &str, footer: Option<&str>) -> String {
    let footer = footer.map_or_else(String::new, |footer| format!("\n{footer}"));
    event(&format!(
        "{lines}\n<child-message>\n{message}\n</child-message>{footer}"
    ))
}

/// The `child waits` prompt of the API child at its checkpoint after task 4.
pub(crate) fn checkpoint_wait(child: &SessionId) -> String {
    child_event(
        &format!(
            "child waits · api · API endpoint\nsession {child}\n{CHECKPOINT} · waits at its checkpoint"
        ),
        "Task 4 is done.",
        Some(GATE_FOOTER),
    )
}

/// Selects `session` and lets its transcript load, as the UI does once the store reports;
/// checks the store reported no error.
pub(crate) fn select(app: &mut App, store: &MemoryStore, session: SessionId) {
    app.select_session(session).unwrap();
    let errors = crate::testing::apply_store(app, store);
    assert!(errors.is_empty(), "{errors:?}");
}

/// Feeds the app what the store reported and checks it reported no error.
pub(crate) fn settle_store(fixture: &mut Fixture) {
    let errors = crate::testing::apply_store(&mut fixture.app, &fixture.store);
    assert!(errors.is_empty(), "{errors:?}");
}

/// What the files port answers to `queries` from the disk now, through an on-disk
/// [`MemoryFiles`].
fn disk_answers(
    queries: Vec<crate::files::FilesQuery>,
) -> Vec<Result<crate::files::FilesAnswer, crate::files::FilesError>> {
    use crate::files::Files as _;
    let files = MemoryFiles::on_disk();
    files.query(crate::files::FilesRequestId(0), queries);
    let crate::files::FilesEvent::Answered { answers, .. } = files.answer().pop().unwrap();
    answers
}

/// The context of `session` of `project` as reading it from the disk now finds it.
pub(crate) fn disk_context(project: &Project, session: &Session) -> crate::context::SessionContext {
    let reads = crate::context::context_reads(project, session);
    let answers = disk_answers(crate::context::context_queries(&reads));
    crate::context::context_from(reads, answers)
}

/// The instruction chain of a session of `project` in `repository`, or in the project for
/// `None`, as reading the disk now finds it.
pub(crate) fn disk_chain(
    project: &Project,
    repository: Option<&crate::project::Repository>,
) -> crate::instructions::InstructionChain {
    let mut session = stored_session(project, "chain", 0);
    session.role = crate::session::Role::Plain;
    session.scope = repository.map_or(Scope::Project, |repository| {
        Scope::Repository(repository.id.clone())
    });
    disk_context(project, &session).chain
}

/// The project block of an orchestrator of `project` working in `cwd`, from the disk as it is
/// now.
pub(crate) fn disk_project_block(project: &Project, cwd: &MachinePath) -> String {
    let mut session = stored_session(project, "orchestrator", 0);
    session.role = crate::session::Role::Orchestrator;
    session.scope = Scope::Project;
    session.cwd = cwd.clone();
    crate::orchestrator::project_block(project, &disk_context(project, &session))
}

/// Lets the files fake answer every read the app asked for, as the UI does once the port
/// reports; checks the answers raised no error.
pub(crate) fn answer_files(fixture: &mut Fixture) {
    let errors = crate::testing::apply_files(&mut fixture.app, &fixture.files);
    assert!(errors.is_empty(), "{errors:?}");
}

/// A plain, attached session of `family` reviewed as `mode` whose round starts at `base`.
pub(crate) fn reviewed(
    family: &mut Family,
    mode: crate::review::ReviewMode,
    base: Option<&str>,
) -> SessionId {
    let session = attached_session(
        &mut family.fixture,
        &family.project,
        Scope::Repository(repository("api")),
    );
    family
        .fixture
        .app
        .change_session(session.clone(), |reviewed| {
            reviewed.review = mode;
            reviewed.review_state =
                base.map(|sha| crate::review::ReviewState::started(sha.to_owned()));
        })
        .unwrap();
    session
}

/// The folder `session` of the app of `fixture` works in.
pub(crate) fn folder(fixture: &Fixture, session: &SessionId) -> MachinePath {
    fixture.app.session(session).unwrap().cwd.clone()
}

/// Calls `request_review` for `session` with `summary`, and returns the reply the call is
/// answered through.
pub(crate) fn request(
    fixture: &mut Fixture,
    session: &SessionId,
    summary: &str,
) -> std::sync::Arc<RecordingReply> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(crate::tool_call::ToolCall {
            session: session.clone(),
            tool: PartiturTool::RequestReview {
                summary: summary.into(),
            },
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

/// Lets git know `head`, no changes and `base` as the merge base with `start`.
pub(crate) fn git_knows(family: &Family, session: &SessionId, head: &str, start: &str, base: &str) {
    let folder = folder(&family.fixture, session);
    family.fixture.git.set_head(&folder, head);
    family
        .fixture
        .git
        .set_merge_base(&folder, start, "HEAD", base);
}

/// What a [`logging_app_on`] app sent its store queue, in order: for each command its
/// [`name`](crate::StoreCommand::name), and for an append the kind of its record after it.
#[derive(Clone, Default)]
pub(crate) struct QueueLog(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl QueueLog {
    /// The commands sent since the last call, oldest first.
    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// A store queue that logs every command and hands it on to the store.
struct LoggingQueue {
    store: MemoryStore,
    log: QueueLog,
}

impl crate::StoreQueue for LoggingQueue {
    fn send(&self, command: crate::StoreCommand) {
        let label = match &command {
            crate::StoreCommand::Append { record, .. } => {
                let text = format!("{record:?}");
                let kind = text
                    .split(|c: char| !c.is_alphanumeric())
                    .next()
                    .unwrap_or_default();
                format!("append {kind}")
            }
            other => other.name().to_owned(),
        };
        self.log.0.lock().unwrap().push(label);
        crate::StoreQueue::send(&self.store, command);
    }
}

/// A [`family`] whose app's store queue logs the commands it is sent, with the log; the log
/// holds what the family's setup sent, so a test takes it before it acts.
pub(crate) fn logging_family() -> (Family, QueueLog) {
    let (backends, default) = single_claude();
    logging_family_with(backends, default)
}

/// [`logging_family`] over `backends`, `default` among them.
pub(crate) fn logging_family_with(
    backends: Vec<BackendInfo>,
    default: BackendId,
) -> (Family, QueueLog) {
    let store = MemoryStore::new();
    let backend = RecordingBackend::new();
    let git = MemoryGit::new();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let clock = FixedClock::default();
    let log = QueueLog::default();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(LoggingQueue {
            store: store.clone(),
            log: log.clone(),
        }),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(clock.clone()),
    )
    .unwrap();
    let mut fixture = Fixture {
        app,
        backend,
        _drained: Drained(store.clone()),
        store,
        git,
        files,
        clock,
    };
    let dir = project_dir(&["api", "web"]);
    let project = fixture.open(&at(dir.path()));
    let parent = attached_session(&mut fixture, &project, Scope::Project);
    assert!(fixture.app.session(&parent).unwrap().role.is_orchestrator());
    let child = attached_child(&mut fixture, &project, &parent, "api", "API endpoint");
    let family = Family {
        dir,
        fixture,
        project,
        parent,
        child,
    };
    (family, log)
}

/// An app like [`app_on`] whose store queue logs the commands it is sent; the log starts
/// empty once the app is loaded.
pub(crate) fn logging_app_on(
    store: &MemoryStore,
    backend: &RecordingBackend,
) -> (Guarded, QueueLog) {
    logging_app_at(store, backend, crate::testing::FixedClock::default())
}

/// [`logging_app_on`] whose app reads the time from `clock`.
pub(crate) fn logging_app_at(
    store: &MemoryStore,
    backend: &RecordingBackend,
    clock: crate::testing::FixedClock,
) -> (Guarded, QueueLog) {
    let (backends, default) = single_claude();
    let log = QueueLog::default();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(LoggingQueue {
            store: store.clone(),
            log: log.clone(),
        }),
        Box::new(MemoryGit::new()),
        Box::new(MemoryFiles::on_disk().with_settings_from(store.clone())),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(clock),
    )
    .unwrap();
    log.take();
    (guarded(app, store), log)
}
