#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::Role;
use crate::app::test_support::{Guarded, canonical_tempdir, guarded, next_git_id, only_request};
use crate::app::{App, AppError, Cleanup};
use crate::git::{GitAnswer, GitEvent, Head, LocalBranch, RepoInfo, WorktreeInfo};
use crate::ids::{BackendId, BackendSessionId, GitRequestId, ProjectId, RepositoryId, SessionId};
use crate::project::Project;
use crate::session::{Scope, Session, Status, Workspace};
use crate::settings::GlobalSettings;
use crate::store::Store as _;
use crate::testing::discovered;
use crate::testing::{
    Call, GitCall, GitOp, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, repo_info, settle,
    single_claude,
};
use crate::view_model::{BranchCleanup, CleanupView, WorktreeCleanup};

struct Fixture {
    app: Guarded,
    backend: RecordingBackend,
    git: MemoryGit,
    files: MemoryFiles,
    project: ProjectId,
    /// The project folder, kept so it outlives the test.
    _dir: TempDir,
    api: PathBuf,
    web: PathBuf,
}

impl Fixture {
    /// Lets git answer every request the app queued, and the files port every request after,
    /// as the UI does once they report; returns the errors applying them reported.
    fn settle(&mut self) -> Vec<AppError> {
        let mut errors = settle(&mut self.app, &self.git);
        errors.extend(crate::testing::apply_files(&mut self.app, &self.files));
        errors
    }

    /// Opens `root` as another project and answers its scan at once.
    fn open(&mut self, root: &std::path::Path) -> ProjectId {
        crate::testing::open_project(&mut self.app, &self.files, root).unwrap()
    }
}

/// A project with the repositories `api` and `web` whose store holds the sessions `make`
/// returns for it; git knows both repositories with `main` checked out.
fn fixture(make: impl FnOnce(&Project) -> Vec<Session>) -> Fixture {
    // Canonical, since git is asked about the repositories at the paths the scan found.
    let dir = canonical_tempdir();
    for name in ["api", "web"] {
        fs::create_dir_all(dir.path().join(name).join(".git")).unwrap();
    }
    let project = discovered(dir.path());
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), &make(&project))
        .unwrap();
    let (backends, default) = single_claude();
    let backend = RecordingBackend::new();
    let git = MemoryGit::new();
    let files = MemoryFiles::on_disk().with_settings_from(store.clone());
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(crate::testing::FixedClock::default()),
    )
    .unwrap();
    let app = guarded(app, &store);
    let (api, web) = (dir.path().join("api"), dir.path().join("web"));
    for repository in [&api, &web] {
        git.add_repository(
            repository.clone(),
            repo_info(repository, "main", &["main"], &[]),
        );
    }
    Fixture {
        app,
        backend,
        git,
        files,
        project: project.id,
        _dir: dir,
        api,
        web,
    }
}

/// A stored session of `project` titled `title` in `repository`, working in `workspace`.
fn session(project: &Project, title: &str, repository: &str, workspace: Workspace) -> Session {
    let scope = Scope::Repository(RepositoryId::try_from(repository).unwrap());
    Session {
        id: SessionId::new(),
        project: project.id.clone(),
        scope,
        cwd: project.root.join(repository),
        title: title.into(),
        backend_session: Some(BackendSessionId::new(format!("backend-{title}"))),
        backend: BackendId::try_from("claude").unwrap(),
        model: None,
        effort: None,
        status: Status::Idle,
        role: Role::Plain,
        auto_allow: false,
        instructions_injected: false,
        created_at: 1,
        archived: None,
        workspace,
        child_defaults: None,
        first_prompt: String::new(),
        skill: None,
        title_source: crate::TitleSource::Derived,
        last_activity: 0,
        children: crate::Fold::Folded,
        workflow: None,
        question: None,
        wait_reported: None,
        seen_branch: None,
        pending_settings: None,
        review_note: false,
        unread: false,
        shown_waiting: Vec::new(),
        review: crate::ReviewMode::None,
        review_state: None,
        resolved_cwd: None,
        reported: Vec::new(),
        history: None,
    }
}

/// An orchestrator of `project` with no branch of its own.
fn orchestrator(project: &Project) -> Session {
    Session {
        scope: Scope::Project,
        cwd: project.root.clone(),
        role: Role::Orchestrator,
        ..session(project, "orchestrator", "api", Workspace::CheckedOut)
    }
}

fn worktree(branch: &str, base: &str, path: &Path) -> Workspace {
    Workspace::Worktree {
        branch: branch.into(),
        base: base.into(),
        fetched: false,
        path: path.to_path_buf(),
    }
}

fn new_branch(branch: &str, base: &str) -> Workspace {
    Workspace::NewBranch {
        branch: branch.into(),
        base: base.into(),
        fetched: false,
    }
}

/// Changes the repository at `path` in git's model with `change`.
fn change(git: &MemoryGit, path: &Path, change: impl FnOnce(&mut RepoInfo)) {
    let mut info = git.repository(path).unwrap();
    change(&mut info);
    git.add_repository(path.to_path_buf(), info);
}

/// Gives the repository at `path` the branch `branch`, checked out in a worktree at
/// `worktree` when there is one.
fn add_branch(git: &MemoryGit, path: &Path, branch: &str, worktree: Option<&Path>) {
    change(git, path, |info| {
        info.branches.push(LocalBranch {
            name: branch.into(),
            upstream_remote: None,
        });
        if let Some(worktree) = worktree {
            info.worktrees.push(WorktreeInfo {
                path: worktree.to_path_buf(),
                head: Head::Branch(branch.into()),
                prunable: false,
            });
        }
    });
}

/// The steps git was asked to run, in order.
fn steps(git: &MemoryGit) -> Vec<GitCall> {
    git.calls()
        .into_iter()
        .filter(|call| {
            matches!(
                call,
                GitCall::RemoveWorktree { .. } | GitCall::DeleteBranch { .. }
            )
        })
        .collect()
}

fn remove_worktree(repository: &Path, path: &Path) -> GitCall {
    GitCall::RemoveWorktree {
        repository: repository.to_path_buf(),
        path: path.to_path_buf(),
    }
}

fn delete_branch(repository: &Path, branch: &str) -> GitCall {
    GitCall::DeleteBranch {
        repository: repository.to_path_buf(),
        branch: branch.into(),
    }
}

fn both(session: &SessionId) -> Cleanup {
    Cleanup {
        session: session.clone(),
        remove_worktree: true,
        delete_branch: true,
    }
}

fn cleaning(app: &App) -> bool {
    app.tree().projects[0].cleaning
}

/// A fixture with one Worktree session `feat/x` from `main` in `api`, its worktree at
/// `/wt/feat-x`; the sheet's reading has answered with `changes` and `merged`.
fn read_worktree_session(changes: usize, merged: bool) -> (Fixture, SessionId, PathBuf) {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_changes(&wt, changes);
    fixture.git.set_merged(&fixture.api, "feat/x", merged);
    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());
    (fixture, id, wt)
}

#[test]
fn the_delete_summary_reads_in_the_background() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "dev", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_changes(&wt, 3);
    fixture.git.set_merged(&fixture.api, "feat/x", false);

    let summary = fixture.app.delete_summary(&id).unwrap();

    let loading = CleanupView {
        session: id.clone(),
        title: "login".into(),
        repository: "api".into(),
        loading: true,
        busy: false,
        worktree: None,
        branch: None,
    };
    assert_eq!(summary.cleanup, std::slice::from_ref(&loading));
    assert_eq!(fixture.app.cleanup(&id), std::slice::from_ref(&loading));
    assert_eq!(fixture.git.waiting(), 1);
    assert_eq!(
        fixture.git.calls(),
        [
            GitCall::Inspect(fixture.api.clone()),
            GitCall::Changes(wt.clone()),
            GitCall::IsMerged {
                repository: fixture.api.clone(),
                branch: "feat/x".into(),
                base: "dev".into(),
            },
        ]
    );
    assert!(!cleaning(&fixture.app));

    assert!(fixture.settle().is_empty());

    assert_eq!(
        fixture.app.cleanup(&id),
        [CleanupView {
            loading: false,
            worktree: Some(WorktreeCleanup {
                path: wt.clone(),
                changes: Some(3),
                used_by: Vec::new(),
            }),
            branch: Some(BranchCleanup {
                name: "feat/x".into(),
                merged: false,
                checked_out: None,
                in_own_worktree: true,
                prunable: false,
                used_by: Vec::new(),
            }),
            ..loading
        }]
    );
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_new_branch_session_offers_a_branch_that_cannot_go_while_checked_out() {
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", new_branch("feat/x", "main"));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    let api = fixture.api.clone();
    fixture.git.add_repository(
        api.clone(),
        repo_info(&api, "feat/x", &["main", "feat/x"], &[]),
    );
    fixture.git.set_merged(&api, "feat/x", true);

    fixture.app.delete_summary(&id).unwrap();
    // A sheet without a worktree has nothing to resolve.
    assert!(!fixture.files.queries().iter().any(
        |query| matches!(query, crate::files::FilesQuery::Resolve(paths) if paths.is_empty())
    ));
    fixture.settle();

    assert_eq!(
        fixture.git.calls(),
        [
            GitCall::Inspect(api.clone()),
            GitCall::IsMerged {
                repository: api.clone(),
                branch: "feat/x".into(),
                base: "main".into(),
            },
        ]
    );
    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree, None);
    assert_eq!(
        line.branch,
        Some(BranchCleanup {
            name: "feat/x".into(),
            merged: true,
            checked_out: Some(api.clone()),
            in_own_worktree: false,
            prunable: false,
            used_by: Vec::new(),
        })
    );

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    assert_eq!(fixture.git.waiting(), 0, "nothing to remove is read again");
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_checked_out_session_and_a_removed_branch_offer_nothing() {
    let wt = PathBuf::from("/wt/gone");
    let (mut plain, mut removed) = (None, None);
    let mut fixture = fixture(|project| {
        let checked_out = session(project, "plain", "api", Workspace::CheckedOut);
        let gone = session(project, "gone", "web", worktree("feat/gone", "main", &wt));
        plain = Some(checked_out.id.clone());
        removed = Some(gone.id.clone());
        vec![checked_out, gone]
    });
    let (plain, removed) = (plain.unwrap(), removed.unwrap());

    let summary = fixture.app.delete_summary(&plain).unwrap();

    assert!(summary.cleanup.is_empty());
    assert!(fixture.app.cleanup(&plain).is_empty());
    assert!(fixture.git.calls().is_empty());

    fixture.app.delete_summary(&removed).unwrap();
    fixture.settle();

    let line = &fixture.app.cleanup(&removed)[0];
    assert!(!line.loading);
    assert_eq!((&line.worktree, &line.branch), (&None, &None));
}

#[test]
fn reused_work_gets_no_line() {
    let workspaces = [
        Workspace::ExistingBranch {
            branch: "feat/x".into(),
        },
        Workspace::ExistingWorktree {
            branch: "feat/x".into(),
            path: PathBuf::from("/wt/x"),
        },
    ];
    for workspace in workspaces {
        let mut id = None;
        let mut fixture = fixture(|project| {
            let existing = session(project, "existing", "api", workspace.clone());
            id = Some(existing.id.clone());
            vec![existing]
        });
        let id = id.unwrap();

        let summary = fixture.app.delete_summary(&id).unwrap();

        assert!(summary.cleanup.is_empty(), "{workspace:?}");
        assert!(fixture.app.cleanup(&id).is_empty(), "{workspace:?}");
        assert!(fixture.git.calls().is_empty(), "{workspace:?}");
    }
}

#[test]
fn a_worktree_on_an_existing_branch_offers_only_the_worktree() {
    let wt = PathBuf::from("/wt/x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(
            project,
            "login",
            "api",
            Workspace::WorktreeOnExisting {
                branch: "feat/x".into(),
                path: wt.clone(),
            },
        );
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_changes(&wt, 2);

    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(
        fixture.git.calls(),
        [
            GitCall::Inspect(fixture.api.clone()),
            GitCall::Changes(wt.clone()),
        ]
    );
    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(
        line.worktree,
        Some(WorktreeCleanup {
            path: wt.clone(),
            changes: Some(2),
            used_by: Vec::new(),
        })
    );
    assert_eq!(line.branch, None);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(steps(&fixture.git), [remove_worktree(&fixture.api, &wt)]);
    assert!(
        fixture
            .git
            .repository(&fixture.api)
            .unwrap()
            .has_branch("feat/x")
    );
}

#[test]
fn a_worktree_another_session_uses_is_held_back() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        let archived = Session {
            cwd: wt.clone(),
            archived: Some(crate::archive::Archived { at: 5 }),
            ..session(project, "B", "api", Workspace::CheckedOut)
        };
        let resolved = Session {
            resolved_cwd: Some(wt.clone()),
            ..session(project, "C", "api", Workspace::CheckedOut)
        };
        let elsewhere = Session {
            cwd: PathBuf::from("/wt/other"),
            resolved_cwd: Some(PathBuf::from("/wt/other")),
            ..session(project, "D", "api", Workspace::CheckedOut)
        };
        id = Some(made.id.clone());
        vec![made, archived, resolved, elsewhere]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));

    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().used_by, ["B", "C"]);
    assert!(line.branch.as_ref().unwrap().used_by.is_empty());
}

#[test]
fn a_branch_another_session_works_on_is_held_back() {
    let mut top = None;
    let mut children = Vec::new();
    let mut fixture = fixture(|project| {
        let parent = orchestrator(project);
        let child = |title: &str, repository: &str, workspace: Workspace| Session {
            role: Role::Child {
                parent: parent.id.clone(),
            },
            ..session(project, title, repository, workspace)
        };
        let existing = |branch: &str| Workspace::ExistingBranch {
            branch: branch.into(),
        };
        let a = child("a", "api", new_branch("feat/a", "main"));
        // A member of the family itself does not hold the branch back.
        let sibling = child("sibling", "api", existing("feat/a"));
        let b = child("b", "api", new_branch("feat/b", "main"));
        let user = session(project, "B", "api", existing("feat/b"));
        let more = Session {
            archived: Some(crate::archive::Archived { at: 5 }),
            ..session(
                project,
                "E",
                "api",
                Workspace::ExistingWorktree {
                    branch: "feat/b".into(),
                    path: PathBuf::from("/wt/e"),
                },
            )
        };
        // The same name in another repository is another branch.
        let web = session(project, "W", "web", existing("feat/a"));
        top = Some(parent.id.clone());
        children = vec![a.id.clone(), b.id.clone()];
        vec![parent, a, sibling, b, user, more, web]
    });
    let top = top.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/a", None);
    add_branch(&fixture.git, &fixture.api, "feat/b", None);

    fixture.app.delete_summary(&top).unwrap();
    assert!(fixture.settle().is_empty());

    let lines = fixture.app.cleanup(&top);
    assert_eq!(lines[0].session, children[0]);
    assert!(lines[0].branch.as_ref().unwrap().used_by.is_empty());
    assert_eq!(lines[1].session, children[1]);
    assert_eq!(lines[1].branch.as_ref().unwrap().used_by, ["B", "E"]);
}

#[test]
fn a_held_back_removal_is_not_run_even_if_checked() {
    let (wt_a, wt_c) = (PathBuf::from("/wt/a"), PathBuf::from("/wt/c"));
    let mut top = None;
    let mut children = Vec::new();
    let mut fixture = fixture(|project| {
        let parent = orchestrator(project);
        let child = |title: &str, workspace: Workspace| Session {
            role: Role::Child {
                parent: parent.id.clone(),
            },
            ..session(project, title, "api", workspace)
        };
        let a = child("a", worktree("feat/a", "main", &wt_a));
        let b = child("b", new_branch("feat/b", "main"));
        let c = child("c", worktree("feat/c", "main", &wt_c));
        let d = child("d", new_branch("feat/d", "main"));
        let in_a = Session {
            cwd: wt_a.clone(),
            ..session(project, "in a", "api", Workspace::CheckedOut)
        };
        let on_b = session(
            project,
            "on b",
            "api",
            Workspace::ExistingBranch {
                branch: "feat/b".into(),
            },
        );
        let on_c = session(
            project,
            "on c",
            "api",
            Workspace::ExistingBranch {
                branch: "feat/c".into(),
            },
        );
        top = Some(parent.id.clone());
        children = vec![a.id.clone(), b.id.clone(), c.id.clone(), d.id.clone()];
        vec![parent, a, b, c, d, in_a, on_b, on_c]
    });
    let top = top.unwrap();
    let api = fixture.api.clone();
    add_branch(&fixture.git, &api, "feat/a", Some(&wt_a));
    add_branch(&fixture.git, &api, "feat/b", None);
    add_branch(&fixture.git, &api, "feat/c", Some(&wt_c));
    add_branch(&fixture.git, &api, "feat/d", None);
    for branch in ["feat/a", "feat/b", "feat/c", "feat/d"] {
        fixture.git.set_merged(&api, branch, true);
    }
    fixture.app.delete_summary(&top).unwrap();
    assert!(fixture.settle().is_empty());
    let boxes: Vec<Cleanup> = children.iter().map(both).collect();

    fixture.app.delete(top, &boxes).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(
        steps(&fixture.git),
        [remove_worktree(&api, &wt_c), delete_branch(&api, "feat/d"),]
    );
}

#[test]
fn a_failed_reading_offers_what_it_can() {
    let (api_wt, web_wt) = (PathBuf::from("/wt/api"), PathBuf::from("/wt/web"));
    let (mut in_api, mut in_web) = (None, None);
    let mut fixture = fixture(|project| {
        let api = session(project, "api", "api", worktree("feat/a", "main", &api_wt));
        let web = session(project, "web", "web", worktree("feat/w", "main", &web_wt));
        in_api = Some(api.id.clone());
        in_web = Some(web.id.clone());
        vec![api, web]
    });
    let (in_api, in_web) = (in_api.unwrap(), in_web.unwrap());
    add_branch(&fixture.git, &fixture.api, "feat/a", Some(&api_wt));
    add_branch(&fixture.git, &fixture.web, "feat/w", Some(&web_wt));
    fixture.git.set_merged(&fixture.api, "feat/a", true);
    fixture.git.fail_next(GitOp::Changes, &api_wt);
    fixture.git.fail_next(GitOp::IsMerged, &fixture.api);
    fixture.git.fail_next(GitOp::Inspect, &fixture.web);

    fixture.app.delete_summary(&in_api).unwrap();
    fixture.app.delete_summary(&in_web).unwrap();
    assert!(fixture.settle().is_empty());

    let api = &fixture.app.cleanup(&in_api)[0];
    assert_eq!(api.worktree.as_ref().unwrap().changes, None);
    assert!(!api.branch.as_ref().unwrap().merged);
    let web = &fixture.app.cleanup(&in_web)[0];
    assert!(!web.loading);
    assert_eq!((&web.worktree, &web.branch), (&None, &None));
}

#[test]
fn a_summary_git_cannot_queue_offers_nothing() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.git.refuse_next_request();

    let summary = fixture.app.delete_summary(&id).unwrap();

    assert!(!summary.cleanup[0].loading);
    assert_eq!(summary.cleanup[0].worktree, None);
    assert_eq!(summary.cleanup[0].branch, None);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert_eq!(fixture.git.waiting(), 0);
}

/// Asks git for something unrelated to cleaning, the reading of a new session's repository, and
/// returns the id the request carries.
fn unrelated_request(fixture: &mut Fixture) -> GitRequestId {
    let project = fixture.project.clone();
    fixture
        .app
        .prepare_session(
            project,
            Scope::Repository(RepositoryId::try_from("web").unwrap()),
        )
        .unwrap();
    only_request(&fixture.git.answer())
}

#[test]
fn a_refused_summary_reading_drew_its_request_id() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();
    fixture.app.delete_summary(&id).unwrap();
    assert_eq!(fixture.git.waiting(), 0);

    fixture.app.delete_summary(&id).unwrap();

    assert_eq!(
        only_request(&fixture.git.answer()),
        GitRequestId(before.0 + 2)
    );
}

#[test]
fn an_orchestrator_lists_one_line_per_child() {
    let (wt_a, wt_c) = (PathBuf::from("/wt/a"), PathBuf::from("/wt/c"));
    let mut top = None;
    let mut children = Vec::new();
    let mut fixture = fixture(|project| {
        let parent = orchestrator(project);
        let child = |title: &str, repository: &str, workspace: Workspace| Session {
            role: Role::Child {
                parent: parent.id.clone(),
            },
            ..session(project, title, repository, workspace)
        };
        let a = child("a", "api", worktree("feat/a", "main", &wt_a));
        let b = child("b", "web", new_branch("feat/b", "main"));
        let plain = child("plain", "api", Workspace::CheckedOut);
        let c = child("c", "api", worktree("feat/c", "main", &wt_c));
        top = Some(parent.id.clone());
        children = vec![a.id.clone(), b.id.clone(), c.id.clone()];
        vec![parent, a, b, plain, c]
    });
    let top = top.unwrap();

    let summary = fixture.app.delete_summary(&top).unwrap();

    let lines: Vec<(SessionId, String, String)> = summary
        .cleanup
        .iter()
        .map(|line| {
            (
                line.session.clone(),
                line.title.clone(),
                line.repository.clone(),
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            (children[0].clone(), "a".into(), "api".into()),
            (children[1].clone(), "b".into(), "web".into()),
            (children[2].clone(), "c".into(), "api".into()),
        ]
    );
    assert!(summary.cleanup.iter().all(|line| line.loading));
    assert_eq!(fixture.git.waiting(), 1, "one request reads every line");
    fixture.settle();
    assert!(fixture.app.cleanup(&top).iter().all(|line| !line.loading));
    assert!(fixture.app.cleanup(&children[0]).is_empty());
}

#[test]
fn a_project_session_in_a_repository_root_has_a_line() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join(".git")).unwrap();
    let project = discovered(dir.path());
    let made = Session {
        scope: Scope::Project,
        ..session(&project, "root", "api", new_branch("feat/r", "main"))
    };
    let store = MemoryStore::new();
    store.save_projects(std::slice::from_ref(&project)).unwrap();
    store
        .save_sessions(project.id.clone(), std::slice::from_ref(&made))
        .unwrap();
    let (backends, default) = single_claude();
    let git = MemoryGit::new();
    let app = App::load(
        Box::new(RecordingBackend::new()),
        Box::new(store.clone()),
        Box::new(store.clone()),
        Box::new(git.clone()),
        Box::new(MemoryFiles::on_disk()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(crate::testing::FixedClock::default()),
    )
    .unwrap();
    let mut app = guarded(app, &store);

    let summary = app.delete_summary(&made.id).unwrap();

    let root = project.repositories[0].path.clone();
    assert_eq!(summary.cleanup[0].repository, project.repositories[0].name);
    assert_eq!(git.calls()[0], GitCall::Inspect(root));
}

// Windows symlinks need developer mode, which a runner or user may not have.
#[cfg(unix)]
#[test]
fn a_worktree_under_a_symlinked_folder_is_still_found() {
    let folders = TempDir::new().unwrap();
    let real = folders.path().join("real");
    fs::create_dir_all(real.join("wt")).unwrap();
    let symlink = folders.path().join("link");
    std::os::unix::fs::symlink(&real, &symlink).unwrap();
    let recorded = symlink.join("wt");
    let listed = partitur_process::canonical(real.join("wt")).unwrap();
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(
            project,
            "login",
            "api",
            worktree("feat/x", "main", &recorded),
        );
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&listed));

    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().path, listed);
    assert!(line.branch.as_ref().unwrap().in_own_worktree);
    assert_eq!(line.branch.as_ref().unwrap().checked_out, None);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.api, &listed),
            delete_branch(&fixture.api, "feat/x"),
        ]
    );
}

// Windows symlinks need developer mode, which a runner or user may not have.
#[cfg(unix)]
#[test]
fn a_session_in_the_real_folder_of_a_worktree_uses_it() {
    let folders = TempDir::new().unwrap();
    let real = folders.path().join("real");
    fs::create_dir_all(real.join("wt")).unwrap();
    let symlink = folders.path().join("link");
    std::os::unix::fs::symlink(&real, &symlink).unwrap();
    let recorded = symlink.join("wt");
    let listed = partitur_process::canonical(real.join("wt")).unwrap();
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(
            project,
            "login",
            "api",
            worktree("feat/x", "main", &recorded),
        );
        let user = Session {
            cwd: listed.clone(),
            ..session(project, "B", "api", Workspace::CheckedOut)
        };
        id = Some(made.id.clone());
        vec![made, user]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&listed));

    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().used_by, ["B"]);
}

/// A Worktree session in `api` at `/wt/feat-x`, its delete sheet asked for, with the folder
/// git lists the worktree at.
fn worktree_sheet(listed: &Path) -> (Fixture, SessionId) {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(listed));
    fixture.app.delete_summary(&id).unwrap();
    (fixture, id)
}

#[test]
fn a_line_waits_for_git_and_for_its_worktree_to_be_resolved() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);
    assert_eq!(
        fixture.files.queries().last(),
        Some(&crate::files::FilesQuery::Resolve(vec![wt.clone()]))
    );

    assert!(settle(&mut fixture.app, &fixture.git).is_empty());
    assert!(fixture.app.cleanup(&id)[0].loading);
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert!(!line.loading);
    assert_eq!(line.worktree.as_ref().unwrap().path, wt);

    // Resolved first, the line fills when git answers.
    fixture.app.delete_summary(&id).unwrap();
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());
    assert!(fixture.app.cleanup(&id)[0].loading);
    assert!(settle(&mut fixture.app, &fixture.git).is_empty());
    assert!(!fixture.app.cleanup(&id)[0].loading);
}

#[test]
fn a_worktree_that_cannot_be_resolved_is_compared_as_recorded() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);
    assert!(settle(&mut fixture.app, &fixture.git).is_empty());

    for event in fixture.files.answer() {
        let crate::files::FilesEvent::Answered { request, .. } = event;
        let answers = vec![Err(crate::files::FilesError::Unavailable("gone".into()))];
        let event = crate::files::FilesEvent::Answered { request, answers };
        fixture.app.apply_files_event(event).unwrap();
    }

    let line = &fixture.app.cleanup(&id)[0];
    assert!(!line.loading);
    assert_eq!(line.worktree.as_ref().unwrap().path, wt);
}

#[test]
fn a_prunable_or_main_worktree_is_not_offered() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut ids = Vec::new();
    let mut fixture = fixture(|project| {
        let pruned = session(project, "pruned", "api", worktree("feat/x", "main", &wt));
        let web = project.root.join("web");
        let main = session(project, "main", "web", worktree("feat/m", "main", &web));
        ids = vec![pruned.id.clone(), main.id.clone()];
        vec![pruned, main]
    });
    add_branch(&fixture.git, &fixture.api, "feat/x", None);
    change(&fixture.git, &fixture.api, |info| {
        info.worktrees.push(WorktreeInfo {
            path: wt.clone(),
            head: Head::Branch("feat/x".into()),
            prunable: true,
        });
    });
    let web = fixture.web.clone();
    add_branch(&fixture.git, &web, "feat/m", None);
    change(&fixture.git, &web, |info| {
        info.worktrees[0].head = Head::Branch("feat/m".into());
    });

    for id in &ids {
        fixture.app.delete_summary(id).unwrap();
    }
    fixture.settle();

    let pruned = &fixture.app.cleanup(&ids[0])[0];
    assert_eq!(pruned.worktree, None);
    assert_eq!(pruned.branch.as_ref().unwrap().checked_out, None);
    assert!(pruned.branch.as_ref().unwrap().prunable);
    let main = &fixture.app.cleanup(&ids[1])[0];
    assert_eq!(main.worktree, None);
    assert_eq!(main.branch.as_ref().unwrap().checked_out, Some(web));
    assert!(!main.branch.as_ref().unwrap().in_own_worktree);
    assert!(!main.branch.as_ref().unwrap().prunable);

    let from = fixture.git.calls().len();
    fixture
        .app
        .delete(ids[0].clone(), &[both(&ids[0])])
        .unwrap();

    assert_eq!(
        fixture.git.calls().len(),
        from,
        "a held branch is not read again"
    );
}

#[test]
fn an_answer_for_an_older_summary_is_ignored() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_changes(&wt, 1);
    fixture.app.delete_summary(&id).unwrap();
    let older = fixture.git.answer();
    fixture.git.set_changes(&wt, 5);

    fixture.app.delete_summary(&id).unwrap();
    let newer = fixture.git.answer();
    for event in newer.into_iter().chain(older) {
        fixture.app.apply_git_event(event).unwrap();
    }
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());

    let changes = fixture.app.cleanup(&id)[0]
        .worktree
        .as_ref()
        .unwrap()
        .changes;
    assert_eq!(changes, Some(5));
}

#[test]
fn deleting_queues_only_what_was_checked_and_by_force() {
    let (mut fixture, id, wt) = read_worktree_session(3, false);
    let checked = Cleanup {
        session: id.clone(),
        remove_worktree: true,
        delete_branch: false,
    };

    fixture.app.delete(id.clone(), &[checked]).unwrap();

    assert!(fixture.app.tree().projects[0].sessions.is_empty());
    assert!(fixture.app.cleanup(&id).is_empty());
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    assert_eq!(
        fixture.git.calls()[3..],
        [
            GitCall::Inspect(fixture.api.clone()),
            GitCall::Changes(wt.clone()),
        ]
    );
    assert!(fixture.settle().is_empty());
    assert!(!cleaning(&fixture.app));
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));
    assert_eq!(steps(&fixture.git), [remove_worktree(&fixture.api, &wt)]);
    let info = fixture.git.repository(&fixture.api).unwrap();
    assert_eq!(info.worktrees.len(), 1);
    assert!(info.has_branch("feat/x"));

    let (mut fixture, id, wt) = read_worktree_session(3, false);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.api, &wt),
            delete_branch(&fixture.api, "feat/x"),
        ]
    );
    assert!(
        !fixture
            .git
            .repository(&fixture.api)
            .unwrap()
            .has_branch("feat/x")
    );
}

#[test]
fn a_branch_alone_can_go_once_its_worktree_is_gone() {
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    change(&fixture.git, &fixture.api, |info| {
        info.worktrees.truncate(1);
    });
    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();
    let only_branch = Cleanup {
        session: id.clone(),
        remove_worktree: false,
        delete_branch: true,
    };

    fixture.app.delete(id.clone(), &[only_branch]).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(steps(&fixture.git), [delete_branch(&fixture.api, "feat/x")]);
    assert!(!steps(&fixture.git).contains(&remove_worktree(&fixture.api, &wt)));
}

#[test]
fn a_branch_in_its_own_worktree_goes_only_with_the_worktree() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let only_branch = Cleanup {
        session: id.clone(),
        remove_worktree: false,
        delete_branch: true,
    };

    fixture.app.delete(id.clone(), &[only_branch]).unwrap();

    assert_eq!(fixture.git.waiting(), 0);
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_failed_removal_is_reported_after_the_session_is_gone() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.git.fail_next(GitOp::RemoveWorktree, &fixture.api);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    assert!(fixture.backend.calls().contains(&Call::CloseSession {
        session: id.clone()
    }));
    let errors = fixture.settle();
    assert!(
        matches!(
            errors.as_slice(),
            [AppError::Cleanup { repository, .. }] if repository == "api"
        ),
        "{errors:?}"
    );
    assert_eq!(
        errors[0].to_string(),
        "could not remove the worktree or branch in api: git worktree remove failed: simulated failure"
    );
    assert!(!cleaning(&fixture.app));
    assert!(
        fixture
            .git
            .repository(&fixture.api)
            .unwrap()
            .has_branch("feat/x")
    );
}

#[test]
fn a_removal_git_cannot_queue_is_reported() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    let refused = fixture.app.delete(id.clone(), &[both(&id)]);

    assert!(matches!(refused, Err(AppError::Cleanup { repository, .. }) if repository == "api"));
    assert!(fixture.app.tree().projects[0].sessions.is_empty());
    assert!(!cleaning(&fixture.app));
    // The refused fresh reading drew its id: the next request carries the one after it.
    assert_eq!(unrelated_request(&mut fixture), GitRequestId(before.0 + 2));

    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();
    let errors = fixture.settle();
    assert!(
        matches!(errors.as_slice(), [AppError::Cleanup { repository, .. }] if repository == "api"),
        "{errors:?}"
    );
    assert!(steps(&fixture.git).is_empty());
    assert!(!cleaning(&fixture.app));
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));
    // The refused removal drew its id: the next request carries the one after it.
    assert_eq!(unrelated_request(&mut fixture), GitRequestId(before.0 + 2));
}

/// The errors and steps of deleting the session of [`read_worktree_session`] (read with
/// `changes` uncommitted files and merged) with both boxes checked, after `then` changed
/// git's model.
fn delete_after(
    changes: usize,
    then: impl FnOnce(&Fixture, &Path),
) -> (Vec<String>, Vec<GitCall>, Fixture) {
    let (mut fixture, id, wt) = read_worktree_session(changes, true);
    then(&fixture, &wt);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let errors = fixture
        .settle()
        .into_iter()
        .map(|error| match error {
            AppError::CleanupKept { repository, reason } => {
                assert_eq!(repository, "api");
                reason
            }
            other => panic!("{other:?}"),
        })
        .collect();
    let steps = steps(&fixture.git);
    (errors, steps, fixture)
}

#[test]
fn what_changed_after_the_sheet_read_it_is_kept() {
    let wt = PathBuf::from("/wt/feat-x");
    let stays = "branch feat/x stays with the worktree /wt/feat-x";

    let (kept, steps, _) = delete_after(0, |fixture, wt| fixture.git.set_changes(wt, 2));
    assert_eq!(
        kept,
        [format!(
            "worktree /wt/feat-x has 2 uncommitted files now; {stays}"
        )]
    );
    assert!(steps.is_empty());

    let (kept, steps, _) = delete_after(3, |fixture, wt| fixture.git.set_changes(wt, 5));
    assert_eq!(
        kept,
        [format!(
            "worktree /wt/feat-x has 5 uncommitted files now; {stays}"
        )]
    );
    assert!(steps.is_empty());

    let (kept, steps, fixture) = delete_after(0, |fixture, _| {
        fixture.git.set_merged(&fixture.api, "feat/x", false);
    });
    assert_eq!(kept, ["branch feat/x has commits not merged into main"]);
    assert_eq!(steps, [remove_worktree(&fixture.api, &wt)]);

    let (kept, steps, _) = delete_after(0, |fixture, _| {
        change(&fixture.git, &fixture.api, |info| {
            info.worktrees[1].head = Head::Branch("main".into());
        });
    });
    assert_eq!(
        kept,
        [format!(
            "worktree /wt/feat-x has something else checked out; {stays}"
        )]
    );
    assert!(steps.is_empty());

    let (kept, steps, _) = delete_after(0, |fixture, _| {
        change(&fixture.git, &fixture.api, |info| {
            info.worktrees.truncate(1);
        });
    });
    assert_eq!(
        kept,
        [format!("worktree /wt/feat-x is no longer there; {stays}")]
    );
    assert!(steps.is_empty());

    let (kept, steps, _) = delete_after(0, |fixture, _| {
        change(&fixture.git, &fixture.api, |info| {
            info.worktrees[1].prunable = true;
        });
    });
    assert_eq!(
        kept,
        [format!("worktree /wt/feat-x is no longer there; {stays}")]
    );
    assert!(steps.is_empty());

    let (kept, steps, fixture) = delete_after(0, |fixture, _| {
        change(&fixture.git, &fixture.api, |info| {
            info.branches.truncate(1);
        });
    });
    assert_eq!(kept, ["branch feat/x is gone"]);
    assert_eq!(steps, [remove_worktree(&fixture.api, &wt)]);

    let (kept, steps, _) = delete_after(0, |fixture, wt| fixture.git.fail_next(GitOp::Changes, wt));
    assert_eq!(
        kept,
        [format!(
            "worktree /wt/feat-x could not be checked for uncommitted files; {stays}"
        )]
    );
    assert!(steps.is_empty());

    let (kept, steps, fixture) = delete_after(0, |fixture, _| {
        fixture.git.fail_next(GitOp::IsMerged, &fixture.api);
    });
    assert_eq!(kept, ["branch feat/x has commits not merged into main"]);
    assert_eq!(steps, [remove_worktree(&fixture.api, &wt)]);

    let (kept, steps, _) = delete_after(0, |fixture, _| {
        fixture.git.fail_next(GitOp::Inspect, &fixture.api);
    });
    assert_eq!(kept, ["git worktree list failed: simulated failure"]);
    assert!(steps.is_empty());

    let (kept, steps, fixture) = delete_after(0, |fixture, _| {
        change(&fixture.git, &fixture.api, |info| {
            info.worktrees.push(WorktreeInfo {
                path: PathBuf::from("/wt/elsewhere"),
                head: Head::Branch("feat/x".into()),
                prunable: false,
            });
        });
    });
    assert_eq!(kept, ["branch feat/x is checked out at /wt/elsewhere"]);
    assert_eq!(steps, [remove_worktree(&fixture.api, &wt)]);
}

#[test]
fn a_worktree_whose_count_git_could_not_tell_is_removed_by_force() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.fail_next(GitOp::Changes, &wt);
    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();
    assert_eq!(
        fixture.app.cleanup(&id)[0]
            .worktree
            .as_ref()
            .unwrap()
            .changes,
        None
    );
    fixture.git.set_changes(&wt, 5);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.api, &wt),
            delete_branch(&fixture.api, "feat/x"),
        ]
    );
}

#[test]
fn a_worktree_branch_alone_is_not_deleted_while_the_worktree_is_listed() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", None);
    add_branch(&fixture.git, &fixture.api, "other", Some(&wt));
    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();
    let only_branch = Cleanup {
        session: id.clone(),
        remove_worktree: false,
        delete_branch: true,
    };

    fixture.app.delete(id.clone(), &[only_branch]).unwrap();

    assert_eq!(fixture.git.waiting(), 0);
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_run_git_cannot_queue_still_reports_what_was_kept() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.git.set_merged(&fixture.api, "feat/x", false);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let before = next_git_id(&mut fixture.app);
    fixture.git.refuse_next_request();

    let errors = fixture.settle();

    assert!(
        matches!(
            errors.as_slice(),
            [AppError::CleanupKept { reason, .. }]
                if reason == "branch feat/x has commits not merged into main; nothing else was removed: git is unavailable: memory git refused the request"
        ),
        "{errors:?}"
    );
    assert!(steps(&fixture.git).is_empty());
    // The refused removal drew its id: the next request carries the one after it.
    assert_eq!(unrelated_request(&mut fixture), GitRequestId(before.0 + 2));
}

#[test]
fn a_branch_checked_out_after_the_sheet_read_it_is_kept() {
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", new_branch("feat/x", "main"));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    let api = fixture.api.clone();
    add_branch(&fixture.git, &api, "feat/x", None);
    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();
    assert_eq!(
        fixture.app.cleanup(&id)[0]
            .branch
            .as_ref()
            .unwrap()
            .checked_out,
        None
    );
    change(&fixture.git, &api, |info| {
        info.worktrees[0].head = Head::Branch("feat/x".into());
    });

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let errors = fixture.settle();

    let reason = format!("branch feat/x is checked out at {}", api.display());
    assert!(
        matches!(errors.as_slice(), [AppError::CleanupKept { reason: kept, .. }] if *kept == reason),
        "{errors:?}"
    );
    assert_eq!(
        errors[0].to_string(),
        format!("kept the worktree or branch in api: {reason}")
    );
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_fresh_reading_git_does_not_describe_is_kept() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let events: Vec<GitEvent> = fixture
        .git
        .answer()
        .into_iter()
        .map(|event| GitEvent::Answered {
            request: event.request(),
            answers: vec![Ok(GitAnswer::Merged(true))],
        })
        .collect();

    let errors: Vec<AppError> = events
        .into_iter()
        .filter_map(|event| fixture.app.apply_git_event(event).err())
        .collect();

    assert!(
        matches!(
            errors.as_slice(),
            [AppError::CleanupKept { reason, .. }] if reason == "git did not describe the repository"
        ),
        "{errors:?}"
    );
    assert_eq!(fixture.git.waiting(), 0);
    assert!(!cleaning(&fixture.app));
}

#[test]
fn two_children_in_one_repository_are_removed_by_one_request() {
    let (wt_a, wt_b, wt_c) = (
        PathBuf::from("/wt/a"),
        PathBuf::from("/wt/b"),
        PathBuf::from("/wt/c"),
    );
    let mut top = None;
    let mut children = Vec::new();
    let mut fixture = fixture(|project| {
        let parent = orchestrator(project);
        let child = |title: &str, repository: &str, workspace: Workspace| Session {
            role: Role::Child {
                parent: parent.id.clone(),
            },
            ..session(project, title, repository, workspace)
        };
        let a = child("a", "api", worktree("feat/a", "main", &wt_a));
        let c = child("c", "web", worktree("feat/c", "main", &wt_c));
        let b = child("b", "api", worktree("feat/b", "main", &wt_b));
        top = Some(parent.id.clone());
        children = vec![a.id.clone(), c.id.clone(), b.id.clone()];
        vec![parent, a, c, b]
    });
    let top = top.unwrap();
    let (api, web) = (fixture.api.clone(), fixture.web.clone());
    add_branch(&fixture.git, &api, "feat/a", Some(&wt_a));
    add_branch(&fixture.git, &web, "feat/c", Some(&wt_c));
    add_branch(&fixture.git, &api, "feat/b", Some(&wt_b));
    fixture.app.delete_summary(&top).unwrap();
    fixture.settle();
    let boxes: Vec<Cleanup> = children.iter().map(both).collect();

    fixture.app.delete(top, &boxes).unwrap();

    assert_eq!(fixture.git.waiting(), 2, "one fresh reading per repository");
    for event in fixture.git.answer() {
        fixture.app.apply_git_event(event).unwrap();
    }
    assert_eq!(fixture.git.waiting(), 2, "one removal per repository");
    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&api, &wt_a),
            delete_branch(&api, "feat/a"),
            remove_worktree(&api, &wt_b),
            delete_branch(&api, "feat/b"),
            remove_worktree(&web, &wt_c),
            delete_branch(&web, "feat/c"),
        ]
    );
    assert!(fixture.settle().is_empty());
    assert_eq!(
        fixture.git.repository(&api).unwrap().branch_names(),
        ["main"]
    );
    assert_eq!(
        fixture.git.repository(&web).unwrap().branch_names(),
        ["main"]
    );
}

#[test]
fn a_busy_repository_offers_no_boxes_and_removes_nothing() {
    let (first_wt, second_wt) = (PathBuf::from("/wt/one"), PathBuf::from("/wt/two"));
    let (mut first, mut second) = (None, None);
    let mut fixture = fixture(|project| {
        let one = session(
            project,
            "one",
            "api",
            worktree("feat/one", "main", &first_wt),
        );
        let two = session(
            project,
            "two",
            "api",
            worktree("feat/two", "main", &second_wt),
        );
        first = Some(one.id.clone());
        second = Some(two.id.clone());
        vec![one, two]
    });
    let (first, second) = (first.unwrap(), second.unwrap());
    let api = fixture.api.clone();
    add_branch(&fixture.git, &api, "feat/one", Some(&first_wt));
    add_branch(&fixture.git, &api, "feat/two", Some(&second_wt));
    fixture.app.delete_summary(&first).unwrap();
    fixture.app.delete_summary(&second).unwrap();
    fixture.settle();
    assert!(!fixture.app.cleanup(&second)[0].busy);

    fixture.app.delete(first.clone(), &[both(&first)]).unwrap();

    assert!(fixture.app.cleanup(&second)[0].busy);
    let kept = fixture.app.delete(second.clone(), &[both(&second)]);
    assert!(
        matches!(&kept, Err(AppError::CleanupKept { repository, reason })
            if repository == "api" && reason == "api is busy with another branch change"),
        "{kept:?}"
    );
    assert_eq!(fixture.git.waiting(), 1, "only the first removal is read");
    assert!(fixture.settle().is_empty());
    let info = fixture.git.repository(&api).unwrap();
    assert!(info.has_branch("feat/two"));
    assert!(!info.has_branch("feat/one"));
    assert_eq!(info.checked_out_at("feat/two"), Some(second_wt.as_path()));
}

#[test]
fn deleting_while_the_summary_loads_removes_nothing() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.app.delete_summary(&id).unwrap();

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    assert_eq!(fixture.git.waiting(), 1, "only the sheet's reading");
    assert!(!cleaning(&fixture.app));
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn deleting_without_cleanup_touches_no_git() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let calls = fixture.git.calls().len();
    let unchecked = Cleanup {
        session: id.clone(),
        remove_worktree: false,
        delete_branch: false,
    };
    let other = both(&SessionId::new());

    fixture.app.delete(id.clone(), &[unchecked, other]).unwrap();

    assert_eq!(fixture.git.calls().len(), calls);
    assert_eq!(fixture.git.waiting(), 0);

    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id, &[]).unwrap();
    assert_eq!(fixture.git.waiting(), 0);
    assert!(!cleaning(&fixture.app));
}

#[test]
fn deleting_without_a_summary_touches_no_git() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    assert!(fixture.git.calls().is_empty());
}

#[test]
fn a_reading_for_a_deleted_sheet_is_ignored() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    fixture.app.delete_summary(&id).unwrap();
    fixture.app.delete(id.clone(), &[]).unwrap();

    assert!(fixture.settle().is_empty());

    assert!(fixture.app.cleanup(&id).is_empty());
}

#[test]
fn the_archive_summary_offers_no_cleanup() {
    let (fixture, id, _) = read_worktree_session(0, true);

    let summary = fixture.app.archive_summary(&id).unwrap();

    assert!(summary.cleanup.is_empty());
    assert_eq!(fixture.git.waiting(), 0);
    assert_eq!(fixture.app.cleanup(&id).len(), 1);
}

#[test]
fn cleaning_is_per_project() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let other = TempDir::new().unwrap();
    let other_project = fixture.open(other.path());

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    let tree = fixture.app.tree();
    let cleaning = |project: &ProjectId| {
        tree.projects
            .iter()
            .find(|node| node.id == *project)
            .unwrap()
            .cleaning
    };
    assert!(cleaning(&fixture.project));
    assert!(!cleaning(&other_project));
    for event in fixture.git.answer() {
        fixture.app.apply_git_event(event).unwrap();
    }
    assert!(fixture.app.tree().projects[0].cleaning, "the removal runs");
    fixture.settle();
    assert!(!fixture.app.tree().projects[0].cleaning);
}

#[test]
fn an_answer_of_another_kind_tells_nothing() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.app.delete_summary(&id).unwrap();
    let info = fixture.git.repository(&fixture.api).unwrap();

    for event in fixture.git.answer() {
        let swapped = GitEvent::Answered {
            request: event.request(),
            answers: vec![
                Ok(GitAnswer::Repo(info.clone())),
                Ok(GitAnswer::Merged(true)),
                Ok(GitAnswer::Changes(0)),
            ],
        };
        fixture.app.apply_git_event(swapped).unwrap();
    }
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().changes, None);
    assert!(!line.branch.as_ref().unwrap().merged);
}

#[test]
fn a_worktree_with_another_branch_when_read_is_still_removed() {
    let wt = PathBuf::from("/wt/feat-x");
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", None);
    add_branch(&fixture.git, &fixture.api, "other", Some(&wt));
    fixture.app.delete_summary(&id).unwrap();
    fixture.settle();
    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().path, wt);
    assert!(!line.branch.as_ref().unwrap().in_own_worktree);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());

    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.api, &wt),
            delete_branch(&fixture.api, "feat/x"),
        ]
    );
}

/// A session of the fixture's project titled `title` in `repository`, working in
/// `workspace` in `cwd`, added in memory as creating it would.
fn arrive(fixture: &mut Fixture, title: &str, repository: &str, cwd: &Path, workspace: Workspace) {
    let project = fixture.app.project(&fixture.project).unwrap().clone();
    let late = Session {
        cwd: cwd.to_path_buf(),
        ..session(&project, title, repository, workspace)
    };
    fixture.app.sessions.add(late);
}

/// The reasons the `errors` give for what was kept, all in `api`.
fn kept(errors: Vec<AppError>) -> Vec<String> {
    errors
        .into_iter()
        .map(|error| match error {
            AppError::CleanupKept { repository, reason } => {
                assert_eq!(repository, "api");
                reason
            }
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_worktree_taken_into_use_after_the_sheet_read_it_is_kept() {
    let held = "worktree /wt/feat-x is in use by \"late\"; \
                branch feat/x stays with the worktree /wt/feat-x";
    let reused = |wt: &Path| Workspace::ExistingWorktree {
        branch: "feat/x".into(),
        path: wt.to_path_buf(),
    };

    // Between the sheet's reading and the delete.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    arrive(&mut fixture, "late", "api", &wt, reused(&wt));
    let deleted = fixture.app.delete(id.clone(), &[both(&id)]);
    assert_eq!(kept(vec![deleted.unwrap_err()]), [held]);
    assert_eq!(fixture.git.waiting(), 0, "nothing in use is read again");
    assert!(!cleaning(&fixture.app));

    // Between the delete and the fresh reading's answer.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    arrive(&mut fixture, "late", "api", &wt, reused(&wt));
    assert_eq!(kept(fixture.settle()), [held]);
    assert!(steps(&fixture.git).is_empty());
    assert!(!cleaning(&fixture.app));

    // A session whose folder git resolved to the worktree uses it too.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let project = fixture.app.project(&fixture.project).unwrap().clone();
    fixture.app.sessions.add(Session {
        resolved_cwd: Some(wt.clone()),
        ..session(&project, "late", "api", Workspace::CheckedOut)
    });
    assert_eq!(kept(fixture.settle()), [held]);
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_branch_taken_into_use_after_the_sheet_read_it_is_kept() {
    let on_x = || Workspace::ExistingBranch {
        branch: "feat/x".into(),
    };
    let read = || {
        let mut id = None;
        let mut fixture = fixture(|project| {
            let made = session(project, "login", "api", new_branch("feat/x", "main"));
            id = Some(made.id.clone());
            vec![made]
        });
        let id = id.unwrap();
        add_branch(&fixture.git, &fixture.api.clone(), "feat/x", None);
        fixture.git.set_merged(&fixture.api.clone(), "feat/x", true);
        fixture.app.delete_summary(&id).unwrap();
        assert!(fixture.settle().is_empty());
        (fixture, id)
    };
    let held = "branch feat/x is in use by \"late\"";

    let (mut fixture, id) = read();
    let api = fixture.api.clone();
    arrive(&mut fixture, "late", "api", &api, on_x());
    let deleted = fixture.app.delete(id.clone(), &[both(&id)]);
    assert_eq!(kept(vec![deleted.unwrap_err()]), [held]);
    assert_eq!(fixture.git.waiting(), 0);

    let (mut fixture, id) = read();
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    arrive(&mut fixture, "late", "api", &api, on_x());
    arrive(&mut fixture, "more", "api", &api, on_x());
    assert_eq!(
        kept(fixture.settle()),
        ["branch feat/x is in use by \"late\" and 1 more"]
    );
    assert!(steps(&fixture.git).is_empty());

    // The same name in another repository is another branch.
    let (mut fixture, id) = read();
    let web = fixture.web.clone();
    arrive(&mut fixture, "web", "web", &web, on_x());
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    arrive(&mut fixture, "late", "web", &web, on_x());
    assert!(fixture.settle().is_empty());
    assert_eq!(steps(&fixture.git), [delete_branch(&fixture.api, "feat/x")]);
}

// What the move of the delete sheet and of the removal must keep: a port that refuses, the
// answers that arrive in any order, a delete while the sheet loads, what is kept, and what
// the session's entry in memory did for the sheet. Each observes through `App`'s methods, the
// fakes, the busy repositories and the owners of git requests only.

/// Nothing waits at git or at the files port, no git request has an owner, no repository is
/// busy, nothing is in flight in the git queue and no project is cleaning.
fn left_nothing(fixture: &Fixture) -> bool {
    fixture.git.waiting() == 0
        && fixture.app.git_queue.is_idle()
        && fixture.files.waiting() == 0
        && fixture.app.ids.owns_no_git()
        && !fixture.app.git_queue.is_busy(&fixture.api)
        && !fixture.app.git_queue.is_busy(&fixture.web)
        && !cleaning(&fixture.app)
}

/// An orchestrator with one child in `api` and one in `web`, each in a worktree on a branch
/// of its own, whose sheet was read and answered.
struct Family {
    fixture: Fixture,
    top: SessionId,
    in_api: SessionId,
    in_web: SessionId,
    web_wt: PathBuf,
}

impl Family {
    /// Both worktrees and both branches checked.
    fn boxes(&self) -> Vec<Cleanup> {
        vec![both(&self.in_api), both(&self.in_web)]
    }
}

fn family() -> Family {
    let (api_wt, web_wt) = (PathBuf::from("/wt/api"), PathBuf::from("/wt/web"));
    let (mut top, mut in_api, mut in_web) = (None, None, None);
    let mut fixture = fixture(|project| {
        let parent = orchestrator(project);
        let child = |title: &str, repository: &str, workspace: Workspace| Session {
            role: Role::Child {
                parent: parent.id.clone(),
            },
            ..session(project, title, repository, workspace)
        };
        let a = child("a", "api", worktree("feat/a", "main", &api_wt));
        let w = child("w", "web", worktree("feat/w", "main", &web_wt));
        top = Some(parent.id.clone());
        in_api = Some(a.id.clone());
        in_web = Some(w.id.clone());
        vec![parent, a, w]
    });
    let (api, web) = (fixture.api.clone(), fixture.web.clone());
    add_branch(&fixture.git, &api, "feat/a", Some(&api_wt));
    add_branch(&fixture.git, &web, "feat/w", Some(&web_wt));
    let top = top.unwrap();
    fixture.app.delete_summary(&top).unwrap();
    assert!(fixture.settle().is_empty());
    Family {
        fixture,
        top,
        in_api: in_api.unwrap(),
        in_web: in_web.unwrap(),
        web_wt,
    }
}

/// Answers the files requests waiting in `fixture` with a failure, as a port that cannot
/// resolve a path does.
fn fail_resolving(fixture: &mut Fixture) {
    for event in fixture.files.answer() {
        let crate::files::FilesEvent::Answered { request, .. } = event;
        let answers = vec![Err(crate::files::FilesError::Unavailable("gone".into()))];
        let event = crate::files::FilesEvent::Answered { request, answers };
        fixture.app.apply_files_event(event).unwrap();
    }
}

/// The errors of applying `events`, in order.
fn applied(fixture: &mut Fixture, events: Vec<GitEvent>) -> Vec<AppError> {
    events
        .into_iter()
        .filter_map(|event| fixture.app.apply_git_event(event).err())
        .collect()
}

#[test]
fn a_refused_sheet_reading_asks_the_files_port_nothing_and_leaves_no_owner() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let asked = fixture.files.queries().len();
    fixture.git.refuse_next_request();

    let summary = fixture.app.delete_summary(&id).unwrap();

    assert_eq!(summary.cleanup.len(), 1);
    assert!(!summary.cleanup[0].loading);
    assert_eq!(summary.cleanup[0].worktree, None);
    assert_eq!(summary.cleanup[0].branch, None);
    assert!(!summary.cleanup[0].busy);
    assert_eq!(fixture.files.queries().len(), asked);
    assert!(left_nothing(&fixture));

    // Deleting it checks nothing, reads nothing and leaves nothing.
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
    assert!(left_nothing(&fixture));
}

#[test]
fn a_refused_fresh_reading_is_reported_and_the_other_repositories_go_ahead() {
    let mut family = family();
    let boxes = family.boxes();
    let fixture = &mut family.fixture;
    fixture.git.refuse_next_request();

    let refused = fixture.app.delete(family.top.clone(), &boxes);

    assert!(
        matches!(&refused, Err(AppError::Cleanup { repository, .. }) if repository == "api"),
        "{refused:?}"
    );
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));
    assert!(fixture.app.git_queue.is_busy(&fixture.web));
    assert!(cleaning(&fixture.app));
    assert_eq!(fixture.git.waiting(), 1, "only the reading of web");
    assert!(fixture.settle().is_empty());
    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.web, &family.web_wt),
            delete_branch(&fixture.web, "feat/w"),
        ]
    );
    let api = fixture.git.repository(&fixture.api).unwrap();
    assert!(api.has_branch("feat/a"));
    assert_eq!(api.worktrees.len(), 2);
    assert!(left_nothing(fixture));
}

#[test]
fn a_refused_run_is_reported_and_leaves_no_owner() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let reading = fixture.git.answer();
    fixture.git.refuse_next_request();

    let errors = applied(&mut fixture, reading);

    assert!(
        matches!(errors.as_slice(), [AppError::Cleanup { repository, .. }] if repository == "api"),
        "{errors:?}"
    );
    assert!(steps(&fixture.git).is_empty());
    assert!(left_nothing(&fixture));

    // With something kept as well, the error says so and ends in what was not removed.
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture
        .git
        .set_merged(&fixture.api.clone(), "feat/x", false);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let reading = fixture.git.answer();
    fixture.git.refuse_next_request();

    let errors = applied(&mut fixture, reading);

    assert!(
        matches!(
            errors.as_slice(),
            [AppError::CleanupKept { repository, reason }]
                if repository == "api"
                    && reason.starts_with("branch feat/x has commits not merged into main; ")
                    && reason.ends_with(
                        "nothing else was removed: git is unavailable: memory git refused the request"
                    )
        ),
        "{errors:?}"
    );
    assert!(left_nothing(&fixture));
}

#[test]
fn a_failed_run_in_one_repository_lets_the_others_finish() {
    let mut family = family();
    let boxes = family.boxes();
    let fixture = &mut family.fixture;
    fixture.git.fail_next(GitOp::RemoveWorktree, &fixture.api);
    fixture.app.delete(family.top.clone(), &boxes).unwrap();

    let errors = fixture.settle();

    assert!(
        matches!(errors.as_slice(), [AppError::Cleanup { repository, .. }] if repository == "api"),
        "{errors:?}"
    );
    let web = fixture.git.repository(&fixture.web).unwrap();
    assert!(!web.has_branch("feat/w"));
    assert_eq!(web.worktrees.len(), 1);
    assert!(
        fixture
            .git
            .repository(&fixture.api)
            .unwrap()
            .has_branch("feat/a")
    );
    assert!(left_nothing(fixture));
}

#[test]
fn cleaning_and_the_busy_repository_last_until_the_removal_has_answered() {
    // A reading git cannot describe: kept, and then nothing is left.
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.git.fail_next(GitOp::Inspect, &fixture.api.clone());
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    let reading = fixture.git.answer();
    let errors = applied(&mut fixture, reading);
    assert!(
        matches!(errors.as_slice(), [AppError::CleanupKept { reason, .. }]
            if reason == "git worktree list failed: simulated failure"),
        "{errors:?}"
    );
    assert!(left_nothing(&fixture));

    // Everything kept: the same.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    fixture.git.set_changes(&wt, 2);
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    let reading = fixture.git.answer();
    let errors = applied(&mut fixture, reading);
    assert!(
        matches!(errors.as_slice(), [AppError::CleanupKept { .. }]),
        "{errors:?}"
    );
    assert!(steps(&fixture.git).is_empty());
    assert!(left_nothing(&fixture));

    // A run that fails: busy and cleaning until it has answered.
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture
        .git
        .fail_next(GitOp::RemoveWorktree, &fixture.api.clone());
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let reading = fixture.git.answer();
    assert!(applied(&mut fixture, reading).is_empty());
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    assert_eq!(fixture.git.waiting(), 1);
    let ran = fixture.git.answer();
    let errors = applied(&mut fixture, ran);
    assert!(
        matches!(errors.as_slice(), [AppError::Cleanup { .. }]),
        "{errors:?}"
    );
    assert!(left_nothing(&fixture));
}

#[test]
fn cleaning_lasts_while_any_removal_is_out() {
    let mut family = family();
    let boxes = family.boxes();
    let fixture = &mut family.fixture;
    fixture.git.fail_next(GitOp::Inspect, &fixture.api);
    fixture.app.delete(family.top.clone(), &boxes).unwrap();
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    assert!(fixture.app.git_queue.is_busy(&fixture.web));
    let [in_api, in_web]: [GitEvent; 2] = fixture.git.answer().try_into().unwrap();

    // The removal in web has run, while the reading of api is still to be taken up.
    assert!(applied(fixture, vec![in_web]).is_empty());
    assert!(cleaning(&fixture.app));
    let ran = fixture.git.answer();
    assert!(applied(fixture, ran).is_empty());
    assert!(!fixture.app.git_queue.is_busy(&fixture.web));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    assert!(cleaning(&fixture.app), "the reading of api is out");

    let errors = applied(fixture, vec![in_api]);

    assert!(
        matches!(errors.as_slice(), [AppError::CleanupKept { repository, .. }] if repository == "api"),
        "{errors:?}"
    );
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));
    assert!(left_nothing(fixture));
}

#[test]
fn the_late_answers_of_an_earlier_reading_change_nothing_and_leave_no_owner() {
    // Each order of the four answers of two readings of one sheet.
    for order in [[0, 1, 2, 3], [2, 3, 0, 1], [2, 1, 0, 3], [0, 3, 2, 1]] {
        let wt = PathBuf::from("/wt/feat-x");
        let mut id = None;
        let mut fixture = fixture(|project| {
            let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
            id = Some(made.id.clone());
            vec![made]
        });
        let id = id.unwrap();
        add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
        fixture.git.set_changes(&wt, 1);
        fixture.app.delete_summary(&id).unwrap();
        let older_git = fixture.git.answer();
        let older_files = fixture.files.answer();
        fixture.git.set_changes(&wt, 5);
        fixture.app.delete_summary(&id).unwrap();
        let newer_git = fixture.git.answer();
        let newer_files = fixture.files.answer();

        let mut answers: Vec<(Vec<GitEvent>, Vec<crate::files::FilesEvent>)> = vec![
            (older_git, Vec::new()),
            (Vec::new(), older_files),
            (newer_git, Vec::new()),
            (Vec::new(), newer_files),
        ];
        let mut applied_so_far = Vec::new();
        for step in order {
            let (git, files) = std::mem::take(&mut answers[step]);
            assert!(applied(&mut fixture, git).is_empty(), "{order:?}");
            for event in files {
                fixture.app.apply_files_event(event).unwrap();
            }
            applied_so_far.push(step);
            // Only the answers of the later reading fill the sheet, and only both of them.
            let filled = applied_so_far.contains(&2) && applied_so_far.contains(&3);
            let line = &fixture.app.cleanup(&id)[0];
            assert_eq!(line.loading, !filled, "{order:?} after {applied_so_far:?}");
        }

        let line = &fixture.app.cleanup(&id)[0];
        assert!(!line.loading, "{order:?}");
        assert_eq!(
            line.worktree.as_ref().unwrap().changes,
            Some(5),
            "{order:?}"
        );
        assert!(left_nothing(&fixture), "{order:?}");
    }
}

#[test]
fn the_git_answer_waits_for_the_resolution_of_its_own_reading_only() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);
    let older_files = fixture.files.answer();
    fixture.app.delete_summary(&id).unwrap();
    let git = fixture.git.answer();
    let newer_files = fixture.files.answer();
    assert_eq!(git.len(), 2);

    // The earlier resolution does not release the later sheet's git answer.
    assert!(applied(&mut fixture, git).is_empty());
    for event in older_files {
        fixture.app.apply_files_event(event).unwrap();
    }
    assert!(fixture.app.cleanup(&id)[0].loading);
    for event in newer_files {
        fixture.app.apply_files_event(event).unwrap();
    }

    assert!(!fixture.app.cleanup(&id)[0].loading);
    assert!(left_nothing(&fixture));
}

#[test]
fn two_sheets_take_their_own_resolution() {
    let (api_wt, web_wt) = (PathBuf::from("/wt/api"), PathBuf::from("/wt/web"));
    let (mut in_api, mut in_web) = (None, None);
    let mut fixture = fixture(|project| {
        let api = session(project, "api", "api", worktree("feat/a", "main", &api_wt));
        let web = session(project, "web", "web", worktree("feat/w", "main", &web_wt));
        in_api = Some(api.id.clone());
        in_web = Some(web.id.clone());
        vec![api, web]
    });
    let (in_api, in_web) = (in_api.unwrap(), in_web.unwrap());
    add_branch(&fixture.git, &fixture.api, "feat/a", Some(&api_wt));
    add_branch(&fixture.git, &fixture.web, "feat/w", Some(&web_wt));
    // Two rounds in one app, the resolutions answered forward and then in reverse: whatever the
    // order the app keeps its sheets in, one round has the first answer for the second sheet.
    for reverse in [false, true] {
        fixture.app.delete_summary(&in_api).unwrap();
        fixture.app.delete_summary(&in_web).unwrap();
        let git = fixture.git.answer();
        let mut files = fixture.files.answer();
        assert_eq!((git.len(), files.len()), (2, 2));
        if reverse {
            files.reverse();
        }

        assert!(applied(&mut fixture, git).is_empty());
        assert!(fixture.app.cleanup(&in_api)[0].loading);
        assert!(fixture.app.cleanup(&in_web)[0].loading);
        // Requests are drawn in the order of the summaries: api's first.
        let (first, second) = if reverse {
            (&in_web, &in_api)
        } else {
            (&in_api, &in_web)
        };
        let mut files = files.into_iter();
        fixture
            .app
            .apply_files_event(files.next().unwrap())
            .unwrap();
        assert!(!fixture.app.cleanup(first)[0].loading, "{reverse}");
        assert!(fixture.app.cleanup(second)[0].loading, "{reverse}");
        fixture
            .app
            .apply_files_event(files.next().unwrap())
            .unwrap();

        let path = |id: &SessionId| fixture.app.cleanup(id)[0].worktree.clone().unwrap().path;
        assert_eq!(path(&in_api), api_wt, "{reverse}");
        assert_eq!(path(&in_web), web_wt, "{reverse}");
        assert!(left_nothing(&fixture), "{reverse}");
    }
}

#[test]
fn a_worktree_that_cannot_be_resolved_is_not_found_under_its_canonical_form() {
    // Git lists the real path; the session recorded another spelling of it.
    let listed = PathBuf::from("/real/feat-x");
    for git_first in [true, false] {
        let (mut fixture, id) = worktree_sheet(&listed);
        if git_first {
            assert!(settle(&mut fixture.app, &fixture.git).is_empty());
            assert!(fixture.app.cleanup(&id)[0].loading);
            fail_resolving(&mut fixture);
        } else {
            fail_resolving(&mut fixture);
            assert!(fixture.app.cleanup(&id)[0].loading);
            assert!(settle(&mut fixture.app, &fixture.git).is_empty());
        }

        let line = &fixture.app.cleanup(&id)[0];
        assert!(!line.loading, "{git_first}");
        assert_eq!(line.worktree, None, "{git_first}");
        let branch = line.branch.as_ref().unwrap();
        assert_eq!(branch.checked_out.as_deref(), Some(listed.as_path()));
        assert!(!branch.in_own_worktree);

        fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
        assert!(fixture.settle().is_empty());
        assert!(steps(&fixture.git).is_empty());
        assert!(left_nothing(&fixture), "{git_first}");
    }
}

#[test]
fn deleting_while_the_sheet_loads_leaves_no_owner_when_the_answers_arrive() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(!cleaning(&fixture.app));
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));

    // The reading answers first, or the resolution does.
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
    assert!(fixture.app.cleanup(&id).is_empty());
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(left_nothing(&fixture));

    let (mut fixture, id) = worktree_sheet(&wt);
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(left_nothing(&fixture));
}

#[test]
fn deleting_while_git_has_answered_and_the_resolution_is_pending_removes_nothing() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);
    // Git has answered, so the sheet holds its answers; the files port has not.
    let reading = fixture.git.answer();
    assert!(applied(&mut fixture, reading).is_empty());
    assert!(fixture.app.cleanup(&id)[0].loading);
    assert_eq!(fixture.files.waiting(), 1);
    let asked = fixture.git.calls().len();

    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();

    assert_eq!(fixture.git.calls().len(), asked, "no removal is read");
    assert_eq!(fixture.git.waiting(), 0);
    assert!(!cleaning(&fixture.app));
    assert!(!fixture.app.git_queue.is_busy(&fixture.api));
    // The late resolution changes nothing.
    assert!(crate::testing::apply_files(&mut fixture.app, &fixture.files).is_empty());
    assert!(fixture.app.cleanup(&id).is_empty());
    assert!(steps(&fixture.git).is_empty());
    assert_eq!(fixture.git.calls().len(), asked);
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(left_nothing(&fixture));
}

#[test]
fn a_resolution_that_failed_first_still_finds_the_worktree_listed_as_recorded() {
    let wt = PathBuf::from("/wt/feat-x");
    let (mut fixture, id) = worktree_sheet(&wt);
    fail_resolving(&mut fixture);
    assert!(fixture.app.cleanup(&id)[0].loading);

    assert!(settle(&mut fixture.app, &fixture.git).is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert!(!line.loading);
    assert_eq!(line.worktree.as_ref().unwrap().path, wt);
    assert!(left_nothing(&fixture));
}

#[test]
fn what_is_kept_leaves_no_owner_no_busy_repository_and_no_cleaning() {
    let reused = |wt: &Path| Workspace::ExistingWorktree {
        branch: "feat/x".into(),
        path: wt.to_path_buf(),
    };

    // A worktree taken into use before the delete.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    arrive(&mut fixture, "late", "api", &wt, reused(&wt));
    assert!(fixture.app.delete(id.clone(), &[both(&id)]).is_err());
    assert!(left_nothing(&fixture));

    // A worktree taken into use between the delete and the fresh reading.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(cleaning(&fixture.app));
    assert!(fixture.app.git_queue.is_busy(&fixture.api));
    arrive(&mut fixture, "late", "api", &wt, reused(&wt));
    assert_eq!(kept(fixture.settle()).len(), 1);
    assert!(steps(&fixture.git).is_empty());
    assert!(left_nothing(&fixture));

    // A line whose repository is busy at the delete.
    let (mut fixture, id, _) = read_worktree_session(0, true);
    let hold = fixture.app.git_hold(vec![fixture.api.clone()]);
    let kept_busy = fixture.app.delete(id.clone(), &[both(&id)]);
    assert!(
        matches!(&kept_busy, Err(AppError::CleanupKept { repository, reason })
            if repository == "api" && reason == "api is busy with another branch change"),
        "{kept_busy:?}"
    );
    assert!(!cleaning(&fixture.app));
    assert!(
        fixture.app.git_queue.is_busy(&fixture.api),
        "the hold stays"
    );
    assert_eq!(fixture.git.waiting(), 0);
    fixture.app.release(hold);
    assert!(left_nothing(&fixture));
}

#[test]
fn a_session_never_selected_or_archived_has_a_sheet_that_the_delete_takes() {
    // Nothing was selected, so nothing made an entry for the session before the sheet.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    assert_eq!(fixture.app.cleanup(&id).len(), 1);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.app.cleanup(&id).is_empty());
    assert!(fixture.settle().is_empty());
    assert_eq!(
        steps(&fixture.git),
        [
            remove_worktree(&fixture.api, &wt),
            delete_branch(&fixture.api, "feat/x"),
        ]
    );
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(left_nothing(&fixture));

    // An archived session reads its sheet just the same.
    let (mut fixture, id, wt) = read_worktree_session(0, true);
    fixture.app.archive(id.clone()).unwrap();
    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());
    assert_eq!(
        fixture.app.cleanup(&id)[0].worktree.as_ref().unwrap().path,
        wt
    );
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert_eq!(steps(&fixture.git).len(), 2);
    assert!(!fixture.app.holds_anything_for(&id));
    assert!(left_nothing(&fixture));
}

#[test]
fn a_new_summary_without_lines_drops_the_old_sheet() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    assert_eq!(fixture.app.cleanup(&id).len(), 1);
    let first_project = fixture.app.sessions.projects()[0].id.clone();
    fixture
        .app
        .sessions
        .update_project(&first_project, |project| project.repositories.clear());

    let summary = fixture.app.delete_summary(&id).unwrap();

    assert!(summary.cleanup.is_empty());
    assert!(fixture.app.cleanup(&id).is_empty());
    assert_eq!(fixture.git.waiting(), 0);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert_eq!(fixture.git.waiting(), 0);
    assert!(left_nothing(&fixture));
}

#[test]
fn an_event_of_the_wrong_kind_for_a_fresh_reading_forgets_it_and_removes_nothing() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let reading = fixture.git.answer();
    let [GitEvent::Answered { request, .. }] = reading.as_slice() else {
        panic!("expected the fresh reading: {reading:?}");
    };
    let ran = GitEvent::Ran {
        request: *request,
        done: 0,
        result: Ok(()),
    };

    let errors = applied(&mut fixture, vec![ran]);

    assert!(errors.is_empty(), "{errors:?}");
    assert!(steps(&fixture.git).is_empty());
    assert!(left_nothing(&fixture));
}

/// The event of the wrong kind for the request of `events`, the one event git gave back: an
/// answer with nothing in it.
fn answered_instead(events: &[GitEvent]) -> GitEvent {
    let [event] = events else {
        panic!("expected one event: {events:?}");
    };
    GitEvent::Answered {
        request: event.request(),
        answers: Vec::new(),
    }
}

#[test]
fn an_event_of_the_wrong_kind_for_an_undo_forgets_it_and_reports_nothing() {
    let mut fixture = fixture(|_| Vec::new());
    let api = fixture.app.sessions.projects()[0]
        .repositories
        .iter()
        .find(|repository| repository.path == fixture.api)
        .cloned()
        .unwrap();
    let made = Workspace::WorktreeOnExisting {
        branch: "feat/x".into(),
        path: PathBuf::from("/wt/api"),
    };
    fixture
        .app
        .undo(&api, &made, &Head::Branch("main".into()))
        .unwrap();
    let ran = fixture.git.answer();

    let errors = applied(&mut fixture, vec![answered_instead(&ran)]);

    assert!(errors.is_empty(), "{errors:?}");
    assert!(left_nothing(&fixture));
    // Its own outcome, arriving after all, reports nothing either.
    assert!(applied(&mut fixture, ran).is_empty());
    assert!(left_nothing(&fixture));
}

#[test]
fn an_event_of_the_wrong_kind_for_a_removal_forgets_it_and_reports_nothing() {
    let (mut fixture, id, _) = read_worktree_session(0, true);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    let reading = fixture.git.answer();
    assert!(applied(&mut fixture, reading).is_empty());
    assert!(cleaning(&fixture.app));
    let ran = fixture.git.answer();

    let errors = applied(&mut fixture, vec![answered_instead(&ran)]);

    assert!(errors.is_empty(), "{errors:?}");
    assert!(left_nothing(&fixture));
    // Its own outcome, arriving after all, reports nothing either.
    assert!(applied(&mut fixture, ran).is_empty());
    assert!(left_nothing(&fixture));
}

#[test]
fn a_session_of_another_project_in_the_worktree_holds_it_back() {
    let outside = canonical_tempdir();
    let wt = outside.path().join("feat-x");
    fs::create_dir_all(&wt).unwrap();
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_merged(&fixture.api, "feat/x", true);
    // The worktree opened as a project of its own, with a session working in it.
    let other = fixture.open(&wt);
    fixture.app.new_session(other, Scope::Project).unwrap();

    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().used_by, ["untitled"]);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_session_of_another_project_below_the_worktree_holds_it_back() {
    let outside = canonical_tempdir();
    let wt = outside.path().join("feat-x");
    let below = wt.join("packages").join("app");
    fs::create_dir_all(&below).unwrap();
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "login", "api", worktree("feat/x", "main", &wt));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    add_branch(&fixture.git, &fixture.api, "feat/x", Some(&wt));
    fixture.git.set_merged(&fixture.api, "feat/x", true);
    // A folder inside the worktree opened as a project of its own, with a session in it.
    let other = fixture.open(&below);
    fixture.app.new_session(other, Scope::Project).unwrap();

    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.worktree.as_ref().unwrap().used_by, ["untitled"]);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
}

#[test]
fn a_worktree_a_session_of_another_project_took_into_use_after_the_sheet_read_it_is_kept() {
    let held = "worktree /wt/feat-x is in use by \"late\"; \
                branch feat/x stays with the worktree /wt/feat-x";
    let elsewhere = canonical_tempdir();
    // Of an open project, of a closed one, and archived.
    for (close, archived) in [(false, false), (true, false), (false, true)] {
        let (mut fixture, id, wt) = read_worktree_session(0, true);
        let other = fixture.open(elsewhere.path());
        let project = fixture.app.project(&other).unwrap().clone();
        fixture.app.sessions.add(Session {
            scope: Scope::Project,
            cwd: wt.clone(),
            archived: archived.then_some(crate::archive::Archived { at: 5 }),
            ..session(&project, "late", "api", Workspace::CheckedOut)
        });
        if close {
            fixture.app.close_project(other).unwrap();
        }

        let deleted = fixture.app.delete(id.clone(), &[both(&id)]);

        assert_eq!(
            kept(vec![deleted.unwrap_err()]),
            [held],
            "{close} {archived}"
        );
        assert!(fixture.settle().is_empty());
        assert!(steps(&fixture.git).is_empty());
    }
}

#[test]
fn a_branch_a_session_of_another_project_works_on_in_the_same_repository_holds_it_back() {
    let mut id = None;
    let mut fixture = fixture(|project| {
        let made = session(project, "page", "api", new_branch("feat/b", "main"));
        id = Some(made.id.clone());
        vec![made]
    });
    let id = id.unwrap();
    let api = fixture.api.clone();
    add_branch(&fixture.git, &api, "feat/b", None);
    fixture.git.set_merged(&api, "feat/b", true);
    // The repository opened as a project of its own, and another repository named `api`.
    let same = fixture.open(&api);
    let elsewhere = canonical_tempdir();
    fs::create_dir_all(elsewhere.path().join("api").join(".git")).unwrap();
    let other = fixture.open(elsewhere.path());
    for (project, title) in [(&other, "foreign"), (&same, "same")] {
        let project = fixture.app.project(project).unwrap().clone();
        let repository = project.repositories[0].clone();
        fixture.app.sessions.add(Session {
            scope: if repository.is_root {
                Scope::Project
            } else {
                Scope::Repository(repository.id.clone())
            },
            cwd: repository.path.clone(),
            ..session(
                &project,
                title,
                "api",
                Workspace::ExistingBranch {
                    branch: "feat/b".into(),
                },
            )
        });
    }

    fixture.app.delete_summary(&id).unwrap();
    assert!(fixture.settle().is_empty());

    let line = &fixture.app.cleanup(&id)[0];
    assert_eq!(line.branch.as_ref().unwrap().used_by, ["same"]);
    fixture.app.delete(id.clone(), &[both(&id)]).unwrap();
    assert!(fixture.settle().is_empty());
    assert!(steps(&fixture.git).is_empty());
}
