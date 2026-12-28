#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use partitur_core::testing::{
    Call, GitCall, MemoryFiles, MemoryGit, RecordingBackend, at, at_host,
};
use partitur_core::{
    FilesAnswer, HostEvent, HostLinkId, HostTarget, HtmlOffer, NotConnected, PermissionAnswer,
    PermissionOptionId, ProjectId, ToolNotes, ToolRole,
};

use super::*;
use crate::known_hosts::KnownHosts;
use crate::test_support::{
    Held, MemoryKnown, Side, TestHost, Told, VERSION, claude, created, drained, next, sinks, typed,
    until,
};

/// The ports over this computer, whose adapters are fakes, and the host `host`, which serves fakes
/// of its own.
struct Machines {
    routed: Held<Routed>,
    backend: RecordingBackend,
    git: MemoryGit,
    files: MemoryFiles,
    host: TestHost,
    the_host: Side,
    told: Told,
}

impl Machines {
    async fn connected() -> Self {
        let mut host = TestHost::start();
        let (sinks, mut told) = sinks();
        let the_host = partitur_core::testing::host("host");
        let known = MemoryKnown::new(Arc::clone(&host.keys.client));
        known.remember(&the_host, &host.keys.host).unwrap();
        let linking = Linking {
            known: Arc::new(known),
            version: VERSION.parse().unwrap(),
            notes: ToolNotes::default(),
            html: HtmlOffer::default(),
        };
        let backend = RecordingBackend::new();
        let (git, files) = (MemoryGit::new(), MemoryFiles::new());
        let local = LocalPorts {
            backend: Box::new(backend.clone()),
            git: Box::new(git.clone()),
            files: Box::new(files.clone()),
        };
        let routed = Held::new(route(local, linking, sinks).unwrap());
        let to = HostTarget {
            host: the_host,
            address: typed(host.server.address()),
        };
        routed.links.connect(HostLinkId(1), to);
        let event = next(&mut told.hosts).await;
        assert!(matches!(event, HostEvent::Connected { .. }), "{event:?}");
        Self {
            routed,
            backend,
            git,
            files,
            the_host: host.side().await,
            host,
            told,
        }
    }

    fn open(&self, session: &SessionId, request: u64, cwd: &MachinePath) -> Opened {
        self.routed.backend.new_session(
            RequestId(request),
            session.clone(),
            &claude(),
            cwd,
            SessionSetup::for_role(ToolRole::Plain),
        )
    }

    fn load(&self, session: &SessionId, request: u64, cwd: &MachinePath) -> Opened {
        self.routed.backend.load_session(
            RequestId(request),
            session.clone(),
            &claude(),
            &BackendSessionId::new("b-1"),
            cwd,
            SessionSetup::for_role(ToolRole::Plain),
        )
    }

    /// Lets the agent of `session`, the first opened on `host`, answer its `request`.
    async fn live(&mut self, session: &SessionId, request: u64) {
        until(|| !self.the_host.backend.calls().is_empty()).await;
        self.the_host.report(created(session, request));
        let event = next(&mut self.told.backend).await;
        assert_eq!(event, created(session, request));
    }

    fn ask(&self, request: u64, queries: Vec<FilesQuery>) {
        self.routed.files.query(FilesRequestId(request), queries);
    }

    /// Lets `host` answer its next request of the files.
    async fn host_answers(&self) {
        until(|| self.the_host.files.waiting() == 1).await;
        for event in self.the_host.files.answer() {
            self.the_host.files_events.unbounded_send(event).unwrap();
        }
    }
}

type Opened = Result<(), BackendError>;

fn answered(request: u64, answers: Vec<Result<FilesAnswer, FilesError>>) -> FilesEvent {
    FilesEvent::Answered {
        request: FilesRequestId(request),
        answers,
    }
}

fn not_connected(host: &str) -> NotConnected {
    NotConnected(partitur_core::testing::host(host))
}

fn fetch(repository: MachinePath) -> GitStep {
    GitStep::Fetch {
        repository,
        remote: "origin".into(),
    }
}

fn fetched(repository: MachinePath) -> GitCall {
    GitCall::Fetch {
        repository,
        remote: "origin".into(),
    }
}

fn keep(source: MachinePath) -> FilesQuery {
    FilesQuery::KeepImage {
        source,
        dir: "/kept".into(),
    }
}

#[tokio::test]
async fn a_request_goes_to_the_machine_of_its_paths() {
    let on_host = Machines::connected().await;
    let here = Machines::connected().await;
    for (machines, folder) in [(&on_host, at_host("host", "/w")), (&here, at("/w"))] {
        let Routed { git, .. } = &*machines.routed;
        machines.open(&SessionId::new(), 1, &folder).unwrap();
        git.query(GitRequestId(2), vec![GitQuery::Head(folder.clone())])
            .unwrap();
        git.run(GitRequestId(3), vec![fetch(folder.clone())])
            .unwrap();
        machines.ask(4, vec![FilesQuery::Read(folder)]);
    }

    let the_host = &on_host.the_host;
    until(|| {
        the_host.backend.calls().len() == 1
            && the_host.git.waiting() == 2
            && the_host.files.waiting() == 1
    })
    .await;
    // Each machine reads the path as its own.
    for (backend, git, files) in [
        (&the_host.backend, &the_host.git, &the_host.files),
        (&here.backend, &here.git, &here.files),
    ] {
        let calls = backend.calls();
        let [Call::NewSession { cwd, .. }] = calls.as_slice() else {
            panic!("not one session: {calls:?}");
        };
        assert_eq!(*cwd, at("/w"));
        assert_eq!(git.calls(), [GitCall::Head(at("/w")), fetched(at("/w"))]);
        assert_eq!(files.queries(), [FilesQuery::Read(at("/w"))]);
    }
    for (backend, git, files) in [
        (&on_host.backend, &on_host.git, &on_host.files),
        (
            &here.the_host.backend,
            &here.the_host.git,
            &here.the_host.files,
        ),
    ] {
        assert_eq!(backend.calls(), []);
        assert_eq!(git.calls(), []);
        assert_eq!(files.queries(), []);
    }
}

#[tokio::test]
async fn a_request_over_two_machines_goes_to_that_of_its_first_path() {
    let mut machines = Machines::connected().await;
    let (here, there) = (at("/w"), at_host("host", "/w"));
    let remove = |repository: &MachinePath, path: &MachinePath| {
        vec![GitStep::RemoveWorktree {
            repository: repository.clone(),
            path: path.clone(),
        }]
    };
    let git = &machines.routed.git;

    // The host's side refuses it, naming the path that is not there.
    let refused = git.run(GitRequestId(1), remove(&there, &here));
    assert!(
        matches!(&refused, Err(GitError::WrongMachine(wrong)) if wrong.path == here),
        "{refused:?}"
    );
    let heads = [&there, &here].map(|path| GitQuery::Head(path.clone()));
    let refused = git.query(GitRequestId(2), heads.to_vec());
    assert!(
        matches!(&refused, Err(GitError::WrongMachine(wrong)) if wrong.path == here),
        "{refused:?}"
    );
    machines.ask(
        3,
        vec![FilesQuery::Resolve(vec![there.clone(), here.clone()])],
    );
    let FilesEvent::Answered { answers, .. } = machines.told.files.try_recv().unwrap();
    assert!(
        matches!(answers.as_slice(), [Err(FilesError::WrongMachine(_))]),
        "{answers:?}"
    );
    assert_eq!(machines.git.calls(), []);
    assert_eq!(machines.files.queries(), []);

    git.run(GitRequestId(4), remove(&here, &there)).unwrap();
    assert_eq!(machines.git.calls().len(), 1);
}

#[tokio::test]
async fn a_request_without_a_path_is_local() {
    let machines = Machines::connected().await;
    let git = &machines.routed.git;

    git.query(GitRequestId(1), Vec::new()).unwrap();
    git.run(GitRequestId(2), Vec::new()).unwrap();
    machines.ask(3, vec![FilesQuery::Resolve(Vec::new())]);

    assert_eq!(machines.git.waiting(), 2);
    assert_eq!(machines.files.waiting(), 1);
}

#[tokio::test]
async fn a_session_stays_on_its_machine() {
    let mut machines = Machines::connected().await;
    let session = SessionId::new();
    machines.open(&session, 1, &at_host("host", "/w")).unwrap();
    machines.live(&session, 1).await;

    let go = || vec![PromptContent::Text("go".into())];
    let (option, value) = (ConfigId::new("model"), ConfigValueId::new("fast"));
    let (permission, answer) = (
        PermissionId(5),
        PermissionAnswer::Chosen(PermissionOptionId::new("allow")),
    );
    let backend = &machines.routed.backend;
    backend.prompt(session.clone(), go()).unwrap();
    backend.cancel(session.clone()).unwrap();
    backend
        .set_config(session.clone(), &option, &value)
        .unwrap();
    backend
        .respond_permission(session.clone(), permission, answer.clone())
        .unwrap();
    backend.close_session(session.clone()).unwrap();

    until(|| machines.the_host.backend.calls().len() == 6).await;
    let commands = [
        Call::Prompt {
            session: session.clone(),
            content: go(),
        },
        Call::Cancel {
            session: session.clone(),
        },
        Call::SetConfig {
            session: session.clone(),
            option: option.clone(),
            value: value.clone(),
        },
        Call::RespondPermission {
            session: session.clone(),
            permission,
            answer: answer.clone(),
        },
        Call::CloseSession {
            session: session.clone(),
        },
    ];
    assert_eq!(machines.the_host.backend.calls()[1..], commands);
    assert_eq!(machines.backend.calls(), []);

    // It is forgotten, so this computer's backend says what it thinks of the session.
    let unknown = BackendError::UnknownSession(session.clone());
    machines.backend.fail_next_call_with(unknown.clone());
    let refused = backend.prompt(session.clone(), go());
    assert_eq!(refused, Err(unknown));

    machines.load(&session, 2, &at("/w")).unwrap();
    backend.prompt(session.clone(), go()).unwrap();
    backend.cancel(session.clone()).unwrap();
    backend
        .set_config(session.clone(), &option, &value)
        .unwrap();
    backend
        .respond_permission(session.clone(), permission, answer)
        .unwrap();
    backend.close_session(session).unwrap();
    let calls = machines.backend.calls();
    assert!(
        matches!(&calls[1], Call::LoadSession { cwd, .. } if *cwd == at("/w")),
        "{calls:?}"
    );
    assert_eq!(calls[2..], commands);
    assert_eq!(machines.the_host.backend.calls().len(), 6);
}

#[tokio::test]
async fn a_session_loaded_on_a_host_is_that_hosts() {
    let mut machines = Machines::connected().await;
    let session = SessionId::new();

    machines.load(&session, 1, &at_host("host", "/w")).unwrap();
    machines.live(&session, 1).await;
    machines.routed.backend.cancel(session).unwrap();

    until(|| machines.the_host.backend.calls().len() == 2).await;
    assert_eq!(machines.backend.calls(), []);
}

/// Neither a load nor a new session that a port refuses moves the session.
#[tokio::test]
async fn a_session_whose_opening_is_refused_stays_where_it_was() {
    let mut machines = Machines::connected().await;
    let (on_host, nowhere) = (SessionId::new(), SessionId::new());
    machines.open(&on_host, 1, &at_host("host", "/w")).unwrap();
    machines.live(&on_host, 1).await;

    let refused = Err(BackendError::Unavailable("recording backend".into()));
    machines.backend.fail_next_call();
    assert_eq!(machines.open(&on_host, 2, &at("/w")), refused);
    machines.backend.fail_next_call();
    assert_eq!(machines.load(&on_host, 3, &at("/w")), refused);
    let server = at_host("server", "/w");
    assert!(machines.open(&nowhere, 4, &server).is_err());
    assert!(machines.load(&nowhere, 5, &server).is_err());

    machines.routed.backend.cancel(on_host).unwrap();
    until(|| machines.the_host.backend.calls().len() == 2).await;
    machines.routed.backend.cancel(nowhere).unwrap();
    assert_eq!(machines.backend.calls().len(), 3);
}

#[tokio::test]
async fn a_request_for_an_unknown_host_is_answered() {
    let mut machines = Machines::connected().await;
    let folder = at_host("server", "/w");
    let refused = not_connected("server");
    assert_eq!(refused.to_string(), "server is not connected");

    let error = Err(BackendError::NotConnected(refused.clone()));
    assert_eq!(machines.open(&SessionId::new(), 1, &folder), error);
    assert_eq!(machines.load(&SessionId::new(), 2, &folder), error);
    let git = &machines.routed.git;
    let error = Err(GitError::NotConnected(refused.clone()));
    let queries = vec![GitQuery::Head(folder.clone())];
    assert_eq!(git.query(GitRequestId(3), queries), error);
    assert_eq!(git.run(GitRequestId(4), vec![fetch(folder.clone())]), error);

    let error = || Err(FilesError::NotConnected(refused.clone()));
    let read = FilesQuery::Read(folder.clone());
    machines.ask(5, vec![read.clone(), read]);
    machines.ask(6, vec![keep(folder)]);
    assert_eq!(
        drained(&mut machines.told.files),
        [
            answered(5, vec![error(), error()]),
            answered(6, vec![error()])
        ]
    );
    assert_eq!(machines.backend.calls(), []);
    assert_eq!(machines.git.calls(), []);
    assert_eq!(machines.files.queries(), []);
}

#[tokio::test]
async fn the_settings_stay_on_the_client() {
    let machines = Machines::connected().await;
    let settings = FilesQuery::Settings(ProjectId::new());

    machines.ask(1, vec![settings.clone()]);

    assert_eq!(machines.files.queries(), [settings]);
}

#[tokio::test]
async fn a_picture_on_the_host_is_kept_on_the_client() {
    let mut machines = Machines::connected().await;
    let source = at_host("host", "/w/a.png");
    machines.the_host.files.add_file("/w/a.png", "pixels");

    machines.ask(7, vec![keep(source.clone())]);
    machines.host_answers().await;
    until(|| machines.files.waiting() == 1).await;

    let read = FilesQuery::ReadImage(at("/w/a.png"));
    assert_eq!(machines.the_host.files.queries(), [read]);
    let store = FilesQuery::StoreImage {
        source,
        dir: "/kept".into(),
        picture: PictureBytes::new(b"pixels".to_vec()),
    };
    assert_eq!(machines.files.queries(), [store]);
    // The app hears of it from the port that has the folder, and of nothing before.
    assert_eq!(drained(&mut machines.told.files), []);
    let kept = Ok(FilesAnswer::ImageKept("1-a.png".into()));
    assert_eq!(machines.files.answer(), [answered(7, vec![kept])]);
}

#[tokio::test]
async fn a_picture_the_host_cannot_read_ends_in_that_error() {
    let mut machines = Machines::connected().await;

    machines.ask(7, vec![keep(at_host("host", "/w/gone.png"))]);
    machines.host_answers().await;

    let error = FilesError::Image("cannot show /w/gone.png: no such file".into());
    assert_eq!(
        next(&mut machines.told.files).await,
        answered(7, vec![Err(error)])
    );
    assert_eq!(machines.files.queries(), []);
}

#[tokio::test]
async fn a_picture_next_to_other_queries_is_unavailable() {
    let mut machines = Machines::connected().await;
    let source = at_host("host", "/w/a.png");

    let queries = vec![keep(source.clone()), FilesQuery::Read(source)];
    machines.ask(7, queries);

    let FilesEvent::Answered { request, answers } = machines.told.files.try_recv().unwrap();
    assert_eq!((request, answers.len()), (FilesRequestId(7), 2));
    assert!(
        answers
            .iter()
            .all(|answer| matches!(answer, Err(FilesError::Unavailable(_)))),
        "{answers:?}"
    );
    assert_eq!(machines.files.queries(), []);
}

#[tokio::test]
async fn a_picture_that_is_stored_stays_on_the_client_wherever_it_came_from() {
    let machines = Machines::connected().await;
    let (here, there) = (keep(at("/w/a.png")), at_host("host", "/w/a.png"));
    let store = FilesQuery::StoreImage {
        source: there.clone(),
        dir: "/kept".into(),
        picture: PictureBytes::new(vec![1]),
    };
    let read = FilesQuery::Read(there);

    machines.ask(1, vec![here.clone()]);
    machines.ask(2, vec![store.clone()]);
    machines.ask(3, vec![read.clone(), store.clone()]);

    let queries = machines.files.queries();
    assert_eq!(queries, [here, store.clone(), read, store]);
}

#[tokio::test]
async fn a_picture_ends_before_its_host_is_lost() {
    let mut machines = Machines::connected().await;
    let ask = |routed: &Routed, request| {
        let queries = vec![keep(at_host("host", "/w/a.png"))];
        routed.files.query(FilesRequestId(request), queries);
    };
    ask(&machines.routed, 7);
    until(|| machines.the_host.files.waiting() == 1).await;

    machines.host.server.dropped().await;
    let event = next(&mut machines.told.hosts).await;
    assert!(matches!(event, HostEvent::Lost { .. }), "{event:?}");

    let lost = FilesError::Unavailable("the connection to host was lost".into());
    let told = drained(&mut machines.told.files);
    assert_eq!(told, [answered(7, vec![Err(lost)])]);

    ask(&machines.routed, 8);
    let refused = FilesError::NotConnected(not_connected("host"));
    let told = drained(&mut machines.told.files);
    assert_eq!(told, [answered(8, vec![Err(refused)])]);
    assert_eq!(machines.files.queries(), []);
}

#[tokio::test]
async fn a_host_that_is_gone_is_refused_like_an_unknown_one() {
    let mut machines = Machines::connected().await;
    let session = SessionId::new();
    machines.open(&session, 1, &at_host("host", "/w")).unwrap();
    machines.live(&session, 1).await;

    machines
        .routed
        .links
        .disconnect(&partitur_core::testing::host("host"));
    let event = next(&mut machines.told.hosts).await;
    assert!(matches!(event, HostEvent::Lost { .. }), "{event:?}");

    // The session stays that host's, so this computer's backend is not asked.
    let refused = machines.routed.backend.cancel(session);
    assert_eq!(
        refused,
        Err(BackendError::NotConnected(not_connected("host")))
    );
    assert_eq!(machines.backend.calls(), []);
}
