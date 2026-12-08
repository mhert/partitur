//! The undecided settings proposal as the user is editing it on its card: the rows the core
//! [started](App::settings_start), the settings the user picks on each, the rows the card
//! hands to [`App::approve_settings`] and the note that goes with a rejection. The draft holds
//! plain data; what the card shows of it belongs to the UI.

use crate::app::{App, SettingsChoice};
use crate::child_settings::ChildSettings;
use crate::ids::{BackendId, ConfigValueId, SessionId};
use crate::review::ReviewMode;

/// An undecided settings proposal as the user is editing it on its card.
#[derive(Debug)]
pub struct ConfigureDraft {
    /// One row per child, in the proposal's order.
    rows: Vec<SettingsChoice>,
    /// The note that goes to the orchestrator with a rejection, as typed.
    pub note: String,
}

impl ConfigureDraft {
    /// A draft of the rows `choices`, as the core started them, without a note.
    #[must_use]
    pub fn from_choices(choices: Vec<SettingsChoice>) -> Self {
        Self {
            rows: choices,
            note: String::new(),
        }
    }

    /// The rows, in order.
    #[must_use]
    pub fn rows(&self) -> &[SettingsChoice] {
        &self.rows
    }

    /// Moves the row at `index` to `backend`, as the user picked it: its model and effort
    /// start again from what the orchestrator suggested, else from the child's own where the
    /// backend is the one the child runs, else from the backend's first allowed model (where
    /// the project restricts them) and the agent's default.
    pub fn set_backend(&mut self, app: &App, index: usize, backend: BackendId) {
        let Some(row) = self.rows.get_mut(index) else {
            return;
        };
        let (model, effort) = app
            .settings_row(&row.child, &row.current, &backend, &row.suggested)
            .unwrap_or_default();
        row.settings.backend = backend;
        row.settings.model = model;
        row.settings.effort = effort;
        row.picked.backend = true;
    }

    /// Lets the row at `index` run `model`, as the user picked it; its effort stays where the
    /// model's reported efforts offer it or are not known yet, else is the agent's default.
    pub fn set_model(&mut self, app: &App, index: usize, model: Option<ConfigValueId>) {
        if let Some(row) = self.rows.get_mut(index) {
            take_model(app, row, model);
            row.picked.model = true;
        }
    }

    /// Lets the row at `index` run at `effort`, as the user picked it.
    pub fn set_effort(&mut self, index: usize, effort: Option<ConfigValueId>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.settings.effort = effort;
            row.picked.effort = true;
        }
    }

    /// Lets the child of the row at `index` be reviewed as `review` says.
    pub fn set_review(&mut self, index: usize, review: ReviewMode) {
        if let Some(row) = self.rows.get_mut(index) {
            row.settings.review = review;
        }
    }

    /// The rows to approve: each child with the settings its row sets.
    #[must_use]
    pub fn choices(&self) -> Vec<(SessionId, ChildSettings)> {
        self.rows
            .iter()
            .map(|row| (row.child.clone(), row.settings.clone()))
            .collect()
    }

    /// The note to send with a rejection; none when it is blank.
    #[must_use]
    pub fn rejection_note(&self) -> Option<String> {
        let note = self.note.trim();
        (!note.is_empty()).then(|| note.to_owned())
    }
}

/// Lets `row` run `model`, keeping its effort where the model's reported efforts offer it or
/// are not known yet; the agent's default model keeps none.
fn take_model(app: &App, row: &mut SettingsChoice, model: Option<ConfigValueId>) {
    let efforts = model
        .as_ref()
        .and_then(|model| app.cached_efforts(&row.settings.backend, model));
    let offered = |effort: &ConfigValueId| {
        model.is_some()
            && efforts.is_none_or(|efforts| efforts.iter().any(|choice| choice.id == *effort))
    };
    row.settings.effort = row.settings.effort.take().filter(offered);
    row.settings.model = model;
}

#[cfg(test)]
mod tests;
