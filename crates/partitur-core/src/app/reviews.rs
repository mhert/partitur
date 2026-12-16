//! What can be asked about the reviews of one session without the app: the instructions a
//! reviewed session gets, the review it waits at, the review the tab shows, its past reviews
//! and which files of a diff start folded.
//!
//! The Review tab is offered for a session that is reviewed or has reviews from before, never
//! for an orchestrator. It shows the review the tab's load is for, else the open one, else the
//! latest. The UI asks [`needs_load`] whether the review shown has a load yet: it may open, or
//! the history that holds it finish loading, while the tab shows. The reviews of a session are
//! listed from its loaded history, newest first.
//!
//! Every function reads a [`Session`], the [`Transcript`] of its history when that is loaded,
//! and values handed in, and answers with a value. The lookup of the session and of its
//! history is the caller's, but for [`find_in`], which finds the session among the sessions
//! too. [`approvable`] tells which open review can be approved now, and
//! [`start_commit_notice`] what a session notes when its start commit could not be read.

use super::AppError;
use super::review_tab::Shown;
use super::sessions::Sessions;
use crate::git::{Diff, FileDiff};
use crate::ids::{ReviewId, SessionId};
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewScope, ReviewState};
use crate::session::Session;
use crate::transcript::{ReviewEvent, Transcript};
use crate::view_model::{PastReview, ReviewContent, ReviewView};
use crate::workflow::Decider;

/// What a user prompt that asks for changes to a reviewed range starts with; a prompt that
/// starts with it closes the open review as [`ReviewDecision::Changes`].
pub const REVIEW_CHANGES_PREFIX: &str = "Changes after review: ";

/// How the user's prompt `text` closes the session's open review: as
/// [`Changes`](ReviewDecision::Changes) when it starts with [`REVIEW_CHANGES_PREFIX`], exactly
/// as written, otherwise as [`Superseded`](ReviewDecision::Superseded).
pub(super) fn decision_of_prompt(text: &str) -> ReviewDecision {
    if text.starts_with(REVIEW_CHANGES_PREFIX) {
        ReviewDecision::Changes
    } else {
        ReviewDecision::Superseded
    }
}

/// The prompt that approving a review sends the agent as the user's message.
pub const REVIEW_APPROVED: &str = "Review approved. Continue.";

/// The answer to a `request_review`, and the content of a Review tab's load, whose git answers
/// do not fit its questions.
pub(super) const UNEXPECTED: &str = "git gave an unexpected answer";

/// A file with more changed lines than this starts folded in the Review tab.
const COLLAPSE_FILE_LINES: usize = 5_000;

/// When the diff has more changed lines than this, every file starts folded.
const COLLAPSE_DIFF_LINES: usize = 20_000;

/// The instructions of a session that reviews after each unit.
const EACH_UNIT_INSTRUCTIONS: &str = "<partitur-review>Commit each finished, coherent piece of work, then call request_review with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

/// The instructions of a session that reviews at the end.
const AT_END_INSTRUCTIONS: &str = "<partitur-review>When all the work is done and committed, call request_review once with a summary and end your turn. Never call it with uncommitted changes. After the user asks for changes, fix them, commit and call request_review again.</partitur-review>";

/// What the next prompt of a session whose reviews were turned off after its instructions
/// went out starts with.
pub(crate) const REVIEWS_OFF_NOTE: &str = "<partitur-review>Reviews are off for this session now: do not call request_review.</partitur-review>";

/// What the next prompt of a session whose review mode changed to `mode` after its
/// instructions went out starts with: the instructions of the new mode, or
/// [`REVIEWS_OFF_NOTE`].
pub(super) fn review_note(mode: ReviewMode) -> &'static str {
    review_instructions(mode).unwrap_or(REVIEWS_OFF_NOTE)
}

/// The instructions a session reviewed as `mode` gets with its first prompt; `None` when it
/// is not reviewed.
#[must_use]
pub fn review_instructions(mode: ReviewMode) -> Option<&'static str> {
    match mode {
        ReviewMode::None => None,
        ReviewMode::EachUnit => Some(EACH_UNIT_INSTRUCTIONS),
        ReviewMode::AtEnd => Some(AT_END_INSTRUCTIONS),
    }
}

/// A review of a session with what the tab shows of it.
pub(super) struct Found {
    /// The review.
    pub(super) review: OpenReview,
    /// Its number among the session's reviews, from 1.
    pub(super) number: u32,
    /// Whether it is the review the session waits for.
    pub(super) open: bool,
    /// How and by whom it closed, `None` while it is open or when the history is not loaded.
    pub(super) decision: Option<(ReviewDecision, Decider)>,
}

/// The review `session` waits for, `None` when none is open.
pub(super) fn open_of(session: &Session) -> Option<&OpenReview> {
    session.review_state.as_ref()?.open.as_ref()
}

/// The session `id` among `sessions` with its review `wanted` (its open one, else its latest,
/// when `None`), as its loaded `history` and its state know it; `None` when either is gone.
pub(super) fn find_in<'a>(
    sessions: &'a Sessions,
    history: Option<&Transcript>,
    id: &SessionId,
    wanted: Option<&ReviewId>,
) -> Option<(&'a Session, Found)> {
    let session = sessions.get(id)?;
    find(session, history, wanted).map(|found| (session, found))
}

/// The id of the `open` review, when it can be approved now: `promptable` says the session
/// takes a user prompt. `promptable` is asked only when a review is open.
pub(super) fn approvable(
    open: Option<&OpenReview>,
    promptable: impl FnOnce() -> bool,
) -> Option<ReviewId> {
    let open = open?;
    promptable().then(|| open.id.clone())
}

/// The notice a session gets when its start commit could not be read for `error`.
pub(super) fn start_commit_notice(error: &AppError) -> String {
    format!("could not read the start commit: {error}")
}

/// The review `wanted` of `session`, or its open one, else its latest; `history` is the
/// session's loaded history, `None` while it loads.
pub(super) fn find(
    session: &Session,
    history: Option<&Transcript>,
    wanted: Option<&ReviewId>,
) -> Option<Found> {
    let state: Option<&ReviewState> = session.review_state.as_ref();
    let open = state.and_then(|state| state.open.as_ref());
    let events = history.map(Transcript::reviews);
    let from_history = events.and_then(|events| {
        let requested: Vec<&OpenReview> = events
            .iter()
            .filter_map(|event| match event {
                ReviewEvent::Requested(review) => Some(review),
                ReviewEvent::Closed { .. } => None,
            })
            .collect();
        // An open review the history does not hold is the state's, found below.
        let index = match (wanted, open) {
            (Some(id), _) => requested.iter().position(|review| review.id == *id)?,
            (None, Some(open)) => requested.iter().position(|review| review.id == open.id)?,
            (None, None) => requested.len().checked_sub(1)?,
        };
        let review = (*requested.get(index)?).clone();
        Some(Found {
            number: number_of(index),
            open: open.is_some_and(|open| open.id == review.id),
            decision: decision_of(events, &review.id),
            review,
        })
    });
    // Without the history (still loading, or not holding the review) only the state's
    // open review is known.
    from_history.or_else(|| {
        let review = open.filter(|open| wanted.is_none_or(|id| *id == open.id))?;
        Some(Found {
            review: review.clone(),
            number: state.map_or(1, |state| state.rounds),
            open: true,
            decision: None,
        })
    })
}

/// Every review of the session whose loaded `history` is given, newest first; none while it
/// loads.
pub(super) fn past(history: Option<&Transcript>) -> Vec<PastReview> {
    let Some(events) = history.map(Transcript::reviews) else {
        return Vec::new();
    };
    let mut past: Vec<PastReview> = events
        .iter()
        .filter_map(|event| match event {
            ReviewEvent::Requested(review) => Some(review),
            ReviewEvent::Closed { .. } => None,
        })
        .enumerate()
        .map(|(index, review)| PastReview {
            id: review.id.clone(),
            number: number_of(index),
            from: review.from.clone(),
            to: review.to.clone(),
            decision: decision_of(events, &review.id),
        })
        .collect();
    past.reverse();
    past
}

/// The Review tab of `session`: the review the tab's load is for, else the open one, else the
/// latest, in the scope loaded; `Loading` in the round's scope while no load is for it. `None`
/// when the session has no review. `shown` is the tab's load, which counts only when it is for
/// `session`.
pub(super) fn view(
    session: &Session,
    history: Option<&Transcript>,
    shown: Option<Shown<'_>>,
) -> Option<ReviewView> {
    let (found, shown) = shown_review(session, history, shown)?;
    let (scope, content) = shown
        .filter(|shown| *shown.review == found.review.id)
        .map_or((ReviewScope::Round, ReviewContent::Loading), |shown| {
            (shown.scope.clone(), shown.content.clone())
        });
    let state = session.review_state.as_ref();
    let offers_since_approval =
        found.open && state.is_some_and(|state| state.approved_start != found.review.from);
    Some(ReviewView {
        number: found.number,
        open: found.open,
        decision: found.decision,
        offers_since_approval,
        past: past(history),
        review: found.review,
        scope,
        content,
    })
}

/// Whether the Review tab of `session` shows a review that no load is for, so it would say
/// `Loading` until one is asked: a review that opened, or a history that finished loading,
/// after the tab last loaded. `shown` is the tab's load, which counts only when it is for
/// `session`.
pub(super) fn needs_load(
    session: &Session,
    history: Option<&Transcript>,
    shown: Option<Shown<'_>>,
) -> bool {
    shown_review(session, history, shown)
        .is_some_and(|(found, shown)| shown.is_none_or(|shown| *shown.review != found.review.id))
}

/// The review the Review tab of `session` shows, with the tab's load `shown` when it is for
/// `session`: the review that load is for, else the open one, else the latest.
fn shown_review<'a>(
    session: &Session,
    history: Option<&Transcript>,
    shown: Option<Shown<'a>>,
) -> Option<(Found, Option<Shown<'a>>)> {
    let shown = shown.filter(|shown| *shown.session == session.id);
    let found = shown
        .and_then(|shown| find(session, history, Some(shown.review)))
        .or_else(|| find(session, history, None))?;
    Some((found, shown))
}

/// Whether `session` has a Review tab: it is reviewed, or it has reviews from before; never
/// an orchestrator, whose mode is only its children's default.
pub(super) fn has_tab(session: &Session) -> bool {
    !session.role.is_orchestrator() && (!session.review.is_none() || session.review_state.is_some())
}

/// Whether `session` waits for the user at a review rather than at a workflow gate: it has an
/// open review and no open gate.
pub(super) fn waits_at_review(session: &Session) -> bool {
    session
        .workflow
        .as_ref()
        .is_none_or(|view| view.gate.is_none())
        && session
            .review_state
            .as_ref()
            .is_some_and(|state| state.open.is_some())
}

/// The number of the review at `index` among a session's reviews: from 1.
fn number_of(index: usize) -> u32 {
    u32::try_from(index).map_or(u32::MAX, |index| index.saturating_add(1))
}

/// How and by whom the review `id` closed, when it did.
fn decision_of(events: &[ReviewEvent], id: &ReviewId) -> Option<(ReviewDecision, Decider)> {
    events.iter().find_map(|event| match event {
        ReviewEvent::Closed {
            id: closed,
            decision,
            decider,
        } if closed == id => Some((*decision, *decider)),
        _ => None,
    })
}

/// Which files of `diff` start folded: the large ones, or all of them when the diff is huge.
pub(super) fn collapsed_files(diff: &Diff) -> Vec<bool> {
    let lines = |file: &FileDiff| file.added.saturating_add(file.removed);
    let total = diff
        .files
        .iter()
        .fold(0_usize, |sum, file| sum.saturating_add(lines(file)));
    let huge = total > COLLAPSE_DIFF_LINES;
    diff.files
        .iter()
        .map(|file| huge || lines(file) > COLLAPSE_FILE_LINES)
        .collect()
}

#[cfg(test)]
mod tests;
