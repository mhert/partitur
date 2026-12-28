//! Drives the real [`AcpBackend`] over a connection: the scripted `fake-agent` runs behind a
//! [`Server`], and the test uses it through a [`RemoteHost`] as the app does.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver, unbounded};
use partitur_backend_acp::{AcpBackend, AcpConfig, AcpError, ThinkingDisplay};
use partitur_core::testing::{MemoryFiles, MemoryGit, at_host};
use partitur_core::{
    AgentUpdate, Backend, BackendEvent, BackendId, BackendInfo, HostEvent, HostFacts, HostLinkId,
    HtmlOffer, ModuleEvent, PermissionAnswer, PermissionId, PermissionOptionId, PromptContent,
    RequestId, SessionId, SessionSetup, StopReason, SuperpowersV7Event, ToolContent, ToolNotes,
    ToolRole, ToolStatus,
};
use partitur_mcp::ToolServer;
use partitur_process::testing::alive;
use partitur_remote::{
    Access, Certificate, ClientName, HostAddress, HostPorts, Hosting, Identity, PairedClient,
    PairingCode, PairingRecords, RecordsError, RemoteHost, Server, Sinks,
};

/// How long a test waits for something before it fails instead of hanging.
const WAIT: Duration = Duration::from_secs(10);

/// The name of the host the agents run on.
const HOST: &str = "host";

fn claude() -> BackendId {
    BackendId::try_from("claude").unwrap()
}

/// An adapter that writes its pid to `pid_file` and then is the fake agent playing `script`.
fn recorded(script: &str, pid_file: &Path) -> AcpConfig {
    AcpConfig {
        command: PathBuf::from("sh"),
        // The shell becomes the fake agent, so its pid is the adapter's.
        args: vec![
            "-c".to_owned(),
            "echo $$ > \"$1\"; exec \"$2\" \"$3\"".to_owned(),
            "sh".to_owned(),
            pid_file.display().to_string(),
            env!("CARGO_BIN_EXE_fake-agent").to_owned(),
            script.to_owned(),
        ],
        env: Vec::new(),
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: None,
        agent: None,
    }
}

/// The adapters that serve one connection: a real backend whose one agent is `agent`, with a
/// tool server of its own.
fn ports(agent: AcpConfig) -> Result<HostPorts, AcpError> {
    let (events, backend_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    let (_, git_events) = unbounded();
    let (_, files_events) = unbounded();
    let tools = ToolServer::start(events.clone(), calls).unwrap();
    let (notes, html) = (tools.tool_notes(), tools.html_offer());
    let backend = AcpBackend::start_deferred(
        || HashMap::from([(claude(), Ok(agent))]),
        tools.endpoints(),
        tools,
        events,
    )?;
    Ok(HostPorts {
        backend: Box::new(backend),
        git: Box::new(MemoryGit::new()),
        files: Box::new(MemoryFiles::new()),
        notes,
        html,
        facts: HostFacts {
            config_error: None,
            home: None,
            temp_dirs: Vec::new(),
            backends: vec![BackendInfo {
                id: claude(),
                name: "claude".into(),
                command: "fake".into(),
            }],
            default: claude(),
        },
        backend_events,
        git_events,
        files_events,
        tool_calls,
        keep: Box::new(()),
    })
}

/// The next item of `channel`; the test fails when none comes in time.
fn next<T>(channel: &mut UnboundedReceiver<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        match channel.try_recv() {
            Ok(item) => return item,
            Err(TryRecvError::Closed) => panic!("the channel is closed"),
            Err(TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "nothing came in time");
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

/// Nobody pairs here: the client is known from the start.
struct NoRecords;

impl PairingRecords for NoRecords {
    fn code_spent(&self, _: &PairingCode) -> Result<(), RecordsError> {
        Err(RecordsError::new("nothing is kept here"))
    }

    fn remember(&self, _: &ClientName, _: &Certificate) -> Result<(), RecordsError> {
        Err(RecordsError::new("nothing is kept here"))
    }
}

/// A host whose one agent plays a script, and the connection to it.
struct Remote {
    // Dropped first, as the app drops its ports before anything the host needs goes.
    host: RemoteHost,
    events: UnboundedReceiver<BackendEvent>,
    _server: Server,
    folder: tempfile::TempDir,
}

impl Remote {
    fn start(script: &'static str) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let pid_file = folder.path().join("pid");
        let identity = Identity::generate().unwrap();
        let certificate = identity.certificate().clone();
        let client = Identity::generate().unwrap();
        let access = Access::new(vec![PairedClient {
            name: "client".parse().unwrap(),
            certificate: client.certificate().clone(),
        }]);
        let hosting = Hosting {
            listen: "127.0.0.1:0".parse().unwrap(),
            identity,
            access,
            records: Arc::new(NoRecords),
            version: "0.9.0".parse().unwrap(),
        };
        let serving = move || ports(recorded(script, &pid_file));
        let server = Server::start(hosting, serving).unwrap();
        let (backend, events) = unbounded();
        let (hosts, mut heard) = unbounded();
        let host = RemoteHost::connect(
            HostAddress {
                link: HostLinkId(1),
                host: partitur_core::testing::host(HOST),
                address: server.address().to_string().parse().unwrap(),
                certificate,
                identity: Arc::new(client),
            },
            "0.9.0".parse().unwrap(),
            ToolNotes::default(),
            HtmlOffer::default(),
            Sinks {
                backend,
                git: unbounded().0,
                files: unbounded().0,
                calls: unbounded().0,
                hosts,
            },
        )
        .unwrap();
        let connected = next(&mut heard);
        assert!(
            matches!(connected, HostEvent::Connected { .. }),
            "{connected:?}"
        );
        Self {
            host,
            events,
            _server: server,
            folder,
        }
    }

    /// Opens a session on the host, in the folder of this test.
    fn open(&mut self) -> SessionId {
        let session = SessionId::new();
        let cwd = at_host(HOST, self.folder.path());
        let setup = SessionSetup::for_role(ToolRole::Plain);
        self.host
            .new_session(RequestId(1), session.clone(), &claude(), &cwd, setup)
            .unwrap();
        let created = next(&mut self.events);
        assert!(
            matches!(&created, BackendEvent::SessionCreated { request: RequestId(1), session: of, .. } if *of == session),
            "{created:?}"
        );
        session
    }

    fn prompt(&self, session: &SessionId) {
        let content = vec![PromptContent::Text("hi".to_owned())];
        self.host.prompt(session.clone(), content).unwrap();
    }

    /// What is reported up to the first event that is `last`, that one included.
    fn until(&mut self, last: impl Fn(&BackendEvent) -> bool) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        loop {
            let event = next(&mut self.events);
            let ended = last(&event);
            events.push(event);
            if ended {
                return events;
            }
        }
    }
}

/// Whether `event` ends a turn as an agent ends it that did its work.
fn ends_the_turn(event: &BackendEvent) -> bool {
    matches!(
        event,
        BackendEvent::Update {
            update: AgentUpdate::TurnEnded(StopReason::EndTurn),
            ..
        }
    )
}

/// What the agent says in `events`.
fn said(events: &[BackendEvent]) -> String {
    let texts = events.iter().filter_map(|event| match event {
        BackendEvent::Update {
            update: AgentUpdate::AgentText(text),
            ..
        } => Some(text.as_str()),
        _ => None,
    });
    texts.collect()
}

#[test]
fn a_remote_session_answers_a_prompt() {
    let mut remote = Remote::start("happy");
    let session = remote.open();

    remote.prompt(&session);

    let turn = remote.until(ends_the_turn);
    assert_eq!(said(&turn), "Hello world");
}

#[test]
fn a_remote_permission_is_asked_and_granted() {
    let mut remote = Remote::start("asks");
    let session = remote.open();
    remote.prompt(&session);
    let asked = |event: &BackendEvent| {
        matches!(
            event,
            BackendEvent::Update {
                update: AgentUpdate::PermissionRequested {
                    id: PermissionId(0),
                    ..
                },
                ..
            }
        )
    };
    remote.until(asked);

    let allow = PermissionOptionId::new("allow-once");
    remote
        .host
        .respond_permission(session, PermissionId(0), PermissionAnswer::Chosen(allow))
        .unwrap();

    // The fake fails the call with another text unless it was allowed.
    let turn = remote.until(ends_the_turn);
    let allowed = turn.iter().any(|event| {
        matches!(
            event,
            BackendEvent::Update {
                update: AgentUpdate::ToolCallUpdate {
                    status: Some(ToolStatus::Completed),
                    content: Some(content),
                    ..
                },
                ..
            } if *content == [ToolContent::Text("ok".to_owned())]
        )
    });
    assert!(allowed, "{turn:?}");
}

#[test]
fn a_remote_agent_reports_before_its_turn_ends() {
    let mut remote = Remote::start("reports-tools");
    let session = remote.open();

    remote.prompt(&session);

    let turn = remote.until(ends_the_turn);
    let report = BackendEvent::ToolReported {
        session,
        tool: ModuleEvent::from(SuperpowersV7Event::StartBrainstorming).into(),
    };
    assert!(turn.contains(&report), "{turn:?}");
}

#[test]
fn a_remote_agent_ends_with_the_connection() {
    let mut remote = Remote::start("happy");
    remote.open();
    let pid = std::fs::read_to_string(remote.folder.path().join("pid")).unwrap();
    let pid = pid.trim();
    assert!(alive(pid));

    // The server goes on: only the connection ends.
    drop(remote.host);

    let deadline = Instant::now() + WAIT;
    while alive(pid) {
        assert!(Instant::now() < deadline, "the agent still runs");
        thread::sleep(Duration::from_millis(10));
    }
}
