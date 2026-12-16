#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};

use super::*;
use crate::git::{GitQuery, WorktreeInfo};
use crate::ids::SessionId;

/// The repository the sessions of these tests work in.
fn repository() -> PathBuf {
    PathBuf::from("/p/api")
}

/// The folder the sessions of these tests work in, as they record it.
fn folder() -> PathBuf {
    PathBuf::from("/p/api-feat-x")
}

/// The folder git resolves [`folder`] to.
fn top() -> PathBuf {
    PathBuf::from("/real/api-feat-x")
}

/// The answers of a reading that finds the worktree at `listed`, which has `head` and two
/// uncommitted entries, git resolving the folder to `resolved`.
fn answers(listed: &Path, head: Head, resolved: &Path) -> Vec<Result<GitAnswer, GitError>> {
    let info = RepoInfo {
        worktrees: vec![WorktreeInfo {
            path: listed.to_path_buf(),
            head,
            prunable: false,
        }],
        branches: Vec::new(),
        remote_branches: Vec::new(),
    };
    vec![
        Ok(GitAnswer::Repo(info)),
        Ok(GitAnswer::Changes(2)),
        Ok(GitAnswer::Folder(resolved.to_path_buf())),
    ]
}

fn on(name: &str) -> Head {
    Head::Branch(name.into())
}

/// A card of a new session checked once: the cards, the session and the reading asked.
fn checked(ids: &mut Ids) -> (EnvCards, SessionId, GitAsk) {
    let mut cards = EnvCards::default();
    let session = SessionId::new();
    let ask = cards.check(session.clone(), repository(), folder(), ids);
    (cards, session, ask)
}

#[test]
fn a_check_asks_for_the_repository_the_changes_and_the_toplevel_and_shows_checking() {
    let mut ids = Ids::new();

    let (cards, session, ask) = checked(&mut ids);

    assert_eq!(
        ask.queries,
        vec![
            GitQuery::Inspect(repository()),
            GitQuery::Changes(folder()),
            GitQuery::Toplevel(folder()),
        ]
    );
    assert_eq!(ask.request, GitRequestId(1));
    assert_eq!(ids.git_owner(ask.request), Some(GitOwner::EnvCheck));
    assert_eq!(cards.live(&session), LiveGit::Checking);
    assert!(cards.reads_for(&session));
}

#[test]
fn a_refused_check_shows_the_reason() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);

    cards.refused(&ask, "git is unavailable: gone");

    assert_eq!(
        cards.live(&session),
        LiveGit::Failed("git is unavailable: gone".into())
    );
    // It waits for nothing: an answer under the refused id changes nothing.
    let late = answers(&folder(), on("feat/x"), &folder());
    assert_eq!(cards.read(ask.request, late), None);
    assert_eq!(
        cards.live(&session),
        LiveGit::Failed("git is unavailable: gone".into())
    );
}

#[test]
fn a_reading_shows_the_head_and_hands_out_the_folder_and_the_branch() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);

    let read = cards.read(ask.request, answers(&top(), on("feat/x"), &top()));

    assert_eq!(
        read,
        Some(EnvRead {
            session: session.clone(),
            folder: Some(top()),
            branch: Some("feat/x".into()),
        })
    );
    assert_eq!(
        cards.live(&session),
        LiveGit::Read {
            head: on("feat/x"),
            uncommitted: 2
        }
    );
    // It is taken once.
    let again = answers(&top(), on("main"), &top());
    assert_eq!(cards.read(ask.request, again), None);
    assert!(matches!(cards.live(&session), LiveGit::Read { head, .. } if head == on("feat/x")));
}

#[test]
fn a_detached_head_hands_out_no_branch() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);
    let detached = Head::Detached("abc1234def0".into());

    let read = cards.read(ask.request, answers(&folder(), detached.clone(), &folder()));

    assert_eq!(
        read,
        Some(EnvRead {
            session: session.clone(),
            folder: Some(folder()),
            branch: None,
        })
    );
    assert_eq!(
        cards.live(&session),
        LiveGit::Read {
            head: detached,
            uncommitted: 2
        }
    );
}

#[test]
fn a_folder_git_does_not_list_fails_with_its_path() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);

    let elsewhere = PathBuf::from("/p/api-other");
    let read = cards.read(ask.request, answers(&elsewhere, on("feat/x"), &top()));

    assert_eq!(
        read,
        Some(EnvRead {
            session: session.clone(),
            folder: None,
            branch: None,
        })
    );
    assert_eq!(
        cards.live(&session),
        LiveGit::Failed("git does not list /p/api-feat-x as a worktree".into())
    );
}

#[test]
fn only_the_latest_reading_of_a_session_is_taken() {
    let mut ids = Ids::new();
    let (mut cards, session, earlier) = checked(&mut ids);
    let later = cards.check(session.clone(), repository(), folder(), &mut ids);
    assert_ne!(earlier.request, later.request);

    // The earlier answer before the later one changes nothing.
    let stale = answers(&folder(), on("main"), &folder());
    assert_eq!(cards.read(earlier.request, stale), None);
    assert_eq!(cards.live(&session), LiveGit::Checking);

    let taken = cards.read(later.request, answers(&folder(), on("feat/x"), &folder()));
    assert_eq!(
        taken.and_then(|read| read.branch),
        Some("feat/x".to_owned())
    );

    // And after it.
    let stale = answers(&folder(), on("main"), &folder());
    assert_eq!(cards.read(earlier.request, stale), None);
    assert_eq!(
        cards.live(&session),
        LiveGit::Read {
            head: on("feat/x"),
            uncommitted: 2
        }
    );
}

#[test]
fn a_reading_for_a_forgotten_session_gives_nothing() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);
    let other = SessionId::new();
    let kept = cards.check(other.clone(), repository(), folder(), &mut ids);

    cards.forget(std::slice::from_ref(&session));

    let late = answers(&folder(), on("feat/x"), &folder());
    assert_eq!(cards.read(ask.request, late), None);
    assert_eq!(cards.live(&session), LiveGit::NotChecked);
    assert!(!cards.reads_for(&session));
    // A session outside the family keeps its card and its reading.
    assert!(cards.reads_for(&other));
    let answered = answers(&folder(), on("feat/x"), &folder());
    assert!(cards.read(kept.request, answered).is_some());
}

#[test]
fn a_card_never_checked_shows_not_checked() {
    let cards = EnvCards::default();
    let session = SessionId::new();

    assert_eq!(cards.live(&session), LiveGit::NotChecked);
    assert!(!cards.reads_for(&session));
    assert!(!cards.is_open());
}

#[test]
fn the_tab_is_open_as_last_set() {
    let mut cards = EnvCards::default();

    cards.set_open(true);
    assert!(cards.is_open());
    cards.set_open(false);
    assert!(!cards.is_open());
}

#[test]
fn a_restore_rechecks_the_card_only_of_a_shown_session_while_the_tab_is_open() {
    let shown = SessionId::new();
    let family = [SessionId::new(), shown.clone()];
    let mut showing = Sessions::default();
    showing.select(Some(shown));
    let mut elsewhere = Sessions::default();
    elsewhere.select(Some(SessionId::new()));
    let mut cards = EnvCards::default();
    assert!(!cards.rechecks_on_restore(&showing, &family));
    assert!(!cards.rechecks_on_restore(&elsewhere, &family));

    cards.set_open(true);
    assert!(cards.rechecks_on_restore(&showing, &family));
    assert!(!cards.rechecks_on_restore(&elsewhere, &family));
    assert!(!cards.rechecks_on_restore(&Sessions::default(), &family));
}

#[test]
fn an_event_of_another_kind_forgets_the_reading_and_keeps_the_card() {
    let mut ids = Ids::new();
    let (mut cards, session, ask) = checked(&mut ids);

    cards.drop_request(ask.request);

    assert_eq!(cards.live(&session), LiveGit::Checking);
    let late = answers(&folder(), on("feat/x"), &folder());
    assert_eq!(cards.read(ask.request, late), None);
    assert_eq!(cards.live(&session), LiveGit::Checking);
}

#[test]
fn an_answer_of_another_kind_fails_the_reading() {
    assert_eq!(
        failed(Some(Ok(GitAnswer::Merged(true)))),
        LiveGit::Failed("git gave an unexpected answer".into())
    );
    let unexpected = LiveGit::Failed("git gave an unexpected answer".into());
    assert_eq!(
        reading(Path::new("/p"), Vec::new()),
        (unexpected.clone(), None)
    );
    let repo = Ok(GitAnswer::Repo(RepoInfo {
        worktrees: Vec::new(),
        branches: Vec::new(),
        remote_branches: Vec::new(),
    }));
    assert_eq!(
        reading(Path::new("/p"), vec![repo, Ok(GitAnswer::Changes(0))]),
        (unexpected, None)
    );
}

/// The sessions of a project whose root is the repository `/work/shop`, holding `session` as
/// it is given, with `session` selected.
fn showing(mut session: crate::session::Session) -> Sessions {
    let mut project = crate::app::test_support::project_at("/work/shop", "shop");
    project.repositories.push(crate::project::Repository {
        id: crate::app::test_support::repository("shop"),
        path: PathBuf::from("/work/shop"),
        name: "shop".into(),
        instruction_files: Vec::new(),
        is_root: true,
    });
    session.project = project.id.clone();
    session.cwd = PathBuf::from("/work/shop");
    let mut sessions = Sessions::default();
    sessions.add_project(project);
    sessions.select(Some(session.id.clone()));
    sessions.add(session);
    sessions
}

/// A session of no project yet, as [`showing`] places it.
fn a_session() -> crate::session::Session {
    let project = crate::app::test_support::project_at("/elsewhere", "elsewhere");
    crate::app::test_support::stored_session(&project, "shown", 1)
}

#[test]
fn the_card_reads_the_shown_live_session_in_its_repository() {
    let session = a_session();
    let id = session.id.clone();

    assert_eq!(
        target(&showing(session)),
        Some((id, PathBuf::from("/work/shop"), PathBuf::from("/work/shop")))
    );
}

#[test]
fn the_card_reads_no_archived_session() {
    let mut session = a_session();
    session.archived = Some(crate::archive::Archived { at: 5 });

    assert_eq!(target(&showing(session)), None);
}

#[test]
fn the_card_reads_nothing_without_a_shown_session_or_a_repository() {
    let mut sessions = showing(a_session());
    sessions.select(None);
    assert_eq!(target(&sessions), None);

    let mut outside = a_session();
    outside.scope = crate::session::Scope::Repository(crate::app::test_support::repository("gone"));
    assert_eq!(target(&showing(outside)), None);
}

#[test]
fn a_turn_end_rechecks_the_card_only_of_the_shown_session_while_the_tab_is_open() {
    let shown = SessionId::new();
    let mut sessions = Sessions::default();
    sessions.select(Some(shown.clone()));
    let mut cards = EnvCards::default();
    assert!(!cards.rechecks_after_turn(&sessions, &shown));

    cards.set_open(true);
    assert!(cards.rechecks_after_turn(&sessions, &shown));
    assert!(!cards.rechecks_after_turn(&sessions, &SessionId::new()));
    assert!(!cards.rechecks_after_turn(&Sessions::default(), &shown));
}
