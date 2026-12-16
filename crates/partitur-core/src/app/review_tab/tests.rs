#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::app::ids::{GitOwner, Ids};
use crate::app::test_support::stored_session;
use crate::git::{CommitInfo, Diff, FileDiff, FileStatus, GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ProjectId, ReviewId, SessionId};
use crate::project::Project;
use crate::review::{OpenReview, ReviewMode, ReviewScope, ReviewState};
use crate::session::{Fold, Session};
use crate::view_model::ReviewContent;

/// The folder the sessions of the tests work in.
const FOLDER: &str = "/work/shop/api";

/// A reviewed session that works in [`FOLDER`] with `open` open and its last approval at
/// `approved`.
fn session(open: Option<&OpenReview>, approved: &str) -> Session {
    let project = Project {
        id: ProjectId::new(),
        root: PathBuf::from("/work/shop"),
        name: "shop".into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    };
    Session {
        cwd: PathBuf::from(FOLDER),
        review: ReviewMode::EachUnit,
        review_state: Some(ReviewState {
            open: open.cloned(),
            rounds: 1,
            approved_start: approved.to_owned(),
            ..ReviewState::started("base".into())
        }),
        ..stored_session(&project, "reviewed", 1)
    }
}

/// A review of the range `from` to `to`.
fn review(from: &str, to: &str) -> OpenReview {
    OpenReview {
        id: ReviewId::new(),
        from: from.into(),
        to: to.into(),
        summary: format!("up to {to}"),
        requested_at: 10,
        rewritten: false,
    }
}

/// The query for the commits of `from` to `to` in [`FOLDER`].
fn log(from: &str, to: &str) -> GitQuery {
    GitQuery::Log {
        folder: PathBuf::from(FOLDER),
        from: from.into(),
        to: to.into(),
    }
}

/// The query for the diff of `from` to `to` in [`FOLDER`].
fn diff_query(from: Option<&str>, to: &str) -> GitQuery {
    GitQuery::Diff {
        folder: PathBuf::from(FOLDER),
        from: from.map(str::to_owned),
        to: to.into(),
    }
}

/// A commit with the hash `sha`.
fn commit(sha: &str) -> CommitInfo {
    CommitInfo {
        sha: sha.into(),
        subject: format!("Commit {sha}"),
        body: String::new(),
        author: "Ada".into(),
        time: 1,
    }
}

/// A diff of files with the given counts of added lines.
fn diff(lines: &[usize]) -> Diff {
    Diff {
        files: lines
            .iter()
            .map(|added| FileDiff {
                path: format!("file{added}.rs"),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: Vec::new(),
                added: *added,
                removed: 0,
            })
            .collect(),
    }
}

/// The answer git gives when a diff fails.
fn failed_diff() -> Result<GitAnswer, GitError> {
    Err(GitError::Failed {
        command: "diff".into(),
        stderr: "bad revision".into(),
    })
}

/// Shows `review` of `session` in `scope` and lets git accept the request; returns it.
fn shown(
    tab: &mut ReviewTab,
    ids: &mut Ids,
    session: &Session,
    review: &OpenReview,
    scope: ReviewScope,
) -> GitAsk {
    let ask = tab.show(session, review, scope, ids);
    tab.accepted(&ask);
    ask
}

/// What the tab shows.
fn content(tab: &ReviewTab) -> ReviewContent {
    tab.shown().unwrap().content.clone()
}

#[test]
fn the_round_asks_for_the_log_and_the_diff_of_the_reviews_range() {
    let round = review("base", "h1");
    let session = session(Some(&round), "a0");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());

    let ask = tab.show(&session, &round, ReviewScope::Round, &mut ids);

    assert_eq!(ask.request, GitRequestId(1));
    assert_eq!(
        ask.queries,
        [log("base", "h1"), diff_query(Some("base"), "h1")]
    );
    assert_eq!(ids.git_owner(ask.request), Some(GitOwner::ReviewLoad));
}

#[test]
fn since_approval_widens_only_the_open_review() {
    let open = review("base", "h2");
    let older = review("c0", "h1");
    let session = session(Some(&open), "a0");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());

    let widened = tab.show(&session, &open, ReviewScope::SinceApproval, &mut ids);
    let own = tab.show(&session, &older, ReviewScope::SinceApproval, &mut ids);

    assert_eq!(
        widened.queries,
        [log("a0", "h2"), diff_query(Some("a0"), "h2")]
    );
    assert_eq!(own.queries, [log("c0", "h1"), diff_query(Some("c0"), "h1")]);
}

#[test]
fn one_commit_asks_for_the_log_of_the_range_and_the_diff_against_its_parent() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());

    let ask = tab.show(&session, &round, ReviewScope::Commit("c1".into()), &mut ids);

    assert_eq!(
        ask.queries,
        [log("base", "h1"), diff_query(Some("c1^"), "c1")]
    );
}

#[test]
fn an_asked_load_is_not_shown_until_git_accepted_it() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());

    let ask = tab.show(&session, &round, ReviewScope::Round, &mut ids);
    assert!(tab.shown().is_none());

    tab.accepted(&ask);

    let shown = tab.shown().unwrap();
    assert_eq!(shown.session, &session.id);
    assert_eq!(shown.review, &round.id);
    assert_eq!(shown.scope, &ReviewScope::Round);
    assert_eq!(shown.content, &ReviewContent::Loading);
}

#[test]
fn a_refused_load_leaves_the_shown_one() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let first = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);

    let refused = tab.show(&session, &round, ReviewScope::Commit("c1".into()), &mut ids);
    tab.refused(&refused, "git refused");

    let shown_now = tab.shown().unwrap();
    assert_eq!(shown_now.scope, &ReviewScope::Round);
    assert_eq!(shown_now.content, &ReviewContent::Loading);

    // A loaded tab stays loaded when the next load is refused.
    tab.answered(
        first.request,
        vec![Ok(GitAnswer::Log(vec![])), Ok(GitAnswer::Diff(diff(&[1])))],
        None,
        &mut ids,
    );
    let loaded = content(&tab);
    assert!(matches!(loaded, ReviewContent::Loaded { .. }));
    let refused = tab.show(&session, &round, ReviewScope::SinceApproval, &mut ids);
    tab.refused(&refused, "git refused");
    assert_eq!(tab.shown().unwrap().scope, &ReviewScope::Round);
    assert_eq!(content(&tab), loaded);

    // The refused ask is forgotten: accepting it now shows nothing new.
    tab.accepted(&refused);
    assert_eq!(tab.shown().unwrap().scope, &ReviewScope::Round);
}

#[test]
fn an_answer_fills_the_tab_with_commits_diff_and_folds() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);

    let again = tab.answered(
        ask.request,
        vec![
            Ok(GitAnswer::Log(vec![commit("h1")])),
            Ok(GitAnswer::Diff(diff(&[5_001, 1]))),
        ],
        Some((&session, &round)),
        &mut ids,
    );

    assert_eq!(again, None);
    assert_eq!(
        content(&tab),
        ReviewContent::Loaded {
            commits: vec![commit("h1")].into(),
            diff: Arc::new(diff(&[5_001, 1])),
            collapsed: vec![true, false],
        }
    );
}

#[test]
fn a_failed_answer_shows_the_failure() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    let down = GitError::Unavailable("down".into());

    tab.answered(
        ask.request,
        vec![Err(down.clone()), Ok(GitAnswer::Diff(diff(&[1])))],
        None,
        &mut ids,
    );
    assert_eq!(content(&tab), ReviewContent::Failed(down.to_string()));

    // A failed diff of the round is not asked again.
    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    let again = tab.answered(
        ask.request,
        vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
        Some((&session, &round)),
        &mut ids,
    );
    assert_eq!(again, None);
    assert_eq!(
        content(&tab),
        ReviewContent::Failed("git diff failed: bad revision".into())
    );

    // An answer that is missing is a failure too.
    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    tab.answered(ask.request, Vec::new(), None, &mut ids);
    assert_eq!(
        content(&tab),
        ReviewContent::Failed(GitError::Unavailable("git gave no answer".into()).to_string())
    );
}

#[test]
fn an_unexpected_answer_shows_so() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let unexpected = ReviewContent::Failed("git gave an unexpected answer".into());

    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    tab.answered(
        ask.request,
        vec![Ok(GitAnswer::Changes(1)), Ok(GitAnswer::Diff(diff(&[])))],
        None,
        &mut ids,
    );
    assert_eq!(content(&tab), unexpected);

    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    tab.answered(
        ask.request,
        vec![Ok(GitAnswer::Log(vec![])), Ok(GitAnswer::Changes(1))],
        None,
        &mut ids,
    );
    assert_eq!(content(&tab), unexpected);
}

#[test]
fn an_answer_of_a_replaced_load_changes_nothing() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let older = shown(
        &mut tab,
        &mut ids,
        &session,
        &round,
        ReviewScope::Commit("c1".into()),
    );
    let newer = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);

    // Not even a failed commit diff of the replaced load is asked again.
    let again = tab.answered(
        older.request,
        vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
        Some((&session, &round)),
        &mut ids,
    );
    assert_eq!(again, None);
    assert_eq!(tab.shown().unwrap().scope, &ReviewScope::Round);
    assert_eq!(content(&tab), ReviewContent::Loading);
    assert_eq!(ids.git(GitOwner::Hold), GitRequestId(3));

    // An answer that arrives twice changes nothing the second time.
    let answers = || {
        vec![
            Ok(GitAnswer::Log(vec![])),
            Ok(GitAnswer::Diff(diff(&[5_001]))),
        ]
    };
    tab.answered(newer.request, answers(), None, &mut ids);
    tab.expand(Some(&session.id), 0);
    let expanded = content(&tab);
    let ReviewContent::Loaded { collapsed, .. } = &expanded else {
        panic!("not loaded");
    };
    assert_eq!(collapsed, &[false]);
    tab.answered(newer.request, answers(), None, &mut ids);
    assert_eq!(content(&tab), expanded);
}

#[test]
fn a_failed_commit_diff_is_asked_once_more_as_a_root_commit() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let ask = shown(
        &mut tab,
        &mut ids,
        &session,
        &round,
        ReviewScope::Commit("c1".into()),
    );

    let root = tab
        .answered(
            ask.request,
            vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
            Some((&session, &round)),
            &mut ids,
        )
        .unwrap();

    assert_eq!(root.request, GitRequestId(2));
    assert_eq!(root.queries, [log("base", "h1"), diff_query(None, "c1")]);
    assert_eq!(ids.git_owner(root.request), Some(GitOwner::ReviewLoad));
    assert_eq!(content(&tab), ReviewContent::Loading);

    // The root commit's own failure is shown: it is not asked a third time.
    tab.accepted(&root);
    let again = tab.answered(
        root.request,
        vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
        Some((&session, &round)),
        &mut ids,
    );
    assert_eq!(again, None);
    assert_eq!(
        content(&tab),
        ReviewContent::Failed("git diff failed: bad revision".into())
    );
}

#[test]
fn a_root_retry_without_the_review_shows_that_it_is_gone() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let ask = shown(
        &mut tab,
        &mut ids,
        &session,
        &round,
        ReviewScope::Commit("c1".into()),
    );

    let again = tab.answered(
        ask.request,
        vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
        None,
        &mut ids,
    );

    assert_eq!(again, None);
    assert_eq!(
        content(&tab),
        ReviewContent::Failed("the review is gone".into())
    );
    // Nothing was asked, so no id was drawn.
    assert_eq!(ids.git(GitOwner::Hold), GitRequestId(2));
}

#[test]
fn a_refused_root_retry_shows_the_error() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    let ask = shown(
        &mut tab,
        &mut ids,
        &session,
        &round,
        ReviewScope::Commit("c1".into()),
    );
    let root = tab
        .answered(
            ask.request,
            vec![Ok(GitAnswer::Log(vec![])), failed_diff()],
            Some((&session, &round)),
            &mut ids,
        )
        .unwrap();

    tab.refused(&root, "git refused the request");

    let shown_now = tab.shown().unwrap();
    assert_eq!(shown_now.scope, &ReviewScope::Commit("c1".into()));
    assert_eq!(
        shown_now.content,
        &ReviewContent::Failed("git refused the request".into())
    );
}

#[test]
fn a_file_is_unfolded_only_for_the_session_shown() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    // Nothing shown: nothing to unfold.
    tab.expand(Some(&session.id), 0);
    let ask = shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);
    tab.answered(
        ask.request,
        vec![
            Ok(GitAnswer::Log(vec![])),
            Ok(GitAnswer::Diff(diff(&[5_001, 5_002]))),
        ],
        None,
        &mut ids,
    );
    let folded = |tab: &ReviewTab| {
        let ReviewContent::Loaded { collapsed, .. } = content(tab) else {
            panic!("not loaded");
        };
        collapsed
    };

    tab.expand(Some(&SessionId::new()), 0);
    tab.expand(None, 0);
    assert_eq!(folded(&tab), [true, true]);

    tab.expand(Some(&session.id), 1);
    tab.expand(Some(&session.id), 9);
    assert_eq!(folded(&tab), [true, false]);
}

#[test]
fn the_load_shown_is_found_for_its_own_session_only() {
    let round = review("base", "h1");
    let session = session(Some(&round), "base");
    let (mut tab, mut ids) = (ReviewTab::default(), Ids::new());
    assert!(tab.shown_for(&session.id).is_none());

    shown(&mut tab, &mut ids, &session, &round, ReviewScope::Round);

    let found = tab.shown_for(&session.id).unwrap();
    assert_eq!(found.review, &round.id);
    assert_eq!(found.scope, &ReviewScope::Round);
    assert!(tab.shown_for(&SessionId::new()).is_none());
}
