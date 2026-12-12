#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{
    Family, answer_files, call_propose, choice, family, next_git_id, only_request, proposal_id,
    proposed, reviewed, select,
};
use crate::git::GitAnswer;
use crate::ids::GitRequestId;
use crate::record::TranscriptRecord;
use crate::review::{ReviewMode, ReviewState};
use crate::store::Store as _;
use crate::testing::{GitCall, settle};

fn api_folder(family: &Family) -> std::path::PathBuf {
    partitur_process::canonical(family.dir.path().join("api")).unwrap()
}

/// Approves a child in `api` that reviews as `mode`, and lets git answer.
fn approve_child(family: &mut Family, mode: ReviewMode) -> SessionId {
    let parent = family.parent.clone();
    call_propose(
        &mut family.fixture,
        &parent,
        vec![proposed("api", "Add the endpoint", "Endpoint")],
    )
    .unwrap();
    let proposal = proposal_id(&family.fixture.app, &parent);
    let mut child = choice("api", "Add the endpoint", "Endpoint", false);
    child.review = mode;
    let crate::app::Approval::Started(started) = family
        .fixture
        .app
        .approve_proposal(parent, proposal, vec![child])
        .unwrap()
    else {
        panic!("the split waits for git");
    };
    answer_files(&mut family.fixture);
    started[0].clone()
}

fn heads(family: &Family) -> Vec<GitCall> {
    family
        .fixture
        .git
        .calls()
        .into_iter()
        .filter(|call| matches!(call, GitCall::Head(_)))
        .collect()
}

#[test]
fn split_children_inherit_the_orchestrators_review_mode() {
    let mut family = family();
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.review = ReviewMode::AtEnd;
        })
        .unwrap();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        parent.clone(),
    );
    assert_eq!(
        family.fixture.app.session_view().unwrap().review,
        ReviewMode::AtEnd
    );
    family.fixture.git.set_head(&api_folder(&family), "x");

    let child = approve_child(&mut family, ReviewMode::AtEnd);

    let child = family.fixture.app.session(&child).unwrap();
    assert_eq!(child.review, ReviewMode::AtEnd);
    assert_eq!(
        family.fixture.app.session(&parent).unwrap().review,
        ReviewMode::AtEnd
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
}

#[test]
fn start_commit_is_recorded_once_the_child_launches() {
    let mut family = family();
    family.fixture.git.set_head(&api_folder(&family), "abc123");

    let child = approve_child(&mut family, ReviewMode::EachUnit);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

    let child = family.fixture.app.session(&child).unwrap();
    assert_eq!(child.review_state.as_ref().unwrap().round_start, "abc123");
    let records = family
        .fixture
        .store
        .load_records(child.project.clone(), child.id.clone())
        .unwrap();
    assert!(records.contains(&TranscriptRecord::StartCommit {
        sha: "abc123".into()
    }));
    assert_eq!(heads(&family), [GitCall::Head(child.cwd.clone())]);
}

#[test]
fn failed_start_commit_leaves_no_state() {
    let mut family = family();
    // The memory git knows no head for the folder, so the reading fails.

    let child = approve_child(&mut family, ReviewMode::AtEnd);
    let errors = settle(&mut family.fixture.app, &family.fixture.git);

    assert!(
        matches!(errors.as_slice(), [AppError::Git(_)]),
        "{errors:?}"
    );
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
}

#[test]
fn a_session_without_review_reads_no_start_commit() {
    let mut family = family();

    let child = approve_child(&mut family, ReviewMode::None);

    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    assert_eq!(heads(&family), []);
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
}

#[test]
fn orchestrator_records_no_start_commit() {
    let mut family = family();
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.review = ReviewMode::EachUnit;
        })
        .unwrap();

    family.fixture.app.queue_start_commit(&parent).unwrap();

    assert_eq!(heads(&family), []);
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
    assert_eq!(
        family.fixture.app.session(&parent).unwrap().review_state,
        None
    );
}

#[test]
fn a_git_port_that_cannot_queue_the_reading_is_reported() {
    let mut family = family();
    let child = family.child.clone();
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review = ReviewMode::AtEnd;
        })
        .unwrap();
    let before = next_git_id(&mut family.fixture.app);
    family.fixture.git.refuse_next_request();

    let refused = family.fixture.app.queue_start_commit(&child);

    assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");

    // The refused reading drew its id: the next one carries the one after it.
    family.fixture.app.queue_start_commit(&child).unwrap();
    assert_eq!(
        only_request(&family.fixture.git.answer()),
        GitRequestId(before.0 + 2)
    );
}

#[test]
fn an_unknown_session_reads_no_start_commit() {
    let mut family = family();
    let missing = family.fixture.app.queue_start_commit(&SessionId::new());
    assert!(matches!(missing, Err(AppError::UnknownSession(_))));
}

/// Queues the reading of the start commit of `session`, whose review is on, and has git answer
/// it with `answers` instead of what it would say; returns what the app made of them.
fn start_answered_with(
    family: &mut Family,
    session: &SessionId,
    answers: Vec<Result<GitAnswer, crate::git::GitError>>,
) -> Result<(), AppError> {
    family.fixture.app.queue_start_commit(session).unwrap();
    let request = only_request(&family.fixture.git.answer());
    family
        .fixture
        .app
        .apply_git_event(crate::GitEvent::Answered { request, answers })
}

/// Turns the review of `session` on.
fn review_on(family: &mut Family, session: &SessionId) {
    family
        .fixture
        .app
        .change_session(session.clone(), |reviewed| {
            reviewed.review = ReviewMode::EachUnit;
        })
        .unwrap();
}

#[test]
fn an_answer_that_is_no_commit_or_for_a_deleted_session_changes_nothing() {
    let mut family = family();
    let child = family.child.clone();
    review_on(&mut family, &child);
    let gone = reviewed(&mut family, ReviewMode::EachUnit, None);

    start_answered_with(&mut family, &child, vec![Ok(GitAnswer::Changes(3))]).unwrap();
    family.fixture.app.queue_start_commit(&gone).unwrap();
    let request = only_request(&family.fixture.git.answer());
    family.fixture.app.delete(gone.clone(), &[]).unwrap();
    family
        .fixture
        .app
        .apply_git_event(crate::GitEvent::Answered {
            request,
            answers: vec![Ok(GitAnswer::Commit("abc".into()))],
        })
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(!family.fixture.store.has_records(&child));
    assert!(family.fixture.app.session(&gone).is_err());
    assert!(!family.fixture.store.has_records(&gone));
}

#[test]
fn a_start_commit_read_after_a_review_opened_keeps_the_state() {
    let mut family = family();
    let child = family.child.clone();
    review_on(&mut family, &child);
    let mut started = ReviewState::started("early".into());
    started.open(crate::review::OpenReview {
        id: crate::ids::ReviewId::new(),
        from: "early".into(),
        to: "h1".into(),
        summary: "One".into(),
        requested_at: 1,
        rewritten: false,
    });
    family
        .fixture
        .app
        .change_session(child.clone(), |reviewed| {
            reviewed.review_state = Some(started.clone());
        })
        .unwrap();

    start_answered_with(
        &mut family,
        &child,
        vec![Ok(GitAnswer::Commit("late".into()))],
    )
    .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        Some(started)
    );
}

#[test]
fn a_start_commit_answer_for_a_session_deleted_meanwhile_changes_nothing() {
    let mut family = family();
    family.fixture.git.set_head(&api_folder(&family), "abc");
    let parent = family.parent.clone();
    let child = approve_child(&mut family, ReviewMode::EachUnit);
    // The reading of the start commit waits for git, so its answer comes after the delete.
    assert_eq!(family.fixture.git.waiting(), 1);
    assert!(!family.fixture.app.ids.owns_no_git());

    // A child goes with its orchestrator.
    family.fixture.app.delete(parent, &[]).unwrap();
    let errors = settle(&mut family.fixture.app, &family.fixture.git);

    assert!(errors.is_empty(), "{errors:?}");
    assert!(family.fixture.app.session(&child).is_err());
    assert!(!family.fixture.store.has_records(&child));
    assert!(family.fixture.app.ids.owns_no_git());
}

#[test]
fn an_answer_that_names_no_answer_is_an_error() {
    let mut family = family();
    let child = family.child.clone();
    review_on(&mut family, &child);

    let failed = start_answered_with(
        &mut family,
        &child,
        vec![Err(crate::git::GitError::Unavailable("gone".into()))],
    );

    assert!(matches!(failed, Err(AppError::Git(_))), "{failed:?}");
    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
}

#[test]
fn a_refused_reading_does_not_stop_the_split() {
    let mut family = family();
    let parent = family.parent.clone();
    family.fixture.git.set_head(&api_folder(&family), "abc");
    family.fixture.git.set_head(
        &partitur_process::canonical(family.dir.path().join("web")).unwrap(),
        "def",
    );
    call_propose(
        &mut family.fixture,
        &parent,
        vec![
            proposed("api", "Add the endpoint", "Endpoint"),
            proposed("web", "Add the page", "Page"),
        ],
    )
    .unwrap();
    let proposal = proposal_id(&family.fixture.app, &parent);
    let mut api = choice("api", "Add the endpoint", "Endpoint", false);
    let mut web = choice("web", "Add the page", "Page", false);
    api.review = ReviewMode::EachUnit;
    web.review = ReviewMode::EachUnit;
    family.fixture.git.refuse_next_request();

    let crate::app::Approval::Started(started) = family
        .fixture
        .app
        .approve_proposal(parent, proposal, vec![api, web])
        .unwrap()
    else {
        panic!("the split waits for git");
    };
    answer_files(&mut family.fixture);
    assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

    assert_eq!(started.len(), 2);
    let app = &family.fixture.app;
    // The first child's reading was refused: it says so and has no review state.
    assert_eq!(app.session(&started[0]).unwrap().review_state, None);
    let notice = TranscriptRecord::Notice(
        "could not read the start commit: git is unavailable: memory git refused the request"
            .into(),
    );
    let records = family
        .fixture
        .store
        .load_records(family.project.clone(), started[0].clone())
        .unwrap();
    assert!(records.contains(&notice), "{records:?}");
    // The second child started all the same, with its start commit.
    let second = app.session(&started[1]).unwrap();
    assert_eq!(second.review_state.as_ref().unwrap().round_start, "def");
    assert!(!app.session(&started[0]).unwrap().first_prompt.is_empty());
}

mod request {
    use std::sync::Arc;

    use super::*;
    use crate::app::test_support::{folder, git_knows, prompts, request, reviewed};
    use crate::git::GitEvent;
    use crate::review::{OpenReview, ReviewDecision};
    use crate::testing::{GitOp, RecordingReply};
    use crate::tool_call::{PartiturTool, ToolReply};
    use crate::workflow::Decider;

    pub(super) fn state(family: &Family, session: &SessionId) -> ReviewState {
        family
            .fixture
            .app
            .session(session)
            .unwrap()
            .review_state
            .clone()
            .unwrap()
    }

    pub(super) fn records(family: &Family, session: &SessionId) -> Vec<TranscriptRecord> {
        family
            .fixture
            .store
            .load_records(family.project.clone(), session.clone())
            .unwrap()
    }

    fn refused(text: &str) -> Vec<Result<String, String>> {
        vec![Err(text.to_owned())]
    }

    #[test]
    fn request_review_is_refused_when_reviews_are_off() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::None, None);

        let reply = request(&mut family.fixture, &session, "Done");

        assert_eq!(reply.answers(), refused("reviews are off for this session"));
        assert_eq!(family.fixture.git.calls(), []);
    }

    #[test]
    fn an_orchestrator_is_refused_whatever_its_mode() {
        let mut family = family();
        let parent = family.parent.clone();
        family
            .fixture
            .app
            .change_session(parent.clone(), |orchestrator| {
                orchestrator.review = ReviewMode::EachUnit;
            })
            .unwrap();

        let reply = request(&mut family.fixture, &parent, "Done");

        assert_eq!(reply.answers(), refused("reviews are off for this session"));
        assert_eq!(family.fixture.git.calls(), []);
    }

    #[test]
    fn a_session_that_does_not_exist_cannot_request() {
        let mut family = family();
        let reply: Arc<dyn ToolReply> = RecordingReply::new();

        let missing = family
            .fixture
            .app
            .request_review(&SessionId::new(), "Done".into(), &reply);

        assert!(matches!(missing, Err(AppError::UnknownSession(_))));
    }

    #[test]
    fn uncommitted_changes_refuse_the_request() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        family
            .fixture
            .git
            .set_tracked_changes(&folder(&family.fixture, &session), 2);

        let reply = request(&mut family.fixture, &session, "Done");
        assert_eq!(reply.answers(), []);
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(
            reply.answers(),
            refused("commit or stash your changes first, then call request_review again")
        );
        assert_eq!(state(&family, &session).open, None);
        assert_eq!(state(&family, &session).rounds, 0);
        assert!(!family.fixture.store.has_records(&session));
    }

    #[test]
    fn untracked_files_do_not_refuse_the_request() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        // Untracked files count among all changes, but not among the tracked ones.
        family
            .fixture
            .git
            .set_changes(&folder(&family.fixture, &session), 2);

        let reply = request(&mut family.fixture, &session, "Done");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(
            reply.answers(),
            [Ok(
                "review requested; end your turn now and wait for the user's decision".to_owned()
            )]
        );
        assert_eq!(state(&family, &session).open.unwrap().to, "h1");
    }

    #[test]
    fn no_new_commits_refuse_the_request() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "base", "base", "base");

        let reply = request(&mut family.fixture, &session, "Done");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(reply.answers(), refused("no commits since the last review"));
        assert_eq!(state(&family, &session).open, None);
    }

    #[test]
    fn request_opens_a_review_over_the_round() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        family.fixture.clock.set(777);

        let reply = request(&mut family.fixture, &session, "Adds the endpoint");
        assert_eq!(reply.answers(), []);
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(
            reply.answers(),
            [Ok(
                "review requested; end your turn now and wait for the user's decision".to_owned()
            )]
        );
        let reviewed = state(&family, &session);
        let open = reviewed.open.clone().unwrap();
        assert_eq!(open.from, "base");
        assert_eq!(open.to, "h1");
        assert_eq!(open.summary, "Adds the endpoint");
        assert_eq!(open.requested_at, 777);
        assert!(!open.rewritten);
        assert_eq!(reviewed.rounds, 1);
        assert_eq!(reviewed.round_start, "base");
        assert_eq!(
            records(&family, &session),
            [TranscriptRecord::ReviewRequested { review: open }]
        );
        let calls = family.fixture.git.calls();
        let folder = folder(&family.fixture, &session);
        assert_eq!(
            calls,
            [
                GitCall::Head(folder.clone()),
                GitCall::TrackedChanges(folder.clone()),
                GitCall::MergeBase {
                    folder,
                    a: "base".into(),
                    b: "HEAD".into()
                }
            ]
        );
    }

    #[test]
    fn rewritten_history_starts_at_the_merge_base() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::AtEnd, Some("base"));
        git_knows(&family, &session, "h1", "base", "older");

        let reply = request(&mut family.fixture, &session, "Rebased");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert!(reply.answers()[0].is_ok());
        let open = state(&family, &session).open.unwrap();
        assert_eq!(open.from, "older");
        assert_eq!(open.to, "h1");
        assert!(open.rewritten);
    }

    #[test]
    fn a_session_without_a_state_reviews_its_head_commit() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, None);
        git_knows(&family, &session, "h1", "HEAD^", "parent");

        let reply = request(&mut family.fixture, &session, "First");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert!(reply.answers()[0].is_ok());
        let reviewed = state(&family, &session);
        assert_eq!(reviewed.round_start, "parent");
        assert_eq!(reviewed.approved_start, "parent");
        let open = reviewed.open.unwrap();
        assert_eq!((open.from.as_str(), open.to.as_str()), ("parent", "h1"));
        assert!(!open.rewritten);
    }

    #[test]
    fn second_request_supersedes_the_open_review() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "One");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
        let first: OpenReview = state(&family, &session).open.unwrap();
        git_knows(&family, &session, "h2", "base", "base");

        let reply = request(&mut family.fixture, &session, "Two");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert!(reply.answers()[0].is_ok());
        let reviewed = state(&family, &session);
        let second = reviewed.open.clone().unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!((second.from.as_str(), second.to.as_str()), ("base", "h2"));
        assert_eq!(reviewed.rounds, 2);
        assert_eq!(reviewed.round_start, "h1");
        assert_eq!(
            records(&family, &session),
            [
                TranscriptRecord::ReviewRequested {
                    review: first.clone()
                },
                TranscriptRecord::ReviewClosed {
                    id: first.id,
                    decision: ReviewDecision::Superseded,
                    decider: Decider::User
                },
                TranscriptRecord::ReviewRequested { review: second },
            ]
        );
    }

    #[test]
    fn a_request_at_the_open_reviews_end_is_refused() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "One");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
        let before = state(&family, &session);

        let reply = request(&mut family.fixture, &session, "Again");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(
            reply.answers(),
            refused("a review of these commits is already open")
        );
        assert_eq!(state(&family, &session), before);
        assert_eq!(records(&family, &session).len(), 1);
    }

    #[test]
    fn a_vanished_round_start_falls_back_to_the_head_commit() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        // git knows no merge base with `gone`, as after a rebase whose old commits were
        // collected.
        family.fixture.git.set_head(&folder, "h1");
        family
            .fixture
            .git
            .set_merge_base(&folder, "HEAD^", "HEAD", "parent");

        let reply = request(&mut family.fixture, &session, "Rebased");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(
            reply.answers(),
            [Ok(
                "review requested; end your turn now and wait for the user's decision".to_owned()
            )]
        );
        let open = state(&family, &session).open.unwrap();
        assert_eq!((open.from.as_str(), open.to.as_str()), ("parent", "h1"));
        assert!(open.rewritten);
        let bases: Vec<GitCall> = family
            .fixture
            .git
            .calls()
            .into_iter()
            .filter(|call| matches!(call, GitCall::MergeBase { .. }))
            .collect();
        assert_eq!(
            bases,
            [
                GitCall::MergeBase {
                    folder: folder.clone(),
                    a: "gone".into(),
                    b: "HEAD".into()
                },
                GitCall::MergeBase {
                    folder,
                    a: "HEAD^".into(),
                    b: "HEAD".into()
                }
            ]
        );
    }

    /// Lets git answer what waits, one round, feeding the answers to the app.
    fn answer_once(family: &mut Family) -> usize {
        let events = family.fixture.git.answer();
        let count = events.len();
        for event in events {
            let _ = family.fixture.app.apply_git_event(event);
        }
        count
    }

    #[test]
    fn a_fallback_that_fails_too_answers_the_git_error() {
        let mut family = family();
        // One commit: neither `gone` nor `HEAD^` has a merge base with the head.
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        family.fixture.git.set_head(&folder, "h1");

        let reply = request(&mut family.fixture, &session, "First");
        // Round by round, so a fallback that kept asking could not loop.
        assert_eq!(answer_once(&mut family), 1);
        assert_eq!(reply.answers(), []);
        assert_eq!(answer_once(&mut family), 1);
        assert_eq!(answer_once(&mut family), 0);

        assert_eq!(
            reply.answers(),
            refused("git merge-base failed: not known to the memory git")
        );
        assert_eq!(state(&family, &session).open, None);
    }

    #[test]
    fn a_failed_merge_base_of_a_deleted_session_asks_no_fallback() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        family.fixture.git.set_head(&folder, "h1");
        let reply = request(&mut family.fixture, &session, "Done");

        family.fixture.app.delete(session.clone(), &[]).unwrap();
        answer_once(&mut family);

        assert_eq!(reply.answers(), refused("the session was deleted"));
        assert_eq!(answer_once(&mut family), 0);
    }

    #[test]
    fn a_fallback_the_port_refuses_answers_the_call() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        family.fixture.git.set_head(&folder, "h1");
        let reply = request(&mut family.fixture, &session, "Done");
        let events = family.fixture.git.answer();
        let before = next_git_id(&mut family.fixture.app);
        family.fixture.git.refuse_next_request();

        let results: Vec<_> = events
            .into_iter()
            .map(|event| family.fixture.app.apply_git_event(event))
            .collect();

        assert!(
            matches!(results.as_slice(), [Err(AppError::Git(_))]),
            "{results:?}"
        );
        assert!(matches!(reply.answers().as_slice(), [Err(text)] if text.contains("refused")));
        assert_eq!(state(&family, &session).open, None);

        // The refused fallback drew its id: the next request carries the one after it.
        request(&mut family.fixture, &session, "Again");
        assert_eq!(
            only_request(&family.fixture.git.answer()),
            GitRequestId(before.0 + 2)
        );
    }

    #[test]
    fn a_newer_request_answers_the_older_one_still_waiting_for_git() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");

        let older = request(&mut family.fixture, &session, "Older");
        let newer = request(&mut family.fixture, &session, "Newer");
        assert_eq!(
            older.answers(),
            refused("superseded by a newer request_review")
        );
        assert_eq!(newer.answers(), []);
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert!(newer.answers()[0].is_ok());
        let reviewed = state(&family, &session);
        assert_eq!(reviewed.rounds, 1);
        assert_eq!(reviewed.open.unwrap().summary, "Newer");
        assert_eq!(older.answers().len(), 1);
    }

    #[test]
    fn git_failure_answers_the_call_and_opens_nothing() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        let folder = folder(&family.fixture, &session);
        family.fixture.git.fail_next(GitOp::TrackedChanges, &folder);

        let reply = request(&mut family.fixture, &session, "Done");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        let answers = reply.answers();
        assert!(matches!(answers.as_slice(), [Err(text)] if !text.is_empty()));
        assert_eq!(state(&family, &session).open, None);
        assert!(!family.fixture.store.has_records(&session));
    }

    #[test]
    fn a_git_port_that_cannot_queue_the_request_answers_the_call() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        let before = next_git_id(&mut family.fixture.app);
        family.fixture.git.refuse_next_request();
        let reply = RecordingReply::new();

        let refused = family.fixture.app.call_tool(crate::tool_call::ToolCall {
            session: session.clone(),
            tool: PartiturTool::RequestReview {
                summary: "Done".into(),
            },
            reply: reply.clone(),
        });

        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        assert!(matches!(reply.answers().as_slice(), [Err(_)]));

        // The refused reading drew its id: the next one carries the one after it.
        request(&mut family.fixture, &session, "Again");
        assert_eq!(
            only_request(&family.fixture.git.answer()),
            GitRequestId(before.0 + 2)
        );
    }

    /// Answers `request` with `answers` instead of what git would say.
    fn answered_with(
        family: &mut Family,
        session: &SessionId,
        answers: impl FnOnce(
            Vec<Result<GitAnswer, crate::git::GitError>>,
        ) -> Vec<Result<GitAnswer, crate::git::GitError>>,
    ) -> Arc<RecordingReply> {
        git_knows(family, session, "h1", "base", "base");
        let reply = request(&mut family.fixture, session, "Done");
        let events = family.fixture.git.answer();
        let [
            GitEvent::Answered {
                request,
                answers: given,
            },
        ] = events.as_slice()
        else {
            panic!("one answer expected: {events:?}");
        };
        let event = GitEvent::Answered {
            request: *request,
            answers: answers(given.clone()),
        };
        family.fixture.app.apply_git_event(event).unwrap();
        reply
    }

    #[test]
    fn answers_that_do_not_fit_are_an_error_result() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));

        let reply = answered_with(&mut family, &session, |mut answers| {
            answers.swap(0, 1);
            answers
        });

        assert_eq!(reply.answers(), refused("git gave an unexpected answer"));
        assert_eq!(state(&family, &session).open, None);
    }

    #[test]
    fn missing_answers_are_an_error_result() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));

        let reply = answered_with(&mut family, &session, |mut answers| {
            answers.truncate(2);
            answers
        });

        assert!(matches!(
            reply.answers().as_slice(),
            [Err(text)] if text.contains("git gave no answer")
        ));
    }

    #[test]
    fn a_session_deleted_while_git_answers_is_refused() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        let reply = request(&mut family.fixture, &session, "Done");

        family.fixture.app.delete(session.clone(), &[]).unwrap();
        settle(&mut family.fixture.app, &family.fixture.git);

        assert_eq!(reply.answers(), refused("the session was deleted"));
    }

    #[test]
    fn an_answer_nobody_waits_for_is_ignored() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        let reply = request(&mut family.fixture, &session, "Done");

        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request: crate::ids::GitRequestId(99),
                answers: Vec::new(),
            })
            .unwrap();

        assert_eq!(state(&family, &session).open, None);
        assert_eq!(reply.answers(), []);
        // The call still waits for its own answer.
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
        assert!(reply.answers()[0].is_ok());
    }

    #[test]
    fn a_newer_request_git_refuses_leaves_the_older_one_waiting() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        let older = request(&mut family.fixture, &session, "Older");
        family.fixture.git.refuse_next_request();
        let newer = RecordingReply::new();

        let refused = family.fixture.app.call_tool(crate::tool_call::ToolCall {
            session: session.clone(),
            tool: PartiturTool::RequestReview {
                summary: "Newer".into(),
            },
            reply: newer.clone(),
        });

        assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
        assert!(matches!(newer.answers().as_slice(), [Err(_)]));
        assert_eq!(older.answers(), []);
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        // The older request was answered by its own git answer.
        assert_eq!(older.answers().len(), 1);
        assert!(older.answers()[0].is_ok());
        assert_eq!(newer.answers().len(), 1);
        assert_eq!(state(&family, &session).open.unwrap().summary, "Older");
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_newer_request_ignores_the_answer_of_the_older_ones_second_reading() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        family.fixture.git.set_head(&folder, "h1");
        family
            .fixture
            .git
            .set_merge_base(&folder, "HEAD^", "HEAD", "parent");
        let older = request(&mut family.fixture, &session, "Older");
        // The first reading found no merge base: the second one is queued and waits.
        assert_eq!(answer_once(&mut family), 1);
        assert_eq!(older.answers(), []);

        let newer = request(&mut family.fixture, &session, "Newer");
        assert_eq!(
            older.answers(),
            refused("superseded by a newer request_review")
        );
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());

        assert_eq!(older.answers().len(), 1);
        assert_eq!(newer.answers().len(), 1);
        assert!(newer.answers()[0].is_ok());
        let reviewed = state(&family, &session);
        assert_eq!(reviewed.rounds, 1);
        assert_eq!(reviewed.open.unwrap().summary, "Newer");
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn a_refused_second_reading_leaves_no_owner_and_no_pending_request() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("gone"));
        let folder = folder(&family.fixture, &session);
        family.fixture.git.set_head(&folder, "h1");
        let reply = request(&mut family.fixture, &session, "Done");
        let events = family.fixture.git.answer();
        let before = next_git_id(&mut family.fixture.app);
        family.fixture.git.refuse_next_request();

        let results: Vec<_> = events
            .iter()
            .cloned()
            .map(|event| family.fixture.app.apply_git_event(event))
            .collect();

        assert!(
            matches!(results.as_slice(), [Err(AppError::Git(_))]),
            "{results:?}"
        );
        assert!(matches!(reply.answers().as_slice(), [Err(text)] if text.contains("refused")));
        assert_eq!(state(&family, &session).open, None);
        assert_eq!(family.fixture.git.waiting(), 0);
        assert!(family.fixture.app.ids.owns_no_git());

        // The first answer arriving again, and an answer of the refused request, change nothing
        // and answer the call no second time.
        family
            .fixture
            .app
            .apply_git_event(events[0].clone())
            .unwrap();
        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request: GitRequestId(before.0 + 1),
                answers: Vec::new(),
            })
            .unwrap();
        assert_eq!(reply.answers().len(), 1);
        assert_eq!(state(&family, &session).open, None);
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn an_answer_that_arrives_twice_answers_the_call_once() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        let reply = request(&mut family.fixture, &session, "Done");
        let events = family.fixture.git.answer();

        for event in events.iter().chain(&events).cloned() {
            family.fixture.app.apply_git_event(event).unwrap();
        }

        assert_eq!(reply.answers().len(), 1);
        assert!(reply.answers()[0].is_ok());
        let reviewed = state(&family, &session);
        assert_eq!(reviewed.rounds, 1);
        assert_eq!(reviewed.open.unwrap().summary, "Done");
        assert!(family.fixture.app.ids.owns_no_git());
    }

    #[test]
    fn closing_without_an_open_review_changes_nothing() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));

        family
            .fixture
            .app
            .close_review(&session, ReviewDecision::Approved, Decider::User)
            .unwrap();

        assert_eq!(
            state(&family, &session),
            ReviewState::started("base".into())
        );
        assert!(!family.fixture.store.has_records(&session));
        let missing = family.fixture.app.close_review(
            &SessionId::new(),
            ReviewDecision::Approved,
            Decider::User,
        );
        assert!(matches!(missing, Err(AppError::UnknownSession(_))));
    }

    #[test]
    fn closing_records_the_decision_and_moves_the_starts() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        git_knows(&family, &session, "h1", "base", "base");
        request(&mut family.fixture, &session, "Done");
        settle(&mut family.fixture.app, &family.fixture.git);
        let open = state(&family, &session).open.unwrap();

        family
            .fixture
            .app
            .close_review(&session, ReviewDecision::Approved, Decider::Orchestrator)
            .unwrap();

        let closed = state(&family, &session);
        assert_eq!(closed.open, None);
        assert_eq!(closed.approved_start, "h1");
        assert_eq!(closed.round_start, "h1");
        assert_eq!(
            records(&family, &session).last().unwrap(),
            &TranscriptRecord::ReviewClosed {
                id: open.id,
                decision: ReviewDecision::Approved,
                decider: Decider::Orchestrator
            }
        );
    }

    /// The text of the first prompt `mode` gives a session that starts fresh.
    fn first_prompt(family: &mut Family, session: &SessionId) -> String {
        family
            .fixture
            .app
            .change_session(session.clone(), |fresh| {
                fresh.instructions_injected = false;
            })
            .unwrap();
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        family.fixture.app.submit_prompt("Do it").unwrap();
        answer_files(&mut family.fixture);
        prompts(&family.fixture.backend, session).remove(0)
    }

    #[test]
    fn the_first_prompt_carries_the_review_instructions() {
        let mut family = family();
        let each = reviewed(&mut family, ReviewMode::EachUnit, None);
        let end = reviewed(&mut family, ReviewMode::AtEnd, None);
        let off = reviewed(&mut family, ReviewMode::None, None);

        let each = first_prompt(&mut family, &each);
        let end = first_prompt(&mut family, &end);
        let off = first_prompt(&mut family, &off);

        assert!(each.contains(
            "<partitur-review>Commit each finished, coherent piece of work, then call request_review with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>\n\nDo it"
        ), "{each}");
        assert!(end.contains(
            "<partitur-review>When all the work is done and committed, call request_review once with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>\n\nDo it"
        ), "{end}");
        assert!(!off.contains("<partitur-review>"), "{off}");
    }

    #[test]
    fn a_childs_instructions_follow_its_role_preamble() {
        let mut family = family();
        let child = family.child.clone();
        family
            .fixture
            .app
            .change_session(child.clone(), |reviewed| {
                reviewed.review = ReviewMode::EachUnit;
            })
            .unwrap();

        let prompt = first_prompt(&mut family, &child);

        let role = prompt.find("<partitur-orchestrator>").unwrap();
        let review = prompt.find("<partitur-review>").unwrap();
        assert!(role < review, "{prompt}");
        assert!(prompt.ends_with("</partitur-review>\n\nDo it"), "{prompt}");
    }

    #[test]
    fn an_orchestrator_gets_no_review_instructions() {
        let mut family = family();
        let parent = family.parent.clone();
        family
            .fixture
            .app
            .change_session(parent.clone(), |orchestrator| {
                orchestrator.review = ReviewMode::EachUnit;
            })
            .unwrap();

        let prompt = first_prompt(&mut family, &parent);

        assert!(!prompt.contains("<partitur-review>"), "{prompt}");
    }
}

mod deciding {
    use super::request::{records, state};
    use super::*;
    use crate::app::test_support::{
        app_on, call_send_to_child, call_tool, deferred, end_with, git_knows, last_prompt,
        orchestrate, prompts, queued_waits, request, reviewed, status, tree_node,
    };
    use crate::backend::OrchestratorTool;
    use crate::review::ReviewDecision;
    use crate::session::Status;
    use crate::workflow::Decider;

    /// Opens a review of `session` over `base..h1` while it is in a turn, as an agent does.
    fn open_in_turn(family: &mut Family, session: &SessionId) {
        git_knows(family, session, "h1", "base", "base");
        request(&mut family.fixture, session, "Adds the endpoint");
        assert!(settle(&mut family.fixture.app, &family.fixture.git).is_empty());
        assert!(state(family, session).open.is_some());
    }

    /// A plain session reviewed after each unit whose turn ended with a review open.
    fn waiting(family: &mut Family) -> SessionId {
        let session = reviewed(family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        family.fixture.app.submit_prompt("Go").unwrap();
        open_in_turn(family, &session);
        end_with(&mut family.fixture, &session, "Committed.");
        session
    }

    /// The decisions recorded for the reviews of `session`, in order.
    fn decisions(family: &Family, session: &SessionId) -> Vec<(ReviewDecision, Decider)> {
        records(family, session)
            .into_iter()
            .filter_map(|record| match record {
                TranscriptRecord::ReviewClosed {
                    decision, decider, ..
                } => Some((decision, decider)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn open_review_makes_the_session_wait_for_you() {
        let mut family = family();
        let quiet = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            quiet.clone(),
        );
        family.fixture.app.submit_prompt("Go").unwrap();
        end_with(&mut family.fixture, &quiet, "Nothing to review.");

        let session = waiting(&mut family);

        let app = &family.fixture.app;
        assert_eq!(status(app, &quiet), Status::Done);
        assert_eq!(status(app, &session), Status::WaitingForYou);
        let node = tree_node(app, &session);
        assert!(node.attention);
        assert!(node.review_waiting);
        assert!(!tree_node(app, &quiet).review_waiting);
        assert_eq!(app.next_gate(), Some(session.clone()));
        assert_eq!(
            app.approvable_review(),
            Some(state(&family, &session).open.unwrap().id)
        );
    }

    #[test]
    fn a_session_waiting_only_on_its_review_awaits_review() {
        let mut family = family();
        let session = waiting(&mut family);

        assert!(tree_node(&family.fixture.app, &session).awaits_review);
        family.fixture.app.select_session(session.clone()).unwrap();
        assert!(family.fixture.app.session_view().unwrap().awaits_review);

        family
            .fixture
            .app
            .change_session(session.clone(), |asking| {
                asking.question = Some(crate::ids::QuestionId::new());
            })
            .unwrap();

        let node = tree_node(&family.fixture.app, &session);
        assert!(node.review_waiting);
        assert!(!node.awaits_review);
        assert!(!family.fixture.app.session_view().unwrap().awaits_review);
        assert_eq!(family.fixture.app.tree().reviews_waiting(), 0);
    }

    #[test]
    fn a_review_is_counted_apart_from_the_gates() {
        let mut family = family();
        assert_eq!(family.fixture.app.tree().reviews_waiting(), 0);

        waiting(&mut family);

        let tree = family.fixture.app.tree();

        assert_eq!(tree.reviews_waiting(), 1);
        assert_eq!(tree.gates_waiting(), 0);
    }

    #[test]
    fn open_review_survives_a_restart() {
        let mut family = family();
        let session = waiting(&mut family);

        let restarted = app_on(&family.fixture.store, &family.fixture.backend);

        assert_eq!(status(&restarted, &session), Status::WaitingForYou);
        assert_eq!(restarted.next_gate(), Some(session.clone()));
        assert!(
            restarted
                .session(&session)
                .unwrap()
                .review_state
                .as_ref()
                .unwrap()
                .open
                .is_some()
        );
    }

    #[test]
    fn next_gate_takes_the_review_requested_first() {
        let mut family = family();
        family.fixture.clock.set(100);
        let early = waiting(&mut family);
        family.fixture.clock.set(200);
        let late = waiting(&mut family);

        assert_eq!(family.fixture.app.next_gate(), Some(early.clone()));
        family.fixture.app.archive(early).unwrap();
        assert_eq!(family.fixture.app.next_gate(), Some(late.clone()));

        // A gate that opened later than the review counts from the review, and one that
        // opened earlier from itself.
        family.fixture.clock.set(300);
        let gated = waiting(&mut family);
        let gate = |since| {
            crate::workflow::apply(
                None,
                &crate::workflow::WorkflowEvent::from(
                    crate::SuperpowersV7Event::RequestDesignApproval {
                        path: "design.md".into(),
                    },
                ),
                since,
            )
        };
        family
            .fixture
            .app
            .change_session(late.clone(), |both| both.workflow = gate(400))
            .unwrap();
        assert_eq!(family.fixture.app.next_gate(), Some(late));
        family
            .fixture
            .app
            .change_session(gated.clone(), |both| both.workflow = gate(150))
            .unwrap();
        assert_eq!(family.fixture.app.next_gate(), Some(gated));
    }

    #[test]
    fn a_session_waits_at_a_review_only_without_an_open_gate() {
        let mut family = family();
        let session = waiting(&mut family);
        let plain = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));

        assert!(family.fixture.app.waits_at_review(&session));
        assert!(!family.fixture.app.waits_at_review(&plain));
        assert!(!family.fixture.app.waits_at_review(&SessionId::new()));
        family
            .fixture
            .app
            .change_session(session.clone(), |both| {
                both.workflow = crate::workflow::apply(
                    None,
                    &crate::workflow::WorkflowEvent::from(
                        crate::SuperpowersV7Event::RequestDesignApproval {
                            path: "design.md".into(),
                        },
                    ),
                    1,
                );
            })
            .unwrap();
        assert!(!family.fixture.app.waits_at_review(&session));
        // A workflow without an open gate leaves the review the wait.
        family
            .fixture
            .app
            .change_session(session.clone(), |both| {
                if let Some(workflow) = both.workflow.as_mut() {
                    workflow.gate = None;
                }
            })
            .unwrap();
        assert!(family.fixture.app.waits_at_review(&session));
    }

    #[test]
    fn approve_review_sends_the_fixed_prompt_and_moves_both_starts() {
        let mut family = family();
        let session = waiting(&mut family);
        let open = state(&family, &session).open.unwrap();

        family.fixture.app.approve_review(session.clone()).unwrap();

        assert_eq!(
            last_prompt(&family.fixture.backend, &session),
            "Review approved. Continue."
        );
        let approved = state(&family, &session);
        assert_eq!(approved.open, None);
        assert_eq!(approved.round_start, "h1");
        assert_eq!(approved.approved_start, "h1");
        assert_eq!(
            decisions(&family, &session),
            [(ReviewDecision::Approved, Decider::User)]
        );
        let all = records(&family, &session);
        assert_eq!(
            all[all.len() - 2..],
            [
                TranscriptRecord::ReviewClosed {
                    id: open.id,
                    decision: ReviewDecision::Approved,
                    decider: Decider::User
                },
                TranscriptRecord::UserText("Review approved. Continue.".into()),
            ]
        );
        assert_eq!(status(&family.fixture.app, &session), Status::Running);
        assert_eq!(family.fixture.app.approvable_review(), None);
        assert_eq!(family.fixture.app.next_gate(), None);
    }

    #[test]
    fn approve_review_is_refused_while_busy_or_archived() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        let none = family.fixture.app.approve_review(session.clone());
        assert_eq!(
            none.unwrap_err().to_string(),
            format!("session {session} has no review waiting for a decision")
        );
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        family.fixture.app.submit_prompt("Go").unwrap();
        open_in_turn(&mut family, &session);

        let busy = family.fixture.app.approve_review(session.clone());
        assert!(matches!(busy, Err(AppError::TurnInProgress)), "{busy:?}");
        assert_eq!(family.fixture.app.approvable_review(), None);
        end_with(&mut family.fixture, &session, "Committed.");
        assert!(family.fixture.app.approvable_review().is_some());
        // The attached session keeps the agent it runs on when its backend is no longer
        // configured, so the review can still be approved.
        let backend = family
            .fixture
            .app
            .session(&session)
            .unwrap()
            .backend
            .clone();
        family
            .fixture
            .app
            .change_session(session.clone(), |gone| {
                gone.backend = crate::app::test_support::backend_id("gone");
            })
            .unwrap();
        assert!(family.fixture.app.approvable_review().is_some());
        family
            .fixture
            .app
            .change_session(session.clone(), |back| back.backend = backend)
            .unwrap();
        assert!(family.fixture.app.approvable_review().is_some());
        family.fixture.app.archive(session.clone()).unwrap();
        let archived = family.fixture.app.approve_review(session.clone());

        assert!(
            matches!(archived, Err(AppError::Archived(_))),
            "{archived:?}"
        );
        assert_eq!(family.fixture.app.approvable_review(), None);
        assert!(state(&family, &session).open.is_some());
        assert_eq!(decisions(&family, &session), []);
        assert_eq!(prompts(&family.fixture.backend, &session), ["Go"]);
    }

    #[test]
    fn a_backend_that_cannot_take_the_approval_leaves_the_review_open() {
        let mut family = family();
        let session = waiting(&mut family);
        family.fixture.backend.fail_next_call();

        let refused = family.fixture.app.approve_review(session.clone());

        assert!(matches!(refused, Err(AppError::Backend(_))), "{refused:?}");
        assert!(state(&family, &session).open.is_some());
        assert_eq!(decisions(&family, &session), []);
    }

    #[test]
    fn a_prompt_with_the_prefix_closes_as_changes() {
        let mut family = family();
        let session = waiting(&mut family);

        family
            .fixture
            .app
            .submit_prompt("Changes after review: rename the handler")
            .unwrap();

        let changed = state(&family, &session);
        assert_eq!(changed.open, None);
        assert_eq!(changed.round_start, "h1");
        assert_eq!(changed.approved_start, "base");
        assert_eq!(
            decisions(&family, &session),
            [(ReviewDecision::Changes, Decider::User)]
        );
        assert_eq!(
            last_prompt(&family.fixture.backend, &session),
            "Changes after review: rename the handler"
        );
    }

    #[test]
    fn any_other_prompt_closes_as_superseded() {
        let mut family = family();
        let session = waiting(&mut family);

        family
            .fixture
            .app
            .submit_prompt("Also add a test, changes after review: none")
            .unwrap();

        let superseded = state(&family, &session);
        assert_eq!(superseded.open, None);
        assert_eq!(superseded.approved_start, "base");
        assert_eq!(
            decisions(&family, &session),
            [(ReviewDecision::Superseded, Decider::User)]
        );
    }

    #[test]
    fn open_review_parks_generated_prompts() {
        let mut family = family();
        let child = family.child.clone();
        family
            .fixture
            .app
            .change_session(child.clone(), |reviewed| {
                reviewed.review = ReviewMode::EachUnit;
                reviewed.review_state = Some(ReviewState::started("base".into()));
            })
            .unwrap();
        orchestrate(&mut family.fixture, &child);
        open_in_turn(&mut family, &child);
        end_with(&mut family.fixture, &child, "Committed.");
        orchestrate(&mut family.fixture, &child);

        assert_eq!(deferred(&family.fixture.app, &child), 1);
        assert_eq!(prompts(&family.fixture.backend, &child).len(), 1);
    }

    /// The family's child, reviewed after each unit, whose turn its orchestrator started
    /// ended with a review open.
    fn child_waiting(family: &mut Family) -> SessionId {
        let child = family.child.clone();
        family
            .fixture
            .app
            .change_session(child.clone(), |reviewed| {
                reviewed.review = ReviewMode::EachUnit;
                reviewed.review_state = Some(ReviewState::started("base".into()));
            })
            .unwrap();
        orchestrate(&mut family.fixture, &child);
        open_in_turn(family, &child);
        end_with(&mut family.fixture, &child, "Committed the endpoint.");
        settle(&mut family.fixture.app, &family.fixture.git);
        crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);
        child
    }

    #[test]
    fn child_review_waits_for_the_user_not_the_orchestrator() {
        let mut family = family();
        let parent = family.parent.clone();
        let child = child_waiting(&mut family);

        let app = &family.fixture.app;
        assert_eq!(status(app, &child), Status::WaitingForYou);
        assert!(!app.waits_for_orchestrator(&child));
        assert!(queued_waits(app, &parent).is_empty());
        assert!(tree_node(app, &child).attention);
        assert!(!tree_node(app, &child).delegated);
        assert!(tree_node(app, &parent).attention);
        assert_eq!(app.next_gate(), Some(child.clone()));

        let queued = call_send_to_child(&mut family.fixture, &parent, &child, "Add docs too");
        assert!(queued.unwrap().contains("queued"));
        assert_eq!(prompts(&family.fixture.backend, &child).len(), 1);

        family.fixture.app.approve_review(child.clone()).unwrap();
        assert_eq!(
            last_prompt(&family.fixture.backend, &child),
            "Review approved. Continue."
        );
        end_with(&mut family.fixture, &child, "Continued.");
        crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);

        assert_eq!(last_prompt(&family.fixture.backend, &child), "Add docs too");
    }

    #[test]
    fn a_childs_result_is_held_until_the_review_is_decided() {
        let mut family = family();
        let parent = family.parent.clone();
        let child = child_waiting(&mut family);

        assert_eq!(
            prompts(&family.fixture.backend, &parent),
            Vec::<String>::new()
        );
        assert_eq!(deferred(&family.fixture.app, &parent), 0);

        family.fixture.app.approve_review(child.clone()).unwrap();
        end_with(&mut family.fixture, &child, "All done.");
        crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);

        let heard = prompts(&family.fixture.backend, &parent);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert!(heard[0].contains("All done."), "{heard:?}");
        assert!(!heard[0].contains("Committed the endpoint."), "{heard:?}");
        assert!(!heard[0].contains("child waits"), "{heard:?}");
    }

    #[test]
    fn a_child_at_a_gate_with_a_review_open_sends_no_child_waits() {
        let mut family = family();
        let parent = family.parent.clone();
        let child = family.child.clone();
        family
            .fixture
            .app
            .change_session(child.clone(), |reviewed| {
                reviewed.review = ReviewMode::EachUnit;
                reviewed.review_state = Some(ReviewState::started("base".into()));
            })
            .unwrap();
        orchestrate(&mut family.fixture, &child);
        crate::app::test_support::at_task_four(&mut family.fixture, &child);
        crate::app::test_support::reach_checkpoint(&mut family.fixture, &child);
        open_in_turn(&mut family, &child);
        end_with(&mut family.fixture, &child, "Task 4 is done.");
        crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);

        let app = &family.fixture.app;
        assert_eq!(status(app, &child), Status::WaitingForYou);
        assert!(!app.waits_for_orchestrator(&child));
        assert!(queued_waits(app, &parent).is_empty());
        assert_eq!(
            prompts(&family.fixture.backend, &parent),
            Vec::<String>::new()
        );
        assert_eq!(family.fixture.app.tree().gates_waiting(), 1);
    }

    #[test]
    fn list_children_names_a_child_waiting_for_review() {
        let mut family = family();
        let parent = family.parent.clone();
        let child = child_waiting(&mut family);

        let listed =
            call_tool(&mut family.fixture, &parent, OrchestratorTool::ListChildren).unwrap();

        assert!(
            listed.contains(&format!(
                "session {child} · waiting for you · waits for user review"
            )),
            "{listed}"
        );
        family.fixture.app.approve_review(child).unwrap();
        let listed =
            call_tool(&mut family.fixture, &parent, OrchestratorTool::ListChildren).unwrap();
        assert!(!listed.contains("waits for user review"), "{listed}");
    }

    #[test]
    fn answering_a_question_supersedes_an_open_review() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        family.fixture.app.submit_prompt("Go").unwrap();
        open_in_turn(&mut family, &session);
        crate::app::test_support::ask_merge_or_pr(&mut family.fixture, &session);
        end_with(&mut family.fixture, &session, "Committed.");

        family
            .fixture
            .app
            .answer_question(session.clone(), "Merge")
            .unwrap();

        let superseded = state(&family, &session);
        assert_eq!(superseded.open, None);
        assert_eq!(superseded.round_start, "h1");
        assert_eq!(superseded.approved_start, "base");
        assert_eq!(
            decisions(&family, &session),
            [(ReviewDecision::Superseded, Decider::User)]
        );
    }

    #[test]
    fn approving_a_gate_supersedes_an_open_review() {
        let mut family = family();
        let session = waiting(&mut family);
        family
            .fixture
            .app
            .change_session(session.clone(), |gated| {
                gated.workflow = crate::workflow::apply(
                    None,
                    &crate::workflow::WorkflowEvent::from(
                        crate::SuperpowersV7Event::RequestDesignApproval {
                            path: "design.md".into(),
                        },
                    ),
                    5,
                );
            })
            .unwrap();

        family.fixture.app.approve_gate(session.clone()).unwrap();

        let superseded = state(&family, &session);
        assert_eq!(superseded.open, None);
        assert_eq!(superseded.round_start, "h1");
        assert_eq!(superseded.approved_start, "base");
        assert_eq!(
            decisions(&family, &session),
            [(ReviewDecision::Superseded, Decider::User)]
        );
    }
}

#[test]
fn has_reviews_follows_the_mode_and_the_state_of_the_selected_session() {
    let mut family = family();
    assert!(!family.fixture.app.has_reviews());
    let child = family.child.clone();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        child.clone(),
    );
    assert!(!family.fixture.app.has_reviews());

    let mut set = |review: ReviewMode, state: Option<ReviewState>| {
        family
            .fixture
            .app
            .change_session(child.clone(), |session| {
                session.review = review;
                session.review_state = state;
            })
            .unwrap();
        family.fixture.app.has_reviews()
    };
    assert!(set(ReviewMode::AtEnd, None));
    assert!(set(
        ReviewMode::None,
        Some(ReviewState::started("a".into()))
    ));
    assert!(!set(ReviewMode::None, None));

    // An orchestrator's mode is only its children's default: it has no Review tab.
    let parent = family.parent.clone();
    family
        .fixture
        .app
        .change_session(parent.clone(), |orchestrator| {
            orchestrator.review = ReviewMode::EachUnit;
            orchestrator.review_state = Some(ReviewState::started("a".into()));
        })
        .unwrap();
    select(&mut family.fixture.app, &family.fixture.store, parent);
    assert!(!family.fixture.app.has_reviews());
}
