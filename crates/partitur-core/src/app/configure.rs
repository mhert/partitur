//! The card of an orchestrator's proposed settings for its children, and applying the
//! settings the user approved for a child: its backend, model, effort and review mode.
//!
//! Each row of the card starts on the orchestrator's suggestion, else on what the child runs
//! once its pending change applies, as [`App::settings_start`](super::App::settings_start)
//! describes. Approving checks every row before it applies any. A child in a turn keeps its
//! settings pending until the turn ends; otherwise they apply at once, to its agent when one is
//! attached or starting, and onto the session record when none is, which the next agent start
//! then honours.
//!
//! The card reports the rows it shows
//! ([`App::sync_settings_rows`](super::App::sync_settings_rows)) after every change of them,
//! and the probes fetch the model lists of the backend and model each row sets, as they do for
//! a split card's rows, until the proposal is decided or its orchestrator goes.
//!
//! The handlers of the card and of applying settings are in `route/configure.rs`, and the rows
//! the card reported are kept by [`SettingsCards`](super::settings_cards::SettingsCards). This
//! file holds the public types and the pure functions the handlers use: what a child runs,
//! [`effective`] and [`running`], the repository it works in, [`repository_of`], a row of the card,
//! [`start_row`], whether a proposed child gets one, [`has_row`], the check of an approved row,
//! [`row_refusal`], the check of an approval, [`check_approval`], the outcome of a row that changes
//! nothing, [`unchanged_outcome`], the refusal of a move to a backend that is not configured,
//! [`move_refusal`], whether a child has an agent, [`has_agent`], how a new backend reaches a
//! child, [`backend_move`], what a new review mode does, [`review_change`], and what it records,
//! [`new_review`], what a new model and effort differ in, [`model_effort`], and what becomes of the
//! effort, [`ModelEffort::effort_after`], what applying settings to a child in a turn is called,
//! [`IN_TURN_OUTCOME`], whether a switched child keeps its status, [`keeps_status`], whether it
//! holds pending settings, [`holds_pending`], what applying settings is called, [`outcome`], and
//! the texts [`not_applied`], [`applied_line`] and [`switch_notice_for`]. What a child the user
//! approved on a split card starts with is [`child_choices`].
//!
//! It also holds what a model or effort the user picks by hand records, [`picked_by_hand`],
//! whether switching a session's backend is refused or changes anything, [`switches`] and
//! [`switch_changes_nothing`], what a switch of a session's backend with its agent records,
//! [`switched_to`], and what the move of a child without an agent records,
//! [`moved_without_agent`]. The two share the new backend and the start afresh of
//! [`Session::start_afresh`]: the switch forgets the model and effort and moves the pending
//! settings along, the move writes the wanted model and effort and leaves the pending settings
//! to be dropped afterwards.

use super::{AppError, ChildChoice};
use crate::backend::ConfigCategory;
use crate::child_settings::{ChildSettings, ConfigOutcome, ProposedSettings};
use crate::ids::{BackendId, ConfigValueId, RepositoryId, SessionId};
use crate::project::Project;
use crate::proposal_settings::{Picked, Suggested};
use crate::review::ReviewMode;
use crate::session::{Scope, Session, SessionChoices, Status, TitleSource};

/// What the approved `child` starts with, titled as `title_source` says: the backend, model
/// and effort it was approved with when that backend is `configured`, else the `default`
/// backend with its agent's default model and effort, since that agent does not know the ids
/// of the other's; its auto-allow and review as approved.
pub(super) fn child_choices(
    child: &ChildChoice,
    title_source: TitleSource,
    configured: bool,
    default: &BackendId,
) -> SessionChoices {
    let (backend, model, effort) = if configured {
        (
            child.backend.clone(),
            child.model.clone(),
            child.effort.clone(),
        )
    } else {
        (default.clone(), None, None)
    };
    SessionChoices {
        backend,
        model,
        effort,
        auto_allow: child.auto_allow,
        review: child.review,
        title_source,
    }
}

/// Why a settings proposal without a child left to configure cannot be approved.
pub const NO_CHILD_LEFT: &str = "no child left to configure";

/// One row of the card of a settings proposal: a child, what it runs and what the row would
/// set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsChoice {
    /// The child whose settings change.
    pub child: SessionId,
    /// The repository the child works in.
    pub repository: RepositoryId,
    /// The child's title.
    pub title: String,
    /// What the child runs once its pending change applies: the pending settings when it has
    /// some, else its own.
    pub current: ChildSettings,
    /// Whether `current` is a change still pending for the child.
    pub pending: bool,
    /// The settings the row would set, as the user edits them.
    pub settings: ChildSettings,
    /// Whether the child is in a turn, so the change applies when the turn ends.
    pub in_turn: bool,
    /// What the orchestrator suggested for the child.
    pub suggested: Suggested,
    /// Which of backend, model and effort the user picked on the row.
    pub picked: Picked,
    /// Whether the user picked the review on the row.
    pub review_picked: bool,
}

/// The settings `session` runs once its pending change applies: the pending settings when it
/// has some, else its own ([`running`]).
pub(super) fn effective(session: &Session) -> ChildSettings {
    session
        .pending_settings
        .clone()
        .unwrap_or_else(|| running(session))
}

/// The settings `session` runs as its record holds them: its backend, model, effort and review
/// mode, whatever settings are pending.
pub(super) fn running(session: &Session) -> ChildSettings {
    ChildSettings {
        backend: session.backend.clone(),
        model: session.model.clone(),
        effort: session.effort.clone(),
        review: session.review,
    }
}

/// The repository `session` works in: the one its scope names, else, for a session of the
/// whole project, the root folder of the project `project` looks up when that is a repository
/// itself. `project` is called only for a session of the whole project.
///
/// # Errors
///
/// Returns the error of `project`, and [`AppError::InvalidChildren`] when the root folder is no
/// repository.
pub(super) fn repository_of<'a>(
    session: &Session,
    project: impl FnOnce() -> Result<&'a Project, AppError>,
) -> Result<RepositoryId, AppError> {
    if let Scope::Repository(repository) = &session.scope {
        return Ok(repository.clone());
    }
    let child = &session.id;
    project()?
        .repository_of(&session.scope)
        .map(|repository| repository.id.clone())
        .ok_or_else(|| AppError::InvalidChildren(format!("{child} works in no repository")))
}

/// The row of a settings card for the child `session`, which works in `repository`, runs
/// `current` once its pending change applies and is in a turn when `in_turn`: it would set
/// `backend` and the model and effort of `model_effort`, and the review `suggested` names,
/// else the one of `current`. Nothing is picked on it yet.
pub(super) fn start_row(
    session: &Session,
    repository: RepositoryId,
    current: ChildSettings,
    backend: BackendId,
    model_effort: (Option<ConfigValueId>, Option<ConfigValueId>),
    suggested: &Suggested,
    in_turn: bool,
) -> SettingsChoice {
    let (model, effort) = model_effort;
    SettingsChoice {
        child: session.id.clone(),
        repository,
        title: session.title.clone(),
        pending: session.pending_settings.is_some(),
        settings: ChildSettings {
            backend,
            model,
            effort,
            review: suggested.review.unwrap_or(current.review),
        },
        current,
        in_turn,
        suggested: suggested.clone(),
        picked: Picked::default(),
        review_picked: false,
    }
}

/// Whether the proposed child `session`, which exists, gets a row on the settings card: not
/// when it is archived.
pub(super) fn has_row(session: &Session) -> bool {
    session.archived.is_none()
}

/// The outcome of an approved row that gives its child `wanted` when it changes nothing,
/// [`Unchanged`](ConfigOutcome::Unchanged): the child runs `effective`, its settings once its
/// pending change applies, and `wanted` equals them. `None` when the row changes something.
pub(super) fn unchanged_outcome(
    effective: &ChildSettings,
    wanted: &ChildSettings,
) -> Option<ConfigOutcome> {
    (effective == wanted).then_some(ConfigOutcome::Unchanged)
}

/// Why the approved row giving `child` the settings `settings` is refused, `None` when it is
/// not. Checked in this order: `child` is in none of the `proposed` rows, or `earlier`, the
/// approved rows before this one, names it already ([`AppError::InvalidChildren`]); then the
/// child as `session` looks it up, which fails for one that does not exist; then a child that
/// is archived ([`AppError::Archived`]); last, a row that moves the child off the backend its
/// record holds to one that is not `configured` ([`AppError::UnknownBackend`]). `session` is
/// called only after the first two checks pass, and its error becomes the refusal; `configured`
/// is called only for a row that moves the child.
pub(super) fn row_refusal<'a>(
    proposed: &[ProposedSettings],
    earlier: &[(SessionId, ChildSettings)],
    (child, settings): (&SessionId, &ChildSettings),
    session: impl FnOnce() -> Result<&'a Session, AppError>,
    configured: impl FnOnce(&BackendId) -> bool,
) -> Option<AppError> {
    if !proposed.iter().any(|wanted| wanted.child == *child) {
        return Some(AppError::InvalidChildren(format!(
            "{child} is not in the proposal"
        )));
    }
    if earlier.iter().any(|(named, _)| named == child) {
        return Some(AppError::InvalidChildren(format!("{child} is named twice")));
    }
    let session = match session() {
        Ok(session) => session,
        Err(error) => return Some(error),
    };
    if session.archived.is_some() {
        return Some(AppError::Archived(child.clone()));
    }
    move_refusal(&session.backend, &settings.backend, configured)
}

/// Checks approving `rows` of the settings proposal of `orchestrator` before any is applied, in
/// this order: `archived` tells whether the orchestrator is archived
/// ([`AppError::Archived`]); `proposed` looks up the proposal's settings, whose error is the
/// refusal; `rows` may not be empty ([`AppError::InvalidChildren`] with [`NO_CHILD_LEFT`]); last,
/// each row in order as [`row_refusal`] checks it against the rows before it, the first refusal
/// deciding. `session` looks up a row's child and `configured` tells whether a backend is
/// configured. Each step is reached only when the ones before it pass.
///
/// # Errors
///
/// Returns the first refusal, as above.
pub(super) fn check_approval<'a>(
    orchestrator: &SessionId,
    archived: impl FnOnce() -> Result<bool, AppError>,
    proposed: impl FnOnce() -> Result<&'a [ProposedSettings], AppError>,
    rows: &[(SessionId, ChildSettings)],
    session: impl Fn(&SessionId) -> Result<&'a Session, AppError>,
    configured: impl Fn(&BackendId) -> bool,
) -> Result<(), AppError> {
    if archived()? {
        return Err(AppError::Archived(orchestrator.clone()));
    }
    let proposed = proposed()?;
    if rows.is_empty() {
        return Err(AppError::InvalidChildren(NO_CHILD_LEFT.to_owned()));
    }
    for (index, (child, settings)) in rows.iter().enumerate() {
        let earlier = rows.get(..index).unwrap_or_default();
        if let Some(refusal) = row_refusal(
            proposed,
            earlier,
            (child, settings),
            || session(child),
            &configured,
        ) {
            return Err(refusal);
        }
    }
    Ok(())
}

/// What applying settings to a child in a turn is called: they wait as its pending settings,
/// [`AfterTurn`](ConfigOutcome::AfterTurn).
pub(super) const IN_TURN_OUTCOME: ConfigOutcome = ConfigOutcome::AfterTurn;

/// Why moving a child off the backend `recorded` its record holds to `wanted` is refused,
/// `None` when it is not: a move to a backend that is not `configured`
/// ([`AppError::UnknownBackend`]). Staying on `recorded` is never refused, and `configured` is
/// called only for a move.
pub(super) fn move_refusal(
    recorded: &BackendId,
    wanted: &BackendId,
    configured: impl FnOnce(&BackendId) -> bool,
) -> Option<AppError> {
    (recorded != wanted && !configured(wanted)).then(|| AppError::UnknownBackend(wanted.clone()))
}

/// Whether a session has an agent: `attached` tells whether its agent is attached, `starting`
/// whether a request to start one is outstanding. It has one when either is true.
pub(super) fn has_agent(attached: bool, starting: bool) -> bool {
    attached || starting
}

/// What applying settings to a child is called, `has_agent` telling whether it has an agent
/// ([`has_agent`]): [`Applied`](ConfigOutcome::Applied) when it has, else
/// [`Recorded`](ConfigOutcome::Recorded), as only its record changed.
pub(super) fn outcome(has_agent: bool) -> ConfigOutcome {
    if has_agent {
        ConfigOutcome::Applied
    } else {
        ConfigOutcome::Recorded
    }
}

/// Whether `session` holds pending settings, which applying settings to it drops.
pub(super) fn holds_pending(session: &Session) -> bool {
    session.pending_settings.is_some()
}

/// How settings on the backend `wanted` reach a child whose record holds `recorded`
/// ([`backend_move`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackendMove {
    /// The child stays on its backend; its model and effort change there.
    Stay,
    /// The child's agent, attached or starting, switches to the new backend.
    SwitchAgent,
    /// The child has no agent: the new backend is written onto its record.
    SwitchRecord,
}

/// How a child whose record holds the backend `recorded` gets the backend `wanted`, `starting`
/// telling whether its agent is attached or starting: [`Stay`](BackendMove::Stay) when the two
/// are equal, else [`SwitchAgent`](BackendMove::SwitchAgent) when `starting`, else
/// [`SwitchRecord`](BackendMove::SwitchRecord). `Stay` is the answer of
/// [`switch_changes_nothing`] too: both ask whether the two backends are equal.
pub(super) fn backend_move(
    recorded: &BackendId,
    wanted: &BackendId,
    starting: bool,
) -> BackendMove {
    if recorded == wanted {
        BackendMove::Stay
    } else if starting {
        BackendMove::SwitchAgent
    } else {
        BackendMove::SwitchRecord
    }
}

/// Which of its model and effort the user picks for a session by hand ([`picked_by_hand`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HandPick {
    /// The model.
    Model,
    /// The reasoning effort.
    Effort,
}

impl HandPick {
    /// The category of the agent's option the pick sets.
    pub(super) fn category(self) -> ConfigCategory {
        match self {
            Self::Model => ConfigCategory::Model,
            Self::Effort => ConfigCategory::Effort,
        }
    }

    /// The one of `model` and `effort` the pick sets.
    fn of<'a>(
        self,
        model: &'a mut Option<ConfigValueId>,
        effort: &'a mut Option<ConfigValueId>,
    ) -> &'a mut Option<ConfigValueId> {
        match self {
            Self::Model => model,
            Self::Effort => effort,
        }
    }
}

/// Records on `session` the `value` the user picked by hand as its model or effort, as `pick`
/// says: settings an approved proposal keeps pending for it take `value` too when they are for
/// the backend it runs, so the end of its turn does not undo the newer choice, and pending
/// settings for another backend are left alone. The other of model and effort is not touched,
/// neither recorded nor pending.
pub(super) fn picked_by_hand(session: &mut Session, pick: HandPick, value: ConfigValueId) {
    if let Some(pending) = session
        .pending_settings
        .as_mut()
        .filter(|pending| pending.backend == session.backend)
    {
        *pick.of(&mut pending.model, &mut pending.effort) = Some(value.clone());
    }
    *pick.of(&mut session.model, &mut session.effort) = Some(value);
}

/// Whether switching a session to `backend` changes anything, checked in this order: a
/// `backend` that is not `configured` is refused ([`AppError::UnknownBackend`]), then a session
/// `in_turn` ([`AppError::TurnInProgress`]); last, a `session` that runs on `backend` already
/// changes nothing ([`switch_changes_nothing`]). Each is asked only when the ones before pass.
///
/// # Errors
///
/// Returns the refusals above, and what `in_turn` or `session` fails with.
pub(super) fn switches<'a>(
    backend: &BackendId,
    configured: impl FnOnce(&BackendId) -> bool,
    in_turn: impl FnOnce() -> Result<bool, AppError>,
    session: impl FnOnce() -> Result<&'a Session, AppError>,
) -> Result<bool, AppError> {
    if !configured(backend) {
        return Err(AppError::UnknownBackend(backend.clone()));
    }
    if in_turn()? {
        return Err(AppError::TurnInProgress);
    }
    Ok(!switch_changes_nothing(session()?, backend))
}

/// Whether switching `session` to `backend` changes nothing: it runs on `backend` already.
/// [`backend_move`] answers [`Stay`](BackendMove::Stay) for the same comparison.
pub(super) fn switch_changes_nothing(session: &Session, backend: &BackendId) -> bool {
    session.backend == *backend
}

/// Records on `session` that it was switched to `backend` with its agent: it starts afresh
/// ([`Session::start_afresh`]) and the model and effort are forgotten, as their ids mean
/// nothing to `backend`. Settings an approved proposal keeps pending for it take `backend` too,
/// with the agent's default model and effort. A child without an agent that is moved by
/// applying settings is recorded by [`moved_without_agent`].
pub(super) fn switched_to(session: &mut Session, backend: BackendId) {
    if let Some(pending) = session.pending_settings.as_mut() {
        pending.backend = backend.clone();
        pending.model = None;
        pending.effort = None;
    }
    session.backend = backend;
    session.start_afresh();
    session.set_model_effort(None, None);
}

/// Records on `session`, a child without an agent, that applying settings moved it to
/// `backend` with `model` and `effort`: its next agent starts afresh
/// ([`Session::start_afresh`]). Its pending settings are left as they are; the handler drops
/// them afterwards.
pub(super) fn moved_without_agent(
    session: &mut Session,
    backend: BackendId,
    model: Option<ConfigValueId>,
    effort: Option<ConfigValueId>,
) {
    session.backend = backend;
    session.start_afresh();
    session.set_model_effort(model, effort);
}

/// Records on `session` the new review mode `review`, which its next prompt starts with a note
/// of.
pub(super) fn new_review(session: &mut Session, review: ReviewMode) {
    session.review = review;
    session.review_note = true;
}

/// The notice that drops settings which could not be applied for `error`:
/// `settings not applied: <reason>`, the reason being `backend "<id>" is not configured` for
/// [`AppError::UnknownBackend`] and the error's text for any other.
pub(super) fn not_applied(error: &AppError) -> String {
    let why = match error {
        AppError::UnknownBackend(backend) => {
            format!("backend \"{backend}\" is not configured")
        }
        other => other.to_string(),
    };
    format!("settings not applied: {why}")
}

/// The line that tells the orchestrator what the child `session` runs after its pending
/// settings applied, as its record holds them ([`running`]):
/// `settings applied: <backend> · <model> · <effort> · review <mode>`, with
/// `agent default` for a model or effort left to the agent and the mode as the tools spell it.
pub(super) fn applied_line(session: &Session) -> String {
    format!("settings applied: {}", running(session).line())
}

/// The notice in the transcript of a session that switches to `backend`, and of a child without
/// an agent that moves to it, when its transcript `has_entries`: [`switch_notice`]. A transcript
/// without entries gets none, as the new agent forgets nothing.
pub(super) fn switch_notice_for(backend: &BackendId, has_entries: bool) -> Option<String> {
    has_entries.then(|| switch_notice(backend))
}

/// The text of the notice [`switch_notice_for`] answers:
/// `switched to <backend>; the new agent has no memory of earlier turns`.
fn switch_notice(backend: &BackendId) -> String {
    format!("switched to {backend}; the new agent has no memory of earlier turns")
}

/// Whether a child whose agent switched to another backend keeps the status `before` it had.
/// [`WaitingForYou`](Status::WaitingForYou) is kept when `still_waits` says the child still
/// waits for you, as the new agent changes nothing about what it waits for; the router passes
/// whether a proposal of it is undecided or a gate, a question or a review of it is open, and a
/// permission request alone does not count.
/// [`Failed`](Status::Failed) is always kept, as the new agent changes nothing about how the
/// last turn ended. Any other status is never kept; the switch leaves the child
/// [`Idle`](Status::Idle).
/// `still_waits` is called only for `WaitingForYou`.
///
/// # Errors
///
/// Returns the error of `still_waits`.
pub(super) fn keeps_status(
    before: Status,
    still_waits: impl FnOnce() -> Result<bool, AppError>,
) -> Result<bool, AppError> {
    match before {
        Status::WaitingForYou => still_waits(),
        Status::Failed => Ok(true),
        _ => Ok(false),
    }
}

/// What setting a session's review mode does to it ([`review_change`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReviewChange {
    /// The mode is the session's already: nothing changes.
    Nothing,
    /// The mode changes, and the next prompt starts with a note of it.
    Change {
        /// Whether the open review is closed as superseded by the user.
        supersedes: bool,
        /// Whether the session's start commit is read.
        reads_start_commit: bool,
    },
}

/// What setting the review mode of `session` to `review` does, `open` telling whether a review
/// of it is open: [`Nothing`](ReviewChange::Nothing) when `review` is its mode already; else a
/// change that supersedes the open review when `review` turns reviews off and one is `open`,
/// and reads the start commit when `review` is a reviewing mode and `session` has no review
/// state, whatever mode it had before, a change between two reviewing modes included.
pub(super) fn review_change(session: &Session, review: ReviewMode, open: bool) -> ReviewChange {
    if session.review == review {
        return ReviewChange::Nothing;
    }
    ReviewChange::Change {
        supersedes: review.is_none() && open,
        reads_start_commit: !review.is_none() && session.review_state.is_none(),
    }
}

/// What differs between a child's recorded model and effort and the wanted ones, and what
/// would be sent to its agent ([`model_effort`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelEffort {
    /// Whether the wanted model differs from the recorded one.
    pub new_model: bool,
    /// Whether the wanted effort differs from the recorded one.
    pub new_effort: bool,
    /// The model to send: the wanted one when it is new and named and an agent is attached.
    pub send_model: Option<ConfigValueId>,
    /// The effort to send unless the model was sent: the wanted one when it is new and named
    /// and an agent is attached.
    pub send_effort: Option<ConfigValueId>,
}

impl ModelEffort {
    /// Whether neither the model nor the effort is new, so nothing changes.
    pub(super) fn nothing_new(&self) -> bool {
        !self.new_model && !self.new_effort
    }

    /// What becomes of the effort once the model was sent or not, as `model_sent` says: a new
    /// effort [waits](EffortAfter::Waits) for the options of a new model that was sent, as the
    /// options list the old model's efforts until then; otherwise the effort to send is
    /// [sent](EffortAfter::Send), and else [nothing](EffortAfter::Nothing) is.
    ///
    /// Unlike [`choices::reapplying`](super::choices::reapplying), which lets the recorded
    /// effort wait whenever a model goes out or a model change is on its way, only an effort
    /// that differs from the recorded one waits here, and only after a model that was sent.
    pub(super) fn effort_after(&self, model_sent: bool) -> EffortAfter {
        if model_sent && self.new_effort {
            return EffortAfter::Waits;
        }
        self.send_effort
            .clone()
            .map_or(EffortAfter::Nothing, EffortAfter::Send)
    }
}

/// What becomes of a new effort once the model was sent or not ([`ModelEffort::effort_after`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EffortAfter {
    /// It waits for the options of the new model.
    Waits,
    /// It is sent now.
    Send(ConfigValueId),
    /// Nothing is sent.
    Nothing,
}

/// What differs between the model and effort `session` records and the wanted `model` and
/// `effort`, and what would be sent to its agent when one is `attached`; `None` is the agent
/// default, which is never sent.
pub(super) fn model_effort(
    session: &Session,
    model: Option<&ConfigValueId>,
    effort: Option<&ConfigValueId>,
    attached: bool,
) -> ModelEffort {
    let new_model = session.model.as_ref() != model;
    let new_effort = session.effort.as_ref() != effort;
    ModelEffort {
        new_model,
        new_effort,
        send_model: model.filter(|_| new_model && attached).cloned(),
        send_effort: effort.filter(|_| new_effort && attached).cloned(),
    }
}

#[cfg(test)]
mod tests;
