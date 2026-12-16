//! The code review of a session's commits: when the user reviews them ([`ReviewMode`]), where
//! the reviews stand ([`ReviewState`]) and the pure fold that moves the starts of the next
//! round and of "since the last approval" when a review closes.
//!
//! A review covers the commits from `from` to `to`. Approving it moves both starts to `to`.
//! Asking for changes, or a review that a newer one replaced, moves only the start of the next
//! round, so the approval range keeps growing until something is approved.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::ReviewId;

/// When the user reviews the commits of a session, chosen when the session is created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    /// The session is not reviewed.
    #[default]
    None,
    /// The agent asks for a review after each unit of work.
    EachUnit,
    /// The agent asks for one review when its work is done.
    AtEnd,
}

impl ReviewMode {
    /// Whether the session is not reviewed.
    #[must_use]
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }

    /// The mode as the tools spell it, the serde form: `none`, `each_unit` or `at_end`.
    #[must_use]
    pub fn value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::EachUnit => "each_unit",
            Self::AtEnd => "at_end",
        }
    }

    /// The text of the mode in the settings.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::EachUnit => "After each unit",
            Self::AtEnd => "At the end",
        }
    }
}

/// A review the user has not decided yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenReview {
    /// Identifies the review.
    pub id: ReviewId,
    /// The commit the reviewed range starts after.
    pub from: String,
    /// The commit the reviewed range ends at.
    pub to: String,
    /// What the agent says the commits do.
    pub summary: String,
    /// When the review was requested, in seconds since the Unix epoch.
    pub requested_at: u64,
    /// Whether history was rewritten since the last review, so `from` is not an ancestor of
    /// `to`.
    pub rewritten: bool,
}

/// Which part of a session's work the Review tab shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReviewScope {
    /// The commits of the review itself.
    #[default]
    Round,
    /// Everything since the last approval.
    SinceApproval,
    /// One commit, by its hash.
    Commit(String),
}

/// How a review ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// The user approved it.
    Approved,
    /// The user asked for changes.
    Changes,
    /// A newer request replaced it before the user decided.
    Superseded,
}

/// Where a session's reviews stand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewState {
    /// The `from` of the next round.
    pub round_start: String,
    /// The `from` of "since the last approval".
    pub approved_start: String,
    /// The review waiting for the user's decision, if any.
    pub open: Option<OpenReview>,
    /// How many reviews were requested, which numbers the next one ("Review N").
    pub rounds: u32,
}

impl ReviewState {
    /// The state of a session whose work starts at the commit `sha`.
    #[must_use]
    pub fn started(sha: String) -> Self {
        Self {
            round_start: sha.clone(),
            approved_start: sha,
            open: None,
            rounds: 0,
        }
    }

    /// Starts `state`, a session's review state, at the commit `sha`, unless a review requested
    /// earlier started it already: that one stays as it is.
    pub(crate) fn start_once(state: &mut Option<Self>, sha: String) {
        state.get_or_insert_with(|| Self::started(sha));
    }

    /// Opens `review` in `state`, a session's review state, which starts at `round_start` first
    /// when the session has none yet.
    pub(crate) fn open_in(state: &mut Option<Self>, round_start: String, review: OpenReview) {
        state
            .get_or_insert_with(|| Self::started(round_start))
            .open(review);
    }

    /// Closes the open review in `state`, a session's review state, as `decision`; a session
    /// without a review state stays without one.
    pub(crate) fn close_in(state: &mut Option<Self>, decision: ReviewDecision) {
        if let Some(state) = state.as_mut() {
            state.close(decision);
        }
    }

    /// Opens `review`, which counts as one more round.
    pub fn open(&mut self, review: OpenReview) {
        self.rounds += 1;
        self.open = Some(review);
    }

    /// Closes the open review as `decision` and returns it; `None` when none was open.
    /// Approving moves both starts to the review's end, any other decision only the next
    /// round's.
    pub fn close(&mut self, decision: ReviewDecision) -> Option<OpenReview> {
        let review = self.open.take()?;
        self.round_start.clone_from(&review.to);
        if decision == ReviewDecision::Approved {
            self.approved_start.clone_from(&review.to);
        }
        Some(review)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn review() -> OpenReview {
        OpenReview {
            id: ReviewId::new(),
            from: "a".into(),
            to: "b".into(),
            summary: "s".into(),
            requested_at: 7,
            rewritten: false,
        }
    }

    fn closed(decision: ReviewDecision) -> ReviewState {
        let mut state = ReviewState::started("a".into());
        let open = review();
        state.open(open.clone());
        assert_eq!(state.open, Some(open.clone()));
        assert_eq!(state.close(decision), Some(open));
        state
    }

    #[test]
    fn approved_moves_both_starts() {
        let state = closed(ReviewDecision::Approved);
        assert_eq!(state.round_start, "b");
        assert_eq!(state.approved_start, "b");
        assert_eq!(state.open, None);
        assert_eq!(state.rounds, 1);
    }

    #[test]
    fn changes_moves_only_the_round_start() {
        let state = closed(ReviewDecision::Changes);
        assert_eq!(state.round_start, "b");
        assert_eq!(state.approved_start, "a");
        assert_eq!(state.open, None);
        assert_eq!(state.rounds, 1);
    }

    #[test]
    fn superseded_counts_like_changes() {
        assert_eq!(
            closed(ReviewDecision::Superseded),
            closed(ReviewDecision::Changes)
        );
    }

    #[test]
    fn close_without_open_returns_none() {
        let mut state = ReviewState::started("a".into());
        let before = state.clone();
        assert_eq!(state.close(ReviewDecision::Approved), None);
        assert_eq!(state, before);
    }

    #[test]
    fn a_review_closes_in_a_state_there_is_and_no_state_is_made() {
        let mut none = None;
        ReviewState::close_in(&mut none, ReviewDecision::Approved);
        assert_eq!(none, None);

        let mut open = ReviewState::started("a".into());
        open.open(review());
        let mut state = Some(open);
        ReviewState::close_in(&mut state, ReviewDecision::Approved);
        assert_eq!(state, Some(closed(ReviewDecision::Approved)));
    }

    #[test]
    fn a_start_commit_starts_a_state_only_where_there_is_none() {
        let mut none = None;
        ReviewState::start_once(&mut none, "a".into());
        assert_eq!(none, Some(ReviewState::started("a".into())));

        let mut opened = ReviewState::started("x".into());
        opened.open(review());
        let mut kept = Some(opened.clone());
        ReviewState::start_once(&mut kept, "a".into());
        assert_eq!(kept, Some(opened));
    }

    #[test]
    fn a_review_opens_in_a_state_started_at_its_round_start_where_there_is_none() {
        let first = review();
        let mut none = None;
        ReviewState::open_in(&mut none, "a".into(), first.clone());
        let mut expected = ReviewState::started("a".into());
        expected.open(first);
        assert_eq!(none, Some(expected));

        let mut later = ReviewState::started("x".into());
        later.round_start = "y".into();
        let mut existing = Some(later.clone());
        let second = review();
        ReviewState::open_in(&mut existing, "a".into(), second.clone());
        later.open(second);
        assert_eq!(existing, Some(later));
    }

    #[test]
    fn started_sets_both_starts() {
        let state = ReviewState::started("a".into());
        assert_eq!(
            (state.round_start.as_str(), state.approved_start.as_str()),
            ("a", "a")
        );
        assert_eq!((state.open.is_none(), state.rounds), (true, 0));
    }

    #[test]
    fn modes_are_labelled_and_none_is_the_default() {
        assert!(ReviewMode::default().is_none());
        assert!(!ReviewMode::EachUnit.is_none());
        assert!(!ReviewMode::AtEnd.is_none());
        assert_eq!(ReviewMode::None.label(), "None");
        assert_eq!(ReviewMode::EachUnit.label(), "After each unit");
        assert_eq!(ReviewMode::AtEnd.label(), "At the end");
    }

    #[test]
    fn a_modes_value_is_its_serde_spelling() {
        for mode in [ReviewMode::None, ReviewMode::EachUnit, ReviewMode::AtEnd] {
            assert_eq!(
                serde_json::to_value(mode).unwrap(),
                serde_json::Value::from(mode.value())
            );
        }
        assert_eq!(ReviewMode::EachUnit.value(), "each_unit");
    }
}
