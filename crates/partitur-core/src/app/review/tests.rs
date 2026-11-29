#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{
    Family, answer_files, call_propose, choice, family, proposal_id, proposed, select,
};
use crate::git::GitAnswer;
use crate::review::ReviewMode;
use crate::store::Store as _;
use crate::testing::{GitCall, settle};

fn api_folder(family: &Family) -> std::path::PathBuf {
    crate::canonical(family.dir.path().join("api")).unwrap()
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
    family.fixture.git.refuse_next_request();

    let refused = family.fixture.app.queue_start_commit(&child);

    assert!(matches!(refused, Err(AppError::Git(_))), "{refused:?}");
}

#[test]
fn an_unknown_session_reads_no_start_commit() {
    let mut family = family();
    let missing = family.fixture.app.queue_start_commit(&SessionId::new());
    assert!(matches!(missing, Err(AppError::UnknownSession(_))));
}

#[test]
fn an_answer_that_is_no_commit_or_for_a_deleted_session_changes_nothing() {
    let mut family = family();
    let child = family.child.clone();

    family
        .fixture
        .app
        .start_commit_read(&child, Ok(GitAnswer::Changes(3)))
        .unwrap();
    family
        .fixture
        .app
        .start_commit_read(&SessionId::new(), Ok(GitAnswer::Commit("abc".into())))
        .unwrap();

    assert_eq!(
        family.fixture.app.session(&child).unwrap().review_state,
        None
    );
    assert!(!family.fixture.store.has_records(&child));
}

#[test]
fn an_answer_that_names_no_answer_is_an_error() {
    let mut family = family();
    let child = family.child.clone();

    let failed = family.fixture.app.start_commit_read(
        &child,
        Err(crate::git::GitError::Unavailable("gone".into())),
    );

    assert!(matches!(failed, Err(AppError::Git(_))));
}

#[test]
fn a_refused_reading_does_not_stop_the_split() {
    let mut family = family();
    let parent = family.parent.clone();
    family.fixture.git.set_head(&api_folder(&family), "abc");
    family.fixture.git.set_head(
        &crate::canonical(family.dir.path().join("web")).unwrap(),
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
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::app::test_support::{Fixture, attached_session, prompts, repository};
    use crate::git::GitEvent;
    use crate::review::{OpenReview, ReviewDecision};
    use crate::session::Scope;
    use crate::testing::{GitOp, RecordingReply};
    use crate::tool_call::{PartiturTool, ToolReply};
    use crate::workflow::Decider;

    /// A plain, attached session of `family` reviewed as `mode` whose round starts at `base`.
    fn reviewed(family: &mut Family, mode: ReviewMode, base: Option<&str>) -> SessionId {
        let session = attached_session(
            &mut family.fixture,
            &family.project,
            Scope::Repository(repository("api")),
        );
        family
            .fixture
            .app
            .change_session(session.clone(), |reviewed| {
                reviewed.review = mode;
                reviewed.review_state = base.map(|sha| ReviewState::started(sha.to_owned()));
            })
            .unwrap();
        session
    }

    fn folder(fixture: &Fixture, session: &SessionId) -> PathBuf {
        fixture.app.session(session).unwrap().cwd.clone()
    }

    fn request(fixture: &mut Fixture, session: &SessionId, summary: &str) -> Arc<RecordingReply> {
        let reply = RecordingReply::new();
        fixture
            .app
            .call_tool(crate::tool_call::ToolCall {
                session: session.clone(),
                tool: PartiturTool::RequestReview {
                    summary: summary.into(),
                },
                reply: reply.clone(),
            })
            .unwrap();
        reply
    }

    fn state(family: &Family, session: &SessionId) -> ReviewState {
        family
            .fixture
            .app
            .session(session)
            .unwrap()
            .review_state
            .clone()
            .unwrap()
    }

    fn records(family: &Family, session: &SessionId) -> Vec<TranscriptRecord> {
        family
            .fixture
            .store
            .load_records(family.project.clone(), session.clone())
            .unwrap()
    }

    /// Lets git know `head`, no changes and `base` as the merge base with `start`.
    fn git_knows(family: &Family, session: &SessionId, head: &str, start: &str, base: &str) {
        let folder = folder(&family.fixture, session);
        family.fixture.git.set_head(&folder, head);
        family
            .fixture
            .git
            .set_merge_base(&folder, start, "HEAD", base);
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
            .set_changes(&folder(&family.fixture, &session), 2);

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
                GitCall::Changes(folder.clone()),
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
        family.fixture.git.fail_next(GitOp::Changes, &folder);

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

        family
            .fixture
            .app
            .review_request_read(
                &session,
                crate::ids::GitRequestId(99),
                "Done".into(),
                Vec::new(),
            )
            .unwrap();

        assert_eq!(state(&family, &session).open, None);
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

        let role = prompt.find(crate::orchestrator::CHILD_ROLE).unwrap();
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
