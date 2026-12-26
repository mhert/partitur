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
use crate::machine_path::MachinePath;
use crate::record::TranscriptRecord;
use crate::review::{ReviewMode, ReviewState};
use crate::store::Store as _;
use crate::testing::at;
use crate::testing::{GitCall, settle};

fn api_folder(family: &Family) -> MachinePath {
    at(partitur_process::canonical(family.dir.path().join("api")).unwrap())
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
    family.fixture.git.set_head(api_folder(&family), "x");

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
    family.fixture.git.set_head(api_folder(&family), "abc123");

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
    family.fixture.git.set_head(api_folder(&family), "abc");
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
    family.fixture.git.set_head(api_folder(&family), "abc");
    family.fixture.git.set_head(
        partitur_process::canonical(family.dir.path().join("web")).unwrap(),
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
            .set_tracked_changes(folder(&family.fixture, &session), 2);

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
            .set_changes(folder(&family.fixture, &session), 2);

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
    fn a_childs_instructions_follow_its_title_note() {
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

        let note = prompt
            .find("<partitur-note>Your session is titled")
            .unwrap();
        let review = prompt.find("<partitur-review>").unwrap();
        assert!(note < review, "{prompt}");
        assert!(
            prompt.contains("propose_title.</partitur-note>\n\n<partitur-review>Commit each"),
            "{prompt}"
        );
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
        assert_eq!(status(app, &quiet), Status::Idle);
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
    fn a_session_in_its_turn_with_a_review_open_does_not_await_the_review() {
        let mut family = family();
        let session = reviewed(&mut family, ReviewMode::EachUnit, Some("base"));
        select(
            &mut family.fixture.app,
            &family.fixture.store,
            session.clone(),
        );
        family.fixture.app.submit_prompt("Go").unwrap();
        open_in_turn(&mut family, &session);

        assert_eq!(status(&family.fixture.app, &session), Status::Running);
        assert!(!family.fixture.app.awaits_review(&session));

        end_with(&mut family.fixture, &session, "Committed.");

        assert!(family.fixture.app.awaits_review(&session));
    }

    #[test]
    fn a_session_at_a_gate_as_well_does_not_await_only_the_review() {
        let mut family = family();
        let child = family.child.clone();
        family
            .fixture
            .app
            .change_session(child.clone(), |reviewed| {
                reviewed.review = ReviewMode::EachUnit;
                reviewed.review_state = Some(ReviewState::started("base".to_owned()));
            })
            .unwrap();
        orchestrate(&mut family.fixture, &child);
        crate::app::test_support::at_task_four(&mut family.fixture, &child);
        crate::app::test_support::reach_checkpoint(&mut family.fixture, &child);
        open_in_turn(&mut family, &child);
        end_with(&mut family.fixture, &child, "Task 4 is done.");

        assert_eq!(status(&family.fixture.app, &child), Status::WaitingForYou);
        assert!(state(&family, &child).open.is_some());
        let workflow = family.fixture.app.session(&child).unwrap().workflow.clone();
        assert!(workflow.unwrap().gate.is_some());
        assert!(!family.fixture.app.awaits_review(&child));
    }

    #[test]
    fn a_session_with_a_permission_request_waiting_as_well_does_not_await_only_the_review() {
        let mut family = family();
        let session = waiting(&mut family);
        assert!(family.fixture.app.awaits_review(&session));

        crate::app::test_support::send(
            &mut family.fixture,
            &session,
            crate::app::test_support::read_request(),
        );

        assert_eq!(status(&family.fixture.app, &session), Status::WaitingForYou);
        assert!(state(&family, &session).open.is_some());
        assert!(!family.fixture.app.awaits_review(&session));
    }

    #[test]
    fn awaits_review_is_false_for_a_session_that_does_not_exist() {
        let family = family();

        assert!(!family.fixture.app.awaits_review(&SessionId::new()));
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
    fn a_review_state_without_an_open_review_loads_idle() {
        let mut family = family();
        let session = family.child.clone();
        family
            .fixture
            .app
            .change_session(session.clone(), |started| {
                started.review_state = Some(ReviewState::started("abc".into()));
            })
            .unwrap();

        let restarted = app_on(&family.fixture.store, &family.fixture.backend);

        assert!(restarted.session(&session).unwrap().review_state.is_some());
        assert_eq!(status(&restarted, &session), Status::Idle);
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
    fn a_prompt_with_the_prefix_after_its_start_closes_as_superseded() {
        let mut family = family();
        let session = waiting(&mut family);

        family
            .fixture
            .app
            .submit_prompt("Also: Changes after review: rename the handler")
            .unwrap();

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

mod load {
    use super::*;
    use crate::app::test_support::{folder, git_knows, request};
    use crate::git::{CommitInfo, Diff, FileDiff, FileStatus, GitEvent};
    use crate::ids::ReviewId;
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
        // The tab has no load: the review shown needs one, and shows `Loading` meanwhile.
        assert!(family.fixture.app.review_needs_load());
        assert_eq!(content(&family), ReviewContent::Loading);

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
        let request = only_request(&family.fixture.git.answer());

        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request,
                answers: vec![Ok(GitAnswer::Changes(1)), Ok(GitAnswer::Diff(diff(vec![])))],
            })
            .unwrap();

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
        open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let request = only_request(&family.fixture.git.answer());
        let calls = family.fixture.git.calls().len();

        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request,
                answers: vec![
                    Ok(GitAnswer::Log(vec![])),
                    Err(crate::git::GitError::Failed {
                        command: "diff".into(),
                        stderr: "bad revision".into(),
                    }),
                ],
            })
            .unwrap();

        assert_eq!(
            content(&family),
            ReviewContent::Failed("git diff failed: bad revision".into())
        );
        assert_eq!(family.fixture.git.calls().len(), calls);
    }

    /// The router drops an answer under a request nobody owns; the tab never sees it. Answers
    /// the tab itself drops are in `stale_answers_are_dropped` and its neighbours.
    #[test]
    fn an_answer_under_a_request_nobody_owns_is_dropped_by_the_router() {
        let mut family = family();
        let session = open(&mut family);
        family
            .fixture
            .app
            .show_review(None, ReviewScope::Round)
            .unwrap();
        let events = family.fixture.git.answer();
        let request = only_request(&events);

        // The router hands an answer to the owner of its request; a request nobody owns is
        // dropped there, and the tab's load stays as it was.
        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request: GitRequestId(request.0 + 1),
                answers: vec![
                    Ok(GitAnswer::Log(vec![])),
                    Ok(GitAnswer::Diff(diff(vec![]))),
                ],
            })
            .unwrap();

        assert_eq!(content(&family), ReviewContent::Loading);
        // The load is still the selected session's.
        assert!(!family.fixture.app.review_needs_load());
        assert!(family.fixture.app.session(&session).is_ok());
        for event in events {
            family.fixture.app.apply_git_event(event).unwrap();
        }
        assert!(matches!(content(&family), ReviewContent::Loaded { .. }));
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
        let request = only_request(&family.fixture.git.answer());

        family
            .fixture
            .app
            .apply_git_event(GitEvent::Answered {
                request,
                answers: vec![Ok(GitAnswer::Log(vec![])), Ok(GitAnswer::Changes(1))],
            })
            .unwrap();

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
        // A load of a review the session does not have is no load of the one shown: the
        // review closes and another opens while the history that holds the first loads.
        let other = OpenReview {
            id: ReviewId::new(),
            from: "h1".into(),
            to: "h2".into(),
            summary: "Two".into(),
            requested_at: 2,
            rewritten: false,
        };
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                let state = reviewed.review_state.as_mut().unwrap();
                state.close(ReviewDecision::Changes);
                state.open(other);
            })
            .unwrap();
        family.fixture.app.transcripts.unload(&session);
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

        // Another session with an open review is selected; the tab's load stays the first's.
        let other = open(&mut family);

        assert_ne!(other, session);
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
        family.fixture.app.transcripts.unload(&session);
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
    fn a_review_of_a_history_that_failed_to_load_is_not_known_either() {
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
        family.fixture.app.unload(&session);
        family.fixture.store.set_corrupt_updates_of(session.clone());
        family.fixture.app.select_session(session.clone()).unwrap();
        let errors = crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(family.fixture.app.session_view().unwrap().load_failed);

        // As while it loads: no review is known, nothing shows and nothing loads.
        assert!(matches!(
            family.fixture.app.show_review(None, ReviewScope::Round),
            Err(AppError::NoReview(_))
        ));
        assert_eq!(family.fixture.app.review_view(), None);
        assert!(!family.fixture.app.review_needs_load());
    }

    #[test]
    fn a_failed_history_shows_the_open_review_without_a_past() {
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
        family.fixture.app.unload(&session);
        family.fixture.store.set_corrupt_updates_of(session.clone());
        family.fixture.app.select_session(session).unwrap();
        let errors = crate::testing::apply_store(&mut family.fixture.app, &family.fixture.store);
        assert_eq!(errors.len(), 1, "{errors:?}");

        let view = family.fixture.app.review_view().unwrap();

        assert_eq!(view.review.summary, "Two");
        assert_eq!(view.number, 2);
        assert!(view.open);
        assert_eq!(view.past, []);
        // The open review is known, so the tab asks to be loaded, as it does while loading.
        assert!(family.fixture.app.review_needs_load());
        assert!(matches!(
            family
                .fixture
                .app
                .show_review(Some(ReviewId::new()), ReviewScope::Round),
            Err(AppError::NoReview(_))
        ));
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
        family.fixture.app.transcripts.unload(&session);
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
