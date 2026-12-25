#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures::channel::mpsc::{UnboundedSender, unbounded};
use partitur_core::testing::{
    Call, GitOp, MemoryFiles, MemoryGit, RecordingBackend, RecordingReply, at, single_claude,
};
use partitur_core::{
    AgentUpdate, BackendError, BackendId, BackendSessionId, ConfigId, ConfigValueId, Diff,
    DiffLine, FileDiff, FileStatus, FilesAnswer, FilesError, FilesQuery, FilesRequestId, GitAnswer,
    GitError, GitQuery, GitRequestId, GitStep, Hunk, LineKind, MachinePath, PartiturTool, PeerTool,
    PermissionId, PermissionOptionId, ProjectId, PromptContent, RequestId, SessionFailure,
    SessionId, SessionSetup, StopReason, ToolCallId, ToolContent, ToolKind, ToolRole,
};
use quinn::ConnectionError;
use thiserror::Error;
use tokio::sync::oneshot;

use super::*;
use crate::hello::HelloError;
use crate::message::{CallId, OpeningId, SessionCommand, SessionReport};
use crate::test_support::{Pair, Stream, TestLaptop, accepted, pair, until, within};

const VERSION: &str = "0.9.0";

/// A [`RecordingBackend`] that tells on which thread it was dropped.
struct WatchedBackend {
    inner: RecordingBackend,
    dropped: Option<oneshot::Sender<Option<String>>>,
}

impl Drop for WatchedBackend {
    fn drop(&mut self) {
        let thread = std::thread::current().name().map(str::to_owned);
        if let Some(dropped) = self.dropped.take() {
            let _ = dropped.send(thread);
        }
    }
}

impl Backend for WatchedBackend {
    fn new_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.inner
            .new_session(request, session, backend, cwd, setup)
    }

    fn load_session(
        &self,
        request: RequestId,
        session: SessionId,
        backend: &BackendId,
        backend_session: &BackendSessionId,
        cwd: &MachinePath,
        setup: SessionSetup,
    ) -> Result<(), BackendError> {
        self.inner
            .load_session(request, session, backend, backend_session, cwd, setup)
    }

    fn prompt(&self, session: SessionId, content: Vec<PromptContent>) -> Result<(), BackendError> {
        self.inner.prompt(session, content)
    }

    fn cancel(&self, session: SessionId) -> Result<(), BackendError> {
        self.inner.cancel(session)
    }

    fn close_session(&self, session: SessionId) -> Result<(), BackendError> {
        self.inner.close_session(session)
    }

    fn set_config(
        &self,
        session: SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), BackendError> {
        self.inner.set_config(session, option, value)
    }

    fn respond_permission(
        &self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), BackendError> {
        self.inner.respond_permission(session, permission, option)
    }
}

/// The test's hold on the ports made for one connection.
struct Side {
    backend: RecordingBackend,
    git: MemoryGit,
    files: MemoryFiles,
    notes: ToolNotes,
    html: HtmlOffer,
    events: UnboundedSender<BackendEvent>,
    git_events: UnboundedSender<GitEvent>,
    files_events: UnboundedSender<FilesEvent>,
    calls: UnboundedSender<ToolCall>,
    /// Gets the name of the thread the backend was dropped on.
    dropped: oneshot::Receiver<Option<String>>,
}

impl Side {
    /// Waits until the ports were dropped, which the thread of the connections must not do.
    async fn assert_dropped(self) {
        let thread = within(self.dropped).await.unwrap();
        assert_ne!(thread.as_deref(), Some(THREAD_NAME));
    }

    fn report(&self, event: BackendEvent) {
        self.events.unbounded_send(event).unwrap();
    }

    /// Lets the session's agent call a tool. Returns the call's reply.
    fn call(&self, session: &SessionId) -> Arc<RecordingReply> {
        let reply = RecordingReply::new();
        self.calls
            .unbounded_send(ToolCall {
                session: session.clone(),
                tool: list_sessions(),
                reply: reply.clone(),
            })
            .unwrap();
        reply
    }
}

fn facts() -> HostFacts {
    let (backends, default) = single_claude();
    HostFacts {
        home: Some(at("/home/pc")),
        temp_dirs: vec![at("/tmp")],
        backends,
        default,
    }
}

/// In-memory ports and the test's hold on them.
fn ports() -> (HostPorts, Side) {
    let backend = RecordingBackend::new();
    let (git, files) = (MemoryGit::new(), MemoryFiles::new());
    let (notes, html) = (ToolNotes::default(), HtmlOffer::default());
    let (events, backend_events) = unbounded();
    let (git_sender, git_events) = unbounded();
    let (files_sender, files_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    let (dropping, dropped) = oneshot::channel();
    let ports = HostPorts {
        backend: Box::new(WatchedBackend {
            inner: backend.clone(),
            dropped: Some(dropping),
        }),
        git: Box::new(git.clone()),
        files: Box::new(files.clone()),
        notes: notes.clone(),
        html: html.clone(),
        facts: facts(),
        backend_events,
        git_events,
        files_events,
        tool_calls,
    };
    let side = Side {
        backend,
        git,
        files,
        notes,
        html,
        events,
        git_events: git_sender,
        files_events: files_sender,
        calls,
        dropped,
    };
    (ports, side)
}

/// Why ports do not start in a test, and the cause of that.
#[derive(Debug, Error)]
#[error("cannot start the agents")]
struct NoAgents(#[source] std::io::Error);

/// A host under test, whose ports are [`ports`].
struct TestHost {
    server: Server,
    identity: ServerIdentity,
    /// The test's hold on the ports of each connection, in the order they were made.
    sides: tokio::sync::mpsc::UnboundedReceiver<Side>,
}

impl TestHost {
    fn start() -> Self {
        Self::with_limits(Limits::default())
    }

    fn with_limits(limits: Limits) -> Self {
        let (told, sides) = tokio::sync::mpsc::unbounded_channel();
        let make = move || {
            let (ports, side) = ports();
            told.send(side).unwrap();
            Ok::<_, NoAgents>(ports)
        };
        let identity = ServerIdentity::generate().unwrap();
        Self {
            server: serving(&identity, make, limits),
            identity,
            sides,
        }
    }

    /// A laptop that was greeted, its control stream and the test's hold on its ports.
    async fn greeted(&mut self) -> (TestLaptop, Stream, Side) {
        let laptop = self.connect().await;
        let mut control = laptop.greet(VERSION).await.unwrap();
        assert_eq!(control.next::<Facts>().await, Facts(facts()));
        (laptop, control, self.side().await)
    }

    async fn connect(&self) -> TestLaptop {
        connect(&self.server, &self.identity).await
    }

    async fn side(&mut self) -> Side {
        within(self.sides.recv()).await.unwrap()
    }
}

fn serving<E: Error + Send + 'static>(
    identity: &ServerIdentity,
    ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
    limits: Limits,
) -> Server {
    let listen = "127.0.0.1:0".parse().unwrap();
    let version = VERSION.parse().unwrap();
    Server::start_within(listen, identity, version, ports, limits).unwrap()
}

async fn connect(server: &Server, identity: &ServerIdentity) -> TestLaptop {
    TestLaptop::connect(server.address(), identity.certificate())
        .await
        .unwrap()
}

fn list_sessions() -> PartiturTool {
    PartiturTool::Peers(PeerTool::ListSessions)
}

fn new(opening: u64) -> SessionCommand {
    SessionCommand::New {
        opening: OpeningId(opening),
        request: RequestId(7),
        backend: BackendId::try_from("claude").unwrap(),
        cwd: at("/w"),
        setup: SessionSetup::for_role(ToolRole::Plain),
    }
}

fn load(opening: u64) -> SessionCommand {
    SessionCommand::Load {
        opening: OpeningId(opening),
        request: RequestId(8),
        backend: BackendId::try_from("claude").unwrap(),
        backend_session: BackendSessionId::new("b-1"),
        cwd: at("/w"),
        setup: SessionSetup::for_role(ToolRole::Plain),
    }
}

fn text(session: &SessionId, text: &str) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::AgentText(text.into()),
    }
}

/// The stream of `session`, which was opened on it.
async fn opened(laptop: &TestLaptop, session: &SessionId) -> Stream {
    let mut lane = laptop.lane(session).await;
    lane.send(&new(1)).await;
    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Opening(OpeningId(1))
    );
    lane
}

#[tokio::test]
async fn a_session_runs_over_its_lane() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();

    let mut lane = opened(&laptop, &session).await;
    let reported = [
        BackendEvent::SessionCreated {
            request: RequestId(7),
            session: session.clone(),
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        },
        text(&session, "hello"),
        BackendEvent::ToolReported {
            session: session.clone(),
            tool: list_sessions(),
        },
        BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::TurnEnded(StopReason::EndTurn),
        },
    ];
    for event in &reported {
        side.report(event.clone());
    }

    assert_eq!(
        side.backend.calls(),
        [Call::NewSession {
            request: RequestId(7),
            session: session.clone(),
            backend: BackendId::try_from("claude").unwrap(),
            cwd: at("/w"),
            role: ToolRole::Plain,
        }]
    );
    for event in reported {
        assert_eq!(
            lane.next::<SessionReport>().await,
            SessionReport::Event(event)
        );
    }

    // The stream goes on over a close and a new open.
    lane.send(&SessionCommand::Close).await;
    lane.send(&new(2)).await;
    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Opening(OpeningId(2))
    );
    side.report(text(&session, "again"));
    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Event(text(&session, "again"))
    );
}

/// An opening's mark is all that tells the laptop which opening a report belongs to. The step
/// that runs a command is called here directly, since the task that serves a connection may take
/// what waits in the channels before the commands or after them.
#[tokio::test]
async fn a_closed_sessions_last_reports_come_before_its_next_opening() {
    for again in [new(2), load(2)] {
        let Pair { host, laptop } = pair().await;
        let (reports, _commands) = host.open_bi().await.unwrap();
        let (ports, side) = ports();
        let mut served = Served::new(host, ports, MAX_MESSAGE);
        let session = SessionId::new();
        let command = |command| Received::Command {
            session: session.clone(),
            command,
        };
        let opened = Received::Opened {
            session: session.clone(),
            reports,
        };
        served.take(opened).unwrap();
        served.take(command(new(1))).unwrap();

        let ended = BackendEvent::SessionClosed {
            session: session.clone(),
            error: SessionFailure::AgentExited,
        };
        side.report(text(&session, "last words"));
        side.report(ended.clone());
        let _reply = side.call(&session);
        served.take(command(SessionCommand::Close)).unwrap();
        served.take(command(again)).unwrap();
        served.report(text(&session, "hello again"));

        let (_send, mut recv) = accepted(&laptop).await;
        for report in [
            SessionReport::Opening(OpeningId(1)),
            SessionReport::Event(text(&session, "last words")),
            SessionReport::Event(ended),
            SessionReport::Call {
                call: CallId(0),
                tool: list_sessions(),
            },
            SessionReport::Opening(OpeningId(2)),
            SessionReport::Event(text(&session, "hello again")),
        ] {
            let read = within(next::<SessionReport>(&mut recv)).await.unwrap();
            assert_eq!(read, report);
        }
        assert_eq!(side.backend.calls().len(), 3);
    }
}

#[tokio::test]
async fn a_call_is_answered_through_its_lane() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&laptop, &session).await;

    let reply = side.call(&session);

    let SessionReport::Call { call, tool } = lane.next().await else {
        panic!("no call");
    };
    assert_eq!(tool, list_sessions());
    for answer in ["first", "second"] {
        let answer = Ok(answer.to_owned());
        lane.send(&SessionCommand::Answer { call, answer }).await;
    }
    // Once the backend has this command, both answers were read.
    lane.send(&SessionCommand::Cancel).await;
    until(|| side.backend.calls().len() == 2).await;
    assert_eq!(reply.answers(), [Ok("first".to_owned())]);
}

#[tokio::test]
async fn a_caller_that_stopped_waiting_is_reported() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&laptop, &session).await;
    let reply = side.call(&session);
    let SessionReport::Call { call, .. } = lane.next().await else {
        panic!("no call");
    };

    reply.give_up();

    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Abandoned { call }
    );
}

#[tokio::test]
async fn a_git_answer_comes_on_a_stream_of_its_own() {
    let mut host = TestHost::start();
    let (laptop, mut control, side) = host.greeted().await;
    side.git.set_head("/w", "abc");

    control
        .send(&ToHost::GitQuery {
            request: GitRequestId(1),
            queries: vec![GitQuery::Head(at("/w"))],
        })
        .await;
    until(|| side.git.waiting() == 1).await;
    for event in side.git.answer() {
        side.git_events.unbounded_send(event).unwrap();
    }

    assert_eq!(
        laptop.answer().await,
        Answer::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Ok(GitAnswer::Commit("abc".into()))],
        })
    );

    side.git.fail_next(GitOp::Fetch, "/w");
    control.send(&fetch(2)).await;
    until(|| side.git.waiting() == 1).await;
    for event in side.git.answer() {
        side.git_events.unbounded_send(event).unwrap();
    }

    let answer = laptop.answer().await;
    assert!(
        matches!(
            answer,
            Answer::Git(GitEvent::Ran {
                request: GitRequestId(2),
                done: 0,
                result: Err(GitError::Failed { .. }),
            })
        ),
        "{answer:?}"
    );
}

fn fetch(request: u64) -> ToHost {
    ToHost::GitRun {
        request: GitRequestId(request),
        steps: vec![GitStep::Fetch {
            repository: at("/w"),
            remote: "origin".into(),
        }],
    }
}

#[tokio::test]
async fn a_request_git_does_not_take_is_answered_with_its_error() {
    let mut host = TestHost::start();
    let (laptop, mut control, side) = host.greeted().await;
    let refused = |answer: &Result<_, GitError>| matches!(answer, Err(GitError::Unavailable(_)));

    side.git.refuse_next_request();
    control
        .send(&ToHost::GitQuery {
            request: GitRequestId(1),
            queries: vec![GitQuery::Head(at("/w")), GitQuery::Changes(at("/w"))],
        })
        .await;
    let Answer::Git(GitEvent::Answered { request, answers }) = laptop.answer().await else {
        panic!("no answer to the queries");
    };
    assert_eq!((request, answers.len()), (GitRequestId(1), 2));
    assert!(answers.iter().all(refused), "{answers:?}");

    side.git.refuse_next_request();
    control.send(&fetch(2)).await;
    let answer = laptop.answer().await;
    assert!(
        matches!(
            answer,
            Answer::Git(GitEvent::Ran {
                request: GitRequestId(2),
                done: 0,
                result: Err(GitError::Unavailable(_)),
            })
        ),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_files_answer_comes_on_a_stream_of_its_own() {
    let mut host = TestHost::start();
    let (laptop, mut control, side) = host.greeted().await;
    side.files.add_file("/w/a", "rules");

    control
        .send(&ToHost::Files {
            request: FilesRequestId(1),
            queries: vec![FilesQuery::Read(at("/w/a"))],
        })
        .await;
    until(|| side.files.waiting() == 1).await;
    for event in side.files.answer() {
        side.files_events.unbounded_send(event).unwrap();
    }

    assert_eq!(
        laptop.answer().await,
        Answer::Files(FilesEvent::Answered {
            request: FilesRequestId(1),
            answers: vec![Ok(FilesAnswer::Read(Some("rules".into())))],
        })
    );
}

#[tokio::test]
async fn notes_and_the_html_offer_reach_the_hosts_tools() {
    let mut host = TestHost::start();
    let (_laptop, mut control, side) = host.greeted().await;
    let session = SessionId::new();
    assert!(!side.html.enabled());

    let notes = [(session.clone(), "Backends: a.".to_owned())].into();
    control.send(&ToHost::Notes(notes)).await;
    control.send(&ToHost::HtmlOffered).await;

    until(|| side.html.enabled()).await;
    assert_eq!(side.notes.note(&session).as_deref(), Some("Backends: a."));
}

#[tokio::test]
async fn a_permission_passes_a_large_diff() {
    const SIZE: usize = 64 * 1024 * 1024;
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&laptop, &session).await;
    let diff = GitEvent::Answered {
        request: GitRequestId(1),
        answers: vec![Ok(GitAnswer::Diff(one_line_diff("x".repeat(SIZE))))],
    };

    let small = GitEvent::Answered {
        request: GitRequestId(0),
        answers: Vec::new(),
    };
    side.git_events.unbounded_send(small.clone()).unwrap();
    assert_eq!(laptop.answer().await, Answer::Git(small));

    side.git_events.unbounded_send(diff.clone()).unwrap();
    // Answers arrive, as the small one shows. This one only takes longer to write as JSON, on a
    // busy machine much longer.
    let coming = laptop.connection.accept_uni();
    let coming = tokio::time::timeout(Duration::from_secs(60), coming).await;
    let mut unread = coming.unwrap().unwrap();
    let asked = BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::PermissionRequested {
            id: PermissionId(3),
            tool_call_id: ToolCallId::new("t-1"),
            title: "Run it".into(),
            kind: ToolKind::Execute,
            options: Vec::new(),
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: Some("make".into()),
        },
    };
    side.report(asked.clone());
    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Event(asked)
    );
    let option = Some(PermissionOptionId::new("allow"));
    lane.send(&SessionCommand::RespondPermission {
        permission: PermissionId(3),
        option: option.clone(),
    })
    .await;
    until(|| side.backend.calls().len() == 2).await;
    assert_eq!(
        side.backend.calls().last(),
        Some(&Call::RespondPermission {
            session,
            permission: PermissionId(3),
            option,
        })
    );

    let mut frame = Vec::new();
    let mut chunk = vec![0; 1024 * 1024];
    // The whole diff may take long on a busy machine, so the limit is on each piece of it.
    while let Some(size) = within(unread.read(&mut chunk)).await.unwrap() {
        frame.extend_from_slice(&chunk[..size]);
    }
    let answer: Option<Answer> = read(&mut frame.as_slice(), MAX_MESSAGE).await.unwrap();
    assert!(answer == Some(Answer::Git(diff)), "the diff changed");
}

fn one_line_diff(text: String) -> Diff {
    Diff {
        files: vec![FileDiff {
            path: "a".into(),
            old_path: None,
            status: FileStatus::Added,
            binary: false,
            hunks: vec![Hunk {
                header: "@@ -0,0 +1 @@".into(),
                lines: vec![DiffLine {
                    kind: LineKind::Added,
                    old: None,
                    new: Some(1),
                    text,
                }],
            }],
            added: 1,
            removed: 0,
        }],
    }
}

#[tokio::test]
async fn an_answer_that_is_too_large_is_an_error_answer() {
    let mut host = TestHost::with_limits(Limits {
        answer: 500,
        ..Limits::default()
    });
    let (laptop, _control, side) = host.greeted().await;
    let long = GitAnswer::Commit("x".repeat(500));

    side.git_events
        .unbounded_send(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Ok(long), Ok(GitAnswer::Changes(0))],
        })
        .unwrap();

    let too_large = || {
        Err(GitError::Unavailable(
            "the answer is too large to send".into(),
        ))
    };
    assert_eq!(
        laptop.answer().await,
        Answer::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![too_large(), too_large()],
        })
    );
}

#[tokio::test]
async fn the_host_keeps_out_of_the_laptops_files() {
    let mut host = TestHost::start();
    let (laptop, mut control, side) = host.greeted().await;
    let queries = [
        FilesQuery::Settings(ProjectId::new()),
        FilesQuery::KeepImage {
            source: at("/w/a.png"),
            dir: "/kept".into(),
        },
        FilesQuery::StoreImage {
            source: at("/w/a.png"),
            dir: "/kept".into(),
            picture: partitur_core::PictureBytes::new(vec![1]),
        },
    ];

    for (request, query) in (1..).map(FilesRequestId).zip(queries) {
        control
            .send(&ToHost::Files {
                request,
                queries: vec![query],
            })
            .await;

        let Answer::Files(FilesEvent::Answered {
            request: answered,
            answers,
        }) = laptop.answer().await
        else {
            panic!("no answer of the files");
        };
        assert_eq!(answered, request);
        assert!(
            matches!(answers.as_slice(), [Err(FilesError::Unavailable(_))]),
            "{answers:?}"
        );
    }
    assert!(side.files.queries().is_empty());
}

#[tokio::test]
async fn a_command_for_an_unopened_session_ends_nothing() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    side.backend
        .fail_next_call_with(BackendError::UnknownSession(session.clone()));

    let mut lane = laptop.lane(&session).await;
    lane.send(&SessionCommand::Prompt(vec![PromptContent::Text(
        "go".into(),
    )]))
    .await;
    lane.send(&new(1)).await;

    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Opening(OpeningId(1))
    );
    until(|| side.backend.calls().len() == 2).await;
}

#[tokio::test]
async fn what_concerns_a_session_without_a_lane_is_dropped() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let (known, unknown) = (SessionId::new(), SessionId::new());
    let mut lane = opened(&laptop, &known).await;

    side.report(text(&unknown, "for nobody"));
    let nobody = Arc::downgrade(&side.call(&unknown));
    side.report(text(&known, "for the laptop"));

    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Event(text(&known, "for the laptop"))
    );
    until(|| nobody.strong_count() == 0).await;
}

#[tokio::test]
async fn reports_are_written_in_order_until_there_are_no_more() {
    let Pair { host, laptop } = pair().await;
    let (reports, to_write) = mpsc::unbounded_channel();
    for opening in 1..=3 {
        let report = SessionReport::Opening(OpeningId(opening));
        reports.send(report).unwrap();
    }
    drop(reports);
    let (send, _recv) = host.open_bi().await.unwrap();

    within(write_reports(send, to_write)).await.unwrap();

    let (_send, mut recv) = accepted(&laptop).await;
    for opening in 1..=3 {
        assert_eq!(
            within(next::<SessionReport>(&mut recv)).await.unwrap(),
            SessionReport::Opening(OpeningId(opening))
        );
    }
    let end = within(next::<SessionReport>(&mut recv)).await;
    assert!(matches!(end, Err(Ended::StreamFinished)), "{end:?}");
}

/// An event with a path that is not text cannot be written as JSON.
#[cfg(unix)]
#[tokio::test]
async fn a_report_that_cannot_be_sent_is_left_out() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&laptop, &session).await;

    side.report(BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: None,
            kind: None,
            status: None,
            content: Some(vec![ToolContent::Diff {
                path: OsStr::from_bytes(b"/w/\xff").into(),
                old: None,
                new: String::new(),
            }]),
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        },
    });
    side.report(text(&session, "next"));

    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Event(text(&session, "next"))
    );
}

#[tokio::test]
async fn a_message_that_is_not_understood_ends_the_connection() {
    let mut host = TestHost::start();
    let unknown = serde_json::json!({"Explode": "secret"});

    let (laptop, mut control, side) = host.greeted().await;
    control.send(&unknown).await;
    assert_eq!(
        laptop.closed().await,
        "a message cannot be written or read as JSON"
    );
    side.assert_dropped().await;

    let (laptop, _control, side) = host.greeted().await;
    let mut lane = opened(&laptop, &SessionId::new()).await;
    lane.send(&unknown).await;
    assert_eq!(
        laptop.closed().await,
        "a message cannot be written or read as JSON"
    );
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_second_lane_for_a_session_ends_the_connection() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let _first = opened(&laptop, &session).await;

    let _second = laptop.lane(&session).await;

    assert_eq!(
        laptop.closed().await,
        format!("session {session} has a stream already")
    );
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_stream_that_ends_ends_the_connection() {
    let mut host = TestHost::start();

    let (laptop, mut control, side) = host.greeted().await;
    control.send.finish().unwrap();
    assert_eq!(
        laptop.closed().await,
        "a stream ended that lasts as long as the connection"
    );
    side.assert_dropped().await;

    let (laptop, _control, side) = host.greeted().await;
    let mut lane = opened(&laptop, &SessionId::new()).await;
    lane.send.finish().unwrap();
    assert_eq!(
        laptop.closed().await,
        "a stream ended that lasts as long as the connection"
    );
    side.assert_dropped().await;
}

/// A laptop that does not take a session's reports any more cannot be told what its agent does.
#[tokio::test]
async fn a_lane_the_laptop_stops_reading_ends_the_connection() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&laptop, &session).await;

    lane.recv.stop(0u8.into()).unwrap();
    // The host learns of it when it writes, or a moment after.
    until(|| {
        let _ = side.events.unbounded_send(text(&session, "more"));
        laptop.connection.close_reason().is_some()
    })
    .await;

    assert!(!laptop.closed().await.is_empty());
    side.assert_dropped().await;
}

/// An answer the laptop does not want is only that answer's end.
#[tokio::test]
async fn an_answer_the_laptop_stops_ends_nothing() {
    let mut host = TestHost::start();
    let (laptop, _control, side) = host.greeted().await;
    let commit = |request, size| GitEvent::Answered {
        request: GitRequestId(request),
        answers: vec![Ok(GitAnswer::Commit("x".repeat(size)))],
    };

    // More than fits into the stream before the laptop reads, so the host still writes.
    side.git_events
        .unbounded_send(commit(1, 4 * 1024 * 1024))
        .unwrap();
    let mut unwanted = within(laptop.connection.accept_uni()).await.unwrap();
    unwanted.stop(0u8.into()).unwrap();
    side.git_events.unbounded_send(commit(2, 1)).unwrap();

    assert_eq!(laptop.answer().await, Answer::Git(commit(2, 1)));
}

#[tokio::test]
async fn a_lost_connection_ends_the_hosts_agents() {
    let mut host = TestHost::start();
    let (laptop, control, side) = host.greeted().await;
    let lane = opened(&laptop, &SessionId::new()).await;

    drop((laptop, control, lane));

    side.assert_dropped().await;
}

#[tokio::test]
async fn a_laptop_that_goes_during_the_hello_has_no_ports_made() {
    let mut host = TestHost::start();
    let laptop = host.connect().await;
    let (mut send, _recv) = laptop.connection.open_bi().await.unwrap();
    send.write_all(&[0, 0]).await.unwrap();
    laptop.connection.close(0u8.into(), b"");

    // The host serves the next laptop, whose ports are the first it makes.
    let (_laptop, _control, _side) = host.greeted().await;

    assert!(host.sides.try_recv().is_err());
}

#[tokio::test]
async fn ports_made_for_a_laptop_that_is_gone_are_dropped() {
    let (asked, mut making) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, gone) = std::sync::mpsc::channel::<()>();
    let gone = Mutex::new(gone);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let make = {
        let kept = Arc::clone(&kept);
        move || {
            asked.send(()).unwrap();
            gone.lock().unwrap().recv().unwrap();
            let (ports, side) = ports();
            kept.lock().unwrap().push(side);
            Ok::<_, NoAgents>(ports)
        }
    };
    let identity = ServerIdentity::generate().unwrap();
    let server = serving(&identity, make, Limits::default());
    let laptop = connect(&server, &identity).await;
    let _control = laptop.greet(VERSION).await.unwrap();
    within(making.recv()).await.unwrap();

    laptop.connection.close(0u8.into(), b"");
    go_on.send(()).unwrap();

    until(|| !kept.lock().unwrap().is_empty()).await;
    let side = kept.lock().unwrap().pop().unwrap();
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_silent_laptop_is_not_waited_for() {
    let mut host = TestHost::with_limits(Limits {
        hello: Duration::from_millis(200),
        ..Limits::default()
    });

    // One opens no stream, and one says nothing whole on it.
    let quiet = host.connect().await;
    let slow = host.connect().await;
    let mut stream = slow.connection.open_bi().await;
    // Either fails when the host has given up already, which is as good.
    if let Ok((send, _)) = &mut stream {
        let _ = send.write_all(&[0]).await;
    }

    for laptop in [quiet, slow] {
        // The reason comes in a single packet, which a busy machine may lose. The laptop then
        // learns that the host has forgotten the connection.
        let ended = laptop.closed().await;
        assert!(
            ["no hello came in time", "reset by peer"].contains(&ended.as_str()),
            "{ended}"
        );
    }
    assert!(host.sides.try_recv().is_err());
}

#[test]
fn a_hello_has_ten_seconds_and_an_answer_256_mib() {
    let limits = Limits::default();

    assert_eq!(limits.hello, Duration::from_secs(10));
    assert_eq!(limits.answer, 256 * 1024 * 1024);
}

#[tokio::test]
async fn a_laptop_of_another_version_is_refused() {
    let mut host = TestHost::start();
    let laptop = host.connect().await;

    let error = laptop.greet("0.8.0").await.err().unwrap();

    assert!(
        matches!(error, HelloError::VersionsDiffer { .. }),
        "{error:?}"
    );
    assert_eq!(
        laptop.closed().await,
        "this side runs Partitur 0.9.0 and the other 0.8.0"
    );
    assert!(host.sides.try_recv().is_err());
}

#[tokio::test]
async fn a_laptop_that_trusts_another_host_ends_nothing() {
    let mut host = TestHost::start();
    let other = ServerIdentity::generate().unwrap();

    let refused = TestLaptop::connect(host.server.address(), other.certificate()).await;

    assert!(matches!(refused, Err(ConnectionError::TransportError(_))));
    let _greeted = host.greeted().await;
}

#[tokio::test]
async fn two_laptops_do_not_see_each_other() {
    let mut host = TestHost::start();
    let (one, _control, side_one) = host.greeted().await;
    let (two, _other_control, side_two) = host.greeted().await;
    // The same session on both, so that only the connection tells them apart.
    let session = SessionId::new();
    let mut lane_one = opened(&one, &session).await;
    let mut lane_two = opened(&two, &session).await;

    side_one.report(text(&session, "for one"));
    assert_eq!(
        lane_one.next::<SessionReport>().await,
        SessionReport::Event(text(&session, "for one"))
    );
    side_two.report(text(&session, "for two"));
    assert_eq!(
        lane_two.next::<SessionReport>().await,
        SessionReport::Event(text(&session, "for two"))
    );
    assert_eq!(side_one.backend.calls().len(), 1);
    assert_eq!(side_two.backend.calls().len(), 1);

    one.connection.close(0u8.into(), b"");
    side_one.assert_dropped().await;
    side_two.report(text(&session, "still here"));
    assert_eq!(
        lane_two.next::<SessionReport>().await,
        SessionReport::Event(text(&session, "still here"))
    );
}

#[tokio::test]
async fn ports_that_do_not_start_refuse_the_connection() {
    let identity = ServerIdentity::generate().unwrap();
    let make = || Err(NoAgents(std::io::Error::other("no such program")));
    let server = serving(&identity, make, Limits::default());

    let laptop = connect(&server, &identity).await;
    let _control = laptop.greet(VERSION).await.unwrap();

    assert_eq!(
        laptop.closed().await,
        "the host cannot serve: cannot start the agents: no such program"
    );
}

#[tokio::test]
async fn ports_that_panic_refuse_the_connection_alone() {
    let identity = ServerIdentity::generate().unwrap();
    let asked = AtomicUsize::new(0);
    let make = move || {
        assert_ne!(asked.fetch_add(1, Ordering::Relaxed), 0, "the first try");
        Ok::<_, NoAgents>(ports().0)
    };
    let server = serving(&identity, make, Limits::default());

    let laptop = connect(&server, &identity).await;
    let _control = laptop.greet(VERSION).await.unwrap();
    assert!(laptop.closed().await.starts_with("the host failed: "));

    let laptop = connect(&server, &identity).await;
    let mut control = laptop.greet(VERSION).await.unwrap();
    assert_eq!(control.next::<Facts>().await, Facts(facts()));
}

#[tokio::test]
async fn no_task_outlives_its_connection() {
    let Pair { host, laptop } = pair().await;
    let laptop = TestLaptop { connection: laptop };
    let (send, recv) = laptop.connection.open_bi().await.unwrap();
    let mut control = Stream { send, recv };
    control.send(&ToHost::HtmlOffered).await;
    let hosts_control = accepted(&host).await;
    let (ports, mut side) = ports();
    let mut served = Served::new(host, ports, MAX_MESSAGE);

    let talk = async {
        let (mut lanes, mut replies) = (Vec::new(), Vec::new());
        for session in std::iter::repeat_with(SessionId::new).take(3) {
            let mut lane = opened(&laptop, &session).await;
            replies.push(Arc::downgrade(&side.call(&session)));
            assert!(matches!(lane.next().await, SessionReport::Call { .. }));
            lanes.push(lane);
        }
        laptop.connection.close(0u8.into(), b"");
        replies
    };
    let (ended, replies) = within(async { tokio::join!(served.run(hosts_control), talk) }).await;

    // Whichever task sees first that the connection is gone ends it.
    let Err(_) = ended;
    assert!(served.connection.close_reason().is_some());
    assert!(replies.iter().all(|reply| reply.strong_count() == 1));
    within(served.stop()).await;
    assert!(served.tasks.is_empty());
    assert!(replies.iter().all(|reply| reply.strong_count() == 0));
    // The ports outlast every task that could still use them.
    assert!(side.dropped.try_recv().is_err());
    within(served.drop_ports()).await;
    side.assert_dropped().await;
}

/// Dropping the server is what a host does when it stops.
#[tokio::test]
async fn a_server_that_is_dropped_has_ended_its_connections() {
    let mut host = TestHost::start();
    let (laptop, _control, mut side) = host.greeted().await;

    drop(host.server);

    // The drop has waited for the ports.
    assert!(side.dropped.try_recv().is_ok());
    assert_eq!(laptop.closed().await, "the host stopped");
}

#[test]
fn an_address_in_use_is_named() {
    let identity = ServerIdentity::generate().unwrap();
    let make = || Err::<HostPorts, _>(NoAgents(std::io::Error::other("not asked")));
    let first = serving(&identity, make, Limits::default());

    let second = Server::start(
        first.address().try_into().unwrap(),
        &identity,
        VERSION.parse().unwrap(),
        make,
    );

    assert!(matches!(
        second,
        Err(ServeError::Listen { address, .. }) if address == first.address()
    ));
}
