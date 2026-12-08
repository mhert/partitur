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
