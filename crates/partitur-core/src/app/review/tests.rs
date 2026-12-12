#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{
    Family, family, folder, git_knows, next_git_id, only_request, request, reviewed, select,
};
use crate::review::ReviewMode;
use crate::testing::{GitCall, settle};

mod load {
    use super::*;
    use crate::git::{CommitInfo, Diff, FileDiff, FileStatus};
    use crate::review::{OpenReview, ReviewDecision, ReviewScope};
    use crate::testing::GitOp;
    use crate::view_model::ReviewContent;
    use crate::workflow::Decider;

    fn commit(sha: &str) -> CommitInfo {
        CommitInfo {
            sha: sha.into(),
            subject: format!("Commit {sha}"),
            body: String::new(),
            author: "Ada".into(),
            time: 1,
        }
    }

    fn file(path: &str, added: usize, removed: usize) -> FileDiff {
        FileDiff {
            path: path.into(),
            old_path: None,
            status: FileStatus::Modified,
            binary: false,
            hunks: Vec::new(),
            added,
            removed,
        }
    }

    fn diff(files: Vec<FileDiff>) -> Diff {
        Diff { files }
    }

    /// A selected session whose round `base..h1` waits for the user's decision.
    fn open(family: &mut Family) -> SessionId {
        let session = reviewed(family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        git_knows(family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "One");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
        session
    }

    fn settle_all(family: &mut Family) {
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    }

    fn content(family: &Family) -> ReviewContent {
        family.fixture.app.review_view().unwrap().content
    }

    #[test]
    fn show_review_loads_the_round() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_log(&dir, "base", "h1", vec![commit("h1")]);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("a.rs", 2, 1)]));

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        assert_eq!(content(&family), ReviewContent::Loading);
        settle_all(&mut family);

        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(
            view.content,
            ReviewContent::Loaded {
                commits: vec![commit("h1")].into(),
                diff: std::sync::Arc::new(diff(vec![file("a.rs", 2, 1)])),
                collapsed: vec![false],
            }
        );
        // A view lends the loaded commits and diff rather than copying them.
        let again = family.fixture.app.review_view().unwrap();
        let (
            ReviewContent::Loaded { commits, diff, .. },
            ReviewContent::Loaded {
                commits: commits_again,
                diff: diff_again,
                ..
            },
        ) = (&view.content, &again.content)
        else {
            panic!("not loaded");
        };
        assert!(std::sync::Arc::ptr_eq(commits, commits_again));
        assert!(std::sync::Arc::ptr_eq(diff, diff_again));
        assert_eq!(view.scope, ReviewScope::Round);
        assert_eq!(view.number, 1);
        assert!(view.open);
        assert_eq!(view.decision, None);
        assert_eq!(view.review.summary, "One");
        assert!(!view.offers_since_approval);
        let calls: Vec<_> = family
            .fixture
            .git
            .calls()
            .into_iter()
            .filter(|call| matches!(call, GitCall::Log { .. } | GitCall::Diff { .. }))
            .collect();
        assert_eq!(
            calls,
            [
                GitCall::Log {
                    folder: dir.clone(),
                    from: "base".into(),
                    to: "h1".into()
                },
                GitCall::Diff {
                    folder: dir,
                    from: Some("base".into()),
                    to: "h1".into()
                }
            ]
        );
    }

    #[test]
    fn since_approval_widens_the_range() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        // An earlier approval left the approval range wider than the round.
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                let state = reviewed.review_state.as_mut().unwrap();
                state.approved_start = "a0".into();
            })
            .unwrap();
        family
            .fixture
            .git
            .set_log(&dir, "a0", "h1", vec![commit("h0"), commit("h1")]);
        family.fixture.git.set_diff(
            &dir,
            Some("a0"),
            "h1",
            diff(vec![file("a.rs", 1, 0), file("b.rs", 3, 0)]),
        );

        assert!(
            family
                .fixture
                .app
                .review_view()
                .unwrap()
                .offers_since_approval
        );
        family
            .fixture
            .app
            .show_review(None, ReviewScope::SinceApproval)
            .unwrap();
        settle_all(&mut family);

        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(view.scope, ReviewScope::SinceApproval);
        let ReviewContent::Loaded { commits, diff, .. } = view.content else {
            panic!("not loaded");
        };
        assert_eq!(commits.len(), 2);
        assert_eq!(diff.files.len(), 2);
    }

    #[test]
    fn commit_scope_diffs_one_commit() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_log(&dir, "base", "h1", vec![commit("c1"), commit("h1")]);
        family
            .fixture
            .git
            .set_diff(&dir, Some("c1^"), "c1", diff(vec![file("a.rs", 1, 1)]));

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        settle_all(&mut family);

        assert_eq!(
            content(&family),
            ReviewContent::Loaded {
                commits: vec![commit("c1"), commit("h1")].into(),
                diff: std::sync::Arc::new(diff(vec![file("a.rs", 1, 1)])),
                collapsed: vec![false],
            }
        );
        let calls: Vec<_> = family
            .fixture
            .git
            .calls()
            .into_iter()
            .filter(|call| matches!(call, GitCall::Log { .. } | GitCall::Diff { .. }))
            .collect();
        assert_eq!(
            calls,
            [
                GitCall::Log {
                    folder: dir.clone(),
                    from: "base".into(),
                    to: "h1".into()
                },
                GitCall::Diff {
                    folder: dir,
                    from: Some("c1^".into()),
                    to: "c1".into()
                }
            ]
        );
    }

    #[test]
    fn a_root_commit_is_diffed_against_the_empty_tree() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .git
            .set_diff(&dir, None, "c1", diff(vec![file("a.rs", 4, 0)]));

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        settle_all(&mut family);

        assert_eq!(
            content(&family),
            ReviewContent::Loaded {
                commits: Vec::new().into(),
                diff: std::sync::Arc::new(diff(vec![file("a.rs", 4, 0)])),
                collapsed: vec![false],
            }
        );
    }

    #[test]
    fn settling_stops_an_app_that_keeps_asking() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        let root_retry = |family: &mut Family, rounds| {
            family.fixture.git.fail_next(GitOp::Diff, &dir);
            family
                .fixture
                .app
                .show_review(None, ReviewScope::Commit("c1".into()))
                .unwrap();
            crate::testing::settle_within(&mut family.fixture.app, &family.fixture.git, rounds)
        };

        // The root retry needs a second round, which one round does not give.
        let errors = root_retry(&mut family, 1);
        assert!(
            matches!(errors.as_slice(), [AppError::Git(crate::git::GitError::Unavailable(text))]
                if text == "git was still asked after 1 rounds"),
            "{errors:?}"
        );
        assert_eq!(content(&family), ReviewContent::Loading);

        assert!(root_retry(&mut family, 2).is_empty());
        assert!(matches!(content(&family), ReviewContent::Loaded { .. }));
    }

    #[test]
    fn a_root_commit_that_fails_again_shows_the_error() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family.fixture.git.fail_next(GitOp::Diff, &dir);

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        settle_all(&mut family);

        let ReviewContent::Failed(text) = content(&family) else {
            panic!("not failed");
        };
        assert!(text.contains("simulated failure"), "{text}");
    }

    #[test]
    fn a_root_commit_retry_for_a_vanished_review_shows_an_error() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        family.fixture.app.review_load.as_mut().unwrap().review = ReviewId::new();
        settle_all(&mut family);

        assert_eq!(
            family.fixture.app.review_load.as_ref().unwrap().content,
            ReviewContent::Failed("the review is gone".into())
        );
    }

    #[test]
    fn a_retry_that_the_port_refuses_shows_the_error() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        let events = family.fixture.git.answer();
        let before = next_git_id(&mut family.fixture.app);
        family.fixture.git.refuse_next_request();
        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        assert!(matches!(content(&family), ReviewContent::Failed(_)));

        // The refused retry drew its id: the next load carries the one after it.
        family.fixture.app.retry_review().unwrap();
        assert_eq!(
            only_request(&family.fixture.git.answer()),
            GitRequestId(before.0 + 2)
        );
    }

    #[test]
    fn a_load_the_port_refuses_is_reported_and_drew_its_id() {
        let mut family = family();
        open(&mut family);
        let before = next_git_id(&mut family.fixture.app);
        family.fixture.git.refuse_next_request();

        let refused = family.fixture.app.show_review(None, ReviewScope::Round);

        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        assert_eq!(family.fixture.git.waiting(), 0);
        assert!(family.fixture.app.review_load.is_none());

        // The refused load drew its id: the next one carries the one after it.
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        assert_eq!(
            only_request(&family.fixture.git.answer()),
            GitRequestId(before.0 + 2)
        );
    }

    #[test]
    fn stale_answers_are_dropped() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("round.rs", 1, 0)]));
        family
            .fixture
            .git
            .set_diff(&dir, Some("c1^"), "c1", diff(vec![file("commit.rs", 1, 0)]));

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        // The round's answer arrives first and is ignored, then the commit's.
        let events = family.fixture.git.answer();
        assert_eq!(events.len(), 2);
        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(view.scope, ReviewScope::Commit("c1".into()));
        let ReviewContent::Loaded { diff, .. } = view.content else {
            panic!("not loaded");
        };
        assert_eq!(diff.files[0].path, "commit.rs");
    }

    #[test]
    fn an_answer_of_a_replaced_retry_is_dropped() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("a.rs", 1, 0)]));
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let older = family.fixture.git.answer();
        family.fixture.app.retry_review().unwrap();

        for event in older {
            family.fixture.app.apply_git_event(event).unwrap();
        }
        assert_eq!(content(&family), ReviewContent::Loading);
        settle_all(&mut family);
        assert!(matches!(content(&family), ReviewContent::Loaded { .. }));
    }

    #[test]
    fn expanding_ignores_a_load_of_another_session() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.set_diff(
            &dir,
            Some("base"),
            "h1",
            diff(vec![file("big.rs", 5_001, 0)]),
        );
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);
        let other = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(&mut family.fixture.app, &family.fixture.store, other);

        family.fixture.app.expand_review_file(0);

        select(&mut family.fixture.app, &family.fixture.store, session);
        let ReviewContent::Loaded { collapsed, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, [true]);
    }

    #[test]
    fn a_log_answer_of_another_kind_is_a_failure() {
        let mut family = family();
        open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let load = family.fixture.app.review_load.as_ref().unwrap();
        let (session, request) = (load.session.clone(), load.request);

        family.fixture.app.review_load_read(
            &session,
            &ReviewScope::Round,
            request,
            vec![Ok(GitAnswer::Changes(1)), Ok(GitAnswer::Diff(diff(vec![])))],
        );

        assert_eq!(
            content(&family),
            ReviewContent::Failed("git gave an unexpected answer".into())
        );
    }

    #[test]
    fn since_approval_of_a_decided_review_shows_its_own_range() {
        let mut family = family();
        let session = open(&mut family);
        let first = family.fixture.app.review_view().unwrap().review;
        git_knows(&family, &session, "h2", "base", "base");
        request(&mut family.fixture, &session, "Two");
        settle_all(&mut family);
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                reviewed.review_state.as_mut().unwrap().approved_start = "a0".into();
            })
            .unwrap();
        let before = family.fixture.git.calls().len();

        family
            .fixture
            .app
            .show_review(Some(first.id), ReviewScope::SinceApproval)
            .unwrap();

        let dir = folder(&family.fixture, &session);
        assert_eq!(
            family.fixture.git.calls()[before],
            GitCall::Log {
                folder: dir,
                from: "base".into(),
                to: "h1".into()
            }
        );
    }

    #[test]
    fn a_failed_diff_of_the_round_is_not_asked_again() {
        let mut family = family();
        let session = open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let request = family.fixture.app.review_load.as_ref().unwrap().request;
        let calls = family.fixture.git.calls().len();

        family.fixture.app.review_load_read(
            &session,
            &ReviewScope::Round,
            request,
            vec![
                Ok(GitAnswer::Log(vec![])),
                Err(crate::git::GitError::Failed {
                    command: "diff".into(),
                    stderr: "bad revision".into(),
                }),
            ],
        );

        assert_eq!(
            content(&family),
            ReviewContent::Failed("git diff failed: bad revision".into())
        );
        assert_eq!(family.fixture.git.calls().len(), calls);
    }

    #[test]
    fn an_answer_for_another_session_is_dropped() {
        let mut family = family();
        let session = open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let request = family.fixture.app.review_load.as_ref().unwrap().request;

        family.fixture.app.review_load_read(
            &SessionId::new(),
            &ReviewScope::Round,
            request,
            vec![
                Ok(GitAnswer::Log(vec![])),
                Ok(GitAnswer::Diff(diff(vec![]))),
            ],
        );

        assert_eq!(content(&family), ReviewContent::Loading);
        assert!(family.fixture.app.review_load.as_ref().unwrap().session == session);
    }

    #[test]
    fn a_load_the_port_refuses_leaves_the_load_the_tab_had() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("round.rs", 1, 0)]));
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        // The load still waits for git when another one is refused.
        family.fixture.git.refuse_next_request();
        let refused = family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()));
        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(view.scope, ReviewScope::Round);
        assert_eq!(view.content, ReviewContent::Loading);

        settle_all(&mut family);
        let loaded = content(&family);
        let ReviewContent::Loaded { diff, .. } = &loaded else {
            panic!("not loaded");
        };
        assert_eq!(diff.files[0].path, "round.rs");

        // A loaded tab stays loaded when the next load is refused.
        family.fixture.git.refuse_next_request();
        let refused = family
            .fixture
            .app
            .show_review(None, ReviewScope::SinceApproval);
        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(view.scope, ReviewScope::Round);
        assert_eq!(view.content, loaded);
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_retry_the_port_refuses_keeps_the_failure_the_tab_showed() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);
        let failed = content(&family);
        assert!(matches!(failed, ReviewContent::Failed(_)));
        family.fixture.git.refuse_next_request();

        let refused = family.fixture.app.retry_review();

        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        assert_eq!(content(&family), failed);
        assert_eq!(family.fixture.git.waiting(), 0);
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_root_commit_retry_the_port_refuses_shows_the_refusal() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        let events = family.fixture.git.answer();
        family.fixture.git.refuse_next_request();
        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        let ReviewContent::Failed(text) = content(&family) else {
            panic!("not failed");
        };
        assert!(text.contains("refused"), "{text}");
        assert_eq!(family.fixture.git.waiting(), 0);
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_root_commit_retry_for_a_deleted_session_asks_git_nothing() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Diff, &dir);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Commit("c1".into()))
            .unwrap();
        let events = family.fixture.git.answer();

        family.fixture.app.delete(session, &[]).unwrap();
        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        assert_eq!(family.fixture.git.waiting(), 0);
        assert!(family.fixture.app.review_view().is_none());
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn an_answer_of_a_load_another_review_replaced_is_dropped() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("one.rs", 1, 0)]));
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h2", diff(vec![file("two.rs", 1, 0)]));
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let older = family.fixture.git.answer();
        // A newer review opens, and the tab loads that one in the same scope.
        git_knows(&family, &session, "h2", "base", "base");
        request(&mut family.fixture, &session, "Two");
        settle_all(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();

        for event in older {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        let view = family.fixture.app.review_view().unwrap();
        assert_eq!(view.review.summary, "Two");
        assert_eq!(view.content, ReviewContent::Loading);
        settle_all(&mut family);
        let ReviewContent::Loaded { diff, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(diff.files[0].path, "two.rs");
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn an_answer_of_a_load_another_session_replaced_is_dropped() {
        let mut family = family();
        let first = open(&mut family);
        let dir = folder(&family.fixture, &first);
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("first.rs", 1, 0)]));
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let older = family.fixture.git.answer();
        let second = open(&mut family);
        let dir = folder(&family.fixture, &second);
        family.fixture.git.set_diff(
            &dir,
            Some("base"),
            "h1",
            diff(vec![file("second.rs", 1, 0)]),
        );
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();

        for event in older {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        assert_eq!(content(&family), ReviewContent::Loading);
        settle_all(&mut family);
        let ReviewContent::Loaded { diff, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(diff.files[0].path, "second.rs");
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_load_answer_that_arrives_twice_changes_nothing() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.set_diff(
            &dir,
            Some("base"),
            "h1",
            diff(vec![file("big.rs", 5_001, 0)]),
        );
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let events = family.fixture.git.answer();
        for event in events.clone() {
            family.fixture.app.apply_git_event(event).unwrap();
        }
        family.fixture.app.expand_review_file(0);
        let expanded = content(&family);
        let ReviewContent::Loaded { collapsed, .. } = &expanded else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, &[false]);

        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        assert_eq!(content(&family), expanded);
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_failed_load_shows_its_error() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::Log, &dir);

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);

        let ReviewContent::Failed(text) = content(&family) else {
            panic!("not failed");
        };
        assert!(text.contains("simulated failure"), "{text}");

        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(vec![file("a.rs", 1, 0)]));
        family.fixture.app.retry_review().unwrap();
        assert_eq!(content(&family), ReviewContent::Loading);
        settle_all(&mut family);
        assert!(matches!(content(&family), ReviewContent::Loaded { .. }));
    }

    #[test]
    fn an_unexpected_answer_is_a_failure() {
        let mut family = family();
        open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let request = family.fixture.app.review_load.as_ref().unwrap().request;
        let session = family
            .fixture
            .app
            .review_load
            .as_ref()
            .unwrap()
            .session
            .clone();

        family.fixture.app.review_load_read(
            &session,
            &ReviewScope::Round,
            request,
            vec![Ok(GitAnswer::Log(vec![])), Ok(GitAnswer::Changes(1))],
        );

        assert_eq!(
            content(&family),
            ReviewContent::Failed("git gave an unexpected answer".into())
        );
    }

    #[test]
    fn retry_and_show_need_something_to_show() {
        let mut bare = crate::app::test_support::fixture();
        assert!(matches!(
            bare.app.show_review(None, ReviewScope::Round),
            Err(AppError::NoCurrentSession)
        ));
        assert!(matches!(
            bare.app.retry_review(),
            Err(AppError::NoCurrentSession)
        ));
        assert_eq!(bare.app.review_view(), None);
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        assert_eq!(family.fixture.app.review_view(), None);
        assert!(matches!(
            family.fixture.app.show_review(None, ReviewScope::Round),
            Err(AppError::NoReview(_))
        ));
        assert!(matches!(
            family.fixture.app.retry_review(),
            Err(AppError::NoReview(_))
        ));
        family.fixture.app.expand_review_file(0);
    }

    #[test]
    fn a_review_the_session_does_not_have_is_refused() {
        let mut family = family();
        open(&mut family);
        let missing = family
            .fixture
            .app
            .show_review(Some(ReviewId::new()), ReviewScope::Round);
        assert!(matches!(missing, Err(AppError::NoReview(_))), "{missing:?}");
    }

    #[test]
    fn large_files_start_collapsed() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        family.fixture.git.set_diff(
            &dir,
            Some("base"),
            "h1",
            diff(vec![
                file("big.rs", 5_001, 0),
                file("edge.rs", 3_000, 2_000),
                file("split.rs", 3_000, 2_001),
            ]),
        );

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);

        let ReviewContent::Loaded { collapsed, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, [true, false, true]);

        family.fixture.app.expand_review_file(0);
        family.fixture.app.expand_review_file(9);
        let ReviewContent::Loaded { collapsed, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, [false, false, true]);
    }

    #[test]
    fn a_huge_diff_collapses_every_file() {
        let mut family = family();
        let session = open(&mut family);
        let dir = folder(&family.fixture, &session);
        let files = vec![file("a.rs", 4_001, 0); 5];
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(files));

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);

        let ReviewContent::Loaded { collapsed, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, [false; 5].map(|_| true));

        // Exactly 20 000 changed lines is not over the limit.
        let mut at_limit = vec![file("a.rs", 4_000, 0); 4];
        at_limit.push(file("b.rs", 2_000, 2_000));
        assert_eq!(
            at_limit
                .iter()
                .map(|file| file.added + file.removed)
                .sum::<usize>(),
            20_000
        );
        family
            .fixture
            .git
            .set_diff(&dir, Some("base"), "h1", diff(at_limit));
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        settle_all(&mut family);
        let ReviewContent::Loaded { collapsed, .. } = content(&family) else {
            panic!("not loaded");
        };
        assert_eq!(collapsed, [false; 5]);
    }

    #[test]
    fn past_reviews_are_listed_with_their_decisions() {
        let mut family = family();
        let session = open(&mut family);
        let first = family.fixture.app.review_view().unwrap().review;
        git_knows(&family, &session, "h2", "base", "base");
        request(&mut family.fixture, &session, "Two");
        settle_all(&mut family);
        // The transcript of the selected session is live: a second review closed the first.
        let second = family.fixture.app.review_view().unwrap();

        assert_eq!(second.number, 2);
        assert_eq!(second.review.summary, "Two");
        assert_eq!(second.decision, None);
        assert_eq!(second.past.len(), 2);
        assert_eq!(second.past[0].id, second.review.id);
        assert_eq!(second.past[0].number, 2);
        assert_eq!(second.past[0].decision, None);
        assert_eq!(second.past[1].id, first.id);
        assert_eq!(second.past[1].number, 1);
        assert_eq!(
            (second.past[1].from.as_str(), second.past[1].to.as_str()),
            ("base", "h1")
        );
        assert_eq!(
            second.past[1].decision,
            Some((ReviewDecision::Superseded, Decider::User))
        );

        family
            .fixture
            .app
            .show_review(Some(first.id.clone()), ReviewScope::Round)
            .unwrap();
        let old = family.fixture.app.review_view().unwrap();
        assert_eq!(old.review.id, first.id);
        assert_eq!(old.number, 1);
        assert!(!old.open);
        assert_eq!(
            old.decision,
            Some((ReviewDecision::Superseded, Decider::User))
        );
        assert!(!old.offers_since_approval);
    }

    #[test]
    fn a_review_that_opens_while_nothing_is_shown_needs_a_load() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        assert!(!family.fixture.app.review_needs_load());

        git_knows(&family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "One");
        settle_all(&mut family);
        assert_eq!(content(&family), ReviewContent::Loading);
        assert!(family.fixture.app.review_needs_load());

        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        assert!(!family.fixture.app.review_needs_load());
        // A load of a review the session does not have is no load of the one shown.
        family.fixture.app.review_load.as_mut().unwrap().review = ReviewId::new();
        assert!(family.fixture.app.review_needs_load());
    }

    #[test]
    fn a_load_of_another_session_is_no_load_of_the_shown_one() {
        let mut family = family();
        let session = open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        assert!(!family.fixture.app.review_needs_load());

        family.fixture.app.review_load.as_mut().unwrap().session = SessionId::new();

        assert!(family.fixture.app.review_needs_load());
        assert!(family.fixture.app.session(&session).is_ok());
        let mut bare = crate::app::test_support::fixture();
        assert!(!bare.app.review_needs_load());
        bare.app.expand_review_file(0);
    }

    #[test]
    fn a_review_found_once_the_history_loads_needs_a_load() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "One");
        settle_all(&mut family);
        family
            .fixture
            .app
            .close_review(&session, ReviewDecision::Changes, Decider::User)
            .unwrap();
        family.fixture.app.live_entry(&session).transcript =
            crate::app::live::TranscriptState::Unloaded;
        family.fixture.app.select_session(session.clone()).unwrap();
        // While the history loads no review is known: nothing shows and nothing loads.
        assert!(matches!(
            family.fixture.app.show_review(None, ReviewScope::Round),
            Err(AppError::NoReview(_))
        ));
        assert_eq!(family.fixture.app.review_view(), None);
        assert!(!family.fixture.app.review_needs_load());

        let errors = crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);
        assert!(errors.is_empty(), "{errors:?}");

        assert_eq!(content(&family), ReviewContent::Loading);
        assert!(family.fixture.app.review_needs_load());
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        assert!(!family.fixture.app.review_needs_load());
    }

    #[test]
    fn an_open_review_missing_from_the_history_is_still_shown() {
        let mut family = family();
        let session = open(&mut family);
        let missing = OpenReview {
            id: ReviewId::new(),
            from: "h1".into(),
            to: "h2".into(),
            summary: "Not recorded".into(),
            requested_at: 2,
            rewritten: false,
        };
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                let state = reviewed.review_state.as_mut().unwrap();
                state.close(ReviewDecision::Changes);
                state.open(missing.clone());
            })
            .unwrap();

        let view = family.fixture.app.review_view().unwrap();

        assert_eq!(view.review, missing);
        assert!(view.open);
        assert_eq!(view.number, 2);
        assert_eq!(view.past.len(), 1);
    }

    #[test]
    fn the_latest_review_shows_when_none_is_open() {
        let mut family = family();
        let session = open(&mut family);
        family
            .fixture
            .app
            .close_review(&session, ReviewDecision::Changes, Decider::User)
            .unwrap();

        let view = family.fixture.app.review_view().unwrap();

        assert_eq!(view.number, 1);
        assert!(!view.open);
        assert_eq!(
            view.decision,
            Some((ReviewDecision::Changes, Decider::User))
        );
        assert_eq!(view.content, ReviewContent::Loading);
    }

    #[test]
    fn an_unloaded_history_shows_the_open_review_without_a_past() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        let review = OpenReview {
            id: ReviewId::new(),
            from: "base".into(),
            to: "h2".into(),
            summary: "Two".into(),
            requested_at: 1,
            rewritten: false,
        };
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                let state = reviewed.review_state.as_mut().unwrap();
                state.open(review.clone());
                state.open(review);
            })
            .unwrap();
        // Selecting queues the history's load, which has not been answered.
        family.fixture.app.live_entry(&session).transcript =
            crate::app::live::TranscriptState::Unloaded;
        family.fixture.app.select_session(session).unwrap();

        let view = family.fixture.app.review_view().unwrap();

        assert_eq!(view.review.summary, "Two");
        assert_eq!(view.number, 2);
        assert!(view.open);
        assert_eq!(view.past, []);
        assert!(matches!(
            family
                .fixture
                .app
                .show_review(Some(ReviewId::new()), ReviewScope::Round),
            Err(AppError::NoReview(_))
        ));
    }
}
