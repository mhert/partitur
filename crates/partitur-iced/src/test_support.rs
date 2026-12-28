//! What the view tests share: two configured backends, a session whose backend is no
//! longer configured, an orchestrator with a child it started (also one whose review waits
//! for the user), a plain running session, a count of the texts on screen, and the answers
//! of an in-memory git, the backend's events and the sessions' tool calls fed through the
//! application, the outcome of reading a session's document, an orchestrator with many
//! children, a session on a host, the settings dialog on its Hosts page, and a restart on the same
//! store.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::Path;

use futures::channel::mpsc;
use iced::Task;
use iced_test::Simulator;
use iced_test::selector::Candidate;
use partitur_core::testing::{
    Call, ConfigCall, MemoryFiles, MemoryGit, MemorySearch, MemoryStore, RecordingBackend,
    RecordingHostLinks, RecordingReply, ScriptedConfigFile, at, at_host, connect_host, host,
    repo_info, single_claude,
};
use partitur_core::{
    AgentUpdate, App, AppliedConfig, Approval, BackendEvent, BackendId, BackendInfo,
    BackendSessionId, BranchChoice, ChildChoice, ConfigEdit, ConfigEvent, ConfigProblem,
    ConfigRequestId, ConfigSnapshot, ConfigValues, FileOpener, Fingerprint, Folder, GlobalSettings,
    HostConfig, HostEntry, HostEvent, HostFacts, HostId, Machine, MachinePath, ModuleEvent,
    PartiturTool, ProblemAt, ProposalId, ProposedChild, RepositoryId, ReviewMode, Scope, SessionId,
    StopReason, SuperpowersV7Event, ToolCall, TranscriptRecord, WriteRefusal,
};
use partitur_widget_host::WidgetHostEvent;
use partitur_widget_host::testing::RecordingWidgetHost;
use tempfile::TempDir;

use crate::app::{Message, State, Tab, boot, update};
use crate::settings_sheet::{Page, Section, SettingsMessage};
use crate::spec_view::state::{self as flow, FlowMessage, ReadFailure};

/// A fresh temporary folder under the canonical temp path: the app stores canonical project
/// paths, and macOS reaches `/var/folders` through the `/private` symlink.
pub(crate) fn temp_dir() -> TempDir {
    TempDir::new_in(partitur_process::canonical(std::env::temp_dir()).unwrap()).unwrap()
}

/// A backend id that follows the naming rule.
pub(crate) fn backend_id(id: &str) -> BackendId {
    BackendId::try_from(id).unwrap()
}

/// The configured backend `id`, started by the command `command`.
pub(crate) fn backend(id: &str, command: &str) -> BackendInfo {
    BackendInfo {
        id: backend_id(id),
        name: id.to_owned(),
        command: command.to_owned(),
    }
}

/// `claude-main` (the default) and `claude-work`, each with its own command.
pub(crate) fn two_backends() -> (Vec<BackendInfo>, BackendId) {
    (
        vec![
            backend("claude-main", "claude-main-acp"),
            backend("claude-work", "claude-work-acp"),
        ],
        backend_id("claude-main"),
    )
}

/// A state whose current session was saved on the backend `gone`, which the configuration
/// (`claude-main` and `claude-work`) no longer names.
pub(crate) fn state_on_removed_backend(dir: &TempDir) -> State {
    let store = MemoryStore::new();
    let (backends, default) = two_backends();
    let before = vec![backends[0].clone(), backend("gone", "gone-acp")];
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let mut app = App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        before,
        default.clone(),
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    let project = partitur_core::testing::open_project(&mut app, &files, dir.path()).unwrap();
    let session = app.new_session(project, Scope::Project).unwrap();
    app.switch_backend(session.clone(), backend_id("gone"))
        .unwrap();
    drop(app);

    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let mut app = App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(store),
        Box::new(MemoryGit::new()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    app.select_session(session).unwrap();
    booted(app)
}

/// A state whose current session in the project at `dir` was in a turn when Partitur closed,
/// loaded again on the same store, so the session is interrupted.
pub(crate) fn state_after_interrupted_turn(dir: &TempDir) -> State {
    let store = MemoryStore::new();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let load = |store: &MemoryStore| {
        let (backends, default) = single_claude();
        App::load(
            Box::new(RecordingBackend::new()),
            Box::new(store.clone()),
            Box::new(store.clone()),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap()
    };
    let mut app = load(&store);
    let project = partitur_core::testing::open_project(&mut app, &files, dir.path()).unwrap();
    let session = app.new_session(project, Scope::Project).unwrap();
    app.submit_prompt("Build it").unwrap();
    drop(app);

    let mut app = load(&store);
    app.select_session(session).unwrap();
    let mut state = booted(app);
    settle_store(&mut state, &store);
    state
}

/// Checks, when the fixture holding it ends, that every write its store failed was drained by
/// the test that caused it.
pub(crate) struct Drained(pub(crate) MemoryStore);

impl Drop for Drained {
    fn drop(&mut self) {
        self.0.assert_drained();
    }
}

/// A state whose project has an orchestrator that started one child in the repository `api`.
pub(crate) struct Orchestrated {
    /// The application state; the orchestrator is the current session.
    pub(crate) state: State,
    /// The orchestrator, whose turn is still running.
    pub(crate) orchestrator: SessionId,
    /// The child the orchestrator started; its turn is running.
    pub(crate) child: SessionId,
    /// Every child the orchestrator started, in start order; the first is [`child`](Self::child).
    pub(crate) children: Vec<SessionId>,
    /// The backend, which records the commands both sessions send.
    pub(crate) backend: RecordingBackend,
    /// The store the application saves to, for loading it again.
    pub(crate) store: MemoryStore,
    /// The files fake the application opens project folders through.
    pub(crate) files: MemoryFiles,
    /// The git fake the application asks.
    pub(crate) git: MemoryGit,
    /// The search fake the search panel asks, which answers nothing by itself.
    pub(crate) search: MemorySearch,
    /// The child's folder, the repository `api`.
    pub(crate) child_folder: std::path::PathBuf,
    /// The project folder, which must outlive the state.
    _dir: TempDir,
    _drained: Drained,
}

/// How many texts on screen read `label`.
pub(crate) fn shown(ui: &mut Simulator<'_, Message>, label: &str) -> usize {
    let mut count = 0;
    let _ = ui.find(|candidate: Candidate<'_>| {
        if let Candidate::Text { content, .. } = candidate
            && content == label
        {
            count += 1;
        }
        None::<()>
    });
    count
}

/// Lets `git` answer every request it has queued, and every request those answers queue in
/// turn, feeding each event through `update` as [`Message::Git`]. Returns the tasks the
/// updates asked for, which the simulator cannot run.
pub(crate) fn settle_git(state: &mut State, git: &MemoryGit) -> Task<Message> {
    let mut tasks = Vec::new();
    loop {
        let events = git.answer();
        if events.is_empty() {
            return Task::batch(tasks);
        }
        for event in events {
            tasks.push(update(state, Message::Git(event)));
        }
    }
}

/// Lets `files` answer every request it has queued, and every request those answers queue in
/// turn, feeding each event through `update` as [`Message::Files`], as the bridge does.
pub(crate) fn settle_files(state: &mut State, files: &MemoryFiles) {
    loop {
        let events = files.answer();
        if events.is_empty() {
            return;
        }
        for event in events {
            let _task = update(state, Message::Files(event));
        }
    }
}

/// Lets `files` answer the requests it has queued, once, and returns every message the work
/// started by the answers ends with: a document parsed in the background, or an opener that
/// could not start.
pub(crate) fn answer_files(state: &mut State, files: &MemoryFiles) -> Vec<Message> {
    use futures::StreamExt;
    use iced_test::runtime;

    let mut messages = Vec::new();
    for event in files.answer() {
        let task = update(state, Message::Files(event));
        let Some(mut actions) = runtime::task::into_stream(task) else {
            continue;
        };
        while let Some(action) = futures::executor::block_on(actions.next()) {
            if let runtime::Action::Output(message) = action {
                messages.push(message);
            }
        }
    }
    messages
}

/// Lets `git` and `files` answer every request they have queued, and every request those
/// answers queue in turn on either port, until neither has anything left: for work such as a
/// worktree Create, which asks the files port whether the folder exists and git to make it.
/// Returns the tasks git's updates asked for, which the simulator cannot run.
pub(crate) fn settle_ports(
    state: &mut State,
    git: &MemoryGit,
    files: &MemoryFiles,
) -> Task<Message> {
    let mut tasks = Vec::new();
    loop {
        let git_events = git.answer();
        let git_idle = git_events.is_empty();
        for event in git_events {
            tasks.push(update(state, Message::Git(event)));
        }
        let files_events = files.answer();
        if git_idle && files_events.is_empty() {
            return Task::batch(tasks);
        }
        for event in files_events {
            let _task = update(state, Message::Files(event));
        }
    }
}

/// Feeds every event `store` reported through `update` as [`Message::Store`], as the bridge
/// does once the writer reports them, and then the events of what that queued, until the
/// store reports nothing more.
pub(crate) fn settle_store(state: &mut State, store: &MemoryStore) {
    loop {
        let events = store.take_events();
        if events.is_empty() {
            return;
        }
        for event in events {
            let _task = update(state, Message::Store(event));
        }
    }
}

/// Feeds `event` through `update`, dropping the task: the simulator cannot run it.
pub(crate) fn deliver(state: &mut State, event: BackendEvent) {
    let _task = update(state, Message::Backend(event));
}

/// Feeds `record` for `session` through the application: what an agent reports as its
/// backend would report it, and what only Partitur records straight into the session's
/// history, as Partitur itself would record it.
pub(crate) fn feed(state: &mut State, session: &SessionId, record: TranscriptRecord) {
    match AgentUpdate::try_from(record) {
        Ok(update) => deliver(
            state,
            BackendEvent::Update {
                session: session.clone(),
                update,
            },
        ),
        // What `update` does after a backend event, but for the tasks the simulator cannot
        // run.
        Err(record) => {
            state.app.record(session, &record).unwrap();
            crate::session_view::sync_markdown(state);
            flow::sync(state);
            let _task = crate::app::follow_up(state);
        }
    }
}

/// Feeds what the widget engine reports through `update`, returning the task it asks for.
pub(crate) fn deliver_widget(state: &mut State, event: WidgetHostEvent) -> Task<Message> {
    update(state, Message::Widget(event))
}

/// An orchestrator in a project with the repositories `api` and `web`, and the child in `api`
/// it started after the user approved its proposal. Both sessions are attached to their
/// backend sessions and running.
pub(crate) fn orchestrated() -> Orchestrated {
    orchestrated_after(None)
}

/// The commit the reviewed child of [`reviewed`] starts from.
pub(crate) const START: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";

/// The commit the review of [`reviewed`] ends at.
pub(crate) const HEAD: &str = "e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3";

/// As [`orchestrated`], with a child reviewed after each unit that started at [`START`],
/// committed up to [`HEAD`], asked for a review with the summary `Added the retry loop.` and
/// ended its turn; the child is the current session, on the Session tab.
pub(crate) fn reviewed() -> Orchestrated {
    let mut fixture = orchestrated_with(None, ReviewMode::EachUnit, single_claude());
    let child = fixture.child.clone();
    let folder = fixture.child_folder.clone();
    let _task = settle_git(&mut fixture.state, &fixture.git);
    fixture.git.set_head(&folder, HEAD);
    fixture.git.set_merge_base(&folder, START, "HEAD", START);
    deliver_tool(
        &mut fixture.state,
        child.clone(),
        PartiturTool::RequestReview {
            summary: "Added the retry loop.".into(),
        },
    );
    let _task = settle_git(&mut fixture.state, &fixture.git);
    end_turn(&mut fixture.state, &child);
    let _task = update(&mut fixture.state, Message::SelectSession(child));
    settle_store(&mut fixture.state, &fixture.store);
    assert_eq!(fixture.state.error, None);
    fixture
}

/// As [`orchestrated`], with the orchestrator's first turn started by the user's `prompt`
/// when there is one, so the proposal arrives during that turn.
pub(crate) fn orchestrated_after(prompt: Option<&str>) -> Orchestrated {
    orchestrated_with(prompt, ReviewMode::None, single_claude())
}

/// As [`orchestrated`], with `count` children in `api`: the first titled `API endpoint`, the
/// others `Child 2` to `Child {count}`, all attached and running.
pub(crate) fn orchestrated_with_children(count: usize) -> Orchestrated {
    orchestrated_with_count(None, ReviewMode::None, single_claude(), count)
}

/// As [`orchestrated`], with the backends of [`two_backends`] configured; both sessions run on
/// `claude-main`.
pub(crate) fn orchestrated_on_two_backends() -> Orchestrated {
    orchestrated_with(None, ReviewMode::None, two_backends())
}

/// As [`orchestrated_after`], with the child reviewed as `review` and `backends` configured,
/// the second naming the default; a reviewed child's start commit is [`START`], which git
/// answers once it is settled.
fn orchestrated_with(
    prompt: Option<&str>,
    review: ReviewMode,
    backends: (Vec<BackendInfo>, BackendId),
) -> Orchestrated {
    orchestrated_with_count(prompt, review, backends, 1)
}

/// As [`orchestrated_with`], with `count` children as [`orchestrated_with_children`] titles
/// them.
fn orchestrated_with_count(
    prompt: Option<&str>,
    review: ReviewMode,
    backends: (Vec<BackendInfo>, BackendId),
    count: usize,
) -> Orchestrated {
    orchestrated_with_settings(prompt, review, backends, count, GlobalSettings::default())
}

/// As [`orchestrated`], with `command_check_model` set to `claude/haiku`, so an orchestrator's
/// command its allowlist does not pass is held for a hidden checker session.
pub(crate) fn orchestrated_checking_commands() -> Orchestrated {
    let mut layer = partitur_core::SettingsLayer::default();
    layer
        .set(
            partitur_core::Level::Global,
            "command_check_model",
            "claude/haiku",
        )
        .unwrap();
    orchestrated_with_settings(
        None,
        ReviewMode::None,
        single_claude(),
        1,
        GlobalSettings {
            layer,
            ..GlobalSettings::default()
        },
    )
}

/// As [`orchestrated_with_count`], over the `settings` the application loads with.
fn orchestrated_with_settings(
    prompt: Option<&str>,
    review: ReviewMode,
    backends: (Vec<BackendInfo>, BackendId),
    count: usize,
    settings: GlobalSettings,
) -> Orchestrated {
    let dir = temp_dir();
    let root = dir.path().join("shop-app");
    for name in ["api", "web"] {
        std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
    }
    let backend = RecordingBackend::new();
    let store = MemoryStore::new();
    let (backends, default) = backends;
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let git = MemoryGit::new();
    let child_folder = partitur_process::canonical(root.join("api")).unwrap();
    git.set_head(&child_folder, START);
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        settings,
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    let mut state = booted(app);
    let search = MemorySearch::new();
    state.search = Box::new(search.clone());
    let project = partitur_core::testing::open_project(&mut state.app, &files, &root).unwrap();
    let orchestrator = state.app.new_session(project, Scope::Project).unwrap();
    attach(&mut state, &backend, &orchestrator, "b-orchestrator");
    if let Some(prompt) = prompt {
        state.app.submit_prompt(prompt).unwrap();
    }

    let api = RepositoryId::try_from("api").unwrap();
    let id = ProposalId::new();
    let titles: Vec<String> = (1..=count).map(child_title).collect();
    let proposed = TranscriptRecord::ChildrenProposed {
        id: id.clone(),
        children: titles
            .iter()
            .map(|title| ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: api.clone(),
                prompt: "Add the endpoint".into(),
                title: title.clone(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            })
            .collect(),
    };
    feed(&mut state, &orchestrator, proposed);
    let backend_id = state.app.default_backend().clone();
    let choices = titles
        .iter()
        .map(|title| child_choice(&api, title, review, &backend_id))
        .collect();
    let Approval::Started(children) = state
        .app
        .approve_proposal(orchestrator.clone(), id, choices)
        .unwrap()
    else {
        panic!("a checked-out child starts at once");
    };
    for (n, child) in children.iter().enumerate() {
        let name = if n == 0 {
            "b-child".to_owned()
        } else {
            format!("b-child-{}", n + 1)
        };
        attach(&mut state, &backend, child, &name);
    }
    let child = children.first().cloned().unwrap();
    settle_files(&mut state, &files);
    assert_eq!(state.error, None);
    Orchestrated {
        state,
        orchestrator,
        child,
        children,
        backend,
        _drained: Drained(store.clone()),
        store,
        files,
        git,
        search,
        child_folder,
        _dir: dir,
    }
}

/// Closes the fixture's Partitur and starts it again on the same store, with the orchestrator
/// selected: a session that ended its turn starts idle, one that was in a turn interrupted.
pub(crate) fn restart(fixture: &mut Orchestrated) {
    settle_store(&mut fixture.state, &fixture.store);
    let (backends, default) = single_claude();
    let mut app = App::load(
        Box::new(fixture.backend.clone()),
        Box::new(fixture.store.clone()),
        Box::new(fixture.store.clone()),
        Box::new(fixture.git.clone()),
        Box::new(fixture.files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    app.select_session(fixture.orchestrator.clone()).unwrap();
    fixture.state = booted(app);
    fixture.state.search = Box::new(fixture.search.clone());
    settle_store(&mut fixture.state, &fixture.store);
}

/// The title of the `n`th child of [`orchestrated_with_children`], counted from 1.
fn child_title(n: usize) -> String {
    if n == 1 {
        "API endpoint".to_owned()
    } else {
        format!("Child {n}")
    }
}

/// The approved choice of the child titled `title` in `repository`, reviewed as `review` and
/// run on `backend`.
fn child_choice(
    repository: &RepositoryId,
    title: &str,
    review: ReviewMode,
    backend: &BackendId,
) -> ChildChoice {
    ChildChoice {
        repository: repository.clone(),
        prompt: "Add the endpoint".into(),
        title: title.to_owned(),
        auto_allow: false,
        review,
        branch: BranchChoice::default(),
        backend: backend.clone(),
        model: None,
        effort: None,
        suggested: partitur_core::Suggested::default(),
        picked: partitur_core::Picked::default(),
    }
}

/// Answers the request of `backend` that created `session` with the backend session
/// `backend_session`.
pub(crate) fn attach(
    state: &mut State,
    backend: &RecordingBackend,
    session: &SessionId,
    backend_session: &str,
) {
    let request = backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .find_map(|(request, created, _)| (created == session).then_some(request))
        .unwrap();
    deliver(
        state,
        BackendEvent::SessionCreated {
            request,
            session: session.clone(),
            backend_session: BackendSessionId::new(backend_session),
            config: Vec::new(),
        },
    );
}

/// Feeds a call of `tool` by `session` through `update`, dropping the task: the simulator
/// cannot run it.
pub(crate) fn deliver_tool(state: &mut State, session: SessionId, tool: impl Into<PartiturTool>) {
    let call = ToolCall {
        session,
        tool: tool.into(),
        reply: RecordingReply::new(),
    };
    let _task = update(state, Message::Tool(call));
}

/// A state whose current session is a plain session (not an orchestrator) of a project
/// without repositories, attached to its backend session and running the turn its first
/// prompt started.
pub(crate) struct Plain {
    /// The application state; the session is the current one.
    pub(crate) state: State,
    /// The session, whose turn is running.
    pub(crate) session: SessionId,
    /// The backend, which records the commands the session sends.
    pub(crate) backend: RecordingBackend,
    /// The store, which shares its data with the application's.
    pub(crate) store: MemoryStore,
    /// The widget engine, which records the commands the state sends it.
    pub(crate) host: RecordingWidgetHost,
    /// The files port, which answers from the disk when asked to.
    pub(crate) files: MemoryFiles,
    /// The project folder, which must outlive the state.
    _dir: TempDir,
    _drained: Drained,
}

/// A [`Plain`] session whose first prompt `Build it` is running.
pub(crate) fn plain() -> Plain {
    plain_on(MemoryStore::new())
}

/// Global settings whose `link_opener` and `file_opener` are the commands `link` and `file`.
pub(crate) fn global_openers(link: &str, file: &str) -> GlobalSettings {
    let mut layer = partitur_core::SettingsLayer::default();
    layer
        .set(partitur_core::Level::Global, "link_opener", link)
        .unwrap();
    layer
        .set(partitur_core::Level::Global, "file_opener", file)
        .unwrap();
    GlobalSettings {
        layer,
        ..GlobalSettings::default()
    }
}

/// [`plain`] over `store`, which the app reads each project's settings from once, when the
/// project is opened.
pub(crate) fn plain_on(store: MemoryStore) -> Plain {
    plain_with(store, GlobalSettings::default())
}

/// [`plain_on`] with the global settings `global`.
pub(crate) fn plain_with(store: MemoryStore, global: GlobalSettings) -> Plain {
    plain_of(store, global, &[], |folder| at(folder))
}

/// A [`plain`] session in a project folder that holds the repositories `repositories`, each a
/// folder `<name>/.git` made before the project is opened.
pub(crate) fn plain_in(repositories: &[&str]) -> Plain {
    plain_of(
        MemoryStore::new(),
        GlobalSettings::default(),
        repositories,
        |folder| at(folder),
    )
}

/// A [`plain`] session whose project is on the host `host`, which is connected and offers the same
/// backends as this computer.
pub(crate) fn plain_on_another_machine() -> Plain {
    plain_of(
        MemoryStore::new(),
        GlobalSettings::default(),
        &[],
        |folder| at_host("host", folder),
    )
}

/// [`plain_with`] in a project folder that holds the repositories `repositories`, on the
/// machine `on` puts it.
fn plain_of(
    store: MemoryStore,
    global: GlobalSettings,
    repositories: &[&str],
    on: impl Fn(&Path) -> MachinePath,
) -> Plain {
    let dir = temp_dir();
    for name in repositories {
        std::fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let backend = RecordingBackend::new();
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
        global,
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    let mut state = booted(app);
    let host = RecordingWidgetHost::new();
    state.widget_host = Box::new(host.clone());
    let folder = on(dir.path());
    if let Machine::Host(host) = folder.machine() {
        let facts = HostFacts {
            config_error: None,
            home: None,
            temp_dirs: Vec::new(),
            backends: state.app.backends().to_vec(),
            default: state.app.default_backend().clone(),
        };
        let host = host.clone();
        let links = RecordingHostLinks::new();
        let config = HostConfig {
            host: host.clone(),
            address: "host.test".parse().unwrap(),
            file_opener: None,
        };
        state.app.set_hosts(Box::new(links.clone()), vec![config]);
        connect_host(&mut state.app, &links, &host, facts);
    }
    let project = partitur_core::testing::open_project(&mut state.app, &files, folder).unwrap();
    let session = state.app.new_session(project, Scope::Project).unwrap();
    attach(&mut state, &backend, &session, "b-plain");
    state.app.submit_prompt("Build it").unwrap();
    settle_files(&mut state, &files);
    Plain {
        state,
        session,
        backend,
        _drained: Drained(store.clone()),
        store,
        host,
        files,
        _dir: dir,
    }
}

/// Has the configuration name the host `host` alone, connected through `links`, whose files open
/// with the command `opener`.
pub(crate) fn configure_host(app: &mut App, links: &RecordingHostLinks, opener: Option<&str>) {
    let config = HostConfig {
        host: host("host"),
        address: "host.test".parse().unwrap(),
        file_opener: opener.map(|command| FileOpener::parse(command).unwrap()),
    };
    app.set_hosts(Box::new(links.clone()), vec![config]);
}

/// A window without projects over a files fake in memory, whose configuration names the host `host`.
/// This computer's home folder is `/home/me` and its own openers are named `client-opener`.
pub(crate) struct OnHost {
    pub(crate) state: State,
    pub(crate) store: MemoryStore,
    pub(crate) files: MemoryFiles,
    pub(crate) links: RecordingHostLinks,
    pub(crate) backend: RecordingBackend,
    pub(crate) git: MemoryGit,
}

/// An [`OnHost`] whose host is not connected.
pub(crate) fn on_host() -> OnHost {
    let store = MemoryStore::new();
    let files = MemoryFiles::new().with_settings_from(store.clone());
    let (backend, git) = (RecordingBackend::new(), MemoryGit::new());
    let (backends, default) = single_claude();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings {
            home: Some(at("/home/me")),
            ..global_openers("client-opener", "client-opener")
        },
        Box::new(partitur_core::testing::FixedClock::default()),
    )
    .unwrap();
    let mut state = booted(app);
    let links = RecordingHostLinks::new();
    configure_host(&mut state.app, &links, None);
    OnHost {
        state,
        store,
        files,
        links,
        backend,
        git,
    }
}

/// An [`OnHost`] that is connected, with the session [`OnHost::add_session`] adds in `folder`, on
/// the Session tab.
pub(crate) fn session_on_host(folder: Folder) -> (OnHost, SessionId) {
    let mut on = on_host();
    on.state.app.connect_host(&host("host"));
    on.connect();
    let session = on.add_session(folder);
    (on, session)
}

impl OnHost {
    /// Opens the project `partitur` of the connected host and starts a session there, in `folder`
    /// of its repository `api`: reviewed at its end in the main checkout, on the new branch
    /// `feat/x` in a worktree. Its first turn, for the prompt `Fix login`, has ended with `Done.`.
    pub(crate) fn add_session(&mut self, folder: Folder) -> SessionId {
        let root = at_host("host", "/home/host/partitur");
        let api = root.join("api");
        self.files.add_folder(api.join(".git"));
        self.git
            .add_repository(api.clone(), repo_info(&api, "main", &["main"], &[]));
        self.git.set_head(&api, START);
        self.git.set_merge_base(&api, START, "HEAD", START);
        let app = &mut self.state.app;
        let project = partitur_core::testing::open_project(app, &self.files, root).unwrap();
        let scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
        app.prepare_session(project, scope).unwrap();
        let _task = settle_ports(&mut self.state, &self.git, &self.files);
        let app = &mut self.state.app;
        if folder == Folder::MainCheckout {
            app.draft_review(ReviewMode::AtEnd).unwrap();
        } else {
            app.draft_folder(folder).unwrap();
            app.draft_branch("feat/x".into()).unwrap();
        }
        app.create_from_draft().unwrap();
        let _task = settle_ports(&mut self.state, &self.git, &self.files);
        let session = self.state.app.current_session().unwrap();
        attach(&mut self.state, &self.backend, &session, "b-remote");
        self.state.app.submit_prompt("Fix login").unwrap();
        let _task = settle_ports(&mut self.state, &self.git, &self.files);
        feed(
            &mut self.state,
            &session,
            TranscriptRecord::AgentText("Done.".into()),
        );
        end_turn(&mut self.state, &session);
        self.state.tab = Tab::Session;
        assert_eq!(self.state.error, None);
        session
    }
    /// The host answers the connection that was asked for last, with the home folder `/home/host`.
    pub(crate) fn connect(&mut self) {
        self.connect_with_home(Some(at_host("host", "/home/host")));
    }

    /// The host answers the connection that was asked for last.
    pub(crate) fn connect_with_home(&mut self, home: Option<MachinePath>) {
        let facts = HostFacts {
            config_error: None,
            home,
            temp_dirs: Vec::new(),
            backends: self.state.app.backends().to_vec(),
            default: self.state.app.default_backend().clone(),
        };
        let host = host("host");
        let link = self.links.link(&host).unwrap();
        self.hear(HostEvent::Connected { host, link, facts });
    }

    /// The connection to the host is lost because of `reason`.
    pub(crate) fn lose(&mut self, reason: &str) {
        let host = host("host");
        let link = self.links.link(&host).unwrap();
        let reason = reason.to_owned();
        self.hear(HostEvent::Lost { host, link, reason });
    }

    fn hear(&mut self, event: HostEvent) {
        let _task = update(&mut self.state, Message::Host(Box::new(event)));
    }

    /// Hands the window the answers `events` of the files port.
    pub(crate) fn hear_files(&mut self, events: Vec<partitur_core::FilesEvent>) {
        for event in events {
            let _task = update(&mut self.state, Message::Files(event));
        }
    }

    /// Answers everything the files port was asked.
    pub(crate) fn settle(&mut self) {
        settle_files(&mut self.state, &self.files);
    }
}

/// The settings dialog on its Hosts page, over a config port and a port of the hosts that record
/// their calls, and over the file the config port would keep.
pub(crate) struct HostSettings {
    pub(crate) plain: Plain,
    pub(crate) links: RecordingHostLinks,
    port: ScriptedConfigFile,
    hosts: Vec<(HostId, HostEntry)>,
    fingerprint: u64,
}

/// The Hosts page over `plain`, of a file that names `hosts`, each with its address.
pub(crate) fn host_settings(plain: Plain, hosts: &[(&str, &str)]) -> HostSettings {
    let entry = |(name, address): &(&str, &str)| {
        let file_opener = None;
        let address = (*address).to_owned();
        let entry = HostEntry {
            address,
            file_opener,
        };
        (host(name), entry)
    };
    let mut page = HostSettings {
        plain,
        links: RecordingHostLinks::new(),
        port: ScriptedConfigFile::new(),
        hosts: hosts.iter().map(entry).collect(),
        fingerprint: 1,
    };
    let known = page.snapshot().applied.unwrap().hosts;
    let app = &mut page.plain.state.app;
    app.set_config_file(Box::new(page.port.clone()));
    app.set_hosts(Box::new(page.links.clone()), known);
    page.send(SettingsMessage::Open);
    page.send(SettingsMessage::Page(Page::App(Section::Hosts)));
    let snapshot = page.snapshot();
    page.answer_read(snapshot);
    page
}

impl HostSettings {
    fn send(&mut self, message: SettingsMessage) {
        let _task = update(&mut self.plain.state, Message::Settings(message));
    }

    fn answer(&mut self, event: ConfigEvent) {
        let _task = update(&mut self.plain.state, Message::Config(Box::new(event)));
    }

    /// The file as the config port would read it.
    fn snapshot(&self) -> ConfigSnapshot {
        let (backends, default) = single_claude();
        let hosts = self.hosts.iter().map(|(host, entry)| HostConfig {
            host: host.clone(),
            address: entry.address.parse().unwrap(),
            file_opener: None,
        });
        ConfigSnapshot {
            path: "/home/me/.config/partitur/config.toml".into(),
            fingerprint: Fingerprint(self.fingerprint),
            applied: Ok(AppliedConfig {
                global: partitur_core::SettingsLayer::default(),
                backends,
                default,
                update_check: true,
                hosts: hosts.collect(),
            }),
            values: ConfigValues {
                worktree_path: None,
                link_opener: None,
                file_opener: None,
                command_check_model: None,
                notify: None,
                update_check: true,
                default: None,
                backends: Vec::new(),
                unresolved: std::collections::BTreeSet::new(),
                hosts: self.hosts.clone(),
            },
        }
    }

    /// Answers the read that was asked last with `snapshot`.
    fn answer_read(&mut self, snapshot: ConfigSnapshot) {
        let Some(ConfigCall::Read(request)) = self.port.calls().pop() else {
            panic!("no read: {:?}", self.port.calls());
        };
        let outcome = Ok(snapshot);
        self.answer(ConfigEvent::Read { request, outcome });
    }

    /// Reads the file again, which does not apply for a problem at `at`.
    pub(crate) fn read_broken(&mut self, at: ProblemAt) {
        self.send(SettingsMessage::Reload);
        let message = "it is broken".into();
        let mut snapshot = self.snapshot();
        snapshot.applied = Err(ConfigProblem { at, message });
        self.answer_read(snapshot);
    }

    /// The edits that were sent.
    pub(crate) fn writes(&self) -> Vec<ConfigEdit> {
        let calls = self.port.calls().into_iter();
        let edit = |call| match call {
            ConfigCall::Write(_, edit, _) => Some(edit),
            _ => None,
        };
        calls.filter_map(edit).collect()
    }

    /// The write that was sent last.
    fn last_write(&self) -> (ConfigRequestId, ConfigEdit) {
        let Some(ConfigCall::Write(request, edit, _)) = self.port.calls().pop() else {
            panic!("no write: {:?}", self.port.calls());
        };
        (request, edit)
    }

    /// Carries out the write that was sent last.
    pub(crate) fn answer_write(&mut self) {
        let (request, edit) = self.last_write();
        match edit {
            ConfigEdit::PutHost { id, entry } => {
                self.hosts.retain(|(name, _)| *name != id);
                self.hosts.push((id, entry));
            }
            ConfigEdit::RemoveHost(id) => self.hosts.retain(|(name, _)| *name != id),
            other => panic!("not of a host: {other:?}"),
        }
        self.fingerprint += 1;
        let snapshot = self.snapshot();
        self.answer(ConfigEvent::Written { request, snapshot });
    }

    /// Refuses the write that was sent last because of `reason`.
    pub(crate) fn refuse_write(&mut self, reason: &str) {
        let (request, _) = self.last_write();
        let reason = WriteRefusal::Io(reason.into());
        self.answer(ConfigEvent::Refused { request, reason });
    }
}

/// Ends the running turn of `session` the regular way.
pub(crate) fn end_turn(state: &mut State, session: &SessionId) {
    deliver(
        state,
        BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::TurnEnded(StopReason::EndTurn),
        },
    );
}

/// Lets `session`, in its turn, report its superpowers session up to the design approval
/// and end its turn there, so it waits at its design gate.
pub(crate) fn end_at_the_design(state: &mut State, session: &SessionId) {
    for tool in [
        SuperpowersV7Event::StartSession {
            topic: "Endpoint".into(),
        },
        SuperpowersV7Event::StartBrainstorming,
        SuperpowersV7Event::RequestDesignApproval {
            path: "docs/design.md".into(),
        },
    ] {
        deliver_tool(state, session.clone(), ModuleEvent::from(tool));
    }
    end_turn(state, session);
}

/// The message that delivers `result` as the read of the document keyed `doc` the current
/// session of `state` reports, at its path and revision.
pub(crate) fn read_message(
    state: &State,
    doc: &str,
    result: Result<String, ReadFailure>,
) -> Message {
    let model = state.app.session_view().unwrap();
    let workflow = model.workflow.as_ref().unwrap();
    let reported = workflow.document(doc).unwrap().reported.clone().unwrap();
    let path = flow::absolute(&model, &reported);
    let result = result.map(|text| flow::Parsed::new(text, &path, &[], None, &[]));
    Message::Flow(FlowMessage::Read {
        session: model.id.clone(),
        doc: doc.to_owned(),
        path,
        rev: reported.rev,
        result,
    })
}

/// The state [`boot`] gives for `app` with no event streams, attaching files through the disk
/// adapter: the tests of the prompt box look at the copies in a real folder.
pub(crate) fn booted(app: App) -> State {
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    state.attachments = std::sync::Arc::new(partitur_store::DiskAttachments);
    state
}

/// The first value `task` produces, driven to completion here.
pub(crate) fn first_output<T: Send + 'static>(task: Task<T>) -> T {
    use futures::StreamExt;
    use iced_test::runtime;

    let mut actions = runtime::task::into_stream(task).unwrap();
    loop {
        match futures::executor::block_on(actions.next()) {
            Some(runtime::Action::Output(output)) => return output,
            Some(_) => {}
            None => panic!("the task ended without an output"),
        }
    }
}

/// The composer of the session the state shows, made if it has none yet.
pub(crate) fn shown_composer(state: &mut State) -> &mut crate::session_view::Composer {
    let id = state.app.current_session().unwrap();
    crate::session_view::composer_mut(&mut state.session, &state.app, &id)
}

/// The composer of the session the state shows.
pub(crate) fn composer_of(state: &State) -> &crate::session_view::Composer {
    let id = state.app.current_session().unwrap();
    state.session.composer(&id).unwrap()
}

/// Hands `events` to `ui` as a window with no platform window behind it would, the pointer
/// at `cursor`, and adds the messages its widgets publish to `messages`. Returns what iced
/// reports of the update: the interface's state and each event's status.
pub(crate) fn update_ui<'a, M: 'a>(
    ui: &mut iced_test::runtime::UserInterface<'a, M, iced::Theme, iced::Renderer>,
    events: &[iced::Event],
    cursor: iced::mouse::Cursor,
    renderer: &mut iced::Renderer,
    messages: &mut Vec<M>,
) -> (
    iced_test::runtime::user_interface::State,
    Vec<iced::event::Status>,
) {
    let mut bus = iced::advanced::shell::Bus::new();
    let outcome = ui.update(
        &iced::window::Headless,
        &iced::advanced::shell::Waker::noop(),
        events,
        cursor,
        renderer,
        &mut bus,
    );
    messages.extend(bus);
    outcome
}

/// The line height every text without one of its own takes, as [`crate::settings`] sets it.
pub(crate) const LINE_HEIGHT: iced::widget::text::LineHeight =
    iced::widget::text::LineHeight::Relative(1.3);

/// A simulator of `element` in a window of iced's default size, with iced's default font and
/// text size and the window's line height ([`LINE_HEIGHT`]).
pub(crate) fn simulator<'a, M: 'a>(
    element: impl iced::advanced::Widget<M, iced::Theme, iced::Renderer> + 'a,
) -> iced_test::Simulator<'a, M> {
    sized_simulator(iced::window::Settings::default().size, element)
}

/// A simulator of `element` as [`simulator`] makes one, in a window of `size`.
pub(crate) fn sized_simulator<'a, M: 'a>(
    size: iced::Size,
    element: impl iced::advanced::Widget<M, iced::Theme, iced::Renderer> + 'a,
) -> iced_test::Simulator<'a, M> {
    let mut ui = iced_test::Simulator::with_size(
        iced::Settings {
            line_height: LINE_HEIGHT,
            ..iced::Settings::default()
        },
        size,
        element,
    );
    // The runtime asks for a redraw before it draws the first frame, and iced's scrollables
    // place their content only then.
    let _ = ui.simulate([iced::Event::Window(iced::window::Event::RedrawRequested(
        iced::time::Instant::now(),
    ))]);
    let _ = ui.drain().count();
    ui
}
