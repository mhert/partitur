//! Routes the probes: works out what wants model lists and the folder of each want, hands them
//! to [`Probes`] with the time, performs the effects it returns on the backend, and hands back
//! what the backend refused.
//!
//! [`Probes`]: crate::app::probes::Probes

use crate::app::probes::{ModelDemand, ProbeEffect, Wanted};
use crate::app::{App, AppError};
use crate::backend::{BackendEvent, SessionSetup};
use crate::ids::{BackendId, ConfigValueId, SessionId};
use crate::session::Scope;
use crate::tool_call::ToolRole;

impl App {
    /// Starts, asks and closes the probes for what wants model lists now, as
    /// [the module](crate::app::probes) describes.
    pub(in crate::app) fn sync_probes(&mut self) {
        let wanted: Vec<Wanted> = self
            .model_demand()
            .into_iter()
            .map(|demand| {
                let scope = Scope::Repository(demand.repository.clone());
                let folder = self.working_directory(&demand.project, &scope).ok();
                Wanted { demand, folder }
            })
            .collect();
        let now = self.clock.now();
        let effects = self.probes.sync(&wanted, &mut self.ids, now);
        self.perform_probes(effects);
    }

    /// What wants model lists now, in the order [the module](crate::app::probes) describes.
    fn model_demand(&self) -> Vec<ModelDemand> {
        let mut demand = self.card_demand();
        demand.extend(self.settings_card_demand());
        demand.extend(self.settings_demand());
        demand
    }

    /// Whether `session` is a probe's.
    pub(in crate::app) fn is_probe(&self, session: &SessionId) -> bool {
        self.probes.is_probe(session)
    }

    /// The backend the probe `session` runs on, `None` when it is no probe's.
    pub(in crate::app) fn probe_backend_of(&self, session: &SessionId) -> Option<&BackendId> {
        self.probes.backend_of(session)
    }

    /// Applies `event` of a probe, as [the module](crate::app::probes) describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the event's session is no probe's.
    pub(in crate::app) fn probe_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        let now = self.clock.now();
        let effects = self.probes.event(event, now)?;
        self.perform_probes(effects);
        Ok(())
    }

    /// Whether `backend`'s probe is finding its models, as [the module](crate::app::probes)
    /// describes.
    pub(in crate::app) fn probe_finds_models(&self, backend: &BackendId) -> bool {
        self.probes.finds_models(backend)
    }

    /// Whether `backend`'s probe is finding the efforts of `model`, as
    /// [the module](crate::app::probes) describes.
    pub(in crate::app) fn probe_finds_efforts(
        &self,
        backend: &BackendId,
        model: &ConfigValueId,
    ) -> bool {
        self.probes.finds_efforts(backend, model)
    }

    /// Performs each effect of the probes on the backend, in order: a create of a session with
    /// the plain session's tools, a model switch, a close, and a probe gone for good is
    /// remembered as deleted. A create or a switch the backend refuses is handed back to the
    /// probes; a refused close is ignored.
    fn perform_probes(&mut self, effects: Vec<ProbeEffect>) {
        for effect in effects {
            let queued = match &effect {
                ProbeEffect::Start {
                    request,
                    session,
                    backend,
                    folder,
                } => self.backend.new_session(
                    *request,
                    session.clone(),
                    backend,
                    folder,
                    SessionSetup::for_role(ToolRole::Plain),
                ),
                ProbeEffect::SetModel {
                    session,
                    option,
                    model,
                } => self.backend.set_config(session.clone(), option, model),
                ProbeEffect::Close { session } => {
                    self.backend.close_session(session.clone()).ok();
                    Ok(())
                }
                ProbeEffect::Dropped { session } => {
                    self.sessions.mark_deleted(session.clone());
                    Ok(())
                }
            };
            if queued.is_err() {
                self.probes.refused(&effect);
            }
        }
    }
}

#[cfg(test)]
mod tests;
