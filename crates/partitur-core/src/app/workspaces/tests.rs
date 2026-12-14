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
    line(project, session, &[]).unwrap()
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
