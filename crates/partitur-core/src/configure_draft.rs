//! The undecided settings proposal as the user is editing it on its card: the rows the core
//! [started](App::settings_start), the settings the user picks on each, the rows the card
//! hands to [`App::approve_settings`] and the note that goes with a rejection. The draft holds
//! plain data; what the card shows of it belongs to the UI.

use crate::app::proposal_options::chosen;
use crate::app::{App, ChildChoice, SettingsChoice};
use crate::child_settings::ChildSettings;
use crate::ids::{BackendId, ConfigValueId, SessionId};
use crate::review::ReviewMode;
use crate::session::BranchChoice;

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

    /// Takes in the facts of `fresh`, the rows as the core starts them now: each row takes its
    /// child's current settings, whether they are pending, whether the child is in a turn, its
    /// repository and its title. Of the settings the row sets, the ones the user picked stay;
    /// every other one is taken from `fresh`, which starts it from the orchestrator's
    /// suggestion, else from what the child runs now (another approved change, a change made
    /// in the child's own view or an agent's fallback), so approving the row changes only
    /// what was asked for or picked. A model or effort the user picked stays only while the
    /// row's backend does; a backend that changes under an unpicked row brings its model and
    /// effort along and forgets those picks. A row whose child `fresh` no longer has is
    /// dropped. Returns whether rows were dropped.
    pub fn refresh(&mut self, fresh: &[SettingsChoice]) -> bool {
        let before = self.rows.len();
        self.rows.retain_mut(|row| {
            let Some(now) = fresh.iter().find(|now| now.child == row.child) else {
                return false;
            };
            row.repository.clone_from(&now.repository);
            row.title.clone_from(&now.title);
            row.current.clone_from(&now.current);
            row.pending = now.pending;
            row.in_turn = now.in_turn;
            take_fresh(row, &now.settings);
            true
        });
        self.rows.len() != before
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

    /// Lets the child of the row at `index` be reviewed as `review` says, as the user picked
    /// it.
    pub fn set_review(&mut self, index: usize, review: ReviewMode) {
        if let Some(row) = self.rows.get_mut(index) {
            row.settings.review = review;
            row.review_picked = true;
        }
    }

    /// Takes in what agents reported since the rows started: a suggested model or effort the
    /// user did not pick is taken once its list, as the row's child sees it, offers it, and a
    /// model taken so keeps the effort only where it offers it; as a split card's rows do.
    pub fn settle(&mut self, app: &App) {
        for row in &mut self.rows {
            let Ok(options) = app.proposal_options(&row.child, &row.settings.backend, None) else {
                continue;
            };
            let model = chosen(options.models.as_deref(), row.suggested.model.as_deref());
            if !row.picked.model
                && let Some(model) = model
                && row.settings.model.as_ref() != Some(&model)
            {
                take_model(app, row, Some(model));
            }
            let machine = app.machine_of(&row.child);
            let efforts = row
                .settings
                .model
                .as_ref()
                .and_then(|model| app.cached_efforts(machine, &row.settings.backend, model));
            if !row.picked.effort
                && let Some(effort) = chosen(efforts, row.suggested.effort.as_deref())
            {
                row.settings.effort = Some(effort);
            }
        }
    }

    /// The notes of the suggestions the row at `index` does not use, as a split card's row
    /// shows them (`asked for model "opus"`), with the row's child as the session whose lists
    /// count; none for a row that does not exist.
    #[must_use]
    pub fn notes(&self, app: &App, index: usize) -> Vec<String> {
        let Some(row) = self.rows.get(index) else {
            return Vec::new();
        };
        let choice = ChildChoice {
            repository: row.repository.clone(),
            prompt: String::new(),
            title: row.title.clone(),
            auto_allow: false,
            review: row.settings.review,
            branch: BranchChoice::default(),
            backend: row.settings.backend.clone(),
            model: row.settings.model.clone(),
            effort: row.settings.effort.clone(),
            suggested: row.suggested.clone(),
            picked: row.picked,
        };
        app.asked_notes(&row.child, &choice)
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

/// Lets `row` take from `fresh`, the settings its row starts from now, every setting the user
/// did not pick, as [`ConfigureDraft::refresh`] describes.
fn take_fresh(row: &mut SettingsChoice, fresh: &ChildSettings) {
    let settings = &mut row.settings;
    if !row.picked.backend && settings.backend != fresh.backend {
        settings.backend.clone_from(&fresh.backend);
        row.picked.model = false;
        row.picked.effort = false;
    }
    if settings.backend == fresh.backend && !row.picked.model {
        settings.model.clone_from(&fresh.model);
        if !row.picked.effort {
            settings.effort.clone_from(&fresh.effort);
        }
    }
    if !row.review_picked {
        settings.review = fresh.review;
    }
}

/// Lets `row` run `model`, keeping its effort where the model's reported efforts offer it or
/// are not known yet; the agent's default model keeps none.
fn take_model(app: &App, row: &mut SettingsChoice, model: Option<ConfigValueId>) {
    let machine = app.machine_of(&row.child);
    let efforts = model
        .as_ref()
        .and_then(|model| app.cached_efforts(machine, &row.settings.backend, model));
    let offered = |effort: &ConfigValueId| {
        model.is_some()
            && efforts.is_none_or(|efforts| efforts.iter().any(|choice| choice.id == *effort))
    };
    row.settings.effort = row.settings.effort.take().filter(offered);
    row.settings.model = model;
}

#[cfg(test)]
mod tests;
