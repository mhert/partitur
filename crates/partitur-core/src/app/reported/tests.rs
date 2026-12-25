#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::testing::at;
use std::sync::Arc;

use super::*;
use crate::app::git_ask::GitAsk;
use crate::app::ids::{GitOwner, Ids};
use crate::app::test_support::{repository, stored_session};
use crate::git::{GitAnswer, GitQuery, Head, LocalBranch, RepoInfo, WorktreeInfo};
use crate::ids::{GitRequestId, ProjectId, SessionId};
use crate::project::{Project, Repository};
use crate::session::{Fold, Scope, Session};
use crate::testing::RecordingReply;
use crate::tool_call::ToolReply;

/// The folder of the project the tests report in.
const ROOT: &str = "/work/shop";

/// A project at [`ROOT`] with a repository below it for each of `names`.
fn project(names: &[&str]) -> Project {
    let root = at(ROOT);
    Project {
        id: ProjectId::new(),
        root: root.clone(),
        name: "shop".into(),
        repositories: names
            .iter()
            .map(|name| Repository {
                id: repository(name),
                path: root.join(name),
                name: (*name).into(),
                instruction_files: Vec::new(),
                is_root: false,
            })
            .collect(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

/// A plain session of `project` that works in `api`.
fn in_api(project: &Project) -> Session {
    Session {
        scope: Scope::Repository(repository("api")),
        cwd: project.root.join("api"),
        ..stored_session(project, "reporter", 1)
    }
}

/// A plain session of the whole `project`.
fn in_project(project: &Project) -> Session {
    stored_session(project, "reporter", 1)
}

/// The path of the repository `name` of the project at [`ROOT`].
fn path_of(name: &str) -> MachinePath {
    at(ROOT).join(name)
}

/// A reply that records what it is sent, and the same reply as the component takes it.
fn reply() -> (Arc<RecordingReply>, Arc<dyn ToolReply>) {
    let recording = RecordingReply::new();
    let reply: Arc<dyn ToolReply> = recording.clone();
    (recording, reply)
}

/// Reports `branch` and `worktree` for `session` of `project` in the repository it names, and
/// returns the request git is asked.
fn ask(
    reports: &mut WorkspaceReports,
    ids: &mut Ids,
    found: (&Session, &Project),
    branch: &str,
    worktree: Option<&MachinePath>,
    reply: &Arc<dyn ToolReply>,
) -> GitAsk {
    let reported = reports
        .report(
            Ok(found),
            None,
            branch,
            worktree.map(|worktree| worktree.as_path().to_path_buf()),
            reply,
            ids,
        )
        .unwrap();
    let Reported::Ask(ask) = reported else {
        panic!("expected a request to git: {reported:?}");
    };
    ask
}

/// What git answers about `api` with its main checkout on `main`, the branches `main` and
/// `feat/x`, the extra `worktrees`, and then the folder it resolved the named worktree to.
fn api_answers(
    worktrees: Vec<WorktreeInfo>,
    resolved: Option<&MachinePath>,
) -> Vec<Result<GitAnswer, crate::git::GitError>> {
    let mut all = vec![WorktreeInfo {
        path: path_of("api"),
        head: Head::Branch("main".into()),
        prunable: false,
    }];
    all.extend(worktrees);
    let branch = |name: &str| LocalBranch {
        name: name.into(),
        upstream_remote: None,
    };
    let mut answers = vec![Ok(GitAnswer::Repo(RepoInfo {
        worktrees: all,
        branches: vec![branch("main"), branch("feat/x")],
        remote_branches: Vec::new(),
    }))];
    answers.extend(resolved.map(|folder| Ok(GitAnswer::Folder(folder.clone()))));
    answers
}

/// Takes `effect` apart as a report to record, sending a probe through its reply so the test
/// can tell which reply it carries.
fn recorded(effect: Option<ReportEffect>) -> (SessionId, Confirmed) {
    let Some(ReportEffect::Record {
        session,
        report,
        to,
    }) = effect
    else {
        panic!("expected a report to record: {effect:?}");
    };
    to.send(Ok("probe".into()));
    (session, report)
}

#[test]
fn a_blank_branch_is_refused_before_the_session_is_looked_at() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();

    let reported = reports
        .report(
            Err(AppError::UnknownSession(SessionId::new())),
            None,
            "  ",
            None,
            &reply,
            &mut ids,
        )
        .unwrap();

    assert_eq!(
        reported,
        Reported::Answer(Err("report_workspace needs a branch".into()))
    );
    assert!(ids.owns_no_git());
    assert_eq!(ids.git(GitOwner::EnvCheck), GitRequestId(1));
}

#[test]
fn an_unknown_session_is_an_error() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let unknown = SessionId::new();

    let result = reports.report(
        Err(AppError::UnknownSession(unknown.clone())),
        None,
        "feat/x",
        None,
        &reply,
        &mut ids,
    );

    assert!(
        matches!(&result, Err(AppError::UnknownSession(id)) if *id == unknown),
        "{result:?}"
    );
    assert!(ids.owns_no_git());
}

#[test]
fn a_repository_the_project_lacks_is_refused() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);

    let reported = reports
        .report(
            Ok((&session, &project)),
            Some(repository("nope")),
            "feat/x",
            None,
            &reply,
            &mut ids,
        )
        .unwrap();

    assert_eq!(
        reported,
        Reported::Answer(Err("nope is not a repository of this project".into()))
    );
    assert!(ids.owns_no_git());
}

#[test]
fn no_repository_named_is_refused_in_a_project_with_none_or_several() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let none = project(&[]);
    let several = project(&["api", "web"]);
    let (in_none, in_several) = (in_project(&none), in_project(&several));
    let mut report = |found| {
        reports
            .report(Ok(found), None, "feat/x", None, &reply, &mut ids)
            .unwrap()
    };

    assert_eq!(
        report((&in_none, &none)),
        Reported::Answer(Err("this project has no repository".into()))
    );
    assert_eq!(
        report((&in_several, &several)),
        Reported::Answer(Err("name the repository with repository".into()))
    );
    assert!(ids.owns_no_git());
}

#[test]
fn a_report_asks_git_about_the_repository_and_the_worktree() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);

    let reported = reports
        .report(
            Ok((&session, &project)),
            Some(repository("api")),
            " feat/x ",
            Some(PathBuf::from("../wt")),
            &reply,
            &mut ids,
        )
        .unwrap();

    assert_eq!(
        reported,
        Reported::Ask(GitAsk {
            request: GitRequestId(1),
            queries: vec![
                GitQuery::Inspect(path_of("api")),
                GitQuery::Toplevel(path_of("api").join("../wt")),
            ],
        })
    );
    assert_eq!(ids.git_owner(GitRequestId(1)), Some(GitOwner::Reports));
}

#[test]
fn a_refused_ask_is_forgotten() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (recording, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);
    let ask = ask(
        &mut reports,
        &mut ids,
        (&session, &project),
        "feat/x",
        None,
        &reply,
    );

    reports.refused(&ask);

    assert!(
        reports
            .answered(ask.request, api_answers(Vec::new(), None))
            .is_none()
    );
    assert_eq!(recording.answers(), []);
}

#[test]
fn a_confirmed_report_is_handed_on_to_be_recorded() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (recording, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);
    let wt = &at(ROOT).join("wt");
    let ask = ask(
        &mut reports,
        &mut ids,
        (&session, &project),
        "feat/x",
        Some(wt),
        &reply,
    );
    let listed = WorktreeInfo {
        path: wt.clone(),
        head: Head::Branch("feat/x".into()),
        prunable: false,
    };

    let effect = reports.answered(ask.request, api_answers(vec![listed], Some(wt)));

    let (reporter, report) = recorded(effect);
    assert_eq!(reporter, session.id);
    assert_eq!(
        report,
        Confirmed {
            repository: repository("api"),
            branch: "feat/x".into(),
            worktree: Some(wt.clone()),
        }
    );
    assert_eq!(recording.answers(), [Ok("probe".to_owned())]);
}

#[test]
fn the_main_checkout_is_recorded_as_no_worktree() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);
    let main = path_of("api");
    let ask = ask(
        &mut reports,
        &mut ids,
        (&session, &project),
        "main",
        Some(&main),
        &reply,
    );

    let effect = reports.answered(ask.request, api_answers(Vec::new(), Some(&main)));

    let (_, report) = recorded(effect);
    assert_eq!(
        report,
        Confirmed {
            repository: repository("api"),
            branch: "main".into(),
            worktree: None,
        }
    );
}

#[test]
fn a_branch_git_does_not_know_is_refused() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (recording, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);
    let ask = ask(
        &mut reports,
        &mut ids,
        (&session, &project),
        "feat/y",
        None,
        &reply,
    );

    let effect = reports.answered(ask.request, api_answers(Vec::new(), None));

    let Some(ReportEffect::Reply { to, answer }) = effect else {
        panic!("expected a reply: {effect:?}");
    };
    assert_eq!(answer, Err("branch feat/y does not exist in api".into()));
    to.send(answer);
    assert_eq!(
        recording.answers(),
        [Err("branch feat/y does not exist in api".to_owned())]
    );
}

#[test]
fn an_answer_to_no_report_gives_nothing() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (_, reply) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);

    assert!(
        reports
            .answered(GitRequestId(9), api_answers(Vec::new(), None))
            .is_none()
    );

    let ask = ask(
        &mut reports,
        &mut ids,
        (&session, &project),
        "feat/x",
        None,
        &reply,
    );
    assert!(
        reports
            .answered(ask.request, api_answers(Vec::new(), None))
            .is_some()
    );
    assert!(
        reports
            .answered(ask.request, api_answers(Vec::new(), None))
            .is_none()
    );
}

#[test]
fn several_reports_wait_each_for_its_own_request() {
    let mut reports = WorkspaceReports::default();
    let mut ids = Ids::new();
    let (first_reply, first) = reply();
    let (second_reply, second) = reply();
    let project = project(&["api"]);
    let session = in_api(&project);
    let found = (&session, &project);
    let first_ask = ask(&mut reports, &mut ids, found, "feat/x", None, &first);
    let second_ask = ask(&mut reports, &mut ids, found, "main", None, &second);
    assert_eq!(
        (first_ask.request, second_ask.request),
        (GitRequestId(1), GitRequestId(2))
    );

    let (_, later) = recorded(reports.answered(second_ask.request, api_answers(Vec::new(), None)));
    let (_, earlier) = recorded(reports.answered(first_ask.request, api_answers(Vec::new(), None)));

    assert_eq!(later.branch, "main");
    assert_eq!(earlier.branch, "feat/x");
    assert_eq!(second_reply.answers(), [Ok("probe".to_owned())]);
    assert_eq!(first_reply.answers(), [Ok("probe".to_owned())]);
}

#[test]
fn a_report_added_is_answered_as_recorded_and_a_repeat_as_recorded_already() {
    assert_eq!(answer(true), "recorded");
    assert_eq!(answer(false), "already recorded");
}
