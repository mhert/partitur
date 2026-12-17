#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use super::sheet::{Line, line};
use super::*;
use crate::app::files_ask::FilesAsk;
use crate::app::ids::{FilesOwner, GitOwner, Ids};
use crate::app::sessions::Sessions;
use crate::app::test_support::stored_session;
use crate::app::workspace::{Make, Planned, Undo};
use crate::files::{FilesAnswer, FilesError, FilesQuery, FilesRequestId, ResolvedPath};
use crate::git::{GitAnswer, GitError, GitQuery, GitStep, Head, LocalBranch, WorktreeInfo};
use crate::ids::{GitRequestId, ProjectId, RepositoryId, SessionId};
use crate::project::{Project, Repository};
use crate::session::{Scope, Session, Workspace};
use crate::testing::repo_info;
use crate::view_model::CleanupView;

fn repository(name: &str) -> Repository {
    Repository {
        id: RepositoryId::try_from(name).unwrap(),
        path: path(name),
        name: name.into(),
        instruction_files: Vec::new(),
        is_root: false,
    }
}

fn path(name: &str) -> PathBuf {
    PathBuf::from(format!("/p/{name}"))
}

/// A project with the repositories `api` and `web` below its root.
fn project() -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/p"),
        name: "p".into(),
        repositories: vec![repository("api"), repository("web")],
        instruction_files: Vec::new(),
        closed: false,
        fold: crate::Fold::Open,
    }
}

/// A session of `project` titled `title` in `name`, working in `workspace`.
fn session(project: &Project, title: &str, name: &str, workspace: Workspace) -> Session {
    Session {
        scope: Scope::Repository(RepositoryId::try_from(name).unwrap()),
        cwd: path(name),
        workspace,
        ..stored_session(project, title, 1)
    }
}

fn worktree(branch: &str, path: &Path) -> Workspace {
    Workspace::Worktree {
        branch: branch.into(),
        base: "main".into(),
        fetched: false,
        path: path.to_path_buf(),
    }
}

fn new_branch(branch: &str) -> Workspace {
    Workspace::NewBranch {
        branch: branch.into(),
        base: "main".into(),
        fetched: false,
    }
}

/// The line of `session`, with no session outside its family.
fn line_of(project: &Project, session: &Session) -> Line {
    line(project, session, &[], &[]).unwrap()
}

/// A Worktree session `feat/x` in `api` at `wt`, and its line.
fn worktree_line(project: &Project, wt: &Path) -> (Session, Line) {
    let made = session(project, "login", "api", worktree("feat/x", wt));
    let line = line_of(project, &made);
    (made, line)
}

/// What git answers about `api` with `feat/x` checked out in a worktree at `listed`, which
/// has `changes` uncommitted files, and the branch merged.
fn answered(listed: &Path, changes: usize) -> Vec<Result<GitAnswer, GitError>> {
    let mut info = repo_info(&path("api"), "main", &["main", "feat/x"], &[]);
    info.worktrees.push(WorktreeInfo {
        path: listed.to_path_buf(),
        head: Head::Branch("feat/x".into()),
        prunable: false,
    });
    vec![
        Ok(GitAnswer::Repo(info)),
        Ok(GitAnswer::Changes(changes)),
        Ok(GitAnswer::Merged(true)),
    ]
}

/// The files answer resolving `given` to `canonical`.
fn resolution(given: &Path, canonical: Option<&Path>) -> Vec<Result<FilesAnswer, FilesError>> {
    vec![Ok(FilesAnswer::Resolved(vec![ResolvedPath {
        given: given.to_path_buf(),
        canonical: canonical.map(Path::to_path_buf),
        is_symlink: false,
        present: canonical.is_some(),
    }]))]
}

fn never(_: &Path) -> bool {
    false
}

fn view(workspaces: &Workspaces, session: &SessionId) -> Vec<CleanupView> {
    workspaces.view(session, &never)
}

fn both(session: &SessionId) -> Cleanup {
    Cleanup {
        session: session.clone(),
        remove_worktree: true,
        delete_branch: true,
    }
}

/// A sheet of `session` with `lines`, opened and accepted by git; the files request it made,
/// if any.
fn opened(
    workspaces: &mut Workspaces,
    session: &SessionId,
    lines: Vec<Line>,
    ids: &mut Ids,
) -> (GitAsk, Option<FilesAsk>) {
    let ask = workspaces.open(session, lines, ids).unwrap();
    let files = workspaces.open_accepted(&ask, ids);
    (ask, files)
}

fn new_branch_planned(name: &str, branch: &str) -> Planned {
    Planned {
        repository: repository(name),
        branch: branch.into(),
        make: Make::NewBranch {
            base: "main".into(),
            fetch: None,
        },
        before: Head::Branch("main".into()),
    }
}

/// An undo of a step in each of `names`, in order.
fn undo_in(names: &[&str]) -> Undo {
    Undo {
        steps: names
            .iter()
            .map(|name| GitStep::DeleteBranch {
                repository: path(name),
                branch: "feat/x".into(),
            })
            .collect(),
        repositories: names.iter().map(|name| (*name).to_owned()).collect(),
    }
}

#[test]
fn the_undo_of_several_goes_last_made_first_and_names_each_steps_repository() {
    let api = new_branch_planned("api", "feat/a");
    let web = Planned {
        repository: repository("web"),
        branch: "feat/w".into(),
        make: Make::NewWorktree {
            base: "main".into(),
            fetch: None,
            path: PathBuf::from("/w/web"),
        },
        before: Head::Branch("main".into()),
    };

    let undo = Undo::of_all(&[api, web]);

    assert_eq!(
        undo.steps,
        vec![
            GitStep::RemoveWorktree {
                repository: path("web"),
                path: PathBuf::from("/w/web"),
            },
            GitStep::DeleteBranch {
                repository: path("web"),
                branch: "feat/w".into(),
            },
            GitStep::RestoreHead {
                repository: path("api"),
                head: Head::Branch("main".into()),
            },
            GitStep::DeleteBranch {
                repository: path("api"),
                branch: "feat/a".into(),
            },
        ]
    );
    assert_eq!(undo.repositories, ["web", "web", "api", "api"]);
    assert!(!undo.is_empty());
}

#[test]
fn an_undo_names_each_repository_once_in_step_order() {
    assert_eq!(undo_in(&["web", "api", "web", "api"]).named(), "web, api");
    assert_eq!(undo_in(&["api"]).named(), "api");
    assert!(undo_in(&[]).is_empty());
    assert_eq!(undo_in(&[]).named(), "");

    let made = new_branch("feat/x");
    let undo = Undo::of(&repository("api"), &made, &Head::Branch("main".into()));
    assert_eq!(undo.repositories, ["api", "api"]);
    assert_eq!(undo.named(), "api");
    let nothing = Undo::of(
        &repository("api"),
        &Workspace::CheckedOut,
        &Head::Branch("main".into()),
    );
    assert!(nothing.is_empty());
}

#[test]
fn a_failed_undo_names_the_repository_of_the_failed_step() {
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    let run = workspaces.undo(undo_in(&["api", "api", "web"]), &mut ids);

    assert_eq!(run.steps, undo_in(&["api", "api", "web"]).steps);
    assert_eq!(ids.git_owner(run.request), Some(GitOwner::Undo));
    assert_eq!(workspaces.undone(run.request, 2), Some("web".into()));

    let run = workspaces.undo(undo_in(&["api", "web"]), &mut ids);
    assert_eq!(workspaces.undone(run.request, 0), Some("api".into()));

    let run = workspaces.undo(undo_in(&["api", "web"]), &mut ids);
    assert_eq!(workspaces.undone(run.request, 2), Some(String::new()));
}

#[test]
fn an_undo_nobody_waits_for_gives_nothing() {
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    assert_eq!(workspaces.undone(GitRequestId(99), 0), None);

    let run = workspaces.undo(undo_in(&["api"]), &mut ids);
    assert_eq!(workspaces.undone(run.request, 0), Some("api".into()));
    assert_eq!(
        workspaces.undone(run.request, 0),
        None,
        "the same answer twice"
    );

    let refused = workspaces.undo(undo_in(&["api"]), &mut ids);
    workspaces.undo_refused(&refused);
    assert_eq!(workspaces.undone(refused.request, 0), None);
}

#[test]
fn a_sheet_without_lines_asks_nothing_and_drops_the_old_sheet() {
    let project = project();
    let made = session(&project, "login", "api", new_branch("feat/x"));
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let (first, _) = opened(
        &mut workspaces,
        &made.id,
        vec![line_of(&project, &made)],
        &mut ids,
    );
    assert!(workspaces.reads_for(&made.id));

    assert_eq!(workspaces.open(&made.id, Vec::new(), &mut ids), None);

    assert!(view(&workspaces, &made.id).is_empty());
    assert!(!workspaces.reads_for(&made.id));
    assert_eq!(
        ids.git(GitOwner::Hold),
        GitRequestId(first.request.0 + 1),
        "no id was drawn"
    );
    workspaces.read(first.request, answered(Path::new("/wt/x"), 0));
    assert!(view(&workspaces, &made.id).is_empty());
}

#[test]
fn a_sheet_reads_each_line_in_order() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (in_api, api_line) = worktree_line(&project, &wt);
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let web_line = line_of(&project, &in_web);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    let ask = workspaces
        .open(&in_api.id, vec![api_line, web_line], &mut ids)
        .unwrap();

    assert_eq!(
        ask.queries,
        vec![
            GitQuery::Inspect(path("api")),
            GitQuery::Changes(wt.clone()),
            GitQuery::IsMerged {
                repository: path("api"),
                branch: "feat/x".into(),
                base: "main".into(),
            },
            GitQuery::Inspect(path("web")),
            GitQuery::IsMerged {
                repository: path("web"),
                branch: "feat/w".into(),
                base: "main".into(),
            },
        ]
    );
    assert_eq!(ids.git_owner(ask.request), Some(GitOwner::CleanupCheck));
    let lines = view(&workspaces, &in_api.id);
    let titles: Vec<&str> = lines.iter().map(|line| line.title.as_str()).collect();
    assert_eq!(titles, ["login", "page"]);
    assert!(lines.iter().all(|line| line.loading));
    let busy = |at: &Path| at == path("web");
    let lines = workspaces.view(&in_api.id, &busy);
    assert_eq!(
        lines.iter().map(|line| line.busy).collect::<Vec<_>>(),
        [false, true]
    );
}

#[test]
fn a_refused_reading_offers_nothing_and_resolves_nothing() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let ask = workspaces.open(&made.id, vec![line], &mut ids).unwrap();

    workspaces.open_refused(&ask);

    let lines = view(&workspaces, &made.id);
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].loading);
    assert_eq!(lines[0].worktree, None);
    assert_eq!(lines[0].branch, None);
    assert_eq!(
        ids.files(FilesOwner::Lookups),
        FilesRequestId(1),
        "no files id drawn"
    );
    workspaces.read(ask.request, answered(&wt, 0));
    assert_eq!(
        view(&workspaces, &made.id)[0].worktree,
        None,
        "a late answer"
    );
}

#[test]
fn worktrees_are_resolved_only_when_a_line_recorded_one() {
    let project = project();
    let branch_only = session(&project, "page", "web", new_branch("feat/w"));
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    let (_, files) = opened(
        &mut workspaces,
        &branch_only.id,
        vec![line_of(&project, &branch_only)],
        &mut ids,
    );
    assert_eq!(files, None);

    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let (_, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    let files = files.unwrap();
    assert_eq!(files.queries, vec![FilesQuery::Resolve(vec![wt])]);
    assert_eq!(ids.files_owner(files.request), Some(FilesOwner::Cleanup));
}

#[test]
fn git_answering_first_is_kept_until_the_worktrees_are_resolved() {
    let project = project();
    let (recorded, real) = (PathBuf::from("/wt/x"), PathBuf::from("/real/x"));
    let (made, line) = worktree_line(&project, &recorded);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    let files = files.unwrap();

    workspaces.read(ask.request, answered(&real, 3));

    assert!(view(&workspaces, &made.id)[0].loading);
    workspaces.resolved(files.request, resolution(&recorded, Some(&real)));
    let line = &view(&workspaces, &made.id)[0];
    assert!(!line.loading);
    let offered = line.worktree.as_ref().unwrap();
    assert_eq!(offered.path, real);
    assert_eq!(offered.changes, Some(3));
    assert!(line.branch.as_ref().unwrap().merged);

    // The files port answering first fills the sheet once git answers.
    let (ask, files) = opened(
        &mut workspaces,
        &made.id,
        vec![worktree_line(&project, &recorded).1],
        &mut ids,
    );
    workspaces.resolved(files.unwrap().request, resolution(&recorded, Some(&real)));
    assert!(view(&workspaces, &made.id)[0].loading);
    workspaces.read(ask.request, answered(&real, 0));
    assert_eq!(
        view(&workspaces, &made.id)[0]
            .worktree
            .as_ref()
            .unwrap()
            .path,
        real
    );
}

#[test]
fn a_failed_resolve_compares_the_worktrees_as_recorded() {
    let project = project();
    let (recorded, real) = (PathBuf::from("/wt/x"), PathBuf::from("/real/x"));
    let failed = || vec![Err(FilesError::Unavailable("gone".into()))];
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    // Listed as recorded: found.
    let (made, line) = worktree_line(&project, &recorded);
    let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    workspaces.read(ask.request, answered(&recorded, 0));
    workspaces.resolved(files.unwrap().request, failed());
    assert_eq!(
        view(&workspaces, &made.id)[0]
            .worktree
            .as_ref()
            .unwrap()
            .path,
        recorded
    );

    // Listed only under its real path: not found, and the branch counts as checked out
    // elsewhere.
    let (made, line) = worktree_line(&project, &recorded);
    let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    workspaces.resolved(files.unwrap().request, failed());
    workspaces.read(ask.request, answered(&real, 0));
    let line = &view(&workspaces, &made.id)[0];
    assert!(!line.loading);
    assert_eq!(line.worktree, None);
    assert_eq!(line.branch.as_ref().unwrap().checked_out, Some(real));
}

#[test]
fn a_second_sheet_ignores_the_answers_of_the_first() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let (first, first_files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    let (second, second_files) = opened(
        &mut workspaces,
        &made.id,
        vec![worktree_line(&project, &wt).1],
        &mut ids,
    );

    workspaces.read(first.request, answered(&wt, 7));
    workspaces.resolved(first_files.unwrap().request, resolution(&wt, Some(&wt)));

    assert!(view(&workspaces, &made.id)[0].loading);
    workspaces.resolved(second_files.unwrap().request, resolution(&wt, Some(&wt)));
    assert!(view(&workspaces, &made.id)[0].loading);
    workspaces.read(second.request, answered(&wt, 2));
    let line = &view(&workspaces, &made.id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().changes, Some(2));
}

#[test]
fn forgetting_a_family_drops_its_sheets_and_their_late_answers() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let other = session(&project, "page", "web", new_branch("feat/w"));
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    opened(
        &mut workspaces,
        &other.id,
        vec![line_of(&project, &other)],
        &mut ids,
    );

    workspaces.forget(std::slice::from_ref(&made.id));

    assert!(!workspaces.reads_for(&made.id));
    assert!(workspaces.reads_for(&other.id));
    workspaces.read(ask.request, answered(&wt, 0));
    workspaces.resolved(files.unwrap().request, resolution(&wt, Some(&wt)));
    assert!(view(&workspaces, &made.id).is_empty());
    assert!(!workspaces.reads_for(&made.id));
    assert!(
        workspaces
            .confirm(&made.id, &[both(&made.id)])
            .lines
            .is_empty()
    );
}

#[test]
fn confirming_takes_the_sheet_and_keeps_only_checked_lines_git_answered() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    // Still loading: nothing is confirmed, and the sheet is taken all the same.
    opened(&mut workspaces, &made.id, vec![line], &mut ids);
    assert!(
        workspaces
            .confirm(&made.id, &[both(&made.id)])
            .lines
            .is_empty()
    );
    assert!(!workspaces.reads_for(&made.id));

    // Answered, two lines; only the one checked is confirmed.
    let other = session(&project, "page", "web", new_branch("feat/w"));
    let lines = vec![line_of(&project, &made), line_of(&project, &other)];
    let (ask, files) = opened(&mut workspaces, &made.id, lines, &mut ids);
    workspaces.resolved(files.unwrap().request, resolution(&wt, Some(&wt)));
    let mut answers = answered(&wt, 1);
    let mut web = repo_info(&path("web"), "main", &["main"], &[]);
    web.branches.push(LocalBranch {
        name: "feat/w".into(),
        upstream_remote: None,
    });
    answers.push(Ok(GitAnswer::Repo(web)));
    answers.push(Ok(GitAnswer::Merged(false)));
    workspaces.read(ask.request, answers);
    let unchecked = Cleanup {
        session: other.id.clone(),
        remove_worktree: false,
        delete_branch: false,
    };

    let confirmed = workspaces.confirm(&made.id, &[both(&made.id), unchecked]);

    assert_eq!(confirmed.lines.len(), 1);
    let (repository, removing) = &confirmed.lines[0];
    assert_eq!(repository.name, "api");
    assert_eq!(removing.worktree.as_ref().unwrap().path, wt);
    assert_eq!(removing.branch.as_ref().unwrap().name, "feat/x");
    assert!(view(&workspaces, &made.id).is_empty());
    assert!(
        workspaces
            .confirm(&made.id, &[both(&made.id)])
            .lines
            .is_empty(),
        "the sheet was taken"
    );
}

/// A session of `project` titled `title` in `api` whose folder is `folder`.
fn in_folder(project: &Project, title: &str, folder: &Path) -> Session {
    Session {
        cwd: folder.to_path_buf(),
        ..session(project, title, "api", Workspace::CheckedOut)
    }
}

/// What git answers about `web` with `feat/w` there, not merged.
fn web_answered() -> Vec<Result<GitAnswer, GitError>> {
    let mut web = repo_info(&path("web"), "main", &["main", "feat/w"], &[]);
    web.worktrees[0].head = Head::Branch("main".into());
    vec![Ok(GitAnswer::Repo(web)), Ok(GitAnswer::Merged(false))]
}

/// What git answers about `api` with `feat/x` in a worktree at `wt` and `branches` besides,
/// for a worktree line and then a New branch line, both merged.
fn api_answered(wt: &Path, branches: &[&str]) -> Vec<Result<GitAnswer, GitError>> {
    let mut answers = answered(wt, 0);
    if let Some(Ok(GitAnswer::Repo(info))) = answers.first_mut() {
        info.branches
            .extend(branches.iter().map(|name| LocalBranch {
                name: (*name).into(),
                upstream_remote: None,
            }));
    }
    let inspect = answers[0].clone();
    answers.push(inspect);
    answers.push(Ok(GitAnswer::Merged(true)));
    answers
}

/// What deleting `top` confirms with every box checked, once git read its sheet of `lines`
/// with `answers`; the worktrees are compared as recorded.
fn confirmed(
    workspaces: &mut Workspaces,
    top: &SessionId,
    lines: Vec<Line>,
    answers: Vec<Result<GitAnswer, GitError>>,
    ids: &mut Ids,
) -> Confirmed {
    let boxes: Vec<Cleanup> = lines.iter().map(|line| both(&line.session)).collect();
    let (ask, files) = opened(workspaces, top, lines, ids);
    if let Some(files) = files {
        let failed = vec![Err(FilesError::Unavailable("none".into()))];
        workspaces.resolved(files.request, failed);
    }
    workspaces.read(ask.request, answers);
    workspaces.confirm(top, &boxes)
}

/// The repository of sessions with `project`, which is still known, and `sessions`.
fn users(project: &Project, sessions: &[Session]) -> Sessions {
    let mut repository = Sessions::default();
    repository.add_project(project.clone());
    for session in sessions {
        repository.add(session.clone());
    }
    repository
}

/// A Worktree session `feat/x` at `wt` in `api` deleted with everything checked, its removal
/// asked with nobody using anything: the fresh reading.
fn removing_worktree(
    workspaces: &mut Workspaces,
    project: &Project,
    wt: &Path,
    ids: &mut Ids,
) -> RemovalAsk {
    let (made, line) = worktree_line(project, wt);
    let confirmed = confirmed(workspaces, &made.id, vec![line], answered(wt, 0), ids);
    let mut removals = workspaces.remove(&project.id, confirmed, &users(project, &[]), &never, ids);
    assert!(removals.kept.is_empty());
    removals.asks.pop().unwrap()
}

/// A New branch session `feat/w` in `web` deleted with everything checked, its removal asked
/// with nobody using anything: the fresh reading.
fn removing_branch(workspaces: &mut Workspaces, project: &Project, ids: &mut Ids) -> RemovalAsk {
    let made = session(project, "page", "web", new_branch("feat/w"));
    let line = line_of(project, &made);
    let confirmed = confirmed(workspaces, &made.id, vec![line], web_answered(), ids);
    let mut removals = workspaces.remove(&project.id, confirmed, &users(project, &[]), &never, ids);
    removals.asks.pop().unwrap()
}

#[test]
fn what_a_session_uses_now_is_kept_and_a_kept_worktree_keeps_its_branch() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, api_line) = worktree_line(&project, &wt);
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let mut answers = answered(&wt, 0);
    answers.extend(web_answered());
    let lines = vec![api_line, line_of(&project, &in_web)];
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let checked = confirmed(&mut workspaces, &made.id, lines, answers, &mut ids);
    let now = [
        in_folder(&project, "one", &wt),
        in_folder(&project, "two", &wt),
        session(&project, "three", "web", new_branch("feat/w")),
    ];

    let removals = workspaces.remove(
        &project.id,
        checked,
        &users(&project, &now),
        &never,
        &mut ids,
    );

    assert_eq!(
        removals.kept,
        vec![
            Kept {
                repository: "api".into(),
                reason: "worktree /wt/x is in use by \"one\" and 1 more; \
                         branch feat/x stays with the worktree /wt/x"
                    .into(),
            },
            Kept {
                repository: "web".into(),
                reason: "branch feat/w is in use by \"three\"".into(),
            },
        ]
    );
    assert!(removals.asks.is_empty());
    assert!(!workspaces.cleaning(&project.id));

    // A project no longer known holds no branch; a session in a worktree no line removes
    // holds nothing.
    let lines = vec![line_of(&project, &in_web)];
    let checked = confirmed(&mut workspaces, &made.id, lines, web_answered(), &mut ids);
    let mut elsewhere = in_folder(&project, "four", &wt);
    elsewhere.project = ProjectId::new();
    let now = [now[2].clone(), elsewhere];
    let mut unknown = Sessions::default();
    for session in &now {
        unknown.add(session.clone());
    }
    let removals = workspaces.remove(&project.id, checked, &unknown, &never, &mut ids);
    assert!(removals.kept.is_empty());
    assert_eq!(removals.asks.len(), 1);
}

#[test]
fn a_session_whose_project_is_not_known_holds_no_branch() {
    let project = project();
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let lines = vec![line_of(&project, &in_web)];
    let checked = confirmed(&mut workspaces, &in_web.id, lines, web_answered(), &mut ids);
    // A session of the removal's project on the branch, but handed in with another project
    // that has the same repositories: its own project is not known, so it names no
    // repository, and the branch is held by nobody.
    let now = [session(&project, "three", "web", new_branch("feat/w"))];
    let other = Project {
        id: ProjectId::new(),
        ..project.clone()
    };

    let removals = workspaces.remove(&project.id, checked, &users(&other, &now), &never, &mut ids);

    assert!(removals.kept.is_empty(), "{:?}", removals.kept);
    assert_eq!(removals.asks.len(), 1);
}

/// A project of its own at `/q`, with the repositories `api` and `web` below its root: the
/// same names as in [`project`], other repositories.
fn elsewhere() -> Project {
    let at_q = |name: &str| Repository {
        path: PathBuf::from(format!("/q/{name}")),
        ..repository(name)
    };
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/q"),
        repositories: vec![at_q("api"), at_q("web")],
        ..project()
    }
}

/// The repository of sessions with `projects` and `sessions`, in their order.
fn holding(projects: &[&Project], sessions: &[Session]) -> Sessions {
    let mut repository = Sessions::default();
    for project in projects {
        repository.add_project((*project).clone());
    }
    for session in sessions {
        repository.add(session.clone());
    }
    repository
}

/// A session of another project, of a closed one and an archived session of another project,
/// each titled `outside` and working in the folder `folder` in `api`, with their projects.
fn outside_users(folder: &Path) -> Vec<(Project, Session)> {
    let other = elsewhere();
    let closed = Project {
        closed: true,
        ..elsewhere()
    };
    let archived = Session {
        archived: Some(crate::archive::Archived { at: 5 }),
        ..in_folder(&other, "outside", folder)
    };
    vec![
        (other.clone(), in_folder(&other, "outside", folder)),
        (closed.clone(), in_folder(&closed, "outside", folder)),
        (other, archived),
    ]
}

#[test]
fn a_worktree_a_session_of_another_or_a_closed_project_works_in_is_kept() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    for (owner, user) in outside_users(&wt) {
        let (made, line) = worktree_line(&project, &wt);
        let mut workspaces = Workspaces::default();
        let mut ids = Ids::new();
        let checked = confirmed(
            &mut workspaces,
            &made.id,
            vec![line],
            answered(&wt, 0),
            &mut ids,
        );
        let sessions = holding(&[&project, &owner], std::slice::from_ref(&user));

        let removals = workspaces.remove(&project.id, checked, &sessions, &never, &mut ids);

        assert_eq!(
            removals.kept,
            vec![Kept {
                repository: "api".into(),
                reason: "worktree /wt/x is in use by \"outside\"; \
                         branch feat/x stays with the worktree /wt/x"
                    .into(),
            }],
            "{user:?}"
        );
        assert!(removals.asks.is_empty());

        // The same session arriving before the fresh reading's answer.
        let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
        let read = workspaces
            .removal_read(asked.ask.request, answered(&wt, 0), &sessions, &mut ids)
            .unwrap();
        assert_eq!(
            read.kept,
            [
                "worktree /wt/x is in use by \"outside\"".to_owned(),
                "branch feat/x stays with the worktree /wt/x".to_owned(),
            ]
        );
        assert_eq!(read.run, None);
    }
}

#[test]
fn the_sheet_names_a_session_of_another_or_a_closed_project_in_the_worktree() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    for (owner, user) in outside_users(&wt) {
        let made = session(&project, "login", "api", worktree("feat/x", &wt));
        let projects = [project.clone(), owner];
        let line = line(&project, &made, std::slice::from_ref(&user), &projects).unwrap();
        let mut workspaces = Workspaces::default();
        let mut ids = Ids::new();
        let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
        workspaces.resolved(files.unwrap().request, resolution(&wt, None));
        workspaces.read(ask.request, answered(&wt, 0));

        let shown = view(&workspaces, &made.id);

        assert_eq!(shown[0].worktree.as_ref().unwrap().used_by, ["outside"]);
    }
}

#[test]
fn a_branch_a_session_of_another_project_works_on_in_the_same_repository_is_kept() {
    let project = project();
    // Another project opened on the same repositories, listed first.
    let other = Project {
        id: ProjectId::new(),
        ..project.clone()
    };
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let lines = vec![line_of(&project, &in_web)];
    let checked = confirmed(&mut workspaces, &in_web.id, lines, web_answered(), &mut ids);
    let now = [
        session(&other, "foreign", "web", new_branch("feat/w")),
        session(&project, "three", "web", new_branch("feat/w")),
    ];
    let sessions = holding(&[&other, &project], &now);

    let removals = workspaces.remove(&project.id, checked, &sessions, &never, &mut ids);

    assert_eq!(
        removals.kept,
        vec![Kept {
            repository: "web".into(),
            reason: "branch feat/w is in use by \"foreign\" and 1 more".into(),
        }]
    );
    assert!(removals.asks.is_empty());

    // The session of the other project alone, arriving before the fresh reading's answer.
    let asked = removing_branch(&mut workspaces, &project, &mut ids);
    let sessions = holding(&[&other, &project], &now[..1]);
    let read = workspaces
        .removal_read(asked.ask.request, web_answered(), &sessions, &mut ids)
        .unwrap();
    assert_eq!(
        read.kept,
        ["branch feat/w is in use by \"foreign\"".to_owned()]
    );
    assert_eq!(read.run, None);

    // The sheet names it too.
    let line = line(
        &project,
        &in_web,
        &now[..1],
        &[other.clone(), project.clone()],
    )
    .unwrap();
    let (ask, _) = opened(&mut workspaces, &in_web.id, vec![line], &mut ids);
    workspaces.read(ask.request, web_answered());
    let shown = view(&workspaces, &in_web.id);
    assert_eq!(shown[0].branch.as_ref().unwrap().used_by, ["foreign"]);
}

#[test]
fn a_branch_of_the_same_name_in_another_repository_is_not_held() {
    let project = project();
    let other = elsewhere();
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let foreign = [session(&other, "foreign", "web", new_branch("feat/w"))];
    let sessions = holding(&[&other, &project], &foreign);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let lines = vec![line_of(&project, &in_web)];
    let checked = confirmed(&mut workspaces, &in_web.id, lines, web_answered(), &mut ids);

    let removals = workspaces.remove(&project.id, checked, &sessions, &never, &mut ids);

    assert!(removals.kept.is_empty(), "{:?}", removals.kept);
    assert_eq!(removals.asks.len(), 1);
    let read = workspaces
        .removal_read(
            removals.asks[0].ask.request,
            web_answered(),
            &sessions,
            &mut ids,
        )
        .unwrap();
    assert!(read.kept.is_empty(), "{:?}", read.kept);
    assert!(read.run.is_some());

    let line = line(
        &project,
        &in_web,
        &foreign,
        &[other.clone(), project.clone()],
    )
    .unwrap();
    let (ask, _) = opened(&mut workspaces, &in_web.id, vec![line], &mut ids);
    workspaces.read(ask.request, web_answered());
    let shown = view(&workspaces, &in_web.id);
    assert!(shown[0].branch.as_ref().unwrap().used_by.is_empty());
}

/// What deleting a Worktree session `feat/x` at `wt` with every box checked meets while
/// `user`, a session of `owner`, works where it does now: what the delete keeps, what the
/// fresh reading keeps and whom the sheet names in the worktree.
fn worktree_outcome(
    wt: &Path,
    owner: &Project,
    user: &Session,
) -> (Vec<Kept>, Vec<String>, Vec<String>) {
    let project = project();
    let sessions = holding(&[&project, owner], std::slice::from_ref(user));
    let (made, made_line) = worktree_line(&project, wt);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let checked = confirmed(
        &mut workspaces,
        &made.id,
        vec![made_line],
        answered(wt, 0),
        &mut ids,
    );
    let kept = workspaces
        .remove(&project.id, checked, &sessions, &never, &mut ids)
        .kept;

    let asked = removing_worktree(&mut workspaces, &project, wt, &mut ids);
    let read = workspaces
        .removal_read(asked.ask.request, answered(wt, 0), &sessions, &mut ids)
        .unwrap();

    let projects = [project.clone(), owner.clone()];
    let line = line(&project, &made, std::slice::from_ref(user), &projects).unwrap();
    let (ask, files) = opened(&mut workspaces, &made.id, vec![line], &mut ids);
    workspaces.resolved(files.unwrap().request, resolution(wt, None));
    workspaces.read(ask.request, answered(wt, 0));
    let used_by = view(&workspaces, &made.id)[0]
        .worktree
        .as_ref()
        .unwrap()
        .used_by
        .clone();
    (kept, read.kept, used_by)
}

#[test]
fn a_session_working_below_a_worktree_holds_it() {
    let wt = PathBuf::from("/wt/feat-x");
    let below = wt.join("packages").join("app");
    let other = elsewhere();
    let in_cwd = in_folder(&other, "outside", &below);
    let resolved = Session {
        resolved_cwd: Some(below.clone()),
        ..in_folder(&other, "outside", Path::new("/link/app"))
    };
    for user in [in_cwd, resolved] {
        let (kept, read, used_by) = worktree_outcome(&wt, &other, &user);

        assert_eq!(
            kept,
            vec![Kept {
                repository: "api".into(),
                reason: "worktree /wt/feat-x is in use by \"outside\"; \
                         branch feat/x stays with the worktree /wt/feat-x"
                    .into(),
            }],
            "{user:?}"
        );
        assert_eq!(
            read,
            [
                "worktree /wt/feat-x is in use by \"outside\"".to_owned(),
                "branch feat/x stays with the worktree /wt/feat-x".to_owned(),
            ],
            "{user:?}"
        );
        assert_eq!(used_by, ["outside"], "{user:?}");
    }
}

#[test]
fn a_sibling_folder_with_the_worktrees_name_or_the_folder_above_it_does_not_hold_it() {
    let wt = PathBuf::from("/wt/feat-x");
    let other = elsewhere();
    for folder in ["/wt/feat-x-2", "/wt/feat-x-2/app", "/wt"] {
        let in_cwd = in_folder(&other, "outside", Path::new(folder));
        let resolved = Session {
            resolved_cwd: Some(PathBuf::from(folder)),
            ..in_folder(&other, "outside", Path::new("/link/app"))
        };
        for user in [in_cwd, resolved] {
            let (kept, read, used_by) = worktree_outcome(&wt, &other, &user);

            assert!(kept.is_empty(), "{folder}: {kept:?}");
            assert!(read.is_empty(), "{folder}: {read:?}");
            assert!(used_by.is_empty(), "{folder}: {used_by:?}");
        }
    }
}

#[test]
fn a_branch_a_session_of_a_closed_project_or_an_archived_one_works_on_is_kept() {
    let project = project();
    // Other projects opened on the same repositories: one closed, one with the session
    // archived.
    let closed = Project {
        id: ProjectId::new(),
        closed: true,
        ..project.clone()
    };
    let other = Project {
        id: ProjectId::new(),
        ..project.clone()
    };
    let archived = Session {
        archived: Some(crate::archive::Archived { at: 5 }),
        ..session(&other, "foreign", "web", new_branch("feat/w"))
    };
    let users = [
        (
            closed.clone(),
            session(&closed, "foreign", "web", new_branch("feat/w")),
        ),
        (other, archived),
    ];
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    for (owner, user) in users {
        let sessions = holding(&[&owner, &project], std::slice::from_ref(&user));
        let mut workspaces = Workspaces::default();
        let mut ids = Ids::new();
        let lines = vec![line_of(&project, &in_web)];
        let checked = confirmed(&mut workspaces, &in_web.id, lines, web_answered(), &mut ids);

        let removals = workspaces.remove(&project.id, checked, &sessions, &never, &mut ids);

        assert_eq!(
            removals.kept,
            vec![Kept {
                repository: "web".into(),
                reason: "branch feat/w is in use by \"foreign\"".into(),
            }],
            "{user:?}"
        );
        assert!(removals.asks.is_empty());

        let asked = removing_branch(&mut workspaces, &project, &mut ids);
        let read = workspaces
            .removal_read(asked.ask.request, web_answered(), &sessions, &mut ids)
            .unwrap();
        assert_eq!(
            read.kept,
            ["branch feat/w is in use by \"foreign\"".to_owned()],
            "{user:?}"
        );
        assert_eq!(read.run, None);

        let projects = [owner.clone(), project.clone()];
        let line = line(&project, &in_web, std::slice::from_ref(&user), &projects).unwrap();
        let (ask, _) = opened(&mut workspaces, &in_web.id, vec![line], &mut ids);
        workspaces.read(ask.request, web_answered());
        let shown = view(&workspaces, &in_web.id);
        assert_eq!(
            shown[0].branch.as_ref().unwrap().used_by,
            ["foreign"],
            "{user:?}"
        );
    }
}

#[test]
fn a_line_in_a_busy_repository_is_kept() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, line) = worktree_line(&project, &wt);
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let checked = confirmed(
        &mut workspaces,
        &made.id,
        vec![line],
        answered(&wt, 0),
        &mut ids,
    );
    let busy = |at: &Path| at == path("api");
    let now = [session(&project, "other", "api", new_branch("feat/x"))];
    let last = ids.git(GitOwner::Hold);

    let removals = workspaces.remove(
        &project.id,
        checked,
        &users(&project, &now),
        &busy,
        &mut ids,
    );

    assert_eq!(
        removals.kept,
        vec![
            Kept {
                repository: "api".into(),
                reason: "branch feat/x is in use by \"other\"".into(),
            },
            Kept {
                repository: "api".into(),
                reason: "api is busy with another branch change".into(),
            },
        ]
    );
    assert!(removals.asks.is_empty());
    assert!(!workspaces.cleaning(&project.id));
    assert_eq!(
        ids.git(GitOwner::Hold),
        GitRequestId(last.0 + 1),
        "no id drawn"
    );
}

#[test]
fn the_lines_of_one_repository_are_read_afresh_in_one_request_that_holds_it() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, api_line) = worktree_line(&project, &wt);
    let child = session(&project, "child", "api", new_branch("feat/y"));
    let lines = vec![api_line, line_of(&project, &child)];
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let answers = api_answered(&wt, &["feat/y"]);
    let checked = confirmed(&mut workspaces, &made.id, lines, answers, &mut ids);

    let removals = workspaces.remove(
        &project.id,
        checked,
        &users(&project, &[]),
        &never,
        &mut ids,
    );

    assert!(removals.kept.is_empty());
    let [asked] = removals.asks.as_slice() else {
        panic!("expected one reading: {:?}", removals.asks);
    };
    assert_eq!(asked.repository, "api");
    assert_eq!(asked.held, vec![path("api")]);
    assert_eq!(
        asked.ask.queries,
        vec![
            GitQuery::Inspect(path("api")),
            GitQuery::Changes(wt.clone()),
            GitQuery::IsMerged {
                repository: path("api"),
                branch: "feat/x".into(),
                base: "main".into(),
            },
            GitQuery::IsMerged {
                repository: path("api"),
                branch: "feat/y".into(),
                base: "main".into(),
            },
        ]
    );
    assert_eq!(
        ids.git_owner(asked.ask.request),
        Some(GitOwner::RemoveCheck)
    );
    assert!(workspaces.cleaning(&project.id));
}

#[test]
fn two_repositories_are_read_in_line_order() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, api_line) = worktree_line(&project, &wt);
    let in_web = session(&project, "page", "web", new_branch("feat/w"));
    let mut answers = web_answered();
    answers.extend(answered(&wt, 0));
    let lines = vec![line_of(&project, &in_web), api_line];
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let checked = confirmed(&mut workspaces, &made.id, lines, answers, &mut ids);

    let removals = workspaces.remove(
        &project.id,
        checked,
        &users(&project, &[]),
        &never,
        &mut ids,
    );

    let names: Vec<&str> = removals
        .asks
        .iter()
        .map(|asked| asked.repository.as_str())
        .collect();
    assert_eq!(names, ["web", "api"]);
    assert_eq!(removals.asks[0].held, vec![path("web")]);
    assert_eq!(removals.asks[1].held, vec![path("api")]);
    assert_eq!(
        removals.asks[1].ask.request,
        GitRequestId(removals.asks[0].ask.request.0 + 1)
    );
}

#[test]
fn a_refused_fresh_reading_is_forgotten() {
    let project = project();
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let asked = removing_worktree(&mut workspaces, &project, Path::new("/wt/x"), &mut ids);
    assert!(workspaces.cleaning(&project.id));

    workspaces.removal_refused(&asked.ask);

    assert!(!workspaces.cleaning(&project.id));
    let late = answered(Path::new("/wt/x"), 0);
    let read = workspaces.removal_read(asked.ask.request, late, &users(&project, &[]), &mut ids);
    assert_eq!(read, None);
}

#[test]
fn an_unreadable_repository_keeps_everything_and_runs_nothing() {
    let project = project();
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let asked = removing_worktree(&mut workspaces, &project, Path::new("/wt/x"), &mut ids);
    let failed = vec![Err(GitError::Unavailable("down".into()))];

    let read = workspaces.removal_read(asked.ask.request, failed, &users(&project, &[]), &mut ids);

    assert_eq!(
        read,
        Some(RemovalRead {
            repository: "api".into(),
            kept: vec!["git is unavailable: down".into()],
            run: None,
        })
    );
    assert!(!workspaces.cleaning(&project.id));

    let asked = removing_worktree(&mut workspaces, &project, Path::new("/wt/x"), &mut ids);
    let nothing = Vec::new();
    let read = workspaces.removal_read(asked.ask.request, nothing, &users(&project, &[]), &mut ids);
    assert_eq!(
        read.unwrap().kept,
        ["git did not describe the repository".to_owned()]
    );
}

#[test]
fn only_what_still_is_what_the_sheet_showed_is_removed_each_worktree_before_its_branch() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let (made, api_line) = worktree_line(&project, &wt);
    let child = session(&project, "child", "api", new_branch("feat/y"));
    let lines = vec![api_line, line_of(&project, &child)];
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let answers = api_answered(&wt, &["feat/y"]);
    let checked = confirmed(&mut workspaces, &made.id, lines, answers, &mut ids);
    let removals = workspaces.remove(
        &project.id,
        checked,
        &users(&project, &[]),
        &never,
        &mut ids,
    );
    let asked = &removals.asks[0];
    // `feat/y` is gone by the fresh reading.
    let mut fresh = answered(&wt, 0);
    fresh.push(Ok(GitAnswer::Merged(true)));

    let read = workspaces
        .removal_read(asked.ask.request, fresh, &users(&project, &[]), &mut ids)
        .unwrap();

    assert_eq!(read.repository, "api");
    assert_eq!(read.kept, ["branch feat/y is gone".to_owned()]);
    let run = read.run.unwrap();
    assert_eq!(
        run.steps,
        vec![
            GitStep::RemoveWorktree {
                repository: path("api"),
                path: wt.clone(),
            },
            GitStep::DeleteBranch {
                repository: path("api"),
                branch: "feat/x".into(),
            },
        ]
    );
    assert_eq!(ids.git_owner(run.request), Some(GitOwner::Remove));
    assert!(workspaces.cleaning(&project.id));
}

#[test]
fn a_session_that_started_using_it_before_the_fresh_reading_keeps_it() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let now = [in_folder(&project, "late", &wt)];

    let read = workspaces
        .removal_read(
            asked.ask.request,
            answered(&wt, 0),
            &users(&project, &now),
            &mut ids,
        )
        .unwrap();

    assert_eq!(
        read.kept,
        [
            "worktree /wt/x is in use by \"late\"".to_owned(),
            "branch feat/x stays with the worktree /wt/x".to_owned(),
        ]
    );
    assert_eq!(read.run, None);
    assert!(!workspaces.cleaning(&project.id));

    // A branch a session started working on meanwhile.
    let asked = removing_branch(&mut workspaces, &project, &mut ids);
    let now = [session(&project, "late", "web", new_branch("feat/w"))];
    let read = workspaces
        .removal_read(
            asked.ask.request,
            web_answered(),
            &users(&project, &now),
            &mut ids,
        )
        .unwrap();
    assert_eq!(
        read.kept,
        ["branch feat/w is in use by \"late\"".to_owned()]
    );
    assert_eq!(read.run, None);
}

#[test]
fn a_fresh_reading_nobody_waits_for_gives_nothing() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();

    let read = workspaces.removal_read(
        GitRequestId(99),
        answered(&wt, 0),
        &users(&project, &[]),
        &mut ids,
    );
    assert_eq!(read, None);

    let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let first = workspaces.removal_read(
        asked.ask.request,
        answered(&wt, 0),
        &users(&project, &[]),
        &mut ids,
    );
    assert!(first.unwrap().run.is_some());
    let second = workspaces.removal_read(
        asked.ask.request,
        answered(&wt, 0),
        &users(&project, &[]),
        &mut ids,
    );
    assert_eq!(second, None, "the same answer twice");
}

#[test]
fn a_refused_run_is_forgotten() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let read = workspaces
        .removal_read(
            asked.ask.request,
            answered(&wt, 0),
            &users(&project, &[]),
            &mut ids,
        )
        .unwrap();
    let run = read.run.unwrap();
    assert!(workspaces.cleaning(&project.id));

    workspaces.run_refused(&run);

    assert!(!workspaces.cleaning(&project.id));
    assert_eq!(workspaces.removed(run.request), None);
}

#[test]
fn a_removal_that_ran_names_its_repository_once() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let read = workspaces
        .removal_read(
            asked.ask.request,
            answered(&wt, 0),
            &users(&project, &[]),
            &mut ids,
        )
        .unwrap();
    let run = read.run.unwrap();

    assert_eq!(workspaces.removed(run.request), Some("api".into()));
    assert_eq!(
        workspaces.removed(run.request),
        None,
        "the same answer twice"
    );
    assert_eq!(workspaces.removed(GitRequestId(99)), None);
    assert!(!workspaces.cleaning(&project.id));
}

#[test]
fn a_project_is_cleaning_from_the_fresh_reading_until_its_last_removal_answered() {
    let project = project();
    let other = self::project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    assert!(!workspaces.cleaning(&project.id));
    let in_api = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let in_web = removing_branch(&mut workspaces, &project, &mut ids);
    assert!(workspaces.cleaning(&project.id));
    assert!(!workspaces.cleaning(&other.id));

    // `api` is kept entirely: `web` is still out.
    let now = [in_folder(&project, "late", &wt)];
    let read = workspaces
        .removal_read(
            in_api.ask.request,
            answered(&wt, 0),
            &users(&project, &now),
            &mut ids,
        )
        .unwrap();
    assert_eq!(read.run, None);
    assert!(workspaces.cleaning(&project.id));

    // `web` runs: cleaning until it answered.
    let read = workspaces
        .removal_read(
            in_web.ask.request,
            web_answered(),
            &users(&project, &[]),
            &mut ids,
        )
        .unwrap();
    let run = read.run.unwrap();
    assert!(workspaces.cleaning(&project.id));
    assert_eq!(workspaces.removed(run.request), Some("web".into()));
    assert!(!workspaces.cleaning(&project.id));
}

#[test]
fn an_answer_of_the_wrong_kind_forgets_what_waited_for_it() {
    let project = project();
    let wt = PathBuf::from("/wt/x");
    let mut workspaces = Workspaces::default();
    let mut ids = Ids::new();
    let reading = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let asked = removing_worktree(&mut workspaces, &project, &wt, &mut ids);
    let run = workspaces
        .removal_read(
            asked.ask.request,
            answered(&wt, 0),
            &users(&project, &[]),
            &mut ids,
        )
        .unwrap()
        .run
        .unwrap();
    let undo = workspaces.undo(undo_in(&["api"]), &mut ids);

    workspaces.drop_request(reading.ask.request);
    workspaces.drop_request(run.request);
    workspaces.drop_request(undo.request);

    assert!(!workspaces.cleaning(&project.id));
    let late = answered(&wt, 0);
    let read = workspaces.removal_read(reading.ask.request, late, &users(&project, &[]), &mut ids);
    assert_eq!(read, None);
    assert_eq!(workspaces.removed(run.request), None);
    assert_eq!(workspaces.undone(undo.request, 0), None);
}

#[test]
fn a_removal_that_kept_nothing_and_ran_reports_nothing() {
    assert!(removal_report("api".into(), Vec::new(), None).is_ok());
}

#[test]
fn what_a_removal_kept_is_reported_with_its_reasons_joined() {
    let reported = removal_report("api".into(), vec!["a".into(), "b".into()], None);

    assert!(matches!(
        reported,
        Err(AppError::CleanupKept { repository, reason })
            if repository == "api" && reason == "a; b"
    ));
}

#[test]
fn a_refused_run_with_nothing_kept_is_the_ports_error() {
    let refused = GitError::Unavailable("down".into());

    let reported = removal_report("api".into(), Vec::new(), Some(refused.clone()));

    assert!(matches!(
        reported,
        Err(AppError::Cleanup { repository, error }) if repository == "api" && error == refused
    ));
}

#[test]
fn a_refused_run_after_something_kept_ends_the_reasons() {
    let refused = GitError::Unavailable("down".into());

    let reported = removal_report("api".into(), vec!["a".into()], Some(refused));

    assert!(matches!(
        reported,
        Err(AppError::CleanupKept { reason, .. })
            if reason == "a; nothing else was removed: git is unavailable: down"
    ));
}
