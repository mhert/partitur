#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::MachinePath;
use crate::testing::at;
use std::sync::Arc;

use crate::app::AppError;
use crate::app::test_support::{
    Family, Fixture, attached_session, family, fixture, next_git_id, only_request, project_dir,
    repository,
};
use crate::git::{GitEvent, Head, LocalBranch, RepoInfo, WorktreeInfo};
use crate::ids::{GitRequestId, ProjectId, SessionId};
use crate::session::{ReportedWorkspace, Role, Scope};
use crate::testing::{GitCall, GitOp, RecordingReply};
use crate::tool_call::{PartiturTool, ToolCall};

const NOW: u64 = 4_242;

fn api(fixture: &Fixture, project: &ProjectId) -> MachinePath {
    fixture
        .app
        .project(project)
        .unwrap()
        .repositories
        .iter()
        .find(|repository| repository.name == "api")
        .unwrap()
        .path
        .clone()
}

fn worktree(path: &MachinePath, head: Head, prunable: bool) -> WorktreeInfo {
    WorktreeInfo {
        path: path.clone(),
        head,
        prunable,
    }
}

fn branch(name: &str) -> LocalBranch {
    LocalBranch {
        name: name.into(),
        upstream_remote: None,
    }
}

/// Lets git know `api` with its main checkout on `main`, the branches `main` and `feat/x`,
/// and the extra `worktrees`.
fn api_knows(family: &Family, worktrees: Vec<WorktreeInfo>) -> MachinePath {
    let path = api(&family.fixture, &family.project);
    let mut all = vec![worktree(&path, Head::Branch("main".into()), false)];
    all.extend(worktrees);
    family.fixture.git.add_repository(
        &path,
        RepoInfo {
            worktrees: all,
            branches: vec![branch("main"), branch("feat/x")],
            remote_branches: Vec::new(),
        },
    );
    path
}

fn call(
    fixture: &mut Fixture,
    session: &SessionId,
    repository: Option<&str>,
    branch: &str,
    worktree: Option<&MachinePath>,
) -> Arc<RecordingReply> {
    fixture.clock.set(NOW);
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PartiturTool::ReportWorkspace {
                repository: repository.map(crate::app::test_support::repository),
                branch: branch.into(),
                worktree: worktree.map(|worktree| worktree.as_path().to_path_buf()),
            },
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

fn answer(fixture: &mut Fixture) {
    for event in fixture.git.answer() {
        let _ = fixture.app.apply_git_event(event);
    }
}

fn reported(fixture: &Fixture, session: &SessionId) -> Vec<ReportedWorkspace> {
    fixture.app.session(session).unwrap().reported.clone()
}

fn kept(branch: &str, worktree: Option<&MachinePath>) -> ReportedWorkspace {
    ReportedWorkspace {
        repository: repository("api"),
        branch: branch.into(),
        worktree: worktree.cloned(),
        at: NOW,
    }
}

fn ok(text: &str) -> Vec<Result<String, String>> {
    vec![Ok(text.to_owned())]
}

fn refused(text: &str) -> Vec<Result<String, String>> {
    vec![Err(text.to_owned())]
}

#[test]
fn a_branch_switch_is_recorded() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();

    let reply = call(&mut family.fixture, &child, None, " feat/x ", None);
    assert_eq!(reply.answers(), []);
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(reported(&family.fixture, &child), [kept("feat/x", None)]);
    let saved = crate::app::test_support::saved(&family.fixture.store, &family.project, &child);
    assert_eq!(saved.reported, [kept("feat/x", None)]);
}

#[test]
fn a_plain_session_names_its_repository() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let project = family.project.clone();
    let plain = attached_session(
        &mut family.fixture,
        &project,
        Scope::Repository(repository("web")),
    );

    let reply = call(&mut family.fixture, &plain, Some("api"), "feat/x", None);
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(reported(&family.fixture, &plain), [kept("feat/x", None)]);
}

#[test]
fn the_same_report_twice_is_recorded_once() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();
    call(&mut family.fixture, &child, None, "feat/x", None);
    answer(&mut family.fixture);

    let reply = call(&mut family.fixture, &child, Some("api"), "feat/x", None);
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), ok("already recorded"));
    assert_eq!(reported(&family.fixture, &child).len(), 1);
}

#[test]
fn a_missing_branch_is_refused() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();

    let reply = call(&mut family.fixture, &child, None, "feat/y", None);
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused("branch feat/y does not exist in api")
    );
    assert!(reported(&family.fixture, &child).is_empty());
}

#[test]
fn a_worktree_is_recorded_as_git_resolves_it() {
    let mut family = family();
    let real = family.dir.path().join("wt-real");
    api_knows(
        &family,
        vec![worktree(&at(&real), Head::Branch("feat/x".into()), false)],
    );
    let child = family.child.clone();
    let cwd = family.fixture.app.session(&child).unwrap().cwd.clone();
    family
        .fixture
        .git
        .set_toplevel(cwd.join("../wt-link"), &real);

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at("../wt-link")),
    );
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(
        reported(&family.fixture, &child),
        [kept("feat/x", Some(&at(&real)))]
    );
    assert!(
        family
            .fixture
            .git
            .calls()
            .contains(&GitCall::Toplevel(cwd.join("../wt-link")))
    );
}

#[test]
fn a_worktree_git_does_not_list_is_refused() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();
    let elsewhere = family.dir.path().join("elsewhere");

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at(&elsewhere)),
    );
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused(&format!("{} is not a worktree of api", elsewhere.display()))
    );
    assert!(reported(&family.fixture, &child).is_empty());
}

#[test]
fn a_worktree_git_cannot_resolve_is_refused() {
    let mut family = family();
    let real = family.dir.path().join("wt");
    api_knows(
        &family,
        vec![worktree(&at(&real), Head::Branch("feat/x".into()), false)],
    );
    let child = family.child.clone();
    family.fixture.git.fail_next(GitOp::Toplevel, &real);

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at(&real)),
    );
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused(&format!("{} is not a worktree of api", real.display()))
    );
}

#[test]
fn a_prunable_worktree_is_refused() {
    let mut family = family();
    let real = family.dir.path().join("wt");
    api_knows(
        &family,
        vec![worktree(&at(&real), Head::Branch("feat/x".into()), true)],
    );
    let child = family.child.clone();

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at(&real)),
    );
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused(&format!("the worktree at {} is gone", real.display()))
    );
}

#[test]
fn a_worktree_on_another_branch_is_refused() {
    let mut family = family();
    let real = family.dir.path().join("wt");
    api_knows(
        &family,
        vec![worktree(&at(&real), Head::Branch("main".into()), false)],
    );
    let child = family.child.clone();

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at(&real)),
    );
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused(&format!(
            "{} has main checked out, not feat/x",
            real.display()
        ))
    );
}

#[test]
fn a_detached_worktree_is_refused() {
    let mut family = family();
    let real = family.dir.path().join("wt");
    api_knows(
        &family,
        vec![worktree(&at(&real), Head::Detached("abc123".into()), false)],
    );
    let child = family.child.clone();

    let reply = call(
        &mut family.fixture,
        &child,
        None,
        "feat/x",
        Some(&at(&real)),
    );
    answer(&mut family.fixture);

    assert_eq!(
        reply.answers(),
        refused(&format!(
            "{} has detached abc123 checked out, not feat/x",
            real.display()
        ))
    );
}

#[test]
fn the_main_checkout_as_worktree_records_none() {
    let mut family = family();
    let path = api_knows(&family, Vec::new());
    let child = family.child.clone();
    // The main checkout is on main; reporting it on main records the branch alone.
    let reply = call(&mut family.fixture, &child, None, "main", Some(&path));
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(reported(&family.fixture, &child), [kept("main", None)]);
}

#[test]
fn a_blank_branch_is_refused_without_asking_git() {
    let mut family = family();
    let child = family.child.clone();
    let before = family.fixture.git.calls().len();

    let reply = call(&mut family.fixture, &child, None, "  ", None);

    assert_eq!(reply.answers(), refused("report_workspace needs a branch"));
    assert_eq!(family.fixture.git.calls().len(), before);
}

#[test]
fn an_unknown_repository_is_refused() {
    let mut family = family();
    let child = family.child.clone();

    let reply = call(&mut family.fixture, &child, Some("nope"), "feat/x", None);

    assert_eq!(
        reply.answers(),
        refused("nope is not a repository of this project")
    );
}

#[test]
fn an_orchestrator_is_refused() {
    let mut family = family();
    let parent = family.parent.clone();

    let reply = call(&mut family.fixture, &parent, Some("api"), "feat/x", None);

    assert_eq!(
        reply.answers(),
        refused("an orchestrator makes no branches or worktrees")
    );
    assert_eq!(family.fixture.git.waiting(), 0);
}

#[test]
fn a_project_session_reports_in_its_only_repository() {
    let dir = project_dir(&["api"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(&mut fixture, &project, Scope::Project);
    let path = api(&fixture, &project);
    fixture.git.add_repository(
        &path,
        RepoInfo {
            worktrees: vec![worktree(&path, Head::Branch("main".into()), false)],
            branches: vec![branch("main"), branch("feat/x")],
            remote_branches: Vec::new(),
        },
    );

    let reply = call(&mut fixture, &session, None, "feat/x", None);
    answer(&mut fixture);

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(reported(&fixture, &session), [kept("feat/x", None)]);
}

#[test]
fn a_project_without_repositories_has_nothing_to_report_in() {
    let dir = project_dir(&[]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(&mut fixture, &project, Scope::Project);

    let reply = call(&mut fixture, &session, None, "feat/x", None);

    assert_eq!(reply.answers(), refused("this project has no repository"));
}

#[test]
fn a_plain_project_session_of_several_repositories_must_name_one() {
    // A session made while the project had one repository stays plain when a second appears.
    let dir = project_dir(&["api", "web"]);
    let mut fixture = fixture();
    let project = fixture.open(&at(dir.path()));
    let session = attached_session(&mut fixture, &project, Scope::Project);
    fixture
        .app
        .change_session(session.clone(), |plain| plain.role = Role::Plain)
        .unwrap();

    let reply = call(&mut fixture, &session, None, "feat/x", None);

    assert_eq!(
        reply.answers(),
        refused("name the repository with repository")
    );
    assert!(reported(&fixture, &session).is_empty());
}

#[test]
fn a_session_deleted_meanwhile_gets_deleted_session() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let project = family.project.clone();
    let plain = attached_session(
        &mut family.fixture,
        &project,
        Scope::Repository(repository("api")),
    );
    let reply = call(&mut family.fixture, &plain, None, "feat/x", None);

    family.fixture.app.delete(plain.clone(), &[]).unwrap();
    answer(&mut family.fixture);

    assert_eq!(reply.answers(), refused("the session was deleted"));
}

#[test]
fn a_report_saves_the_list_once_even_when_it_adds_nothing_and_a_deleted_session_saves_none() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let (child, project) = (family.child.clone(), family.project.clone());
    let plain = attached_session(
        &mut family.fixture,
        &project,
        Scope::Repository(repository("api")),
    );
    let saves = family.fixture.store.session_saves(&project);

    call(&mut family.fixture, &child, None, "feat/x", None);
    answer(&mut family.fixture);
    assert_eq!(family.fixture.store.session_saves(&project), saves + 1);

    // The record step changes the session and saves the list itself, as the second report,
    // which adds nothing, shows.
    call(&mut family.fixture, &child, None, "feat/x", None);
    answer(&mut family.fixture);
    assert_eq!(reported(&family.fixture, &child).len(), 1);
    assert_eq!(family.fixture.store.session_saves(&project), saves + 2);

    call(&mut family.fixture, &plain, None, "feat/x", None);
    family.fixture.app.delete(plain.clone(), &[]).unwrap();
    let saves = family.fixture.store.session_saves(&project);
    answer(&mut family.fixture);
    assert_eq!(family.fixture.store.session_saves(&project), saves);
}

#[test]
fn two_reports_in_flight_each_get_their_answer() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();

    let first = call(&mut family.fixture, &child, None, "feat/x", None);
    let second = call(&mut family.fixture, &child, None, "main", None);
    answer(&mut family.fixture);

    assert_eq!(first.answers(), ok("recorded"));
    assert_eq!(second.answers(), ok("recorded"));
    assert_eq!(
        reported(&family.fixture, &child),
        [kept("feat/x", None), kept("main", None)]
    );
}

#[test]
fn a_failed_inspect_answers_the_git_error() {
    let mut family = family();
    let path = api_knows(&family, Vec::new());
    let child = family.child.clone();
    family.fixture.git.fail_next(GitOp::Inspect, &path);

    let reply = call(&mut family.fixture, &child, None, "feat/x", None);
    answer(&mut family.fixture);

    let answers = reply.answers();
    assert!(
        matches!(answers.as_slice(), [Err(text)] if text.starts_with("git ") && text.contains(" failed: ")),
        "{answers:?}"
    );
    assert!(reported(&family.fixture, &child).is_empty());
}

#[test]
fn a_git_port_that_cannot_queue_answers_the_error() {
    let mut family = family();
    let child = family.child.clone();
    let before = next_git_id(&mut family.fixture.app);
    family.fixture.git.refuse_next_request();
    family.fixture.clock.set(NOW);
    let reply = RecordingReply::new();
    let call = |reply: &Arc<RecordingReply>| ToolCall {
        session: child.clone(),
        tool: PartiturTool::ReportWorkspace {
            repository: None,
            branch: "feat/x".into(),
            worktree: None,
        },
        reply: reply.clone(),
    };

    let result = family.fixture.app.call_tool(call(&reply));

    assert!(matches!(result, Err(AppError::Git(_))), "{result:?}");
    assert_eq!(reply.answers().len(), 1);
    assert!(reply.answers()[0].is_err());
    assert!(family.fixture.app.ids.owns_no_git());

    // The refused reading drew its id: the next one carries the one after it.
    family
        .fixture
        .app
        .call_tool(call(&RecordingReply::new()))
        .unwrap();
    assert_eq!(
        only_request(&family.fixture.git.answer()),
        GitRequestId(before.0 + 2)
    );
}

/// Pins the router dropping an answer whose id has no owner; the component's own case is tested
/// directly in `src/app/reported/tests.rs`.
#[test]
fn an_answer_nobody_waits_for_changes_nothing() {
    let mut family = family();
    let child = family.child.clone();

    family
        .fixture
        .app
        .apply_git_event(GitEvent::Answered {
            request: GitRequestId(999),
            answers: Vec::new(),
        })
        .unwrap();

    assert!(reported(&family.fixture, &child).is_empty());
}

#[test]
fn an_answer_that_arrives_twice_is_recorded_once() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();
    let reply = call(&mut family.fixture, &child, None, "feat/x", None);

    for event in family.fixture.git.answer() {
        family.fixture.app.apply_git_event(event.clone()).unwrap();
        family.fixture.app.apply_git_event(event).unwrap();
    }

    assert_eq!(reply.answers(), ok("recorded"));
    assert_eq!(reported(&family.fixture, &child), [kept("feat/x", None)]);
    assert!(family.fixture.app.ids.owns_no_git());
}

#[test]
fn answers_without_the_repository_reading_are_an_error() {
    let mut family = family();
    api_knows(&family, Vec::new());
    let child = family.child.clone();
    let reply = call(&mut family.fixture, &child, None, "feat/x", None);

    for event in family.fixture.git.answer() {
        let GitEvent::Answered { request, .. } = event else {
            panic!("a query is answered");
        };
        let _ = family.fixture.app.apply_git_event(GitEvent::Answered {
            request,
            answers: Vec::new(),
        });
    }

    assert_eq!(reply.answers(), refused("git gave no answer"));
    assert!(reported(&family.fixture, &child).is_empty());
}
