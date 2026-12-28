#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use futures::StreamExt;
use partitur_core::Machine;
use partitur_core::testing::{at, at_host};
use partitur_core::{SessionFailure, ToolRole, tool_guide};

use super::*;

/// How long a test waits for an event before failing instead of hanging.
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

fn claude() -> BackendId {
    BackendId::try_from("claude").unwrap()
}

/// The next event, or `None` once the stream ended; fails the test after
/// [`EVENT_TIMEOUT`].
fn next_event(events: &mut event_channel::UnboundedReceiver<BackendEvent>) -> Option<BackendEvent> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime
        .block_on(async { tokio::time::timeout(EVENT_TIMEOUT, events.next()).await })
        .expect("no event within the timeout")
}

/// A backend map whose only adapter, under [`claude`], cannot be spawned, so no test
/// runs a real process.
fn missing_agent() -> HashMap<BackendId, AcpConfig> {
    let config = AcpConfig {
        command: PathBuf::from("/nonexistent/partitur-test-agent"),
        ..AcpConfig::default()
    };
    HashMap::from([(claude(), config)])
}

/// The registry's entry for `session`, if it has one.
fn current(connections: &Connections, session: &SessionId) -> Option<Current> {
    lock(&connections.0).current.get(session).copied()
}

/// Opens a connection of `session` in `connections` and makes it live, as reporting the
/// session does.
fn live(connections: &Connections, session: &SessionId, events: &Events) -> Reporter {
    let reporter = connections.claim(session.clone(), events.clone());
    assert!(reporter.go_live(BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::Notice("live".into()),
    }));
    reporter
}

fn notice(session: &SessionId, text: &str) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::Notice(text.into()),
    }
}

fn assert_unavailable(result: &Result<(), BackendError>) {
    assert!(
        matches!(result, Err(BackendError::Unavailable(_))),
        "expected Unavailable, got {result:?}"
    );
}

/// Holds the backend's event receiver and records, when dropped, whether the channel is
/// closed: it closes only once the runtime loop and every session task have ended and dropped
/// their senders.
struct Witness {
    events: event_channel::UnboundedReceiver<BackendEvent>,
    runtime_ended: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Witness {
    fn drop(&mut self) {
        // Events still queued come first; `Closed` is the end of a closed channel; an open one
        // with nothing waiting is `Empty`.
        let ended = loop {
            match self.events.try_recv() {
                Ok(_) => {}
                Err(error) => break matches!(error, futures::channel::mpsc::TryRecvError::Closed),
            }
        };
        self.runtime_ended
            .store(ended, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The guard handed to the backend: drops the witness, which needs the backend's events and
/// so is only put in the shared slot once the backend started.
struct Guard(Arc<Mutex<Option<Witness>>>);

impl Drop for Guard {
    fn drop(&mut self) {
        drop(lock(&self.0).take());
    }
}

/// How the backend under test is stopped.
#[derive(Debug, Clone, Copy)]
enum Stop {
    Drop,
    Shutdown,
}

#[test]
fn tool_server_guard_drops_after_sessions_close() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for (deferred, stop) in [
        (false, Stop::Drop),
        (true, Stop::Drop),
        (false, Stop::Shutdown),
    ] {
        let runtime_ended = Arc::new(AtomicBool::new(false));
        // The guard needs the backend's events, which exist only once it started: hand them
        // over through a slot the guard reads when dropped.
        let slot = Arc::new(Mutex::new(None::<Witness>));
        let guard = Guard(slot.clone());
        let (backend, events) = if deferred {
            let (events_sender, events) = futures::channel::mpsc::unbounded();
            let backend = AcpBackend::start_deferred(
                claude_not_on_path,
                |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
                guard,
                events_sender,
            )
            .unwrap();
            (backend, events)
        } else {
            AcpBackend::start(
                missing_agent(),
                |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
                guard,
            )
            .unwrap()
        };
        *lock(&slot) = Some(Witness {
            events,
            runtime_ended: runtime_ended.clone(),
        });
        create(&backend, 1, &SessionId::new());
        drop(slot);
        match stop {
            Stop::Drop => drop(backend),
            Stop::Shutdown => backend.shutdown(),
        }
        assert!(
            runtime_ended.load(Ordering::SeqCst),
            "the guard dropped before the runtime ended ({deferred}, {stop:?})"
        );
    }
}

#[test]
fn commands_after_shutdown_return_unavailable() {
    let (mut backend, _events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    backend.stop();
    let session = SessionId::new();
    let cwd = Path::new("/work");
    assert_unavailable(&backend.new_session(
        RequestId(1),
        session.clone(),
        &claude(),
        &at(cwd),
        SessionSetup::for_role(ToolRole::Plain),
    ));
    assert_unavailable(&backend.load_session(
        RequestId(2),
        session.clone(),
        &claude(),
        &BackendSessionId::new("b"),
        &at(cwd),
        SessionSetup::for_role(ToolRole::Plain),
    ));
    assert_unavailable(&backend.prompt(session.clone(), vec![PromptContent::Text("hi".into())]));
    assert_unavailable(&backend.cancel(session.clone()));
    assert_unavailable(&backend.close_session(session.clone()));
    assert_unavailable(&backend.set_config(
        session.clone(),
        &ConfigId::new("model"),
        &ConfigValueId::new("x"),
    ));
    assert_unavailable(&backend.respond_permission(
        session,
        PermissionId(1),
        PermissionAnswer::Cancelled,
    ));
    assert_eq!(
        BackendError::Unavailable("the ACP runtime has stopped".into()).to_string(),
        "backend unavailable: the ACP runtime has stopped"
    );
}

#[test]
fn commands_for_a_session_that_is_not_open_are_rejected() {
    let (backend, _events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let session = SessionId::new();
    let unknown = Err(BackendError::UnknownSession(session.clone()));
    assert_eq!(backend.prompt(session.clone(), Vec::new()), unknown);
    assert_eq!(backend.cancel(session.clone()), unknown);
    assert_eq!(
        backend.set_config(
            session.clone(),
            &ConfigId::new("model"),
            &ConfigValueId::new("x")
        ),
        unknown
    );
    assert_eq!(
        backend.respond_permission(
            session.clone(),
            PermissionId(1),
            PermissionAnswer::Cancelled
        ),
        unknown
    );
    backend.shutdown();
}

#[test]
fn an_agent_that_cannot_start_fails_the_request() {
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let created = SessionId::new();
    let loaded = SessionId::new();
    backend
        .new_session(
            RequestId(1),
            created.clone(),
            &claude(),
            &at("/work"),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .unwrap();
    backend
        .load_session(
            RequestId(2),
            loaded.clone(),
            &claude(),
            &BackendSessionId::new("b-1"),
            &at("/work"),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .unwrap();
    let failed: Vec<_> = (0..2).map(|_| next_event(&mut events)).collect();
    // The spawn error's wording belongs to the OS; only its presence is pinned.
    for (expected_request, expected_session) in
        [(RequestId(1), created.clone()), (RequestId(2), loaded)]
    {
        assert!(
            failed.iter().any(|event| matches!(
                event,
                Some(BackendEvent::RequestFailed { request, session, error })
                    if *request == expected_request
                        && *session == expected_session
                        && !error.to_string().is_empty()
            )),
            "no RequestFailed for {expected_request} in {failed:?}"
        );
    }
    assert_eq!(
        backend.prompt(created.clone(), Vec::new()),
        Err(BackendError::UnknownSession(created))
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn a_session_on_another_machine_is_refused() {
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::start_deferred(
        claude_not_on_path,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    let elsewhere = at_host("host", "/work");
    let refused = Err(BackendError::WrongMachine(
        elsewhere.on(&Machine::Local).unwrap_err(),
    ));

    let created = backend.new_session(
        RequestId(1),
        SessionId::new(),
        &claude(),
        &elsewhere,
        SessionSetup::for_role(ToolRole::Plain),
    );
    let loaded = backend.load_session(
        RequestId(2),
        SessionId::new(),
        &claude(),
        &BackendSessionId::new("b-1"),
        &elsewhere,
        SessionSetup::for_role(ToolRole::Plain),
    );

    assert_eq!(created, refused);
    assert_eq!(loaded, refused);
    // Neither reached the runtime, which goes on opening the sessions of this computer: the
    // first event is the local session's.
    let local = SessionId::new();
    create(&backend, 3, &local);
    assert_eq!(
        next_event(&mut events),
        Some(failed(3, &local, NOT_ON_PATH))
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn a_command_for_a_live_session_is_queued() {
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let session = SessionId::new();
    // Stands in for a session whose connection is up; the runtime has no route for it
    // and drops the command, as it does for a connection that just ended.
    let (unheard, _inbox) = event_channel::unbounded();
    live(&backend.connections, &session, &unheard);
    assert_eq!(backend.cancel(session.clone()), Ok(()));
    assert_eq!(
        backend.respond_permission(session, PermissionId(7), PermissionAnswer::Cancelled),
        Ok(())
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn closing_a_session_the_backend_never_opened_is_no_error() {
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    assert_eq!(backend.close_session(SessionId::new()), Ok(()));
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn an_event_nobody_receives_is_dropped() {
    let (events, receiver) = event_channel::unbounded();
    drop(receiver);
    emit(
        &events,
        BackendEvent::Update {
            session: SessionId::new(),
            update: partitur_core::AgentUpdate::Notice("unheard".into()),
        },
    );
    assert!(events.is_closed());
}

#[test]
fn dropping_the_backend_shuts_the_runtime_down() {
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let registry = Arc::clone(&backend.connections.0);
    drop(backend);
    // The runtime thread was joined, so it no longer holds the registry.
    assert_eq!(Arc::strong_count(&registry), 1);
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn start_with_no_backends_is_an_error() {
    let started = AcpBackend::start(
        HashMap::new(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    );
    assert!(matches!(started, Err(AcpError::NoBackends)));
    assert_eq!(AcpError::NoBackends.to_string(), "no backend is configured");
}

#[test]
fn opening_a_session_on_an_unknown_backend_fails_its_request() {
    let session = SessionId::new();
    let start = SessionStart {
        request: RequestId(4),
        session: session.clone(),
        open: Open::New,
        cwd: PathBuf::from("/work"),
        setup: SessionSetup::for_role(ToolRole::Plain),
    };
    assert_eq!(
        not_configured(&BackendId::try_from("gone").unwrap(), start),
        BackendEvent::RequestFailed {
            request: RequestId(4),
            session,
            error: SessionFailure::Unresolved("backend gone is not configured".into()),
        }
    );
}

#[test]
fn a_claimed_session_is_live_only_once_reported() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reporter = connections.claim(session.clone(), events);
    assert!(!connections.is_live(&session));
    assert!(reporter.go_live(notice(&session, "created")));
    assert!(connections.is_live(&session));
    assert!(!connections.is_live(&SessionId::new()));
    reporter.update(AgentUpdate::Notice("update".into()));
    assert_eq!(inbox.try_recv().ok(), Some(notice(&session, "created")));
    assert_eq!(inbox.try_recv().ok(), Some(notice(&session, "update")));
}

#[test]
fn every_claim_gets_its_own_generation() {
    let (events, _inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let first = connections.claim(SessionId::new(), events.clone());
    let second = connections.claim(SessionId::new(), events);
    assert_ne!(first.generation, second.generation);
}

#[test]
fn two_backends_of_one_process_give_a_session_different_folders() {
    let (events, _inbox) = event_channel::unbounded();
    let session = SessionId::new();
    let folder = |backend: &Connections| {
        let reporter = backend.claim(session.clone(), events.clone());
        session_folder(Path::new("/data"), &session, reporter.generation())
    };

    let (old, new) = (Connections::default(), Connections::default());

    assert_ne!(folder(&old), folder(&new));
}

#[test]
fn a_replaced_connection_reports_nothing_and_leaves_its_successor_alone() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let old = live(&connections, &session, &events);
    let new = connections.claim(session.clone(), events);
    assert_eq!(inbox.try_recv().ok(), Some(notice(&session, "live")));
    // The newer connection is not live until it reports the session.
    assert!(!connections.is_live(&session));

    old.update(AgentUpdate::Notice("late".into()));
    assert!(!old.go_live(notice(&session, "reopened")));
    old.retire(|_| Some(notice(&session, "ended")));
    assert!(inbox.try_recv().is_err());
    assert_eq!(
        current(&connections, &session),
        Some(Current {
            generation: new.generation,
            live: false
        })
    );
}

#[test]
fn retiring_the_current_connection_forgets_the_session() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reporter = live(&connections, &session, &events);
    let _ = inbox.try_recv();
    reporter.retire(|live| Some(notice(&session, &format!("live: {live}"))));
    assert_eq!(current(&connections, &session), None);
    assert_eq!(inbox.try_recv().ok(), Some(notice(&session, "live: true")));

    // A connection that never reported its session ends without having been live, and
    // an ending that needs no event sends none.
    let unreported = connections.claim(session.clone(), events);
    unreported.retire(|live| Some(notice(&session, &format!("live: {live}"))));
    assert_eq!(inbox.try_recv().ok(), Some(notice(&session, "live: false")));
    let closed = connections.claim(session.clone(), unreported.events.clone());
    closed.retire(|_| None);
    assert_eq!(current(&connections, &session), None);
    assert!(inbox.try_recv().is_err());
}

/// A route to a connection numbered `generation`, and the receiving end of its commands.
fn route_to(generation: Generation) -> (Route, mpsc::UnboundedReceiver<SessionCommand>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (Route { generation, sender }, receiver)
}

#[test]
fn commands_reach_the_session_they_name() {
    let session = SessionId::new();
    let (to_session, mut receiver) = route_to(0);
    let mut routes = HashMap::from([(session.clone(), to_session)]);
    route(&mut routes, &session, SessionCommand::Cancel);
    assert!(matches!(receiver.try_recv(), Ok(SessionCommand::Cancel)));
    assert!(routes.contains_key(&session));
}

#[test]
fn commands_for_unknown_or_closed_sessions_are_dropped() {
    let open = SessionId::new();
    let closed = SessionId::new();
    let (open_route, mut open_receiver) = route_to(0);
    let (closed_route, closed_receiver) = route_to(1);
    drop(closed_receiver);
    let mut routes = HashMap::from([(open.clone(), open_route), (closed.clone(), closed_route)]);
    route(&mut routes, &SessionId::new(), SessionCommand::Cancel);
    route(&mut routes, &closed, SessionCommand::Cancel);
    assert!(!routes.contains_key(&closed));
    assert!(routes.contains_key(&open));
    assert!(open_receiver.try_recv().is_err());
}

/// Runs `task` in a [`JoinSet`] and returns how it ended, as the runtime sees it.
fn ended(task: impl Future<Output = ()> + Send + 'static) -> Result<(task::Id, ()), JoinError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut tasks = JoinSet::new();
        tasks.spawn(task);
        tasks.join_next_with_id().await.unwrap()
    })
}

fn owned_by(
    ended: &Result<(task::Id, ()), JoinError>,
    reporter: Reporter,
) -> HashMap<task::Id, Owner> {
    let id = match ended {
        Ok((id, ())) => *id,
        Err(error) => error.id(),
    };
    let owner = Owner {
        request: RequestId(3),
        reporter,
    };
    HashMap::from([(id, owner)])
}

#[test]
fn a_session_task_that_returned_is_only_forgotten() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reporter = live(&connections, &session, &events);
    let _ = inbox.try_recv();
    let returned = ended(async {});
    let mut owners = owned_by(&returned, reporter);
    let (to_session, _receiver) = route_to(0);
    let mut routes = HashMap::from([(session.clone(), to_session)]);
    settle(returned, &mut owners, &mut routes);
    assert!(owners.is_empty());
    assert!(routes.contains_key(&session));
    assert!(connections.is_live(&session));
    assert!(inbox.try_recv().is_err());
}

#[test]
fn a_panicked_session_task_before_its_report_fails_the_request() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reporter = connections.claim(session.clone(), events);
    let panicked = ended(async { panic!("session task panic") });
    let (to_session, _receiver) = route_to(reporter.generation);
    let mut owners = owned_by(&panicked, reporter);
    let mut routes = HashMap::from([(session.clone(), to_session)]);
    settle(panicked, &mut owners, &mut routes);
    assert!(owners.is_empty());
    assert!(routes.is_empty());
    assert_eq!(current(&connections, &session), None);
    assert!(matches!(
        inbox.try_recv(),
        Ok(BackendEvent::RequestFailed {
            request: RequestId(3),
            session: failed,
            error: SessionFailure::Internal(error),
        }) if failed == session && error.starts_with("the session task failed: ")
    ));
}

#[test]
fn a_panicked_session_task_after_its_report_closes_the_session() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reporter = live(&connections, &session, &events);
    let _ = inbox.try_recv();
    let panicked = ended(async { panic!("session task panic") });
    let (to_session, _receiver) = route_to(reporter.generation);
    let mut owners = owned_by(&panicked, reporter);
    let mut routes = HashMap::from([(session.clone(), to_session)]);
    settle(panicked, &mut owners, &mut routes);
    assert!(routes.is_empty());
    assert!(!connections.is_live(&session));
    assert!(matches!(
        inbox.try_recv(),
        Ok(BackendEvent::SessionClosed { session: closed, error: SessionFailure::Internal(error) })
            if closed == session && error.starts_with("the session task failed: ")
    ));
}

#[test]
fn a_panicked_task_of_a_replaced_connection_leaves_the_newer_one_alone() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let old = live(&connections, &session, &events);
    let new = live(&connections, &session, &events);
    let _ = (inbox.try_recv(), inbox.try_recv());
    let panicked = ended(async { panic!("session task panic") });
    let mut owners = owned_by(&panicked, old);
    let (to_new, _receiver) = route_to(new.generation);
    let mut routes = HashMap::from([(session.clone(), to_new)]);
    settle(panicked, &mut owners, &mut routes);
    assert!(owners.is_empty());
    // The newer connection keeps its route and its live entry, and nothing is reported.
    assert!(routes.contains_key(&session));
    assert!(connections.is_live(&session));
    assert!(inbox.try_recv().is_err());
}

#[test]
fn a_task_the_runtime_does_not_own_is_ignored() {
    let panicked = ended(async { panic!("session task panic") });
    let mut routes = HashMap::from([(SessionId::new(), route_to(0).0)]);
    settle(panicked, &mut HashMap::new(), &mut routes);
    assert_eq!(routes.len(), 1);
}

#[test]
fn closing_all_sessions_cancels_their_turns_and_drops_their_routes() {
    let (to_session, mut receiver) = route_to(0);
    let mut routes = HashMap::from([(SessionId::new(), to_session)]);
    close_all(&mut routes);
    assert!(routes.is_empty());
    assert!(matches!(receiver.try_recv(), Ok(SessionCommand::Cancel)));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}

#[test]
fn closing_a_session_silences_it_cancels_its_turn_and_drops_its_route() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let other = SessionId::new();
    let reporter = live(&connections, &session, &events);
    live(&connections, &other, &events);
    let _ = (inbox.try_recv(), inbox.try_recv());
    let (to_session, mut receiver) = route_to(reporter.generation);
    let (to_other, _other_receiver) = route_to(1);
    let mut routes = HashMap::from([(session.clone(), to_session), (other.clone(), to_other)]);

    close(&mut routes, &connections, &session);

    assert!(!routes.contains_key(&session));
    assert!(routes.contains_key(&other));
    assert!(matches!(receiver.try_recv(), Ok(SessionCommand::Cancel)));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
    assert_eq!(current(&connections, &session), None);
    assert!(connections.is_live(&other));
    reporter.update(AgentUpdate::Notice("late".into()));
    reporter.retire(|_| Some(notice(&session, "ended")));
    assert!(inbox.try_recv().is_err());
}

#[test]
fn closing_a_session_without_a_route_only_forgets_it() {
    let (events, _inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let opening = connections.claim(session.clone(), events);
    let (to_other, _receiver) = route_to(5);
    let mut routes = HashMap::from([(SessionId::new(), to_other)]);

    close(&mut routes, &connections, &session);

    assert_eq!(routes.len(), 1);
    assert_eq!(current(&connections, &session), None);
    assert!(!opening.go_live(notice(&session, "created")));
}

#[test]
fn the_default_config_runs_the_pinned_claude_adapter_through_npx() {
    let config = AcpConfig::default();
    assert_eq!(config.command, PathBuf::from("npx"));
    assert_eq!(
        config.args,
        ["--yes", "@agentclientprotocol/claude-agent-acp@0.120.1"]
    );
    assert_eq!(ADAPTER_COMMAND, "claude-agent-acp");
    assert!(config.env.is_empty());
    assert_eq!(config.thinking_display, ThinkingDisplay::Summarized);
    assert_eq!(config.instructions_dir, None);
    assert_eq!(ThinkingDisplay::default(), ThinkingDisplay::Summarized);
    assert_eq!(ThinkingDisplay::Summarized.env_value(), "summarized");
    assert_eq!(ThinkingDisplay::Omitted.env_value(), "omitted");
}

/// A folder of its own under the temporary folder, not yet created.
fn fresh_dir() -> PathBuf {
    std::env::temp_dir().join(format!("partitur-instructions-{}", SessionId::new()))
}

/// Lets go of this process's lock of its run folder in the instructions folder `dir`
/// ([`HELD`]), so the test can remove the folder: the lock is otherwise held until the process
/// exits, and Windows removes no file opened without sharing its deletion, as the lock file is.
fn let_go_of_run_lock(dir: &Path) {
    let key = fs::canonicalize(dir).unwrap();
    lock(&*HELD).remove(&key);
}

#[test]
fn a_session_folder_is_named_after_the_session_and_its_connection() {
    let dir = Path::new("/data/agent-instructions");
    let session = SessionId::new();
    let first = session_folder(dir, &session, 1);
    let run = dir.join("sessions").join(std::process::id().to_string());
    assert_eq!(first, run.join(format!("{session}.1")));
    // A newer connection of the session gets a folder of its own.
    assert_ne!(session_folder(dir, &session, 2), first);
}

/// The names of the entries in `folder`, sorted.
fn entries_of(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn preparing_clears_stale_session_and_role_folders() {
    let dir = fresh_dir();
    let sessions = dir.join("sessions");
    // A connection's folder of the layout before run folders, and a stray file, have no lock.
    fs::create_dir_all(sessions.join("old.3")).unwrap();
    fs::write(sessions.join("old.3").join("x"), "x").unwrap();
    fs::write(sessions.join("stray"), "x").unwrap();
    // The run folder of a Partitur that is gone has a lock file nobody holds.
    fs::create_dir_all(sessions.join("4711").join("s.1")).unwrap();
    fs::write(sessions.join("4711").join(LOCK_FILE), "").unwrap();
    fs::create_dir_all(dir.join("plain")).unwrap();
    fs::write(dir.join("plain").join(INSTRUCTIONS_FILE), "old").unwrap();
    fs::create_dir_all(dir.join("child")).unwrap();
    fs::write(dir.join(INSTRUCTIONS_FILE), "old").unwrap();
    prepare_instructions(&dir).unwrap();
    // Only this process's own run folder, holding only its lock file, is left.
    let own = std::process::id().to_string();
    assert_eq!(entries_of(&sessions), [own.as_str()]);
    assert_eq!(entries_of(&sessions.join(&own)), [LOCK_FILE]);
    for gone in ["plain", "orchestrator", "child", INSTRUCTIONS_FILE] {
        assert!(!dir.join(gone).exists(), "{gone}");
    }
    // Without anything stale there is nothing to remove, and no error.
    prepare_instructions(&dir).unwrap();
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

/// Whether this process holds the lock of its run folder in `dir`: a second handle of the lock
/// file cannot take it.
fn holds_run_lock(dir: &Path) -> bool {
    let lock_file = dir
        .join("sessions")
        .join(std::process::id().to_string())
        .join(LOCK_FILE);
    let probe = fs::File::open(lock_file).unwrap();
    matches!(probe.try_lock(), Err(fs::TryLockError::WouldBlock))
}

#[test]
fn a_live_runs_folder_survives_preparing() {
    let dir = fresh_dir();
    let other = dir.join("sessions").join("other");
    fs::create_dir_all(other.join("s.1")).unwrap();
    let held = fs::File::create(other.join(LOCK_FILE)).unwrap();
    held.lock().unwrap();
    // Another Partitur holds the lock, so its folder and its connections' folders stay.
    prepare_instructions(&dir).unwrap();
    assert!(other.join("s.1").is_dir());
    // Once it is gone, its lock is free, and the folder is removed. A child process another
    // test forks may share the lock a moment longer, until it runs its program.
    drop(held);
    let started = std::time::Instant::now();
    while other.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the folder stays"
        );
        prepare_instructions(&dir).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preparing_keeps_this_runs_own_folder() {
    let dir = fresh_dir();
    let backends: Backends = HashMap::from([(
        BackendId::try_from("a").unwrap(),
        Ok(Arc::new(AcpConfig {
            instructions_dir: Some(dir.clone()),
            ..AcpConfig::default()
        })),
    )]);
    // As the runtime does at its start and at a reconfigure.
    assert!(prepare_every_instructions(&backends).is_empty());
    let open = session_folder(&dir, &SessionId::new(), 1);
    write_session_folder(&open, &SessionSetup::for_role(ToolRole::Plain)).unwrap();
    assert!(prepare_every_instructions(&backends).is_empty());
    assert!(open.join(INSTRUCTIONS_FILE).is_file());
    assert!(holds_run_lock(&dir));
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_run_folder_locked_afresh_is_emptied_of_what_an_earlier_process_of_its_id_left() {
    let dir = fresh_dir();
    let left = session_folder(&dir, &SessionId::new(), 1);
    fs::create_dir_all(&left).unwrap();
    prepare_instructions(&dir).unwrap();
    assert!(!left.exists());
    assert!(holds_run_lock(&dir));
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_lock_file_removed_under_this_process_is_locked_afresh() {
    let dir = fresh_dir();
    prepare_instructions(&dir).unwrap();
    let run = dir.join("sessions").join(std::process::id().to_string());
    fs::remove_dir_all(&run).unwrap();
    prepare_instructions(&dir).unwrap();
    assert!(holds_run_lock(&dir));
    // Its connections' folders are kept: only a run folder locked the first time is emptied.
    let open = session_folder(&dir, &SessionId::new(), 1);
    fs::create_dir_all(&open).unwrap();
    fs::remove_file(run.join(LOCK_FILE)).unwrap();
    prepare_instructions(&dir).unwrap();
    assert!(open.is_dir());
    assert!(holds_run_lock(&dir));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(windows)]
#[test]
fn a_held_lock_file_cannot_be_removed_under_this_process() {
    // Windows removes no file opened without sharing its deletion, so the lock file stays in
    // its place and its lock held, and preparing again keeps the connections' folders.
    let dir = fresh_dir();
    prepare_instructions(&dir).unwrap();
    let run = dir.join("sessions").join(std::process::id().to_string());
    let open = session_folder(&dir, &SessionId::new(), 1);
    fs::create_dir_all(&open).unwrap();
    assert!(fs::remove_file(run.join(LOCK_FILE)).is_err());
    prepare_instructions(&dir).unwrap();
    assert!(open.is_dir());
    assert!(holds_run_lock(&dir));
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_run_folder_removed_while_its_lock_is_held_is_created_and_locked_anew() {
    // Another Partitur sweeping the folder holds the lock of this process's freshly created
    // lock file while it removes the run folder; this process waits, then finds the file it
    // opened gone from its place and creates the folder anew.
    let dir = fresh_dir();
    let run = dir.join("sessions").join(std::process::id().to_string());
    fs::create_dir_all(&run).unwrap();
    let probe = fs::File::create(run.join(LOCK_FILE)).unwrap();
    probe.lock().unwrap();
    let preparing = {
        let dir = dir.clone();
        std::thread::spawn(move || prepare_instructions(&dir))
    };
    std::thread::sleep(Duration::from_millis(5));
    fs::remove_dir_all(&run).unwrap();
    drop(probe);
    preparing.join().unwrap().unwrap();
    assert!(holds_run_lock(&dir));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_lock_file_is_in_place_only_while_it_is_the_file_at_its_path() {
    let dir = fresh_dir();
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LOCK_FILE);
    let file = fs::File::create(&path).unwrap();
    assert!(is_in_place(&file, &path).unwrap());
    fs::remove_file(&path).unwrap();
    assert!(!is_in_place(&file, &path).unwrap());
    // A file created in its place is another one.
    fs::write(&path, "").unwrap();
    assert!(!is_in_place(&file, &path).unwrap());
    // A path that cannot be read is an error.
    assert!(is_in_place(&file, &path.join("x")).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(windows)]
#[test]
fn a_lock_file_is_in_place_while_its_path_is_there() {
    let dir = fresh_dir();
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(LOCK_FILE);
    let file = open_own_lock(&path).unwrap();
    assert!(is_in_place(&file, &path).unwrap());
    // Opened without sharing its deletion, it can be neither removed nor replaced.
    assert!(fs::remove_file(&path).is_err());
    let other = dir.join("other");
    fs::write(&other, "").unwrap();
    assert!(fs::rename(&other, &path).is_err());
    assert!(is_in_place(&file, &path).unwrap());
    // A path that is not there holds no lock file.
    assert!(!is_in_place(&file, &dir.join("missing")).unwrap());
    // A path that cannot be read is an error.
    assert!(is_in_place(&file, &dir.join("a|b")).is_err());
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_run_folder_that_cannot_be_locked_fails_preparing() {
    let dir = fresh_dir();
    // A folder in the lock file's place cannot be opened as a file.
    let run = dir.join("sessions").join(std::process::id().to_string());
    fs::create_dir_all(run.join(LOCK_FILE)).unwrap();
    assert!(matches!(
        prepare_instructions(&dir),
        Err(AcpError::Instructions(_))
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn preparing_fails_when_the_folder_cannot_be_created() {
    let blocker = fresh_dir();
    fs::write(&blocker, "a file, not a folder").unwrap();
    let error = prepare_instructions(&blocker.join("agent-instructions")).unwrap_err();
    assert!(matches!(error, AcpError::Instructions(_)), "{error:?}");
    assert_eq!(error.to_string(), "failed to write Partitur's instructions");
    assert!(std::error::Error::source(&error).is_some());
    // So does a sessions folder that cannot be created.
    let no_room = fresh_dir();
    fs::create_dir_all(&no_room).unwrap();
    fs::write(no_room.join("sessions"), "a file, not a folder").unwrap();
    assert!(matches!(
        prepare_instructions(&no_room),
        Err(AcpError::Instructions(_))
    ));
    fs::remove_dir_all(no_room).unwrap();
    fs::remove_file(blocker).unwrap();
}

#[test]
fn an_old_shared_file_that_cannot_be_removed_is_no_error() {
    // A folder in the old file's place cannot be removed as a file.
    let dir = fresh_dir();
    fs::create_dir_all(dir.join(INSTRUCTIONS_FILE)).unwrap();
    prepare_instructions(&dir).unwrap();
    assert!(dir.join(INSTRUCTIONS_FILE).is_dir());
    assert!(dir.join("sessions").is_dir());
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_stale_entry_that_cannot_be_removed_is_no_error() {
    use std::os::unix::fs::PermissionsExt;
    // An entry in a folder that may not be changed stays, and preparing still succeeds.
    let dir = fresh_dir();
    let stuck = dir.join("sessions").join("old.1");
    fs::create_dir_all(&stuck).unwrap();
    fs::write(stuck.join("x"), "x").unwrap();
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o555)).unwrap();
    let removable = fs::remove_file(stuck.join("x")).is_ok();
    if !removable {
        prepare_instructions(&dir).unwrap();
        assert!(stuck.join("x").exists());
    }
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_session_folder_is_written_and_removed() {
    let dir = fresh_dir();
    prepare_instructions(&dir).unwrap();
    let folder = session_folder(&dir, &SessionId::new(), 4);
    let setup = SessionSetup {
        role: ToolRole::Child,
        instructions: "the session's text".to_owned(),
    };
    write_session_folder(&folder, &setup).unwrap();
    // The file holds the system text and the role's tool guide, whichever agent reads it.
    assert_eq!(
        fs::read_to_string(folder.join(INSTRUCTIONS_FILE)).unwrap(),
        format!("the session's text\n{}", tool_guide(ToolRole::Child))
    );
    remove_session_folder(&folder).unwrap();
    assert!(!folder.exists());
    // A folder that is gone already is no error.
    remove_session_folder(&folder).unwrap();
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_session_folder_that_cannot_be_written_or_removed_is_an_error() {
    let dir = fresh_dir();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("sessions"), "a file, not a folder").unwrap();
    let folder = session_folder(&dir, &SessionId::new(), 1);
    let setup = SessionSetup::for_role(ToolRole::Plain);
    assert!(write_session_folder(&folder, &setup).is_err());
    // Unix calls a path through a file no folder, an error; Windows calls it not found, so
    // there the folder is gone already.
    assert_eq!(remove_session_folder(&folder).is_err(), cfg!(unix));
    // A file that cannot be replaced fails too, and leaves nothing beside it.
    fs::remove_file(dir.join("sessions")).unwrap();
    fs::create_dir_all(folder.join(INSTRUCTIONS_FILE)).unwrap();
    assert!(write_session_folder(&folder, &setup).is_err());
    let left: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, [INSTRUCTIONS_FILE]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_a_file_that_is_there_and_stays_is_worth_a_warning() {
    let dir = fresh_dir();
    fs::create_dir_all(dir.join("folder")).unwrap();
    fs::write(dir.join("file"), "old").unwrap();
    assert!(remove_if_there(&dir.join("file")).is_none());
    assert!(!dir.join("file").exists());
    assert!(remove_if_there(&dir.join("missing")).is_none());
    assert!(remove_if_there(&dir.join("folder")).is_some());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_an_entry_that_is_there_and_stays_is_worth_a_warning() {
    let dir = fresh_dir();
    fs::create_dir_all(dir.join("folder").join("inner")).unwrap();
    fs::write(dir.join("file"), "old").unwrap();
    assert!(remove_any(&dir.join("folder")).is_none());
    assert!(!dir.join("folder").exists());
    assert!(remove_any(&dir.join("file")).is_none());
    assert!(!dir.join("file").exists());
    assert!(remove_any(&dir.join("missing")).is_none());
    // A path through a file is no entry that could be removed: Unix calls it no folder, an
    // error; Windows calls it not found, so there it is no entry at all.
    fs::write(dir.join("blocker"), "a file, not a folder").unwrap();
    assert_eq!(
        remove_any(&dir.join("blocker").join("x")).is_some(),
        cfg!(unix)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn every_instructions_folder_is_prepared_once_and_the_failed_ones_are_returned() {
    let good = fresh_dir();
    let blocker = fresh_dir();
    fs::write(&blocker, "a file, not a folder").unwrap();
    let bad = blocker.join("agent-instructions");
    let with = |dir: &Path| {
        Ok(Arc::new(AcpConfig {
            instructions_dir: Some(dir.to_path_buf()),
            ..AcpConfig::default()
        }))
    };
    let backends: Backends = HashMap::from([
        (BackendId::try_from("a").unwrap(), with(&good)),
        (BackendId::try_from("b").unwrap(), with(&good)),
        (BackendId::try_from("c").unwrap(), with(&bad)),
        (
            BackendId::try_from("d").unwrap(),
            Ok(Arc::new(AcpConfig::default())),
        ),
        (
            BackendId::try_from("e").unwrap(),
            Err(SessionFailure::Unresolved("missing".to_owned())),
        ),
    ]);
    assert_eq!(prepare_every_instructions(&backends), HashSet::from([bad]));
    assert!(good.join("sessions").is_dir());
    assert!(holds_run_lock(&good));
    let_go_of_run_lock(&good);
    fs::remove_dir_all(good).unwrap();
    fs::remove_file(blocker).unwrap();
}

#[test]
fn start_errors_name_what_failed() {
    let error = AcpError::Spawn(io::Error::other("no threads"));
    assert_eq!(error.to_string(), "failed to spawn the ACP runtime thread");
    assert!(std::error::Error::source(&error).is_some());

    let error = AcpError::Runtime(io::Error::other("no runtime"));
    assert_eq!(error.to_string(), "failed to build the ACP runtime");
    assert!(std::error::Error::source(&error).is_some());
}

#[test]
fn every_session_is_opened_with_the_url_the_lookup_gives_for_its_role() {
    let (commands, mut queued) = mpsc::unbounded_channel();
    // No runtime thread: the test reads the queued commands itself.
    let backend = AcpBackend {
        commands,
        connections: Connections::default(),
        tool_endpoint: Box::new(|session: &SessionId, role: ToolRole| ToolEndpoint {
            url: format!("http://tools/{session}/{role:?}"),
            token: format!("token of {session}"),
        }),
        thread: None,
        tools: None,
    };
    let orchestrator = SessionId::new();
    let cwd = Path::new("/work");
    backend
        .new_session(
            RequestId(1),
            orchestrator.clone(),
            &claude(),
            &at(cwd),
            SessionSetup::for_role(ToolRole::Orchestrator),
        )
        .unwrap();
    let plain = SessionId::new();
    backend
        .load_session(
            RequestId(2),
            plain.clone(),
            &claude(),
            &BackendSessionId::new("b"),
            &at(cwd),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .unwrap();
    let child = SessionId::new();
    backend
        .new_session(
            RequestId(3),
            child.clone(),
            &claude(),
            &at(cwd),
            SessionSetup::for_role(ToolRole::Child),
        )
        .unwrap();
    for (session, role) in [
        (orchestrator, "Orchestrator"),
        (plain, "Plain"),
        (child, "Child"),
    ] {
        assert!(matches!(
            queued.try_recv(),
            Ok(Command::Open { tools, .. })
                if tools.url == format!("http://tools/{session}/{role}")
                    && tools.token == format!("token of {session}")
        ));
    }
}

#[test]
fn the_backend_shows_its_connections_in_debug_output() {
    let (backend, _events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    assert!(format!("{backend:?}").starts_with("AcpBackend { connections: "));
    backend.shutdown();
}

/// The reason the backend [`claude`] failed to resolve in the deferred tests.
const NOT_ON_PATH: &str = "the adapter command x of backend claude is not on PATH";

/// A resolution where [`claude`] failed for [`NOT_ON_PATH`].
fn claude_not_on_path() -> Resolution {
    HashMap::from([(
        claude(),
        Err(SessionFailure::Unresolved(NOT_ON_PATH.to_owned())),
    )])
}

/// Queues creating `session` on [`claude`] with `request`.
fn create(backend: &AcpBackend, request: u64, session: &SessionId) {
    backend
        .new_session(
            RequestId(request),
            session.clone(),
            &claude(),
            &at("/work"),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .unwrap();
}

/// The event failing `request` for `session`, whose backend could not be resolved for
/// `reason`.
fn failed(request: u64, session: &SessionId, reason: &str) -> BackendEvent {
    BackendEvent::RequestFailed {
        request: RequestId(request),
        session: session.clone(),
        error: SessionFailure::Unresolved(reason.to_owned()),
    }
}

#[test]
fn a_backend_that_failed_to_resolve_fails_its_open_with_the_reason() {
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::start_deferred(
        claude_not_on_path,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    let session = SessionId::new();
    create(&backend, 1, &session);
    assert_eq!(
        next_event(&mut events),
        Some(failed(1, &session, NOT_ON_PATH))
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn shutdown_while_the_backends_resolve_does_not_wait_for_them() {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::start_deferred(
        move || {
            let _ = released.recv();
            claude_not_on_path()
        },
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    create(&backend, 1, &SessionId::new());
    let started = std::time::Instant::now();
    drop(backend);
    assert!(started.elapsed() < Duration::from_secs(1));
    // The held open was dropped, not failed.
    assert_eq!(next_event(&mut events), None);
    drop(release);
}

#[test]
fn opens_held_until_the_backends_resolve_run_in_order_without_closed_sessions() {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::start_deferred(
        move || {
            let _ = released.recv();
            claude_not_on_path()
        },
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    let (first, closed, last) = (SessionId::new(), SessionId::new(), SessionId::new());
    create(&backend, 1, &first);
    create(&backend, 2, &closed);
    create(&backend, 3, &last);
    backend.close_session(closed.clone()).unwrap();
    // The registry entry stands in for a connection the runtime forgets when it takes a close.
    // A second close, queued behind the first, shows that the runtime took both; only then are
    // the backends resolved.
    let (unheard, _inbox) = event_channel::unbounded();
    backend.connections.claim(closed.clone(), unheard);
    let session = closed.clone();
    backend.send(Command::Close { session }).unwrap();
    let waiting = std::time::Instant::now();
    while current(&backend.connections, &closed).is_some() {
        assert!(
            waiting.elapsed() < EVENT_TIMEOUT,
            "the close was never taken"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    release.send(()).unwrap();
    assert_eq!(
        next_event(&mut events),
        Some(failed(1, &first, NOT_ON_PATH))
    );
    assert_eq!(next_event(&mut events), Some(failed(3, &last, NOT_ON_PATH)));
    // Opens after the resolution are not held.
    let later = SessionId::new();
    create(&backend, 4, &later);
    assert_eq!(
        next_event(&mut events),
        Some(failed(4, &later, NOT_ON_PATH))
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn a_resolver_that_gave_up_leaves_every_backend_unconfigured() {
    let (resolved, resolution) = oneshot::channel();
    drop(resolved);
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::launch(
        resolution,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    let session = SessionId::new();
    create(&backend, 1, &session);
    assert_eq!(
        next_event(&mut events),
        Some(failed(1, &session, "backend claude is not configured"))
    );
    backend.shutdown();
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn a_backend_the_resolution_lacks_is_not_configured() {
    let (events_sender, mut events) = futures::channel::mpsc::unbounded();
    let backend = AcpBackend::start_deferred(
        Resolution::new,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
        events_sender,
    )
    .unwrap();
    let session = SessionId::new();
    create(&backend, 1, &session);
    assert_eq!(
        next_event(&mut events),
        Some(failed(1, &session, "backend claude is not configured"))
    );
    backend.shutdown();
}

#[test]
fn a_reconfigure_after_the_runtime_stopped_does_nothing() {
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let reconfigurer = backend.reconfigurer();
    let copy = reconfigurer.clone();
    backend.shutdown();
    reconfigurer.reconfigure(claude_not_on_path());
    copy.reconfigure(Resolution::new());
    assert_eq!(next_event(&mut events), None);
}

#[test]
fn a_reconfigure_prepares_the_new_instructions_folders_before_later_opens() {
    let dir = fresh_dir();
    let (backend, mut events) = AcpBackend::start(
        missing_agent(),
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let mut config = missing_agent().remove(&claude()).unwrap();
    config.instructions_dir = Some(dir.clone());
    backend
        .reconfigurer()
        .reconfigure(HashMap::from([(claude(), Ok(config))]));
    let session = SessionId::new();
    create(&backend, 1, &session);
    // The adapter cannot start, so the open fails; the folder was prepared before it ran.
    assert!(matches!(
        next_event(&mut events),
        Some(BackendEvent::RequestFailed {
            request: RequestId(1),
            ..
        })
    ));
    // Preparing locked this process's run folder in it.
    assert!(holds_run_lock(&dir));
    backend.shutdown();
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_poisoned_lock_still_yields_its_data() {
    let mutex = Arc::new(Mutex::new(1));
    let poisoner = Arc::clone(&mutex);
    let _ = std::thread::spawn(move || {
        let _guard = poisoner.lock().unwrap();
        panic!("poison the lock");
    })
    .join();
    assert!(mutex.is_poisoned());
    assert_eq!(*lock(&mutex), 1);
}

#[test]
fn a_session_folder_comes_with_geminis_files() {
    let dir = fresh_dir().join("agent-instructions");
    prepare_instructions(&dir).unwrap();
    for role in [ToolRole::Plain, ToolRole::Orchestrator, ToolRole::Child] {
        let folder = session_folder(&dir, &SessionId::new(), 1);
        write_session_folder(&folder, &SessionSetup::for_role(role)).unwrap();
        let settings: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join("gemini-settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            settings["context"]["includeDirectories"],
            serde_json::json!([folder.to_str().unwrap()])
        );
        let policy = fs::read_to_string(folder.join("gemini-policy.toml")).unwrap();
        assert_eq!(
            policy,
            crate::agent::gemini::policy_content(role),
            "{role:?}"
        );
        if role == ToolRole::Orchestrator {
            assert!(policy.contains(r#"decision = "deny""#));
        }
    }
    let_go_of_run_lock(&dir);
    fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

#[test]
fn platform_settings_are_used_only_when_they_are_a_json_object() {
    let path = Path::new("/etc/gemini-cli/settings.json");
    let parse = |read| platform_settings(path, read);
    assert_eq!(parse(Err(io::ErrorKind::NotFound.into())), None);
    assert_eq!(parse(Err(io::ErrorKind::PermissionDenied.into())), None);
    assert_eq!(parse(Ok(b"{not json".to_vec())), None);
    assert_eq!(parse(Ok(b"[1]".to_vec())), None);
    assert_eq!(
        parse(Ok(br#"{"general": 1}"#.to_vec())),
        Some(serde_json::json!({"general": 1}))
    );
}

#[test]
fn only_a_missing_platform_settings_file_goes_unmentioned() {
    assert_eq!(settings_in(Err(io::ErrorKind::NotFound.into())), Ok(None));
    let unreadable = settings_in(Err(io::ErrorKind::PermissionDenied.into()));
    assert!(unreadable.unwrap_err().starts_with("cannot be read: "));
    assert_eq!(
        settings_in(Ok(b"[1]".to_vec())),
        Err("are no JSON object".to_owned())
    );
    assert!(
        settings_in(Ok(b"{not json".to_vec()))
            .unwrap_err()
            .starts_with("are no JSON: ")
    );
}

#[test]
fn only_a_toml_file_in_the_admin_policies_folder_counts() {
    let dir = fresh_dir();
    assert!(!admin_policies_in(&dir));
    fs::create_dir_all(dir.join("folder.toml")).unwrap();
    fs::write(dir.join("notes.txt"), "").unwrap();
    fs::write(dir.join("toml"), "").unwrap();
    assert!(!admin_policies_in(&dir));
    assert!(!warn_of_admin_policies(&dir));
    fs::write(dir.join("admin.toml"), "").unwrap();
    assert!(admin_policies_in(&dir));
    assert!(warn_of_admin_policies(&dir));
    fs::remove_dir_all(dir).unwrap();
}

/// A live reporter of a new session that keeps the token `abc123` out of what it reports,
/// with the session and the receiver of its events, the one that made it live taken off.
fn keeping_a_token() -> (
    Reporter,
    SessionId,
    futures::channel::mpsc::UnboundedReceiver<BackendEvent>,
) {
    let (events, mut received) = futures::channel::mpsc::unbounded();
    let session = SessionId::new();
    let tools = ToolEndpoint {
        url: "http://127.0.0.1:9/s".to_owned(),
        token: "abc123".to_owned(),
    };
    let reporter = Connections::default()
        .claim(session.clone(), events)
        .keeping(&tools);
    assert!(reporter.go_live(notice(&session, "live")));
    assert_eq!(received.try_recv().ok(), Some(notice(&session, "live")));
    (reporter, session, received)
}

#[test]
fn an_update_that_names_the_sessions_token_is_reported_without_it() {
    let (reporter, session, mut received) = keeping_a_token();

    reporter.update(AgentUpdate::AgentText(
        "my tools are at http://127.0.0.1:9/s/abc123 (Bearer abc123)".to_owned(),
    ));

    assert_eq!(
        received.try_recv().ok(),
        Some(BackendEvent::Update {
            session,
            update: AgentUpdate::AgentText(
                "my tools are at http://127.0.0.1:9/s/<token> (Bearer <token>)".to_owned()
            ),
        })
    );
}

#[test]
fn an_update_without_the_token_is_reported_as_it_is() {
    let (reporter, session, mut received) = keeping_a_token();

    reporter.update(AgentUpdate::AgentText("abc12 and 3".to_owned()));

    assert_eq!(
        received.try_recv().ok(),
        Some(BackendEvent::Update {
            session,
            update: AgentUpdate::AgentText("abc12 and 3".to_owned()),
        })
    );
}

#[test]
fn the_event_that_makes_a_session_live_is_reported_without_the_token() {
    let (events, mut received) = futures::channel::mpsc::unbounded();
    let session = SessionId::new();
    let tools = ToolEndpoint {
        url: "http://127.0.0.1:9/s".to_owned(),
        token: "abc123".to_owned(),
    };
    let reporter = Connections::default()
        .claim(session.clone(), events)
        .keeping(&tools);

    assert!(reporter.go_live(notice(&session, "opened with abc123")));

    assert_eq!(
        received.try_recv().ok(),
        Some(notice(&session, "opened with <token>"))
    );
}

#[test]
fn a_failure_that_names_the_sessions_token_is_reported_without_it() {
    let (reporter, session, mut received) = keeping_a_token();
    let failed = |text: &str| BackendEvent::SessionClosed {
        session: session.clone(),
        error: SessionFailure::RequestFailed(text.to_owned()),
    };

    reporter.retire(|_| {
        Some(failed(
            "Process exited with 1: cannot reach http://127.0.0.1:9/s/abc123",
        ))
    });

    assert_eq!(
        received.try_recv().ok(),
        Some(failed(
            "Process exited with 1: cannot reach http://127.0.0.1:9/s/<token>"
        ))
    );
}

/// Endpoints that record which sessions they were told to forget.
#[derive(Clone, Default)]
struct Forgetful(Arc<Mutex<Vec<SessionId>>>);

impl ToolEndpoints for Forgetful {
    fn endpoint(&self, _: &SessionId, _: ToolRole) -> ToolEndpoint {
        ToolEndpoint::default()
    }

    fn forget(&self, session: &SessionId) {
        lock(&self.0).push(session.clone());
    }
}

#[test]
fn closing_a_session_forgets_its_token_before_the_close_is_queued() {
    let (commands, mut queued) = mpsc::unbounded_channel();
    let endpoints = Forgetful::default();
    // No runtime thread: the test reads the queued commands itself.
    let backend = AcpBackend {
        commands,
        connections: Connections::default(),
        tool_endpoint: Box::new(endpoints.clone()),
        thread: None,
        tools: None,
    };
    let session = SessionId::new();
    backend
        .new_session(
            RequestId(1),
            session.clone(),
            &claude(),
            &at("/work"),
            SessionSetup::for_role(ToolRole::Plain),
        )
        .unwrap();
    assert!(lock(&endpoints.0).is_empty(), "an open forgot a token");

    backend.close_session(session.clone()).unwrap();

    assert_eq!(*lock(&endpoints.0), std::slice::from_ref(&session));
    assert!(matches!(queued.try_recv(), Ok(Command::Open { .. })));
    assert!(matches!(
        queued.try_recv(),
        Ok(Command::Close { session: closed }) if closed == session
    ));
}

#[test]
fn a_session_is_silent_as_soon_as_its_close_returns() {
    let (events, mut inbox) = event_channel::unbounded();
    let connections = Connections::default();
    let session = SessionId::new();
    let reported = live(&connections, &session, &events);
    let _ = inbox.try_recv();
    let being_opened = SessionId::new();
    let unreported = connections.claim(being_opened.clone(), events);
    // No runtime thread: the closes stay queued.
    let (commands, mut queued) = mpsc::unbounded_channel();
    let backend = AcpBackend {
        commands,
        connections: connections.clone(),
        tool_endpoint: Box::new(Forgetful::default()),
        thread: None,
        tools: None,
    };

    backend.close_session(session.clone()).unwrap();
    backend.close_session(being_opened.clone()).unwrap();

    reported.update(AgentUpdate::Notice("late".into()));
    reported.retire(|_| Some(notice(&session, "ended")));
    assert!(!unreported.go_live(notice(&being_opened, "created")));
    unreported.retire(|_| Some(notice(&being_opened, "failed")));
    assert!(inbox.try_recv().is_err());
    assert_eq!(
        backend.cancel(session.clone()),
        Err(BackendError::UnknownSession(session))
    );
    assert!(matches!(queued.try_recv(), Ok(Command::Close { .. })));
}

#[test]
fn a_failure_that_ends_with_part_of_the_token_is_reported_without_it() {
    let token = "f579b374c9294b699c653747fbdeb8ed0e678861a5f249f683c207205283aebe";
    let (events, mut received) = futures::channel::mpsc::unbounded();
    let session = SessionId::new();
    let tools = ToolEndpoint {
        url: "http://127.0.0.1:9/s".to_owned(),
        token: token.to_owned(),
    };
    let reporter = Connections::default()
        .claim(session.clone(), events)
        .keeping(&tools);
    let failed = |text: String| BackendEvent::SessionClosed {
        session: session.clone(),
        error: SessionFailure::RequestFailed(text),
    };

    reporter.retire(|_| {
        Some(failed(format!(
            "cut: http://127.0.0.1:9/s/{}",
            &token[..30]
        )))
    });

    assert_eq!(
        received.try_recv().ok(),
        Some(failed("cut: http://127.0.0.1:9/s/<token>".to_owned()))
    );
}
