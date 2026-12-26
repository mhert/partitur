#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::review_tab::Shown;
use crate::app::test_support::stored_session;
use crate::git::{Diff, FileDiff, FileStatus};
use crate::ids::{ProjectId, ReviewId, SessionId};
use crate::project::Project;
use crate::record::TranscriptRecord;
use crate::review::ReviewScope;
use crate::session::{Fold, Role};
use crate::testing::at;
use crate::view_model::ReviewContent;
use crate::workflow::{WorkflowEvent, apply};

/// A plain session in a project of its own, with no review state.
fn session() -> Session {
    let project = Project {
        id: ProjectId::new(),
        root: at("/work/shop"),
        name: "shop".into(),
        repositories: Vec::new(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    };
    stored_session(&project, "reviewed", 1)
}

/// A review of the range ending at `to`.
fn review(to: &str) -> OpenReview {
    OpenReview {
        id: ReviewId::new(),
        from: "base".into(),
        to: to.into(),
        summary: format!("up to {to}"),
        requested_at: 10,
        rewritten: false,
    }
}

/// A review state of a session that has `open` open.
fn state(open: Option<OpenReview>, rounds: u32) -> ReviewState {
    ReviewState {
        open,
        rounds,
        ..ReviewState::started("base".into())
    }
}

/// The history that holds the `records`.
fn history(records: &[TranscriptRecord]) -> Transcript {
    Transcript::from_updates(records)
}

/// The record that requests `review`.
fn requested(review: &OpenReview) -> TranscriptRecord {
    TranscriptRecord::ReviewRequested {
        review: review.clone(),
    }
}

/// The record that closes `review` as `decision` by the user.
fn closed(review: &OpenReview, decision: ReviewDecision) -> TranscriptRecord {
    TranscriptRecord::ReviewClosed {
        id: review.id.clone(),
        decision,
        decider: Decider::User,
    }
}

/// A diff of files with the given counts of changed lines (all of them added).
fn diff_of(lines: &[usize]) -> Diff {
    Diff {
        files: lines
            .iter()
            .map(|added| FileDiff {
                path: "file".into(),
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

#[test]
fn the_open_review_is_found_without_a_history() {
    let open = review("c2");
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(open.clone()), 2));

    assert_eq!(open_of(&reviewed), Some(&open));
    let found = find(&reviewed, None, None).unwrap();
    assert_eq!(found.review, open);
    assert_eq!(found.number, 2);
    assert!(found.open);
    assert_eq!(found.decision, None);
    let wanted = find(&reviewed, None, Some(&open.id)).unwrap();
    assert_eq!(wanted.review, open);
    assert!(find(&reviewed, None, Some(&ReviewId::new())).is_none());

    reviewed.review_state = Some(state(None, 2));
    assert_eq!(open_of(&reviewed), None);
    assert!(find(&reviewed, None, None).is_none());
    assert_eq!(open_of(&session()), None);
}

#[test]
fn a_wanted_review_is_found_in_the_history_with_its_number_and_decision() {
    let (first, second, third) = (review("c1"), review("c2"), review("c3"));
    let log = history(&[
        requested(&first),
        closed(&first, ReviewDecision::Changes),
        requested(&second),
        closed(&second, ReviewDecision::Approved),
        requested(&third),
    ]);
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(third.clone()), 3));

    let found = find(&reviewed, Some(&log), Some(&first.id)).unwrap();
    assert_eq!(found.review, first);
    assert_eq!(found.number, 1);
    assert!(!found.open);
    assert_eq!(
        found.decision,
        Some((ReviewDecision::Changes, Decider::User))
    );
    let found = find(&reviewed, Some(&log), Some(&second.id)).unwrap();
    assert_eq!((found.number, found.open), (2, false));
    assert_eq!(
        found.decision,
        Some((ReviewDecision::Approved, Decider::User))
    );
    let found = find(&reviewed, Some(&log), Some(&third.id)).unwrap();
    assert_eq!((found.number, found.open), (3, true));
    assert_eq!(found.decision, None);
}

#[test]
fn without_a_wanted_review_the_open_one_is_found_else_the_latest() {
    let (first, second) = (review("c1"), review("c2"));
    let log = history(&[
        requested(&first),
        closed(&first, ReviewDecision::Superseded),
        requested(&second),
    ]);
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(first.clone()), 2));
    // The state's open review is the one found, though it is not the latest.
    assert_eq!(find(&reviewed, Some(&log), None).unwrap().review, first);

    reviewed.review_state = Some(state(Some(second.clone()), 2));
    let found = find(&reviewed, Some(&log), None).unwrap();
    assert_eq!((found.review, found.number, found.open), (second, 2, true));

    reviewed.review_state = Some(state(None, 2));
    let found = find(&reviewed, Some(&log), None).unwrap();
    assert_eq!(found.number, 2);
    assert!(!found.open);

    let empty = history(&[]);
    assert!(find(&reviewed, Some(&empty), None).is_none());
}

#[test]
fn a_wanted_review_the_history_lacks_is_not_found_unless_it_is_the_open_one() {
    let (old, open) = (review("c1"), review("c2"));
    let log = history(&[requested(&old)]);
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(open.clone()), 5));

    assert!(find(&reviewed, Some(&log), Some(&ReviewId::new())).is_none());
    // The open review the history does not hold yet is the state's, numbered by its rounds.
    let found = find(&reviewed, Some(&log), Some(&open.id)).unwrap();
    assert_eq!(
        (found.review, found.number, found.open),
        (open.clone(), 5, true)
    );
    assert_eq!(found.decision, None);
    // Without a wanted review the history lacking the open one falls back to it too.
    assert_eq!(find(&reviewed, Some(&log), None).unwrap().review, open);
}

#[test]
fn past_reviews_are_listed_newest_first_and_none_without_a_history() {
    let (first, second) = (review("c1"), review("c2"));
    let log = history(&[
        requested(&first),
        closed(&first, ReviewDecision::Changes),
        requested(&second),
    ]);

    let listed = past(Some(&log));
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, second.id);
    assert_eq!(listed[0].number, 2);
    assert_eq!(listed[0].to, "c2");
    assert_eq!(listed[0].decision, None);
    assert_eq!(listed[1].id, first.id);
    assert_eq!(listed[1].number, 1);
    assert_eq!(listed[1].from, "base");
    assert_eq!(
        listed[1].decision,
        Some((ReviewDecision::Changes, Decider::User))
    );
    assert!(past(None).is_empty());
    assert!(past(Some(&history(&[]))).is_empty());
}

#[test]
fn an_orchestrator_has_no_tab() {
    let mut orchestrator = session();
    orchestrator.role = Role::Orchestrator;
    orchestrator.review = ReviewMode::EachUnit;
    orchestrator.review_state = Some(state(None, 1));
    assert!(!has_tab(&orchestrator));
}

#[test]
fn a_session_reviewed_or_with_a_state_has_a_tab() {
    let mut plain = session();
    assert!(!has_tab(&plain));
    plain.review = ReviewMode::AtEnd;
    assert!(has_tab(&plain));
    plain.review = ReviewMode::None;
    plain.review_state = Some(state(None, 1));
    assert!(has_tab(&plain));
}

#[test]
fn a_session_with_an_open_gate_does_not_wait_at_a_review() {
    let mut reviewed = session();
    assert!(!waits_at_review(&reviewed));
    reviewed.review_state = Some(state(None, 1));
    assert!(!waits_at_review(&reviewed));
    reviewed.review_state = Some(state(Some(review("c1")), 1));
    assert!(waits_at_review(&reviewed));

    reviewed.workflow = apply(
        None,
        &WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
            path: "design.md".into(),
        }),
        100,
    );
    assert!(reviewed.workflow.as_ref().unwrap().gate.is_some());
    assert!(!waits_at_review(&reviewed));
}

#[test]
fn a_large_file_starts_folded_and_every_file_of_a_huge_diff() {
    assert_eq!(collapsed_files(&diff_of(&[])), Vec::<bool>::new());
    assert_eq!(
        collapsed_files(&diff_of(&[5_000, 5_001, 1])),
        vec![false, true, false]
    );
    // 20 000 lines in total are not huge, one more are.
    assert_eq!(
        collapsed_files(&diff_of(&[5_000, 5_000, 5_000, 5_000])),
        vec![false; 4]
    );
    assert_eq!(
        collapsed_files(&diff_of(&[5_000, 5_000, 5_000, 4_999, 2])),
        vec![true; 5]
    );
}

#[test]
fn the_note_of_a_mode_is_its_instructions_or_the_off_note() {
    assert_eq!(review_instructions(ReviewMode::None), None);
    assert_eq!(review_note(ReviewMode::None), reviews_off_note());
    assert_eq!(
        reviews_off_note(),
        "<partitur-review>Reviews are off for this session now: do not call request_review.</partitur-review>"
    );
    for mode in [ReviewMode::EachUnit, ReviewMode::AtEnd] {
        let instructions = review_instructions(mode).unwrap();
        assert!(instructions.starts_with("<partitur-review>"));
        assert!(instructions.ends_with("call request_review again.</partitur-review>"));
        assert!(!instructions.contains('\n'), "{instructions}");
        assert_eq!(review_note(mode), instructions);
    }
    assert!(
        review_instructions(ReviewMode::EachUnit)
            .unwrap()
            .starts_with("<partitur-review>Commit each finished")
    );
    assert!(
        review_instructions(ReviewMode::AtEnd)
            .unwrap()
            .starts_with("<partitur-review>When all the work is done and committed")
    );
    assert_ne!(
        review_instructions(ReviewMode::EachUnit),
        review_instructions(ReviewMode::AtEnd)
    );
}

#[test]
fn a_prompt_that_starts_with_the_prefix_asks_for_changes() {
    assert_eq!(REVIEW_CHANGES_PREFIX, "Changes after review: ");
    assert_eq!(
        decision_of_prompt("Changes after review: rename the handler"),
        ReviewDecision::Changes
    );
    assert_eq!(
        decision_of_prompt("Changes after review: "),
        ReviewDecision::Changes
    );
}

#[test]
fn any_other_prompt_supersedes_the_review() {
    for text in [
        "Also: Changes after review: rename the handler",
        "changes after review: rename the handler",
        "Changes after review:rename the handler",
        " Changes after review: rename the handler",
        "",
    ] {
        assert_eq!(
            decision_of_prompt(text),
            ReviewDecision::Superseded,
            "{text:?}"
        );
    }
}

/// The tab's load of `review` of `session` in `scope`, showing `content`.
fn load_of<'a>(
    session: &'a SessionId,
    review: &'a ReviewId,
    scope: &'a ReviewScope,
    content: &'a ReviewContent,
) -> Shown<'a> {
    Shown {
        session,
        review,
        scope,
        content,
    }
}

#[test]
fn the_view_shows_loading_for_a_review_no_load_is_for() {
    let open = review("c2");
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(open.clone()), 1));
    let failed = ReviewContent::Failed("down".into());
    let commit = ReviewScope::Commit("c1".into());
    let loading = |shown: Option<Shown<'_>>| {
        let shows = view(&reviewed, None, shown).unwrap();
        assert_eq!(shows.review, open);
        assert_eq!(
            (shows.scope, shows.content),
            (ReviewScope::Round, ReviewContent::Loading)
        );
        assert!(needs_load(&reviewed, None, shown));
    };

    // No load at all, a load of another session and a load of a review the session does not
    // have all leave the open review shown, loading.
    loading(None);
    let (other, foreign) = (SessionId::new(), ReviewId::new());
    loading(Some(load_of(&other, &open.id, &commit, &failed)));
    loading(Some(load_of(&reviewed.id, &foreign, &commit, &failed)));

    // A load of the review shown shows its scope and content.
    let shown = Some(load_of(&reviewed.id, &open.id, &commit, &failed));
    let loaded = view(&reviewed, None, shown).unwrap();
    assert_eq!(
        (loaded.scope, loaded.content),
        (commit.clone(), failed.clone())
    );
    assert!(!needs_load(&reviewed, None, shown));

    // A session without a review shows no tab, and needs no load.
    let bare = session();
    assert_eq!(view(&bare, None, None), None);
    assert!(!needs_load(&bare, None, None));
}

#[test]
fn the_view_offers_since_approval_only_when_the_open_review_starts_elsewhere() {
    let (first, open) = (review("c1"), review("c2"));
    let log = history(&[
        requested(&first),
        closed(&first, ReviewDecision::Changes),
        requested(&open),
    ]);
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(open.clone()), 2));

    // The approval starts where the open review does.
    let view_now = view(&reviewed, Some(&log), None).unwrap();
    assert!(!view_now.offers_since_approval);
    assert_eq!(view_now.number, 2);
    assert!(view_now.open);
    assert_eq!(view_now.past, past(Some(&log)));

    reviewed.review_state.as_mut().unwrap().approved_start = "a0".into();
    assert!(
        view(&reviewed, Some(&log), None)
            .unwrap()
            .offers_since_approval
    );

    // A review that is no longer open shows its own range only.
    let (scope, content) = (ReviewScope::Round, ReviewContent::Loading);
    let older = view(
        &reviewed,
        Some(&log),
        Some(load_of(&reviewed.id, &first.id, &scope, &content)),
    )
    .unwrap();
    assert_eq!(older.review, first);
    assert!(!older.open);
    assert_eq!(
        older.decision,
        Some((ReviewDecision::Changes, Decider::User))
    );
    assert!(!older.offers_since_approval);
}

#[test]
fn a_review_opened_after_the_load_needs_a_load() {
    let (first, second) = (review("c1"), review("c2"));
    let mut reviewed = session();
    reviewed.review_state = Some(state(Some(first.clone()), 1));
    let (scope, content) = (ReviewScope::Round, ReviewContent::Loading);
    let shown = Some(load_of(&reviewed.id, &first.id, &scope, &content));
    assert!(!needs_load(&reviewed, None, shown));

    // The first review closes and the second opens while the history loads: the load's review
    // is not known, so the open one shows and needs a load.
    reviewed.review_state = Some(state(Some(second.clone()), 2));
    assert!(needs_load(&reviewed, None, shown));
    assert_eq!(view(&reviewed, None, shown).unwrap().review, second);

    // Once the history holds the first, the tab keeps showing the review its load is for.
    let log = history(&[
        requested(&first),
        closed(&first, ReviewDecision::Superseded),
        requested(&second),
    ]);
    assert!(!needs_load(&reviewed, Some(&log), shown));
    assert_eq!(view(&reviewed, Some(&log), shown).unwrap().review, first);
}

#[test]
fn a_start_commit_git_refuses_is_noted_with_the_reason() {
    let error = crate::app::AppError::Git(crate::git::GitError::Unavailable("down".into()));

    assert_eq!(
        start_commit_notice(&error),
        "could not read the start commit: git is unavailable: down"
    );
}

#[test]
fn a_review_of_a_session_is_found_with_the_session() {
    let mut reviewed = session();
    let open = review("tip");
    reviewed.review_state = Some(state(Some(open.clone()), 1));
    let mut sessions = crate::app::sessions::Sessions::default();
    sessions.add(reviewed.clone());

    let (found_session, found) = find_in(&sessions, None, &reviewed.id, None).unwrap();

    assert_eq!(found_session, &reviewed);
    assert_eq!(found.review, open);
    assert!(find_in(&sessions, None, &reviewed.id, Some(&ReviewId::new())).is_none());
    assert!(find_in(&sessions, None, &SessionId::new(), None).is_none());
}

#[test]
fn an_open_review_is_approvable_only_while_the_session_takes_a_prompt() {
    let open = review("tip");

    assert_eq!(approvable(Some(&open), || true), Some(open.id.clone()));
    assert_eq!(approvable(Some(&open), || false), None);
}

#[test]
fn no_open_review_is_approvable_and_the_prompt_is_not_asked_about() {
    assert_eq!(approvable(None, || panic!("asked")), None);
}
