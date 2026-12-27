#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unnecessary_wraps
)]

use partitur_core::testing::at;
use partitur_core::{
    BackendId, BackendSessionId, Diff, ModuleEvent, PeerTool, PictureBytes, ProjectId,
    ProjectListing, ProjectSettings, PromptContent, Question, QuestionOption, RepoInfo,
    SessionSetup, Subfolders, SuperpowersV7Event, ToolRole,
};

use super::*;
use crate::test_support::{capture_the_log, logged};

const LOST: &str = "the connection to host was lost";

fn connected() -> HostState {
    let mut state = HostState::new(partitur_core::testing::host("host"));
    state.connect();
    state
}

fn created(session: &SessionId, request: u64) -> BackendEvent {
    BackendEvent::SessionCreated {
        request: RequestId(request),
        session: session.clone(),
        backend_session: BackendSessionId::new("b-1"),
        config: Vec::new(),
    }
}

fn loaded(session: &SessionId, request: u64) -> BackendEvent {
    BackendEvent::SessionLoaded {
        request: RequestId(request),
        session: session.clone(),
        config: Vec::new(),
    }
}

fn text(session: &SessionId) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update: AgentUpdate::AgentText("hello".into()),
    }
}

fn closed(session: &SessionId, error: SessionFailure) -> BackendEvent {
    BackendEvent::SessionClosed {
        session: session.clone(),
        error,
    }
}

fn failed(session: &SessionId, request: u64, error: SessionFailure) -> BackendEvent {
    BackendEvent::RequestFailed {
        request: RequestId(request),
        session: session.clone(),
        error,
    }
}

fn list_sessions() -> PartiturTool {
    PartiturTool::Peers(PeerTool::ListSessions)
}

fn call(id: u64) -> SessionReport {
    SessionReport::Call {
        call: CallId(id),
        tool: list_sessions(),
    }
}

fn asked(id: u64) -> Option<Taken> {
    Some(Taken::Call {
        call: CallId(id),
        tool: list_sessions(),
    })
}

impl HostState {
    /// Takes in `event` from the stream of `session`, and says whether it is passed on.
    fn passes(&mut self, session: &SessionId, event: BackendEvent) -> bool {
        let taken = self.take_in(session, SessionReport::Event(event.clone()));
        assert!(taken.is_none() || taken == Some(Taken::Event(event)));
        taken.is_some()
    }

    /// Opens `session` with `request`, and reads the mark of that opening.
    fn begin(&mut self, session: &SessionId, request: u64) -> OpeningId {
        let opening = self.open(session, RequestId(request));
        let taken = self.take_in(session, SessionReport::Opening(opening));
        assert_eq!(taken, None);
        opening
    }

    /// Opens `session` and takes in that it is.
    fn begin_live(&mut self, session: &SessionId, request: u64) {
        self.begin(session, request);
        assert!(self.passes(session, created(session, request)));
    }
}

#[test]
fn a_session_is_live_from_its_answer_to_its_end() {
    let session = SessionId::new();
    for answer in [created(&session, 1), loaded(&session, 1)] {
        let mut state = connected();
        assert!(!state.is_live(&session));
        state.begin(&session, 1);
        assert!(!state.is_live(&session));

        assert!(state.passes(&session, answer));
        assert!(state.is_live(&session));

        assert!(state.passes(&session, text(&session)));
        assert!(state.is_live(&session));

        assert!(state.passes(&session, closed(&session, SessionFailure::AgentExited)));
        assert!(!state.is_live(&session));
        assert!(!state.passes(&session, text(&session)));
    }
}

#[test]
fn a_session_that_is_closed_or_fails_to_open_is_not_live() {
    let (one, two) = (SessionId::new(), SessionId::new());
    let mut state = connected();
    state.begin_live(&one, 1);
    state.begin(&two, 2);

    assert!(state.close(&one));
    assert!(!state.close(&one));
    assert!(state.passes(&two, failed(&two, 2, SessionFailure::AgentExited)));

    assert!(!state.is_live(&one));
    assert!(!state.is_live(&two));
    assert!(!state.close(&two));
    assert_eq!(state.lose(LOST), []);
}

#[test]
fn an_answer_to_another_opening_request_changes_nothing() {
    let session = SessionId::new();
    let mut state = connected();
    state.begin(&session, 1);

    assert!(!state.passes(&session, created(&session, 2)));
    assert!(!state.passes(&session, loaded(&session, 2)));
    assert!(!state.passes(&session, failed(&session, 2, SessionFailure::AgentExited)));
    // A session that was not opened yet has not ended either.
    assert!(!state.passes(&session, closed(&session, SessionFailure::AgentExited)));
    assert!(!state.is_live(&session));

    assert!(state.passes(&session, created(&session, 1)));
    // The request is answered now.
    assert!(!state.passes(&session, created(&session, 1)));
    assert!(!state.passes(&session, loaded(&session, 1)));
    assert!(!state.passes(&session, failed(&session, 1, SessionFailure::AgentExited)));
    assert!(state.is_live(&session));
}

#[test]
fn what_is_reported_outside_the_current_opening_is_dropped() {
    let session = SessionId::new();
    let mut state = connected();
    let first = state.begin(&session, 1);
    assert!(state.passes(&session, text(&session)));

    assert!(state.close(&session));
    assert!(!state.passes(&session, text(&session)));
    let second = state.open(&session, RequestId(2));
    assert_ne!(first, second);
    assert!(!state.passes(&session, text(&session)));
    // The mark of the first opening may still be on its way as well.
    state.take_in(&session, SessionReport::Opening(first));
    assert!(!state.passes(&session, created(&session, 2)));
    assert_eq!(state.take_in(&session, call(1)), None);

    state.take_in(&session, SessionReport::Opening(second));
    assert!(state.passes(&session, created(&session, 2)));
    assert!(state.is_live(&session));
}

#[test]
fn a_new_opening_takes_the_place_of_the_last_one() {
    let session = SessionId::new();
    let mut state = connected();
    state.begin_live(&session, 1);
    assert_eq!(state.take_in(&session, call(1)), asked(1));

    state.open(&session, RequestId(2));

    assert!(!state.is_live(&session));
    assert!(!state.waits(&session, CallId(1)));
    assert!(!state.passes(&session, text(&session)));
    assert_eq!(
        state.lose(LOST),
        [Ending::Backend(failed(
            &session,
            2,
            SessionFailure::RequestFailed(LOST.into())
        ))]
    );
}

#[test]
fn a_report_that_names_another_session_is_dropped() {
    let (lane, other) = (SessionId::new(), SessionId::new());
    let mut state = connected();
    state.begin_live(&lane, 1);
    state.begin_live(&other, 2);

    assert!(!state.passes(&lane, text(&other)));
    assert!(!state.passes(&lane, closed(&other, SessionFailure::AgentExited)));

    assert!(state.is_live(&lane));
    assert!(state.is_live(&other));
}

#[test]
fn a_report_of_a_session_that_was_never_opened_is_dropped() {
    let session = SessionId::new();
    let mut state = connected();

    state.take_in(&session, SessionReport::Opening(OpeningId(1)));

    assert!(!state.passes(&session, text(&session)));
    assert_eq!(state.take_in(&session, call(1)), None);
    state.take_in(&session, SessionReport::Abandoned { call: CallId(1) });
    assert!(!state.is_live(&session));
}

/// Whatever else a tool does, the app does it, and is asked with a call.
#[test]
fn a_report_of_a_tool_that_needs_the_app_is_dropped() {
    let session = SessionId::new();
    let mut state = connected();
    state.begin_live(&session, 1);
    let reported = |tool| BackendEvent::ToolReported {
        session: session.clone(),
        tool,
    };
    let question = |labels: &[&str]| {
        PartiturTool::AskUser(Question {
            text: "Which one?".into(),
            options: labels
                .iter()
                .map(|&label| QuestionOption {
                    label: label.into(),
                    description: None,
                })
                .collect(),
        })
    };

    // The host refuses the second itself, so it does not report it either.
    for dropped in [list_sessions(), question(&["only one"])] {
        assert!(!state.passes(&session, reported(dropped)));
    }

    let event = ModuleEvent::from(SuperpowersV7Event::StartBrainstorming);
    for told in [PartiturTool::Workflow(event), question(&["a", "b"])] {
        assert!(state.passes(&session, reported(told)));
    }
}

#[test]
fn a_call_waits_for_one_answer() {
    let session = SessionId::new();
    let mut state = connected();
    state.begin_live(&session, 1);

    assert_eq!(state.take_in(&session, call(7)), asked(7));
    // Its number is taken while it waits.
    assert_eq!(state.take_in(&session, call(7)), None);
    assert_eq!(state.take_in(&session, call(8)), asked(8));

    assert!(state.waits(&session, CallId(7)));
    assert!(state.answer_call(&session, CallId(7)));
    assert!(!state.waits(&session, CallId(7)));
    assert!(!state.answer_call(&session, CallId(7)));
    assert!(state.waits(&session, CallId(8)));
    assert!(!state.waits(&SessionId::new(), CallId(8)));
    assert!(!state.answer_call(&SessionId::new(), CallId(8)));
}

#[test]
fn a_call_nobody_waits_for_takes_no_answer() {
    let session = SessionId::new();
    let mut state = connected();
    state.begin_live(&session, 1);
    for id in 1..=2 {
        state.take_in(&session, call(id));
    }

    let abandoned = SessionReport::Abandoned { call: CallId(1) };
    assert_eq!(state.take_in(&session, abandoned), None);
    assert!(!state.waits(&session, CallId(1)));
    assert!(!state.answer_call(&session, CallId(1)));
    assert!(state.waits(&session, CallId(2)));

    // Nor does one whose session has ended.
    assert!(state.passes(&session, closed(&session, SessionFailure::AgentExited)));
    assert!(!state.waits(&session, CallId(2)));
    assert!(!state.answer_call(&session, CallId(2)));
}

fn head_and_changes() -> GitAsk {
    GitAsk::Query(vec![GitQuery::Head(at("/w")), GitQuery::Changes(at("/w"))])
}

fn git(request: u64, answers: Vec<Result<GitAnswer, GitError>>) -> Answer {
    Answer::Git(GitEvent::Answered {
        request: GitRequestId(request),
        answers,
    })
}

fn ran(request: u64, done: usize, result: Result<(), GitError>) -> Answer {
    Answer::Git(GitEvent::Ran {
        request: GitRequestId(request),
        done,
        result,
    })
}

fn files(request: u64, answers: Vec<Result<FilesAnswer, FilesError>>) -> Answer {
    Answer::Files(FilesEvent::Answered {
        request: FilesRequestId(request),
        answers,
    })
}

fn git_unfit<T>() -> Result<T, GitError> {
    Err(GitError::Unavailable(UNFIT.into()))
}

#[test]
fn a_request_is_answered_once() {
    let mut state = connected();
    let answer = git(
        1,
        vec![
            Ok(GitAnswer::Commit("abc".into())),
            Err(GitError::Spawn("no git".into())),
        ],
    );
    assert_eq!(state.answered(answer.clone()), None);

    state.asked_git(GitRequestId(1), head_and_changes());
    // The same number asks something else of the files.
    assert_eq!(state.answered(files(1, Vec::new())), None);
    assert_eq!(state.answered(answer.clone()), Some(answer.clone()));
    assert_eq!(state.answered(answer), None);

    state.asked_git(GitRequestId(2), GitAsk::Run);
    assert_eq!(state.answered(ran(2, 1, Ok(()))), Some(ran(2, 1, Ok(()))));
    assert_eq!(state.answered(ran(2, 1, Ok(()))), None);

    state.asked_files(FilesRequestId(3), vec![FilesQuery::Read(at("/w/a"))]);
    let answer = files(3, vec![Ok(FilesAnswer::Read(None))]);
    assert_eq!(state.answered(answer.clone()), Some(answer.clone()));
    assert_eq!(state.answered(answer), None);
    assert_eq!(state.lose(LOST), []);
}

#[test]
fn an_answer_is_expected_once_for_each_open_request() {
    let (git, files) = (
        AnswerTo::Git(GitRequestId(1)),
        AnswerTo::Files(FilesRequestId(1)),
    );
    let mut state = connected();
    assert!(!state.expects(&git));

    state.asked_git(GitRequestId(1), GitAsk::Run);
    // The same number is no request of the files.
    assert!(!state.expects(&files));
    assert!(state.expects(&git));
    assert!(!state.expects(&git));

    state.asked_files(FilesRequestId(1), Vec::new());
    assert!(state.expects(&files));
    assert!(!state.expects(&files));

    // One that is only announced is open all the same.
    assert_eq!(state.lose(LOST).len(), 2);
    assert!(!state.expects(&git));
    assert!(!state.expects(&files));
}

#[test]
fn only_an_answer_nobody_waits_for_is_logged() {
    capture_the_log();
    let mut state = HostState::new(partitur_core::testing::host(
        "host-with-one-answer-too-many",
    ));
    let git = AnswerTo::Git(GitRequestId(1));
    let lines = || logged("host-with-one-answer-too-many");

    state.asked_git(GitRequestId(1), GitAsk::Run);
    assert!(state.expects(&git));
    assert_eq!(lines(), [""; 0]);

    assert!(!state.expects(&git));
    let lines = lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("an answer nobody waits for is not read"));
}

#[test]
fn an_answer_with_another_count_of_parts_fails_each_part() {
    let commit = || Ok(GitAnswer::Commit("abc".into()));
    for parts in [vec![], vec![commit()], vec![commit(), commit(), commit()]] {
        let mut state = connected();
        state.asked_git(GitRequestId(1), head_and_changes());

        assert_eq!(
            state.answered(git(1, parts)),
            Some(git(1, vec![git_unfit(), git_unfit()]))
        );
    }

    let mut state = connected();
    state.asked_files(FilesRequestId(1), vec![FilesQuery::Read(at("/w/a"))]);
    assert_eq!(
        state.answered(files(1, Vec::new())),
        Some(files(1, vec![Err(files_unfit())]))
    );
}

#[test]
fn an_answer_of_the_other_kind_of_request_fails_it() {
    let mut state = connected();
    state.asked_git(GitRequestId(1), head_and_changes());
    state.asked_git(GitRequestId(2), GitAsk::Run);

    assert_eq!(
        state.answered(ran(1, 2, Ok(()))),
        Some(git(1, vec![git_unfit(), git_unfit()]))
    );
    assert_eq!(
        state.answered(git(2, vec![Ok(GitAnswer::Changes(1))])),
        Some(ran(2, 0, git_unfit()))
    );
}

/// Every query of git with the answer it takes, one after another so that a new kind of
/// query does not compile until it is listed.
fn git_queries() -> Vec<(GitQuery, GitAnswer)> {
    let commit = || GitAnswer::Commit("abc".into());
    let folder = at("/w");
    let repo = GitAnswer::Repo(RepoInfo {
        worktrees: Vec::new(),
        branches: Vec::new(),
        remote_branches: Vec::new(),
    });
    let first = (GitQuery::Inspect(folder.clone()), repo);
    std::iter::successors(Some(first), |(query, _)| match query {
        GitQuery::Inspect(_) => Some((GitQuery::Changes(folder.clone()), GitAnswer::Changes(1))),
        GitQuery::Changes(_) => Some((
            GitQuery::TrackedChanges(folder.clone()),
            GitAnswer::Changes(1),
        )),
        GitQuery::TrackedChanges(_) => Some((
            GitQuery::IsMerged {
                repository: folder.clone(),
                branch: "a".into(),
                base: "b".into(),
            },
            GitAnswer::Merged(true),
        )),
        GitQuery::IsMerged { .. } => Some((
            GitQuery::Toplevel(folder.clone()),
            GitAnswer::Folder(folder.clone()),
        )),
        GitQuery::Toplevel(_) => Some((GitQuery::Head(folder.clone()), commit())),
        GitQuery::Head(_) => Some((
            GitQuery::MergeBase {
                folder: folder.clone(),
                a: "a".into(),
                b: "b".into(),
            },
            commit(),
        )),
        GitQuery::MergeBase { .. } => Some((
            GitQuery::Log {
                folder: folder.clone(),
                from: "a".into(),
                to: "b".into(),
            },
            GitAnswer::Log(Vec::new()),
        )),
        GitQuery::Log { .. } => Some((
            GitQuery::Diff {
                folder: folder.clone(),
                from: None,
                to: "b".into(),
            },
            GitAnswer::Diff(Diff::default()),
        )),
        GitQuery::Diff { .. } => None,
    })
    .collect()
}

#[test]
fn a_part_of_git_that_does_not_fit_its_query_fails_alone() {
    let pairs = git_queries();
    let queries: Vec<_> = pairs.iter().map(|(query, _)| query.clone()).collect();
    let mut state = connected();

    for (asked, fitting) in &pairs {
        for (other, answer) in &pairs {
            let request = GitRequestId(1);
            state.asked_git(
                request,
                GitAsk::Query(vec![asked.clone(), queries[0].clone()]),
            );
            let repo = pairs[0].1.clone();
            let fits = std::mem::discriminant(answer) == std::mem::discriminant(fitting);
            let first = if fits {
                Ok(answer.clone())
            } else {
                git_unfit()
            };

            assert_eq!(
                state.answered(git(1, vec![Ok(answer.clone()), Ok(repo.clone())])),
                Some(git(1, vec![first, Ok(repo)])),
                "{asked:?} answered as {other:?}"
            );
        }
    }
}

#[test]
fn a_part_of_the_files_that_does_not_fit_its_query_fails_alone() {
    let pairs = [
        (
            FilesQuery::Scan(at("/w")),
            FilesAnswer::Scanned(ProjectListing {
                root: at("/w"),
                entries: Vec::new(),
                children: Vec::new(),
            }),
        ),
        (
            FilesQuery::Read(at("/w/a")),
            FilesAnswer::Read(Some("a".into())),
        ),
        (
            FilesQuery::Folders(at("/w")),
            FilesAnswer::Folders(Subfolders {
                folder: at("/w"),
                folders: Vec::new(),
                more: false,
            }),
        ),
        (
            FilesQuery::Resolve(Vec::new()),
            FilesAnswer::Resolved(Vec::new()),
        ),
        (
            FilesQuery::ReadImage(at("/w/a.png")),
            FilesAnswer::ImageRead(PictureBytes::new(vec![1])),
        ),
    ];
    // What the client asks no host for. The settings hold commands it would run.
    let never = [
        FilesAnswer::Settings(ProjectSettings::default()),
        FilesAnswer::ImageKept("a.png".into()),
    ];
    let answers: Vec<_> = pairs.iter().map(|(_, answer)| answer.clone()).collect();
    let mut state = connected();

    for (asked, fitting) in &pairs {
        for answer in answers.iter().chain(&never) {
            let read = || Ok(FilesAnswer::Read(None));
            let queries = vec![FilesQuery::Read(at("/w/b")), asked.clone()];
            state.asked_files(FilesRequestId(1), queries);
            let last = if answer == fitting {
                Ok(answer.clone())
            } else {
                Err(files_unfit())
            };

            assert_eq!(
                state.answered(files(1, vec![read(), Ok(answer.clone())])),
                Some(files(1, vec![read(), last])),
                "{asked:?}"
            );
        }
    }
}

#[test]
fn nothing_answers_what_no_host_is_asked() {
    let source = at("/w/a.png");
    for (query, answer) in [
        (
            FilesQuery::Settings(ProjectId::new()),
            FilesAnswer::Settings(ProjectSettings::default()),
        ),
        (
            FilesQuery::KeepImage {
                source: source.clone(),
                dir: "/kept".into(),
            },
            FilesAnswer::ImageKept("a.png".into()),
        ),
        (
            FilesQuery::StoreImage {
                source,
                dir: "/kept".into(),
                picture: PictureBytes::new(vec![1]),
            },
            FilesAnswer::ImageKept("a.png".into()),
        ),
    ] {
        let mut state = connected();
        state.asked_files(FilesRequestId(1), vec![query]);

        assert_eq!(
            state.answered(files(1, vec![Ok(answer)])),
            Some(files(1, vec![Err(files_unfit())]))
        );
    }
}

#[test]
fn a_lost_connection_answers_all_that_is_open_once() {
    let mut state = connected();
    let [live, opening, ended] = [(); 3].map(|()| SessionId::new());
    state.begin_live(&live, 1);
    state.take_in(&live, call(1));
    state.open(&opening, RequestId(2));
    state.begin_live(&ended, 3);
    state.close(&ended);
    state.asked_git(GitRequestId(1), head_and_changes());
    state.asked_git(GitRequestId(2), GitAsk::Run);
    let queries = vec![FilesQuery::Read(at("/a")), FilesQuery::Read(at("/b"))];
    state.asked_files(FilesRequestId(3), queries);

    let mut endings = state.lose(LOST);

    let lost = || SessionFailure::RequestFailed(LOST.into());
    let git_lost = || GitError::Unavailable(LOST.into());
    let files_lost = || Err(FilesError::Unavailable(LOST.into()));
    for expected in [
        Ending::Backend(closed(&live, lost())),
        Ending::Backend(failed(&opening, 2, lost())),
        Ending::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Err(git_lost()), Err(git_lost())],
        }),
        Ending::Git(GitEvent::Ran {
            request: GitRequestId(2),
            done: 0,
            result: Err(git_lost()),
        }),
        Ending::Files(FilesEvent::Answered {
            request: FilesRequestId(3),
            answers: vec![files_lost(), files_lost()],
        }),
    ] {
        let at = endings.iter().position(|ending| *ending == expected);
        endings.remove(at.unwrap_or_else(|| panic!("no {expected:?} in {endings:?}")));
    }
    assert_eq!(endings, []);
    assert!(!state.is_connected());
    assert!(!state.is_live(&live));
    assert!(!state.waits(&live, CallId(1)));
    assert_eq!(state.lose(LOST), []);
}

#[test]
fn a_host_is_connected_from_its_greeting_to_its_loss() {
    let mut state = HostState::new(partitur_core::testing::host("host"));
    assert!(!state.is_connected());
    state.connect();
    assert!(state.is_connected());
    state.lose(LOST);
    assert!(!state.is_connected());
}

#[test]
fn the_sessions_of_a_host_are_the_open_ones() {
    let mut state = connected();
    let [open, closed] = [(); 2].map(|()| SessionId::new());
    state.open(&open, RequestId(1));
    state.open(&closed, RequestId(2));
    state.close(&closed);

    assert_eq!(state.sessions(), [open]);
}

#[test]
fn a_request_that_cannot_be_sent_is_answered_once() {
    let mut state = connected();
    let queries = vec![GitQuery::Head(at("/w")), GitQuery::Changes(at("/w"))];
    let query = ToHost::GitQuery {
        request: GitRequestId(1),
        queries: queries.clone(),
    };
    let run = ToHost::GitRun {
        request: GitRequestId(2),
        steps: Vec::new(),
    };
    let reads = vec![FilesQuery::Read(at("/w/a"))];
    let read = ToHost::Files {
        request: FilesRequestId(1),
        queries: reads.clone(),
    };
    let git_error = || GitError::Unavailable("too long".into());
    state.asked_git(GitRequestId(1), GitAsk::Query(queries));
    state.asked_git(GitRequestId(2), GitAsk::Run);
    state.asked_files(FilesRequestId(1), reads);

    assert_eq!(
        state.unsent_request(&query, "too long"),
        Some(Ending::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Err(git_error()), Err(git_error())],
        }))
    );
    assert_eq!(
        state.unsent_request(&run, "too long"),
        Some(Ending::Git(GitEvent::Ran {
            request: GitRequestId(2),
            done: 0,
            result: Err(git_error()),
        }))
    );
    assert_eq!(
        state.unsent_request(&read, "too long"),
        Some(Ending::Files(FilesEvent::Answered {
            request: FilesRequestId(1),
            answers: vec![Err(FilesError::Unavailable("too long".into()))],
        }))
    );
    for message in [query, run, read, ToHost::HtmlOffered] {
        assert_eq!(state.unsent_request(&message, "too long"), None);
    }
    assert_eq!(state.lose(LOST), []);
}

fn new(opening: OpeningId, request: u64) -> SessionCommand {
    SessionCommand::New {
        opening,
        request: RequestId(request),
        backend: BackendId::try_from("claude").unwrap(),
        cwd: at("/w"),
        setup: SessionSetup::for_role(ToolRole::Plain),
    }
}

fn load(opening: OpeningId, request: u64) -> SessionCommand {
    SessionCommand::Load {
        opening,
        request: RequestId(request),
        backend: BackendId::try_from("claude").unwrap(),
        backend_session: BackendSessionId::new("b-1"),
        cwd: at("/w"),
        setup: SessionSetup::for_role(ToolRole::Plain),
    }
}

#[test]
fn an_opening_that_cannot_be_sent_fails_with_its_request() {
    for command in [new, load] {
        let session = SessionId::new();
        let mut state = connected();
        let first = state.open(&session, RequestId(1));
        let second = state.open(&session, RequestId(2));

        // The first was replaced meanwhile, so nobody waits for it.
        assert_eq!(
            state.unsent_command(&session, &command(first, 1), "too long"),
            None
        );
        assert_eq!(
            state.unsent_command(&session, &command(second, 2), "too long"),
            Some(Ending::Backend(failed(
                &session,
                2,
                SessionFailure::Internal("too long".into())
            )))
        );
        assert_eq!(state.lose(LOST), []);
    }
}

#[test]
fn a_prompt_that_cannot_be_sent_fails_its_session() {
    let session = SessionId::new();
    let mut state = connected();
    let prompt = SessionCommand::Prompt(vec![PromptContent::Text("go".into())]);
    state.begin(&session, 1);
    assert_eq!(state.unsent_command(&session, &prompt, "too long"), None);
    assert!(state.passes(&session, created(&session, 1)));

    assert_eq!(
        state.unsent_command(&session, &prompt, "too long"),
        Some(Ending::Backend(BackendEvent::Update {
            session: session.clone(),
            update: AgentUpdate::Failed("too long".into()),
        }))
    );
    assert!(state.is_live(&session));
    // Nothing waits for any other command.
    assert_eq!(
        state.unsent_command(&session, &SessionCommand::Cancel, "too long"),
        None
    );
}

#[test]
fn the_reader_of_a_picture_is_known_until_the_picture_ends() {
    let mut state = connected();
    let request = FilesRequestId(1);
    state.reads_for(request, PictureReader::new(|_| {}));

    assert!(state.reader_of(FilesRequestId(2)).is_none());
    let reader = state.reader_of(request);
    assert_eq!(format!("{reader:?}"), "Some(PictureReader)");
    assert!(state.reader_of(request).is_none());
}

#[test]
fn a_reader_gets_the_picture_or_why_there_is_none() {
    let picture = || PictureBytes::new(vec![1]);
    let gone = || FilesError::Image("no such file".into());
    for (answers, expected) in [
        (vec![Ok(FilesAnswer::ImageRead(picture()))], Ok(picture())),
        (vec![Err(gone())], Err(gone())),
        (vec![Ok(FilesAnswer::Read(None))], Err(files_unfit())),
        (vec![], Err(files_unfit())),
    ] {
        let (told, read) = std::sync::mpsc::channel();
        let reader = PictureReader::new(move |picture| told.send(picture).unwrap());

        reader.read(FilesEvent::Answered {
            request: FilesRequestId(1),
            answers,
        });

        assert_eq!(read.try_recv(), Ok(expected));
    }
}
