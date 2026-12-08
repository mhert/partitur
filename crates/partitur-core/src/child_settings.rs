//! The settings of a running child session that its orchestrator proposes to change, and the
//! user's decision on them.

use serde::{Deserialize, Serialize};

use crate::ids::{BackendId, ConfigValueId, SessionId};
use crate::proposal_settings::Suggested;
use crate::review::ReviewMode;

/// The backend, model, effort and review mode a child session runs with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChildSettings {
    /// The backend that runs the session.
    pub backend: BackendId,
    /// The model, `None` for the backend's own default.
    pub model: Option<ConfigValueId>,
    /// The effort, `None` for the backend's own default.
    pub effort: Option<ConfigValueId>,
    /// When the session's commits are reviewed.
    pub review: ReviewMode,
}

impl ChildSettings {
    /// The settings on one line, as the orchestrator and the Env tab read them:
    /// `<backend> · <model> · <effort> · review <mode>`, with `agent default` for a model or
    /// effort left to the agent and the mode as the tools spell it.
    #[must_use]
    pub fn line(&self) -> String {
        let named = |value: Option<&ConfigValueId>| {
            value.map_or_else(|| "agent default".to_owned(), ToString::to_string)
        };
        format!(
            "{} · {} · {} · review {}",
            self.backend,
            named(self.model.as_ref()),
            named(self.effort.as_ref()),
            self.review.value()
        )
    }
}

/// New settings the orchestrator proposes for one child. Only the settings it suggested are
/// set; the git fields of [`Suggested`] stay `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposedSettings {
    /// The child whose settings are to change.
    pub child: SessionId,
    /// The settings the orchestrator suggested.
    #[serde(default, flatten)]
    pub suggested: Suggested,
}

/// How an approved settings change reached its child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigOutcome {
    /// The child's agent took the settings right away.
    Applied,
    /// The child was not running; the settings are recorded for its next start.
    Recorded,
    /// The child is mid-turn; the settings apply when the turn ends.
    AfterTurn,
    /// The settings equal the ones the child runs once its pending change applies; nothing
    /// changed.
    Unchanged,
}

impl ConfigOutcome {
    /// What the outcome says on the orchestrator's wake prompt and the decided card:
    /// `applied`, `recorded; takes effect when it next starts`, `applies when its turn ends`
    /// or `unchanged`.
    #[must_use]
    pub fn words(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Recorded => "recorded; takes effect when it next starts",
            Self::AfterTurn => "applies when its turn ends",
            Self::Unchanged => "unchanged",
        }
    }
}

/// One child whose settings the user approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredChild {
    /// The child.
    pub child: SessionId,
    /// The child's title when the user approved.
    pub title: String,
    /// The settings the user approved.
    pub settings: ChildSettings,
    /// How the settings reached the child.
    pub outcome: ConfigOutcome,
}

#[cfg(test)]
mod tests;
