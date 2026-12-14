#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;
use std::sync::Arc;

use super::*;
use crate::app::git_ask::GitAsk;
use crate::app::ids::{GitOwner, Ids};
use crate::app::test_support::stored_session;
use crate::git::{GitAnswer, GitError, GitQuery};
use crate::ids::{GitRequestId, ProjectId, ReviewId, SessionId};
use crate::project::Project;
use crate::review::{OpenReview, ReviewMode, ReviewState};
use crate::session::{Fold, Role, Session};
use crate::testing::RecordingReply;
use crate::tool_call::{ToolAnswer, ToolReply};

/// The folder the sessions of the tests work in.
const FOLDER: &str = "/work/shop/api";

/// A session that works in [`FOLDER`], reviewed as `mode`, whose round starts at `start`;
/// without a state when `start` is `None`.
fn session(mode: ReviewMode, start: Option<&str>) -> Session {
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
        review: mode,
        review_state: start.map(|sha| ReviewState::started(sha.to_owned())),
        ..stored_session(&project, "reviewed", 1)
    }
}

/// A reply that records what it is sent, and the same reply as the component takes it.
fn reply() -> (Arc<RecordingReply>, Arc<dyn ToolReply>) {
    let recording = RecordingReply::new();
    let reply: Arc<dyn ToolReply> = recording.clone();
    (recording, reply)
}

/// The answer git gives for a commit.
fn commit(sha: &str) -> GitAnswer {
    GitAnswer::Commit(sha.to_owned())
}

/// The answer git gives for `count` uncommitted changes.
fn changes(count: usize) -> GitAnswer {
    GitAnswer::Changes(count)
}

/// The answer git gives when it cannot find a merge base.
fn no_merge_base() -> Result<GitAnswer, GitError> {
    Err(GitError::Failed {
        command: "merge-base".into(),
        stderr: "not found".into(),
    })
}

/// The query for the merge base of `start` with the head of [`FOLDER`].
fn merge_base_with(start: &str) -> GitQuery {
    GitQuery::MergeBase {
        folder: PathBuf::from(FOLDER),
        a: start.to_owned(),
        b: "HEAD".to_owned(),
    }
}

/// Lets `session` request a review with `summary`, and lets git accept the request. Returns
/// the recording reply of the call and the request git was asked.
fn requested(
    flow: &mut ReviewFlow,
    ids: &mut Ids,
    session: &Session,
    summary: &str,
) -> (Arc<RecordingReply>, GitAsk) {
    let (recording, reply) = reply();
    let Requested::Ask(ask) = flow.request(session, summary.to_owned(), &reply, ids) else {
        panic!("expected a request to git");
    };
    assert!(flow.accepted(&ask).is_none());
    (recording, ask)
}

/// Sends the answer `effect` carries through its reply and returns it, so the test can tell
/// which reply it carries.
fn replied(effect: Option<ReviewEffect>) -> ToolAnswer {
    let Some(ReviewEffect::Reply { to, answer }) = effect else {
        panic!("expected a reply: {effect:?}");
    };
    to.send(answer.clone());
    answer
}

/// Takes `effect` apart as a review to open, sending a probe through its reply so the test can
/// tell which reply it carries.
fn opened(effect: Option<ReviewEffect>) -> (SessionId, Opening) {
    let Some(ReviewEffect::Open {
        session,
        opening,
        to,
    }) = effect
    else {
        panic!("expected a review to open: {effect:?}");
    };
    to.send(Ok("probe".into()));
    (session, opening)
}

/// The refusal `text`, as the call is answered with it.
fn refusal(text: &str) -> ToolAnswer {
    Err(text.to_owned())
}

/// The answers of a first reading at `head` with no changes and the merge base `base`.
fn reading(head: &str, base: &str) -> Vec<Result<GitAnswer, GitError>> {
    vec![Ok(commit(head)), Ok(changes(0)), Ok(commit(base))]
}

mod start {
    use super::*;

    #[test]
    fn a_session_without_reviews_or_an_orchestrator_reads_no_start_commit() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let orchestrator = Session {
            role: Role::Orchestrator,
            ..session(ReviewMode::EachUnit, None)
        };

        assert_eq!(flow.start(&session(ReviewMode::None, None), &mut ids), None);
        assert_eq!(flow.start(&orchestrator, &mut ids), None);

        assert!(ids.owns_no_git());
        assert_eq!(ids.git(GitOwner::EnvCheck), GitRequestId(1));
    }

    #[test]
    fn a_reviewed_session_asks_for_the_head_of_its_folder() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();

        let ask = flow.start(&session(ReviewMode::AtEnd, None), &mut ids);

        assert_eq!(
            ask,
            Some(GitAsk {
                request: GitRequestId(1),
                queries: vec![GitQuery::Head(PathBuf::from(FOLDER))],
            })
        );
        assert_eq!(ids.git_owner(GitRequestId(1)), Some(GitOwner::StartCommit));
    }

    #[test]
    fn a_start_commit_answer_names_the_session_and_the_commit() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, None);
        let ask = flow.start(&reviewed, &mut ids).unwrap();
        assert!(flow.accepted(&ask).is_none());

        let start = flow.start_answered(ask.request, vec![Ok(commit("abc"))]);

        assert_eq!(
            start,
            Ok(Some(StartCommit {
                session: reviewed.id.clone(),
                sha: "abc".into(),
            }))
        );
        // The answer arriving again finds nothing waiting.
        assert_eq!(
            flow.start_answered(ask.request, vec![Ok(commit("abc"))]),
            Ok(None)
        );
    }

    #[test]
    fn a_failed_start_commit_reading_is_an_error() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let ask = flow
            .start(&session(ReviewMode::EachUnit, None), &mut ids)
            .unwrap();
        let other = flow
            .start(&session(ReviewMode::EachUnit, None), &mut ids)
            .unwrap();
        let gone = GitError::Unavailable("gone".into());

        assert_eq!(
            flow.start_answered(ask.request, vec![Err(gone.clone())]),
            Err(gone)
        );
        // A reading with no answer at all failed too.
        assert_eq!(
            flow.start_answered(other.request, Vec::new()),
            Err(GitError::Unavailable("git gave no answer".into()))
        );
    }

    #[test]
    fn an_answer_that_is_no_commit_gives_nothing() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let ask = flow
            .start(&session(ReviewMode::EachUnit, None), &mut ids)
            .unwrap();

        assert_eq!(
            flow.start_answered(ask.request, vec![Ok(changes(3))]),
            Ok(None)
        );
        assert_eq!(
            flow.start_answered(GitRequestId(99), vec![Ok(commit("abc"))]),
            Ok(None)
        );
    }

    #[test]
    fn a_refused_start_commit_ask_is_forgotten() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let ask = flow
            .start(&session(ReviewMode::EachUnit, None), &mut ids)
            .unwrap();

        assert!(flow.refused(&ask).is_none());

        assert_eq!(
            flow.start_answered(ask.request, vec![Ok(commit("abc"))]),
            Ok(None)
        );
    }
}

mod request {
    use super::*;

    #[test]
    fn a_session_without_reviews_is_refused_and_nothing_is_asked() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let (_, reply) = reply();

        let requested = flow.request(
            &session(ReviewMode::None, Some("base")),
            "Done".into(),
            &reply,
            &mut ids,
        );

        let Requested::Answer(answer) = requested else {
            panic!("expected an answer");
        };
        assert_eq!(answer, refusal("reviews are off for this session"));
        assert!(ids.owns_no_git());
    }

    #[test]
    fn a_request_asks_for_the_head_the_changes_and_the_merge_base_with_the_round_start() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let (_, reply) = reply();

        let requested = flow.request(
            &session(ReviewMode::EachUnit, Some("base")),
            "Done".into(),
            &reply,
            &mut ids,
        );

        let Requested::Ask(ask) = requested else {
            panic!("expected a request to git");
        };
        let folder = PathBuf::from(FOLDER);
        assert_eq!(
            ask,
            GitAsk {
                request: GitRequestId(1),
                queries: vec![
                    GitQuery::Head(folder.clone()),
                    GitQuery::TrackedChanges(folder),
                    merge_base_with("base"),
                ],
            }
        );
        assert_eq!(
            ids.git_owner(GitRequestId(1)),
            Some(GitOwner::ReviewRequest)
        );
    }

    #[test]
    fn without_a_state_the_merge_base_is_asked_with_the_heads_parent() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();

        let (_, ask) = requested(
            &mut flow,
            &mut ids,
            &session(ReviewMode::EachUnit, None),
            "Done",
        );

        assert_eq!(ask.queries.last(), Some(&merge_base_with("HEAD^")));
    }

    #[test]
    fn an_accepted_newer_request_supersedes_the_older() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (older, first) = requested(&mut flow, &mut ids, &reviewed, "Older");
        let (_, newer) = reply();
        let Requested::Ask(second) = flow.request(&reviewed, "Newer".into(), &newer, &mut ids)
        else {
            panic!("expected a request to git");
        };
        assert_eq!(older.answers(), []);

        let superseded = replied(flow.accepted(&second));

        assert_eq!(superseded, refusal("superseded by a newer request_review"));
        assert_eq!(older.answers(), [superseded]);
        assert_eq!(flow.session_of(first.request), None);
        assert_eq!(flow.session_of(second.request), Some(&reviewed.id));
        assert!(
            flow.answered(
                first.request,
                reading("h1", "base"),
                Some(&reviewed),
                &mut ids
            )
            .is_none()
        );
    }

    #[test]
    fn a_refused_first_request_cannot_be_accepted_afterwards() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (_, reply) = reply();
        let Requested::Ask(ask) = flow.request(&reviewed, "Done".into(), &reply, &mut ids) else {
            panic!("expected a request to git");
        };

        assert!(flow.refused(&ask).is_none());

        assert!(flow.accepted(&ask).is_none());
        assert_eq!(flow.session_of(ask.request), None);
    }

    #[test]
    fn a_refused_newer_request_leaves_the_older_waiting() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (older, first) = requested(&mut flow, &mut ids, &reviewed, "Older");
        let (_, newer) = reply();
        let Requested::Ask(second) = flow.request(&reviewed, "Newer".into(), &newer, &mut ids)
        else {
            panic!("expected a request to git");
        };

        assert!(flow.refused(&second).is_none());

        assert_eq!(older.answers(), []);
        assert_eq!(flow.session_of(first.request), Some(&reviewed.id));
        let (_, opening) = opened(flow.answered(
            first.request,
            reading("h1", "base"),
            Some(&reviewed),
            &mut ids,
        ));
        assert_eq!(opening.summary, "Older");
        assert_eq!(older.answers(), [Ok("probe".to_owned())]);
    }

    #[test]
    fn a_merge_base_git_cannot_find_is_asked_once_more_with_the_heads_parent() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("gone"));
        let (reply, first) = requested(&mut flow, &mut ids, &reviewed, "Rebased");

        let effect = flow.answered(
            first.request,
            vec![Ok(commit("h1")), Ok(changes(0)), no_merge_base()],
            Some(&reviewed),
            &mut ids,
        );

        let Some(ReviewEffect::Ask(second)) = effect else {
            panic!("expected a second reading: {effect:?}");
        };
        assert_eq!(
            second,
            GitAsk {
                request: GitRequestId(2),
                queries: vec![merge_base_with("HEAD^")],
            }
        );
        assert_eq!(
            ids.git_owner(GitRequestId(2)),
            Some(GitOwner::ReviewRequest)
        );
        assert!(flow.accepted(&second).is_none());
        assert_eq!(flow.session_of(first.request), None);
        assert_eq!(flow.session_of(second.request), Some(&reviewed.id));
        assert_eq!(reply.answers(), []);

        let (session, opening) = opened(flow.answered(
            second.request,
            vec![Ok(commit("parent"))],
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(session, reviewed.id);
        assert_eq!(
            opening,
            Opening {
                id: opening.id.clone(),
                from: "parent".into(),
                to: "h1".into(),
                summary: "Rebased".into(),
                rewritten: true,
                round_start: "gone".into(),
            }
        );
        assert_eq!(reply.answers(), [Ok("probe".to_owned())]);
    }

    #[test]
    fn a_refused_second_reading_hands_back_the_waiting_reply() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("gone"));
        let (reply, first) = requested(&mut flow, &mut ids, &reviewed, "Done");
        let Some(ReviewEffect::Ask(second)) = flow.answered(
            first.request,
            vec![Ok(commit("h1")), Ok(changes(0)), no_merge_base()],
            Some(&reviewed),
            &mut ids,
        ) else {
            panic!("expected a second reading");
        };

        let waiting = flow.refused(&second).expect("the waiting reply");

        waiting.send(Err("refused".into()));
        assert_eq!(reply.answers(), [refusal("refused")]);
        // Nothing waits any more: not the call, and no answer for the refused request.
        assert_eq!(flow.session_of(second.request), None);
        assert!(
            flow.answered(
                second.request,
                vec![Ok(commit("parent"))],
                Some(&reviewed),
                &mut ids
            )
            .is_none()
        );
    }

    #[test]
    fn a_second_failure_of_the_merge_base_is_answered_with_the_error() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("gone"));
        let (reply, first) = requested(&mut flow, &mut ids, &reviewed, "Done");
        let Some(ReviewEffect::Ask(second)) = flow.answered(
            first.request,
            vec![Ok(commit("h1")), Ok(changes(0)), no_merge_base()],
            Some(&reviewed),
            &mut ids,
        ) else {
            panic!("expected a second reading");
        };
        assert!(flow.accepted(&second).is_none());

        let answer = replied(flow.answered(
            second.request,
            vec![no_merge_base()],
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(answer, refusal("git merge-base failed: not found"));
        assert_eq!(reply.answers(), [answer]);
        assert_eq!(flow.session_of(second.request), None);
    }

    #[test]
    fn a_deleted_session_is_told_so() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("gone"));
        let (reply, ask) = requested(&mut flow, &mut ids, &reviewed, "Done");

        // Even a merge base git could not find asks no second reading for it.
        let answer = replied(flow.answered(
            ask.request,
            vec![Ok(commit("h1")), Ok(changes(0)), no_merge_base()],
            None,
            &mut ids,
        ));

        assert_eq!(answer, refusal("the session was deleted"));
        assert_eq!(reply.answers(), [answer]);
        // No second reading drew an id.
        assert_eq!(ids.git(GitOwner::EnvCheck), GitRequestId(2));
    }

    #[test]
    fn uncommitted_changes_are_refused() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (reply, ask) = requested(&mut flow, &mut ids, &reviewed, "Done");

        let answer = replied(flow.answered(
            ask.request,
            vec![Ok(commit("h1")), Ok(changes(2)), Ok(commit("base"))],
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(
            answer,
            refusal("commit or stash your changes first, then call request_review again")
        );
        assert_eq!(reply.answers(), [answer]);
    }

    #[test]
    fn a_review_already_open_at_the_head_is_refused() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let mut reviewed = session(ReviewMode::EachUnit, Some("base"));
        if let Some(state) = reviewed.review_state.as_mut() {
            state.open(OpenReview {
                id: ReviewId::new(),
                from: "base".into(),
                to: "h1".into(),
                summary: "One".into(),
                requested_at: 1,
                rewritten: false,
            });
        }
        let (_, ask) = requested(&mut flow, &mut ids, &reviewed, "Again");

        let answer = replied(flow.answered(
            ask.request,
            reading("h1", "base"),
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(answer, refusal("a review of these commits is already open"));
    }

    #[test]
    fn no_new_commits_are_refused() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (_, ask) = requested(&mut flow, &mut ids, &reviewed, "Done");

        let answer = replied(flow.answered(
            ask.request,
            reading("base", "base"),
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(answer, refusal("no commits since the last review"));
    }

    #[test]
    fn an_unexpected_answer_is_refused() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let short = session(ReviewMode::EachUnit, Some("base"));
        let (_, ask) = requested(&mut flow, &mut ids, &reviewed, "Done");
        let (_, other) = requested(&mut flow, &mut ids, &short, "Done");

        let swapped = replied(flow.answered(
            ask.request,
            vec![Ok(changes(0)), Ok(commit("h1")), Ok(commit("base"))],
            Some(&reviewed),
            &mut ids,
        ));
        let missing = replied(flow.answered(
            other.request,
            vec![Ok(commit("h1")), Ok(changes(0))],
            Some(&short),
            &mut ids,
        ));

        assert_eq!(swapped, refusal("git gave an unexpected answer"));
        assert_eq!(missing, refusal("git is unavailable: git gave no answer"));
    }

    #[test]
    fn a_review_opens_over_the_commits_since_the_round_start() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));
        let (reply, ask) = requested(&mut flow, &mut ids, &reviewed, "Adds the endpoint");

        let (session, opening) = opened(flow.answered(
            ask.request,
            reading("h1", "base"),
            Some(&reviewed),
            &mut ids,
        ));

        assert_eq!(session, reviewed.id);
        assert_eq!(
            opening,
            Opening {
                id: opening.id.clone(),
                from: "base".into(),
                to: "h1".into(),
                summary: "Adds the endpoint".into(),
                rewritten: false,
                round_start: "base".into(),
            }
        );
        assert_eq!(reply.answers(), [Ok("probe".to_owned())]);
        assert_eq!(flow.session_of(ask.request), None);
    }

    #[test]
    fn rewritten_history_opens_from_the_merge_base() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::AtEnd, Some("base"));
        let without_state = session(ReviewMode::AtEnd, None);
        let (_, ask) = requested(&mut flow, &mut ids, &reviewed, "Rebased");
        let (_, first) = requested(&mut flow, &mut ids, &without_state, "First");

        let (_, rewritten) = opened(flow.answered(
            ask.request,
            reading("h1", "older"),
            Some(&reviewed),
            &mut ids,
        ));
        let (_, fresh) = opened(flow.answered(
            first.request,
            reading("h1", "parent"),
            Some(&without_state),
            &mut ids,
        ));

        assert_eq!(
            (rewritten.from.as_str(), rewritten.round_start.as_str()),
            ("older", "base")
        );
        assert!(rewritten.rewritten);
        // Without a state the merge base is the round's start: nothing was rewritten.
        assert_eq!(
            (fresh.from.as_str(), fresh.round_start.as_str()),
            ("parent", "parent")
        );
        assert!(!fresh.rewritten);
    }

    #[test]
    fn an_answer_to_no_request_gives_nothing() {
        let mut flow = ReviewFlow::default();
        let mut ids = Ids::new();
        let reviewed = session(ReviewMode::EachUnit, Some("base"));

        assert!(
            flow.answered(
                GitRequestId(99),
                reading("h1", "base"),
                Some(&reviewed),
                &mut ids
            )
            .is_none()
        );

        // An answer that arrives twice is taken once.
        let (recording, ask) = requested(&mut flow, &mut ids, &reviewed, "Done");
        opened(flow.answered(
            ask.request,
            reading("h1", "base"),
            Some(&reviewed),
            &mut ids,
        ));
        assert!(
            flow.answered(
                ask.request,
                reading("h1", "base"),
                Some(&reviewed),
                &mut ids
            )
            .is_none()
        );
        assert_eq!(recording.answers().len(), 1);
        // A request that was asked but not yet accepted has no call waiting.
        let (_, waiting) = reply();
        let Requested::Ask(asked) = flow.request(&reviewed, "Later".into(), &waiting, &mut ids)
        else {
            panic!("expected a request to git");
        };
        assert_eq!(flow.session_of(asked.request), None);
    }
}
