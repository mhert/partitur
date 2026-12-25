//! Routes the reads of a proposal's rows: builds a [`ProposalQuery`] with the clock read once
//! and answers from it, as [the module of the query](crate::app::proposal_options) describes.

use crate::app::proposal_options::ProposalQuery;
use crate::app::{App, AppError, ChildChoice};
use crate::backend::ProposedChild;
use crate::child_settings::ChildSettings;
use crate::ids::{BackendId, ConfigValueId, ProjectId, SessionId};
use crate::proposal_settings::{
    Inherited, ProposalOptions, ProposalRules, StartSettings, Suggested,
};
use crate::session::Session;

impl App {
    /// The rules about a proposal's rows, over the components they read, its cached lists
    /// checked against the clock read once now.
    pub(in crate::app) fn proposal_query(&self) -> ProposalQuery<'_> {
        ProposalQuery::new(
            &self.sessions,
            &self.settings,
            &self.probes,
            self.clock.now(),
        )
    }

    /// The settings the row of `child`, proposed by `session`, starts from.
    ///
    /// The row starts on the backend the proposer suggested when it names a configured backend
    /// the project allows, else on the proposer's own (an orchestrator's children on its
    /// backend, a proposed sibling on its proposer's), the default backend when that is no
    /// longer configured, and the first allowed backend when the project does not allow that
    /// one. Its model is the suggested one when the backend offers it; else the proposer's when
    /// the row runs on the proposer's backend and the project allows that model; else the
    /// backend's first allowed model when the project restricts its models; else the agent's
    /// own default. Its effort is the suggested one when the model's reported efforts offer
    /// it, else the proposer's when the row runs the proposer's backend and model (not the
    /// agent's default) and the model is not reported to offer no efforts, else the agent's
    /// default. Its review is the suggested one, else the proposer's. A project whose rules
    /// cannot be read restricts nothing here.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub fn proposal_start(
        &self,
        session: &SessionId,
        child: &ProposedChild,
    ) -> Result<StartSettings, AppError> {
        self.proposal_query().proposal_start(session, child)
    }

    /// What a row of a card of `session` offers on `backend` running `model`: the allowed
    /// backends, the backend's models and the model's efforts.
    ///
    /// The models are the ones the project allows when it restricts them, named as the agent
    /// reported them where it did, and otherwise the ones the agent reported within the last
    /// day; an allowed model the agent did not report that is the proposer's own on its
    /// backend, spelled otherwise, takes the proposer's id. The efforts are always the reported
    /// ones. While the models, or the efforts of `model`, are not known and a background agent
    /// of the backend is finding them, the options say they are loading. A project whose rules
    /// cannot be read restricts nothing here.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub fn proposal_options(
        &self,
        session: &SessionId,
        backend: &BackendId,
        model: Option<&ConfigValueId>,
    ) -> Result<ProposalOptions, AppError> {
        self.proposal_query()
            .proposal_options(session, backend, model)
    }

    /// The notes of the suggestions the row `child` of a card of `session` does not use, in
    /// the order backend, model, effort: each suggested setting the user did not pick whose
    /// value the row does not have, as `asked for model "opus"`. None for an unknown session.
    #[must_use]
    pub fn asked_notes(&self, session: &SessionId, child: &ChildChoice) -> Vec<String> {
        self.proposal_query().asked_notes(session, child)
    }

    /// Which of the backend, model and effort of the row `child` of a card of `session` equal
    /// the ones the proposer records, as [`Inherited`] describes; none for an unknown session.
    /// The recorded values are compared, never what an attached agent offers, so a proposer
    /// that is not attached after a restart compares the same.
    #[must_use]
    pub fn inherited(&self, session: &SessionId, child: &ChildChoice) -> Inherited {
        self.proposal_query().inherited(session, child)
    }

    /// [`Settings::proposal_rules`](crate::app::settings::Settings::proposal_rules) of `project`
    /// on the machine it is on.
    pub(crate) fn proposal_rules(&self, project: &ProjectId) -> Result<ProposalRules, String> {
        self.settings
            .proposal_rules(project, self.sessions.machine_of(project))
    }

    /// [`ProposalQuery::settings_row`].
    pub(crate) fn settings_row(
        &self,
        child: &SessionId,
        current: &ChildSettings,
        backend: &BackendId,
        suggested: &Suggested,
    ) -> Result<(Option<ConfigValueId>, Option<ConfigValueId>), AppError> {
        self.proposal_query()
            .settings_row(child, current, backend, suggested)
    }

    /// [`ProposalQuery::row_model`].
    pub(crate) fn row_model(
        &self,
        session: &SessionId,
        backend: &BackendId,
        suggested: &Suggested,
        proposer: Option<&Session>,
    ) -> Result<Option<ConfigValueId>, AppError> {
        self.proposal_query()
            .row_model(session, backend, suggested, proposer)
    }

    /// [`ProposalQuery::row_effort`].
    pub(crate) fn row_effort(
        &self,
        session: &SessionId,
        backend: &BackendId,
        model: Option<&ConfigValueId>,
        suggested: &Suggested,
        proposer: Option<&Session>,
    ) -> Option<ConfigValueId> {
        self.proposal_query()
            .row_effort(session, backend, model, suggested, proposer)
    }
}
