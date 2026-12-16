//! What becomes of the model and effort a session records when its agent reports its options:
//! the value of a category the options hold, [`current_value`], what reapplying one recorded
//! value does, [`reapply`], what reapplying the recorded model and effort does,
//! [`reapplying`], which effort a settled model change leaves, [`settled_effort`], and whether
//! a refused change settles the effort, [`refusal_settles_effort`].
//!
//! These are rules without state over the options the agent reported and the session's record.
//! They say what to send to the agent and what the session records; the router sends.

use super::AppError;
use crate::backend::{ConfigCategory, ConfigOption};
use crate::ids::ConfigValueId;

/// The current value of the first option of `category` in `options`, `None` when no option
/// has the category.
pub(super) fn current_value(
    options: &[ConfigOption],
    category: &ConfigCategory,
) -> Option<ConfigValueId> {
    options
        .iter()
        .find(|option| &option.category == category)
        .map(|option| option.current.clone())
}

/// What reapplying one recorded value does ([`reapply`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reapply {
    /// Nothing is sent; the session records the value.
    Record(Option<ConfigValueId>),
    /// The value is sent to the agent, and the session records it.
    Send(ConfigValueId),
}

impl Reapply {
    /// Whether the value is sent to the agent.
    pub(super) fn sends(&self) -> bool {
        matches!(self, Self::Send(_))
    }
}

/// What reapplying `value`, the session's recorded value of `category`, against the agent's
/// `options` does. Nothing recorded stays nothing. A category the options do not offer keeps
/// `value`. A value the first option of the category does not list is replaced by that
/// option's current value, without telling the agent. A listed value is sent when it differs
/// from the option's current value, and kept without sending when it does not.
pub(super) fn reapply(
    options: &[ConfigOption],
    category: &ConfigCategory,
    value: Option<ConfigValueId>,
) -> Reapply {
    let Some(value) = value else {
        return Reapply::Record(None);
    };
    let Some(option) = options.iter().find(|option| option.category == *category) else {
        return Reapply::Record(Some(value));
    };
    if !option.choices.iter().any(|choice| choice.id == value) {
        return Reapply::Record(Some(option.current.clone()));
    }
    if option.current == value {
        Reapply::Record(Some(value))
    } else {
        Reapply::Send(value)
    }
}

/// What becomes of the recorded effort while the model is reapplied ([`reapplying`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EffortStep {
    /// A model change is on its way: the effort waits for the new model's options and the
    /// session keeps the recorded one.
    Waits(Option<ConfigValueId>),
    /// No model change is on its way: the wait ends and the effort is reapplied.
    Settled(Reapply),
}

/// What reapplying a session's recorded model and effort does ([`reapplying`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reapplying {
    /// What reapplying the model does; it is performed first.
    pub(super) model: Reapply,
    /// What becomes of the effort.
    pub(super) effort: EffortStep,
}

/// What reapplying `model` and `effort`, the values a session records, against the agent's
/// `options` does, `switching` telling whether a model change is on its way already. The model
/// is reapplied ([`reapply`]). The agent lists only the efforts of its current model, so while
/// a model change is on its way, because `switching` says one is or because the model is
/// sent, the effort [waits](EffortStep::Waits) as recorded; otherwise it is
/// [settled](EffortStep::Settled) and reapplied against the same `options`.
///
/// Unlike [`ModelEffort::effort_after`](super::configure::ModelEffort::effort_after), which
/// lets only a new effort wait after a model that was sent, the recorded effort waits here
/// whatever it is, and also while a change is on its way without a model sent now.
pub(super) fn reapplying(
    options: &[ConfigOption],
    model: Option<ConfigValueId>,
    effort: Option<ConfigValueId>,
    switching: bool,
) -> Reapplying {
    let model = reapply(options, &ConfigCategory::Model, model);
    let effort = if switching || model.sends() {
        EffortStep::Waits(effort)
    } else {
        EffortStep::Settled(reapply(options, &ConfigCategory::Effort, effort))
    };
    Reapplying { model, effort }
}

/// What the effort a session records becomes once its agent settled the model. `current` is
/// the current value of the effort option of `options`, the value both callers read with
/// [`current_value`]; `pending` tells whether a model change left the effort waiting. After
/// such a wait, and when `current` is some, the effort the session records, which `recorded`
/// reads, is reapplied against `options` ([`reapply`]); where no effort is recorded, `current`
/// is recorded. Otherwise `current` is recorded. `recorded` is called only after a wait with
/// a `current` effort.
///
/// # Errors
///
/// Returns the error of `recorded`.
pub(super) fn settled_effort(
    pending: bool,
    current: Option<ConfigValueId>,
    options: &[ConfigOption],
    recorded: impl FnOnce() -> Result<Option<ConfigValueId>, AppError>,
) -> Result<Reapply, AppError> {
    if !pending || current.is_none() {
        return Ok(Reapply::Record(current));
    }
    let settled = match reapply(options, &ConfigCategory::Effort, recorded()?) {
        Reapply::Record(value) => Reapply::Record(value.or(current)),
        send @ Reapply::Send(_) => send,
    };
    Ok(settled)
}

/// Whether the agent's refusal of a change of an option of `category` settles the effort too:
/// only a refused model does, which ends the wait of a model change.
pub(super) fn refusal_settles_effort(category: &ConfigCategory) -> bool {
    *category == ConfigCategory::Model
}

#[cfg(test)]
mod tests;
