#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::pin::pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Waker};

use partitur_core::testing::{Call, GitOp, at};
use partitur_core::{
    AgentUpdate, BackendError, BackendId, BackendSessionId, Diff, DiffLine, FileDiff, FileStatus,
    FilesAnswer, FilesError, FilesQuery, FilesRequestId, GitAnswer, GitError, GitQuery,
    GitRequestId, GitStep, Hunk, LineKind, PartiturTool, PeerTool, PermissionAnswer, PermissionId,
    PermissionOptionId, ProjectId, PromptContent, Rejection, RequestId, SessionFailure, SessionId,
    SessionSetup, StopReason, ToolCallId, ToolKind, ToolRole,
};
use quinn::{ConnectionError, TransportErrorCode};
use rustls::SignatureScheme;
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use thiserror::Error;

use super::*;
use crate::endpoint::{SERVER_NAME, host_tls, listening_with, provider, server_tls, shown};
use crate::frame::MAX_HELLO;
use crate::hello::HelloError;
use crate::message::{AnswerTo, CallId, Hello, OpeningId, SessionCommand, SessionReport};
use crate::test_support::{
    Keys, MemoryRecords, Pair, Side, Stream, TestClient, accepted, capture_the_log, client_with,
    connecting_with, dropping, endpoint_trusting, facts, hosting, logged, offer_a_code, pair,
    ports, until, within, without_its_key,
};

const VERSION: &str = "0.9.0";

impl Side {
    /// Waits until the ports were dropped, which the thread of the connections must not do.
    async fn assert_dropped(self) {
        let thread = within(self.dropped).await.unwrap();
        assert_ne!(thread.as_deref(), Some(THREAD_NAME));
    }
}

/// Why ports do not start in a test, and the cause of that.
#[derive(Debug, Error)]
#[error("cannot start the agents")]
struct NoAgents(#[source] std::io::Error);

/// A host under test, whose ports are [`ports`].
struct TestHost {
    server: Server,
    keys: Keys,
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
        let (server, keys) = serving(make, limits);
        Self {
            server,
            keys,
            sides,
        }
    }

    /// A client that was greeted, its control stream and the test's hold on its ports.
    async fn greeted(&mut self) -> (TestClient, Stream, Side) {
        let client = self.connect().await;
        let mut control = client.greet(VERSION).await.unwrap();
        assert_eq!(control.next::<Facts>().await, Facts(facts()));
        (client, control, self.side().await)
    }

    async fn connect(&self) -> TestClient {
        connect(&self.server, &self.keys).await
    }

    async fn side(&mut self) -> Side {
        within(self.sides.recv()).await.unwrap()
    }
}

fn serving<E: Error + Send + 'static>(
    ports: impl Fn() -> Result<HostPorts, E> + Send + Sync + 'static,
    limits: Limits,
) -> (Server, Keys) {
    let (hosting, keys) = hosting();
    (Server::start_within(hosting, ports, limits).unwrap(), keys)
}

async fn connect(server: &Server, keys: &Keys) -> TestClient {
    TestClient::connect(server.address(), keys).await.unwrap()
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
async fn opened(client: &TestClient, session: &SessionId) -> Stream {
    let mut lane = client.lane(session).await;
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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();

    let mut lane = opened(&client, &session).await;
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

/// An opening's mark is all that tells the client which opening a report belongs to. The step
/// that runs a command is called here directly, since the task that serves a connection may take
/// what waits in the channels before the commands or after them.
#[tokio::test]
async fn a_closed_sessions_last_reports_come_before_its_next_opening() {
    for again in [new(2), load(2)] {
        let Pair { host, client, .. } = pair().await;
        let reports = host.open_uni().await.unwrap();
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

        let mut recv = within(client.accept_uni()).await.unwrap();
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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&client, &session).await;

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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&client, &session).await;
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
    let (client, mut control, side) = host.greeted().await;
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
        client.answer().await,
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

    let answer = client.answer().await;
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
    let (client, mut control, side) = host.greeted().await;
    let refused = |answer: &Result<_, GitError>| matches!(answer, Err(GitError::Unavailable(_)));

    side.git.refuse_next_request();
    control
        .send(&ToHost::GitQuery {
            request: GitRequestId(1),
            queries: vec![GitQuery::Head(at("/w")), GitQuery::Changes(at("/w"))],
        })
        .await;
    let Answer::Git(GitEvent::Answered { request, answers }) = client.answer().await else {
        panic!("no answer to the queries");
    };
    assert_eq!((request, answers.len()), (GitRequestId(1), 2));
    assert!(answers.iter().all(refused), "{answers:?}");

    side.git.refuse_next_request();
    control.send(&fetch(2)).await;
    let answer = client.answer().await;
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
    let (client, mut control, side) = host.greeted().await;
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
        client.answer().await,
        Answer::Files(FilesEvent::Answered {
            request: FilesRequestId(1),
            answers: vec![Ok(FilesAnswer::Read(Some("rules".into())))],
        })
    );
}

#[tokio::test]
async fn notes_and_the_html_offer_reach_the_hosts_tools() {
    let mut host = TestHost::start();
    let (_client, mut control, side) = host.greeted().await;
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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&client, &session).await;
    let diff = GitEvent::Answered {
        request: GitRequestId(1),
        answers: vec![Ok(GitAnswer::Diff(one_line_diff("x".repeat(SIZE))))],
    };

    let small = GitEvent::Answered {
        request: GitRequestId(0),
        answers: Vec::new(),
    };
    side.git_events.unbounded_send(small.clone()).unwrap();
    assert_eq!(client.answer().await, Answer::Git(small));

    side.git_events.unbounded_send(diff.clone()).unwrap();
    // Answers arrive, as the small one shows. This one only takes longer to write as JSON, on a
    // busy machine much longer.
    let coming = client.connection.accept_uni();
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
    let answer = PermissionAnswer::Rejected {
        option: Some(PermissionOptionId::new("reject")),
        rejection: Rejection::by_rule(),
    };
    lane.send(&SessionCommand::RespondPermission {
        permission: PermissionId(3),
        answer: answer.clone(),
    })
    .await;
    until(|| side.backend.calls().len() == 2).await;
    assert_eq!(
        side.backend.calls().last(),
        Some(&Call::RespondPermission {
            session,
            permission: PermissionId(3),
            answer,
        })
    );

    let mut frame = Vec::new();
    let mut chunk = vec![0; 1024 * 1024];
    // The whole diff may take long on a busy machine, so the limit is on each piece of it.
    while let Some(size) = within(unread.read(&mut chunk)).await.unwrap() {
        frame.extend_from_slice(&chunk[..size]);
    }
    let mut frame = frame.as_slice();
    let to: Option<AnswerTo> = read(&mut frame, MAX_ANSWER_TO).await.unwrap();
    assert_eq!(to, Some(AnswerTo::Git(GitRequestId(1))));
    let answer: Option<Answer> = read(&mut frame, MAX_MESSAGE).await.unwrap();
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
    let (client, _control, side) = host.greeted().await;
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
        client.answer().await,
        Answer::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![too_large(), too_large()],
        })
    );
}

#[tokio::test]
async fn the_host_keeps_out_of_the_clients_files() {
    let mut host = TestHost::start();
    let (client, mut control, side) = host.greeted().await;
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
        }) = client.answer().await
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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    side.backend
        .fail_next_call_with(BackendError::UnknownSession(session.clone()));

    let mut lane = client.lane(&session).await;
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
    let (client, _control, side) = host.greeted().await;
    let (known, unknown) = (SessionId::new(), SessionId::new());
    let mut lane = opened(&client, &known).await;

    side.report(text(&unknown, "for nobody"));
    let nobody = Arc::downgrade(&side.call(&unknown));
    side.report(text(&known, "for the client"));

    assert_eq!(
        lane.next::<SessionReport>().await,
        SessionReport::Event(text(&known, "for the client"))
    );
    until(|| nobody.strong_count() == 0).await;
}

#[tokio::test]
async fn reports_are_written_in_order_until_there_are_no_more() {
    let Pair { host, client, .. } = pair().await;
    let (reports, to_write) = mpsc::unbounded_channel();
    for opening in 1..=3 {
        let report = SessionReport::Opening(OpeningId(opening));
        reports.send(report).unwrap();
    }
    drop(reports);
    let send = host.open_uni().await.unwrap();

    within(write_reports(send, to_write)).await.unwrap();

    let mut recv = within(client.accept_uni()).await.unwrap();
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
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&client, &session).await;

    side.report(BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: None,
            kind: None,
            status: None,
            content: Some(vec![partitur_core::ToolContent::Diff {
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

    let (client, mut control, side) = host.greeted().await;
    control.send(&unknown).await;
    assert_eq!(
        client.closed().await,
        "a message cannot be written or read as JSON"
    );
    side.assert_dropped().await;

    let (client, _control, side) = host.greeted().await;
    let mut lane = opened(&client, &SessionId::new()).await;
    lane.send(&unknown).await;
    assert_eq!(
        client.closed().await,
        "a message cannot be written or read as JSON"
    );
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_second_lane_for_a_session_ends_the_connection() {
    let mut host = TestHost::start();
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let _first = opened(&client, &session).await;

    let _second = client.lane(&session).await;

    assert_eq!(
        client.closed().await,
        format!("session {session} has a stream already")
    );
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_stream_that_ends_ends_the_connection() {
    let mut host = TestHost::start();

    let (client, mut control, side) = host.greeted().await;
    control.send.finish().unwrap();
    assert_eq!(
        client.closed().await,
        "a stream ended that lasts as long as the connection"
    );
    side.assert_dropped().await;

    let (client, _control, side) = host.greeted().await;
    let mut lane = opened(&client, &SessionId::new()).await;
    lane.send.finish().unwrap();
    assert_eq!(
        client.closed().await,
        "a stream ended that lasts as long as the connection"
    );
    side.assert_dropped().await;
}

/// A client that does not take a session's reports any more cannot be told what its agent does.
#[tokio::test]
async fn a_lane_the_client_stops_reading_ends_the_connection() {
    let mut host = TestHost::start();
    let (client, _control, side) = host.greeted().await;
    let session = SessionId::new();
    let mut lane = opened(&client, &session).await;

    lane.recv.stop(0u8.into()).unwrap();
    // The host learns of it when it writes, or a moment after.
    until(|| {
        let _ = side.events.unbounded_send(text(&session, "more"));
        client.connection.close_reason().is_some()
    })
    .await;

    assert!(!client.closed().await.is_empty());
    side.assert_dropped().await;
}

/// The client would not read them.
#[tokio::test]
async fn facts_over_1_mib_are_not_sent() {
    let make = || {
        let (mut ports, _side) = ports();
        ports.facts.home = Some(at("x".repeat(1024 * 1024)));
        Ok::<_, NoAgents>(ports)
    };
    let (server, keys) = serving(make, Limits::default());

    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();

    let reason = client.closed().await;
    assert!(
        reason.ends_with("bytes is over the limit of 1048576"),
        "{reason}"
    );
}

/// An answer the client does not want is only that answer's end.
#[tokio::test]
async fn an_answer_the_client_stops_ends_nothing() {
    let mut host = TestHost::start();
    let (client, _control, side) = host.greeted().await;
    let commit = |request, size| GitEvent::Answered {
        request: GitRequestId(request),
        answers: vec![Ok(GitAnswer::Commit("x".repeat(size)))],
    };

    // More than fits into the stream before the client reads, so the host still writes.
    side.git_events
        .unbounded_send(commit(1, 4 * 1024 * 1024))
        .unwrap();
    let mut unwanted = within(client.connection.accept_uni()).await.unwrap();
    unwanted.stop(0u8.into()).unwrap();
    side.git_events.unbounded_send(commit(2, 1)).unwrap();

    assert_eq!(client.answer().await, Answer::Git(commit(2, 1)));
}

#[tokio::test]
async fn a_lost_connection_ends_the_hosts_agents() {
    let mut host = TestHost::start();
    let (client, control, side) = host.greeted().await;
    let lane = opened(&client, &SessionId::new()).await;

    drop((client, control, lane));

    side.assert_dropped().await;
}

#[tokio::test]
async fn a_client_that_goes_during_the_hello_has_no_ports_made() {
    let mut host = TestHost::start();
    let client = host.connect().await;
    let (mut send, _recv) = client.connection.open_bi().await.unwrap();
    send.write_all(&[0, 0]).await.unwrap();
    client.connection.close(0u8.into(), b"");

    // The host serves the next client, whose ports are the first it makes.
    let (_client, _control, _side) = host.greeted().await;

    assert!(host.sides.try_recv().is_err());
}

/// What a connection keeps, and on drop whether the backend had been dropped before it.
struct Kept {
    backend: oneshot::Receiver<Option<String>>,
    ended: std::sync::mpsc::Sender<bool>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = self.ended.send(self.backend.try_recv().is_ok());
    }
}

#[tokio::test]
async fn what_a_connection_keeps_is_dropped_after_its_adapters() {
    let (told, mut sides) = tokio::sync::mpsc::unbounded_channel();
    let (ended, kept_ended) = std::sync::mpsc::channel();
    let make = move || {
        let (mut ports, mut side) = ports();
        let backend = std::mem::replace(&mut side.dropped, oneshot::channel().1);
        ports.keep = Box::new(Kept {
            backend,
            ended: ended.clone(),
        });
        told.send(side).unwrap();
        Ok::<_, NoAgents>(ports)
    };
    let (server, keys) = serving(make, Limits::default());
    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    let _side = within(sides.recv()).await.unwrap();
    assert!(kept_ended.try_recv().is_err());

    client.connection.close(0u8.into(), b"");

    let after_the_backend = within(async {
        loop {
            if let Ok(after) = kept_ended.try_recv() {
                return after;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert!(after_the_backend);
}

#[tokio::test]
async fn ports_made_for_a_client_that_is_gone_are_dropped() {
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
    let (server, keys) = serving(make, Limits::default());
    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    within(making.recv()).await.unwrap();

    client.connection.close(0u8.into(), b"");
    go_on.send(()).unwrap();

    until(|| !kept.lock().unwrap().is_empty()).await;
    let side = kept.lock().unwrap().pop().unwrap();
    side.assert_dropped().await;
}

#[tokio::test]
async fn a_silent_client_is_not_waited_for() {
    let mut host = TestHost::with_limits(Limits {
        hello: Duration::from_secs(1),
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

    for client in [quiet, slow] {
        // The reason comes in a single packet, which a busy machine may lose. The client then
        // learns that the host has forgotten the connection.
        let ended = client.closed().await;
        assert!(
            ["no hello came in time", "reset by peer"].contains(&ended.as_str()),
            "{ended}"
        );
    }
    assert!(host.sides.try_recv().is_err());
}

#[test]
fn a_hello_has_ten_seconds_an_answer_256_mib_and_16_may_arrive_4_from_one_sender() {
    let limits = Limits::default();

    assert_eq!(limits.hello, Duration::from_secs(10));
    assert_eq!(limits.answer, 256 * 1024 * 1024);
    assert_eq!(limits.arriving, 16);
    assert_eq!(limits.of_one_sender, 4);
}

#[tokio::test]
async fn a_client_of_another_version_is_refused() {
    let mut host = TestHost::start();
    let client = host.connect().await;

    let error = client.greet("0.8.0").await.err().unwrap();

    assert!(
        matches!(error, HelloError::VersionsDiffer { .. }),
        "{error:?}"
    );
    assert_eq!(
        client.closed().await,
        "this side runs Partitur 0.9.0 and the other 0.8.0"
    );
    assert!(host.sides.try_recv().is_err());
}

#[tokio::test]
async fn a_client_that_trusts_another_host_ends_nothing() {
    let mut host = TestHost::start();
    let (_, others) = hosting();
    let mistaken = Keys {
        client: Arc::clone(&host.keys.client),
        ..others
    };

    let refused = TestClient::connect(host.server.address(), &mistaken).await;

    assert!(matches!(refused, Err(ConnectionError::TransportError(_))));
    let _greeted = host.greeted().await;
}

#[tokio::test]
async fn two_clients_do_not_see_each_other() {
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
    let make = || Err(NoAgents(std::io::Error::other("no such program")));
    let (server, keys) = serving(make, Limits::default());

    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();

    assert_eq!(
        client.closed().await,
        "the host cannot serve: cannot start the agents: no such program"
    );
}

#[tokio::test]
async fn ports_that_panic_refuse_the_connection_alone() {
    let asked = AtomicUsize::new(0);
    let make = move || {
        assert_ne!(asked.fetch_add(1, Ordering::Relaxed), 0, "the first try");
        Ok::<_, NoAgents>(ports().0)
    };
    let (server, keys) = serving(make, Limits::default());

    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    assert!(client.closed().await.starts_with("the host failed: "));

    let client = connect(&server, &keys).await;
    let mut control = client.greet(VERSION).await.unwrap();
    assert_eq!(control.next::<Facts>().await, Facts(facts()));
}

#[tokio::test]
async fn no_task_outlives_its_connection() {
    let Pair { host, client, keys } = pair().await;
    let client = TestClient { connection: client };
    let (send, recv) = client.connection.open_bi().await.unwrap();
    let mut control = Stream { send, recv };
    control.send(&ToHost::HtmlOffered).await;
    let hosts_control = accepted(&host).await;
    let (ports, mut side) = ports();
    let mut served = Served::new(host, ports, MAX_MESSAGE);
    let mut paired = Paired::known(&keys.access, keys.client.certificate().clone()).unwrap();

    let talk = async {
        let (mut lanes, mut replies) = (Vec::new(), Vec::new());
        for session in std::iter::repeat_with(SessionId::new).take(3) {
            let mut lane = opened(&client, &session).await;
            replies.push(Arc::downgrade(&side.call(&session)));
            assert!(matches!(lane.next().await, SessionReport::Call { .. }));
            lanes.push(lane);
        }
        client.connection.close(0u8.into(), b"");
        replies
    };
    let (ended, replies) =
        within(async { tokio::join!(served.run(hosts_control, &mut paired), talk) }).await;

    // Whichever task sees first that the connection is gone ends it.
    let Err(_) = ended;
    assert!(served.connection.close_reason().is_some());
    assert!(replies.iter().all(|reply| reply.strong_count() == 1));
    within(served.stop()).await;
    assert!(served.tasks.is_empty());
    assert!(replies.iter().all(|reply| reply.strong_count() == 0));
    // The ports outlast every task that could still use them.
    assert!(side.dropped.try_recv().is_err());
    within(drop_ports(served.ports)).await;
    side.assert_dropped().await;
}

/// Dropping the server is what a host does when it stops.
#[tokio::test]
async fn a_server_that_is_dropped_has_ended_its_connections() {
    let mut host = TestHost::start();
    let (client, _control, mut side) = host.greeted().await;

    drop(host.server);

    // The drop has waited for the ports.
    assert!(side.dropped.try_recv().is_ok());
    assert_eq!(client.closed().await, "the host stopped");
}

/// quinn keeps a connection whose first packet closes it until the idle limit, and closing the
/// endpoint does not end it earlier.
#[tokio::test]
async fn a_server_that_is_dropped_does_not_wait_for_a_client_that_gave_up_at_once() {
    let mut host = TestHost::start();
    let address = host.server.address();
    let client = endpoint_trusting(address, &host.keys.host, &host.keys.client);
    // Dropped before anything was sent, so all that the host hears is that it is closed.
    drop(client.connect(address, SERVER_NAME).unwrap());
    // The host has heard it when it serves the next client.
    let _greeted = host.greeted().await;

    within(dropping(host.server)).await.unwrap();
}

#[tokio::test]
async fn a_server_that_is_dropped_does_not_wait_for_a_hello() {
    let host = TestHost::with_limits(Limits {
        hello: Duration::from_secs(3600),
        ..Limits::default()
    });
    let client = host.connect().await;
    // The client's handshake is done before the host's, and a host that closes in between may not
    // say why. It says hello only once its own is done, and waits for the rest of the client's then.
    let (mut send, mut recv) = client.connection.open_bi().await.unwrap();
    within(send.write_all(&[0])).await.unwrap();
    let hello: Option<Hello> = within(read(&mut recv, MAX_HELLO)).await.unwrap();
    assert!(hello.is_some());

    within(dropping(host.server)).await.unwrap();

    assert_eq!(client.closed().await, "the host stopped");
}

/// Only the wait for the clients has a limit.
#[tokio::test]
async fn a_server_that_is_dropped_waits_for_its_ports_however_long_they_take() {
    let (asked, mut making) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, gone) = std::sync::mpsc::channel::<()>();
    let gone = Mutex::new(gone);
    let make = move || {
        asked.send(()).unwrap();
        gone.lock().unwrap().recv().unwrap();
        Ok::<_, NoAgents>(ports().0)
    };
    let (server, keys) = serving(make, Limits::default());
    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    within(making.recv()).await.unwrap();

    let mut dropped = dropping(server);

    let longer = CLOSING_LIMIT + Duration::from_millis(500);
    assert!(timeout(longer, &mut dropped).await.is_err());
    go_on.send(()).unwrap();
    within(dropped).await.unwrap();
}

#[test]
fn an_address_in_use_is_named() {
    let make = || Err::<HostPorts, _>(NoAgents(std::io::Error::other("not asked")));
    let (first, _) = serving(make, Limits::default());
    let (mut hosting, _) = hosting();
    hosting.listen = first.address();

    let second = Server::start(hosting, make);

    assert!(matches!(
        second,
        Err(ServeError::Listen { address, .. }) if address == first.address()
    ));
}

/// The code of a connection that was closed because one side refused the other's certificate.
fn refused_certificate() -> TransportErrorCode {
    // The TLS alert `access_denied`.
    TransportErrorCode::crypto(49)
}

/// Whether the host refused the client's certificate in the handshake.
fn is_refusal(ended: &ConnectionError) -> bool {
    matches!(ended, ConnectionError::ConnectionClosed(close)
        if close.error_code == refused_certificate())
}

/// Why the connection of a client that is not let in ended. The client may hear of a refusal in the
/// handshake only once its own part of that is done.
async fn ended(connected: Result<TestClient, ConnectionError>) -> ConnectionError {
    match connected {
        Ok(client) => within(client.connection.closed()).await,
        Err(error) => error,
    }
}

/// `keys` for a client that nobody paired.
fn strangers(keys: &Keys) -> Keys {
    let (_, others) = hosting();
    Keys {
        host: keys.host.clone(),
        ..others
    }
}

/// Connects to the host at `address` with `keys`, once `change` was made to what TLS is told.
async fn connect_with(
    address: SocketAddr,
    keys: &Keys,
    change: impl FnOnce(&mut rustls::ClientConfig),
) -> Result<TestClient, ConnectionError> {
    let mut tls = host_tls(&keys.host, &keys.client).unwrap();
    change(&mut tls);
    let endpoint = connecting_with(address, tls);
    TestClient::through(&endpoint, address).await
}

#[tokio::test]
async fn a_paired_client_connects() {
    let mut host = TestHost::start();

    let (client, _control, side) = host.greeted().await;

    opened(&client, &SessionId::new()).await;
    assert_eq!(side.backend.calls().len(), 1);
}

#[tokio::test]
async fn a_client_nobody_paired_is_refused() {
    capture_the_log();
    let mut host = TestHost::start();
    let address = host.server.address();
    let stranger = strangers(&host.keys);

    let refused = ended(TestClient::connect(address, &stranger).await).await;
    assert!(is_refusal(&refused), "{refused:?}");
    let nobody = connect_with(address, &host.keys, |tls| {
        tls.client_auth_cert_resolver = Arc::new(NoCertificate);
    });
    let nobody = ended(nobody.await).await;

    assert!(
        matches!(&nobody, ConnectionError::ConnectionClosed(close)
            // The TLS alert `certificate_required`.
            if close.error_code == TransportErrorCode::crypto(116)),
        "{nobody:?}"
    );
    let fingerprint = stranger.client.certificate().fingerprint().to_string();
    until(|| !logged(&fingerprint).is_empty()).await;
    let lines = logged(&fingerprint);
    assert!(
        matches!(lines.as_slice(), [line] if line.contains("DEBUG")),
        "{lines:?}"
    );
    // The first ports the host makes are those of the client it knows.
    let _greeted = host.greeted().await;
    assert!(host.sides.try_recv().is_err());
}

/// A client that shows no certificate.
#[derive(Debug)]
struct NoCertificate;

impl rustls::client::ResolvesClientCert for NoCertificate {
    fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        None
    }

    fn has_certs(&self) -> bool {
        false
    }
}

/// A certificate is public: that somebody shows it proves nothing.
#[tokio::test]
async fn a_known_certificate_without_its_key_is_refused() {
    let mut host = TestHost::start();
    let address = host.server.address();
    let paired = host.keys.client.certificate();

    let impostor = connect_with(address, &host.keys, |tls| {
        let shown = SingleCertAndKey::from(without_its_key(paired));
        tls.client_auth_cert_resolver = Arc::new(shown);
    });
    let ended = ended(impostor.await).await;

    assert!(
        matches!(&ended, ConnectionError::ConnectionClosed(close)
            // The TLS alert `decrypt_error`.
            if close.error_code == TransportErrorCode::crypto(51)),
        "{ended:?}"
    );
    assert!(host.sides.try_recv().is_err());
}

#[tokio::test]
async fn an_unpaired_client_is_cut_off_and_stays_out() {
    let mut host = TestHost::start();
    let address = host.server.address();
    let endpoint = endpoint_trusting(address, &host.keys.host, &host.keys.client);
    let client = TestClient::through(&endpoint, address).await.unwrap();
    let mut control = client.greet(VERSION).await.unwrap();
    control.next::<Facts>().await;
    let side = host.side().await;

    host.keys.unpair();

    let closed = within(client.connection.closed()).await;
    assert!(is_not_paired(&closed), "{closed:?}");
    side.assert_dropped().await;
    let again = ended(TestClient::through(&endpoint, address).await).await;
    assert!(is_refusal(&again), "{again:?}");
    assert!(host.sides.try_recv().is_err());
}

fn is_not_paired(closed: &ConnectionError) -> bool {
    reason_of_not_paired(closed).is_some()
}

/// Why the host closed the connection, when that is because the client is not paired.
fn reason_of_not_paired(closed: &ConnectionError) -> Option<&str> {
    match closed {
        ConnectionError::ApplicationClosed(close) if close.error_code == NOT_PAIRED => {
            std::str::from_utf8(&close.reason).ok()
        }
        _ => None,
    }
}

const REMOVED: &str = "the client is not paired any more";

#[tokio::test]
async fn a_client_unpaired_before_its_hello_learns_nothing() {
    let Pair { host, client, keys } = pair().await;
    let client = TestClient { connection: client };
    let (told, mut made) = tokio::sync::mpsc::unbounded_channel();
    let serving = Arc::new(Host {
        certificate: keys.host.clone(),
        version: VERSION.parse().unwrap(),
        access: keys.access.clone(),
        records: Arc::<MemoryRecords>::clone(&keys.records),
        limits: Limits::default(),
        ports: Box::new(move || {
            told.send(()).unwrap();
            Ok(ports().0)
        }),
    });
    let place = Places::new(1, 1).take(host.remote_address().ip()).unwrap();
    let deadline = Instant::now() + Limits::default().hello;
    let mut work = pin!(work(host, place, deadline, &serving));
    // It knows the client and waits for the hello, which cannot have come.
    let mut once = Context::from_waker(Waker::noop());
    assert!(work.as_mut().poll(&mut once).is_pending());

    keys.unpair();
    let hello = async {
        // It may be cut off before it has said anything.
        let _ = client.greet(VERSION).await;
        client.connection.closed().await
    };
    let ((), closed) = within(async { tokio::join!(work, hello) }).await;

    assert_eq!(reason_of_not_paired(&closed), Some(REMOVED), "{closed:?}");
    assert_eq!(client.connection.stats().frame_rx.stream, 0);
    assert!(made.try_recv().is_err());
}

/// Making the ports has no limit, so the connection does not wait for it. The server does.
#[tokio::test]
async fn a_client_unpaired_while_its_ports_are_made_is_cut_off_at_once() {
    let (told, mut sides) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, gone) = std::sync::mpsc::channel::<()>();
    let gone = Mutex::new(gone);
    let make = move || {
        let (ports, side) = ports();
        told.send(side).unwrap();
        gone.lock().unwrap().recv().unwrap();
        Ok::<_, NoAgents>(ports)
    };
    let (server, keys) = serving(make, Limits::default());
    // Dropped before the server, which waits for the ports.
    let finish = go_on;
    let client = connect(&server, &keys).await;
    let mut control = client.greet(VERSION).await.unwrap();
    let mut side = within(sides.recv()).await.unwrap();

    keys.unpair();

    let closed = within(client.connection.closed()).await;
    assert_eq!(reason_of_not_paired(&closed), Some(REMOVED), "{closed:?}");
    let facts = within(read::<Facts>(&mut control.recv, MAX_MESSAGE)).await;
    assert!(facts.is_err(), "{facts:?}");
    assert!(side.dropped.try_recv().is_err());
    let dropped = dropping(server);
    finish.send(()).unwrap();
    within(dropped).await.unwrap();
    // On another thread than the connections', and before the server was gone.
    let thread = side.dropped.try_recv().unwrap();
    assert_ne!(thread.as_deref(), Some(THREAD_NAME));
}

#[tokio::test]
async fn a_client_unpaired_while_its_ports_are_made_is_not_told_why_they_fail() {
    let (asked, mut making) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, gone) = std::sync::mpsc::channel::<()>();
    let gone = Mutex::new(gone);
    let make = move || {
        asked.send(()).unwrap();
        gone.lock().unwrap().recv().unwrap();
        Err::<HostPorts, _>(NoAgents(std::io::Error::other("no such program")))
    };
    let (server, keys) = serving(make, Limits::default());
    // Dropped before the server, which waits for the ports.
    let finish = go_on;
    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    within(making.recv()).await.unwrap();

    keys.unpair();
    finish.send(()).unwrap();

    let closed = within(client.connection.closed()).await;
    assert_eq!(reason_of_not_paired(&closed), Some(REMOVED), "{closed:?}");
}

/// Not even what could be said at once is said then.
#[tokio::test]
async fn a_removal_goes_before_all_else() {
    let Pair { host, client, keys } = pair().await;
    let (mut send, mut recv) = client.open_bi().await.unwrap();
    within(send.write_all(&[0])).await.unwrap();
    let control = accepted(&host).await;
    let mut paired = Paired::known(&keys.access, keys.client.certificate().clone()).unwrap();
    let (ports, _side) = ports();
    let mut served = Served::new(host, ports, MAX_MESSAGE);
    keys.unpair();

    let Err(ended) = within(served.run(control, &mut paired)).await;

    assert!(matches!(ended, Ended::NotPaired), "{ended:?}");
    let told: Option<Facts> = within(read(&mut recv, MAX_MESSAGE)).await.unwrap();
    assert_eq!(told, None);
}

/// Other clients come and go without a paired one noticing.
#[tokio::test]
async fn another_client_that_is_unpaired_ends_nothing() {
    let mut host = TestHost::start();
    let known = client_with(host.keys.client.certificate());
    let (client, _control, _side) = host.greeted().await;
    let other = client_with(Identity::generate().unwrap().certificate());

    host.keys.access.set_clients(vec![known.clone(), other]);
    host.keys.access.set_clients(vec![known]);

    opened(&client, &SessionId::new()).await;
}

/// Shows a certificate and counts how often the host asks for it. A host that resumes a session
/// takes over the certificate of the first one and does not ask.
#[derive(Debug)]
struct Counting {
    shown: Arc<CertifiedKey>,
    asked: Arc<AtomicUsize>,
}

impl rustls::client::ResolvesClientCert for Counting {
    fn resolve(&self, _: &[&[u8]], _: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        Some(Arc::clone(&self.shown))
    }

    fn has_certs(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn every_connection_is_checked_anew() {
    let mut host = TestHost::start();
    let address = host.server.address();
    let asked = Arc::new(AtomicUsize::new(0));
    let (chain, key) = shown(&host.keys.client);
    let certificate = Arc::new(CertifiedKey::from_der(chain, key, &provider()).unwrap());
    let mut tls = host_tls(&host.keys.host, &host.keys.client).unwrap();
    tls.resumption = Resumption::in_memory_sessions(8);
    tls.client_auth_cert_resolver = Arc::new(Counting {
        shown: certificate,
        asked: Arc::clone(&asked),
    });
    let endpoint = connecting_with(address, tls);

    for connections in 1..=2 {
        let client = TestClient::through(&endpoint, address).await.unwrap();
        // What the client could resume with would have come before the answer.
        let mut control = client.greet(VERSION).await.unwrap();
        control.next::<Facts>().await;
        let _side = host.side().await;
        assert_eq!(asked.load(Ordering::Relaxed), connections);
    }
    host.keys.unpair();

    let third = ended(TestClient::through(&endpoint, address).await).await;
    assert!(is_refusal(&third), "{third:?}");
    assert_eq!(asked.load(Ordering::Relaxed), 3);
}

/// [`every_connection_is_checked_anew`] with the sides changed: here the host wants to resume.
#[tokio::test]
async fn a_client_never_resumes() {
    let (hosting, keys) = hosting();
    let mut tls = server_tls(&hosting.identity, hosting.access).unwrap();
    tls.send_tls13_tickets = 2;
    tls.session_storage = rustls::server::ServerSessionMemoryCache::new(8);
    let server = listening_with(hosting.listen, tls).unwrap();
    let address = server.local_addr().unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let (chain, key) = shown(&keys.client);
    let mut tls = host_tls(&keys.host, &keys.client).unwrap();
    tls.client_auth_cert_resolver = Arc::new(Counting {
        shown: Arc::new(CertifiedKey::from_der(chain, key, &provider()).unwrap()),
        asked: Arc::clone(&asked),
    });
    let endpoint = connecting_with(address, tls);

    for connections in 1..=2 {
        let host = async { server.accept().await.unwrap().await.unwrap() };
        let client = TestClient::through(&endpoint, address);
        let (host, client) = within(async { tokio::join!(host, client) }).await;
        // What the client could resume with comes before this.
        let mut stream = host.open_uni().await.unwrap();
        within(stream.write_all(b" ")).await.unwrap();
        within(client.unwrap().connection.accept_uni())
            .await
            .unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), connections);
    }
}

#[tokio::test]
async fn while_a_code_is_valid_a_stranger_can_only_pair() {
    capture_the_log();
    let mut host = TestHost::start();
    let address = host.server.address();
    let stranger = strangers(&host.keys);
    offer_a_code(&host.keys.access);

    let client = TestClient::connect(address, &stranger).await.unwrap();
    let closed = within(client.connection.closed()).await;

    assert!(is_not_paired(&closed), "{closed:?}");
    assert_eq!(client.connection.stats().frame_rx.stream, 0);
    let fingerprint = stranger.client.certificate().fingerprint().to_string();
    until(|| !logged(&fingerprint).is_empty()).await;

    host.keys.access.set_offer(None);
    let refused = ended(TestClient::connect(address, &stranger).await).await;
    assert!(is_refusal(&refused), "{refused:?}");
    let _greeted = host.greeted().await;
    assert!(host.sides.try_recv().is_err());
}

#[tokio::test]
async fn another_protocol_is_refused() {
    let host = TestHost::start();

    let other = connect_with(host.server.address(), &host.keys, |tls| {
        tls.alpn_protocols = vec![b"h3".to_vec()];
    });

    let ended = ended(other.await).await;
    assert!(
        matches!(&ended, ConnectionError::ConnectionClosed(close)
            // The TLS alert `no_application_protocol`.
            if close.error_code == TransportErrorCode::crypto(120)),
        "{ended:?}"
    );
}

#[tokio::test]
async fn strangers_do_not_fill_the_host() {
    let mut host = TestHost::with_limits(Limits {
        hello: Duration::from_secs(3600),
        // All of them come from this computer.
        of_one_sender: 16,
        ..Limits::default()
    });
    let (connected, _control, side) = host.greeted().await;
    let mut silent = Vec::new();
    for _ in 0..16 {
        silent.push(host.connect().await);
    }

    let refused = ended(TestClient::connect(host.server.address(), &host.keys).await).await;

    assert!(
        matches!(&refused, ConnectionError::ConnectionClosed(close)
            if close.error_code == TransportErrorCode::CONNECTION_REFUSED),
        "{refused:?}"
    );
    assert!(
        silent
            .iter()
            .all(|one| one.connection.close_reason().is_none())
    );
    opened(&connected, &SessionId::new()).await;
    assert_eq!(side.backend.calls().len(), 1);

    // One that is done with its hello makes room, and so does one that goes.
    silent[0].greet(VERSION).await.unwrap();
    silent.push(arrives(&host).await);
    silent[1].connection.close(0u8.into(), b"");
    arrives(&host).await;
}

#[tokio::test]
async fn one_sender_does_not_take_every_place() {
    let host = TestHost::with_limits(Limits {
        hello: Duration::from_secs(3600),
        ..Limits::default()
    });
    let mut silent = Vec::new();
    for _ in 0..4 {
        silent.push(host.connect().await);
    }

    let refused = ended(TestClient::connect(host.server.address(), &host.keys).await).await;

    assert!(
        matches!(&refused, ConnectionError::ConnectionClosed(close)
            if close.error_code == TransportErrorCode::CONNECTION_REFUSED),
        "{refused:?}"
    );
    drop(silent.pop());
    arrives(&host).await;
}

/// The client of `host`, connected as soon as there is room for it.
async fn arrives(host: &TestHost) -> TestClient {
    within(async {
        loop {
            if let Ok(client) = TestClient::connect(host.server.address(), &host.keys).await {
                return client;
            }
        }
    })
    .await
}

/// Until then the host keeps nothing of it, so nobody takes a place in another's name.
#[tokio::test]
async fn a_sender_has_to_show_its_address_first() {
    let host = TestHost::start();
    let relay = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let relays = relay.local_addr().unwrap();
    let endpoint = endpoint_trusting(relays, &host.keys.host, &host.keys.client);
    let _connecting = endpoint.connect(relays, SERVER_NAME).unwrap();
    let mut packet = [0; 2048];

    let size = within(relay.recv(&mut packet)).await.unwrap();
    let host = host.server.address();
    relay.send_to(&packet[..size], host).await.unwrap();
    while within(relay.recv_from(&mut packet)).await.unwrap().1 != host {}

    // The first byte of a Retry packet, whose last four bits may be anything.
    assert_eq!(packet[0] & 0xf0, 0xf0);
}

/// Tells when it is asked for the host's certificate, and answers once the other end of its channel
/// is dropped.
#[derive(Debug)]
struct Stalling {
    asked: tokio::sync::mpsc::UnboundedSender<()>,
    go_on: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl ServerCertVerifier for Stalling {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.asked.send(()).unwrap();
        let _ = self.go_on.lock().unwrap().recv();
        Err(rustls::Error::General("too late".into()))
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        unreachable!()
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Both a client that says nothing and one that never ends the handshake give up their place.
#[tokio::test]
async fn whoever_takes_too_long_makes_room() {
    let mut host = TestHost::with_limits(Limits {
        hello: Duration::from_millis(500),
        arriving: 1,
        ..Limits::default()
    });
    let address = host.server.address();

    let _silent = host.connect().await;
    let _next = arrives(&host).await;

    // It holds up its whole thread, so it has one of its own.
    let (stalled, go_on) = std::sync::mpsc::channel();
    let (asked, mut stalls) = tokio::sync::mpsc::unbounded_channel();
    let mut tls = host_tls(&host.keys.host, &host.keys.client).unwrap();
    let verifier = Arc::new(Stalling {
        asked,
        go_on: Mutex::new(go_on),
    });
    tls.dangerous().set_certificate_verifier(verifier);
    let stalling = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let endpoint = connecting_with(address, tls);
            // It may have to wait for its place first.
            while !matches!(
                endpoint.connect(address, SERVER_NAME).unwrap().await,
                Err(ConnectionError::TransportError(_))
            ) {}
        });
    });
    within(stalls.recv()).await.unwrap();
    let _last = arrives(&host).await;

    drop(stalled);
    within(async {
        while !stalling.is_finished() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert!(host.sides.try_recv().is_err());
}

/// Sends `bytes` on streams that the host does not read. Each takes less than one stream may.
async fn send_unread(connection: &Connection, mut bytes: usize) {
    let chunk = vec![b' '; 1024 * 1024];
    while bytes > 0 {
        let part = &chunk[..bytes.min(chunk.len())];
        let (mut stream, _recv) = within(connection.open_bi()).await.unwrap();
        within(stream.write_all(part)).await.unwrap();
        bytes -= part.len();
    }
}

/// Whether the host takes no more bytes now.
async fn is_full(connection: &Connection) -> bool {
    let (mut stream, _recv) = within(connection.open_bi()).await.unwrap();
    let more = timeout(Duration::from_millis(200), stream.write_all(b" "));
    more.await.is_err()
}

#[tokio::test]
async fn a_client_can_send_little_before_its_hello() {
    let (asked, mut making) = tokio::sync::mpsc::unbounded_channel();
    let (go_on, gone) = std::sync::mpsc::channel::<()>();
    let gone = Mutex::new(gone);
    let make = move || {
        asked.send(()).unwrap();
        // The host reads no stream but the first before it has its ports.
        let _ = gone.lock().unwrap().recv();
        Ok::<_, NoAgents>(ports().0)
    };
    let (server, keys) = serving(make, Limits::default());
    // Dropped before the server, which waits for the ports.
    let _go_on = go_on;

    let silent = connect(&server, &keys).await.connection;
    let _hellos = silent.open_bi().await.unwrap();
    send_unread(&silent, 64 * 1024).await;
    assert!(is_full(&silent).await);

    let client = connect(&server, &keys).await;
    let _control = client.greet(VERSION).await.unwrap();
    within(making.recv()).await.unwrap();
    send_unread(&client.connection, 32 * 1024 * 1024).await;
    assert!(is_full(&client.connection).await);
}
