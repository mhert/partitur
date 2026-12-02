//! The background agent sessions ("probes") that find the models and efforts a proposal card's
//! rows need. The UI tells the app on every sync of the open cards which rows are undecided,
//! each as a [`ProbeWant`]: the proposer, the row's backend, repository and model.
//!
//! A backend some row wants gets at most one probe. It is started when the backend's models are
//! not in the cache, or when the efforts of a model a row of it runs are not: a project that
//! restricts a backend's models lists them from its settings, but their efforts still come from
//! the agent. A probe is a new session of the backend with the plain session's tools, in the
//! folder of the repository of the first row that wants it; a row whose folder cannot be found
//! starts none. Once its agent answers, the probe is ready and the cache has what the agent
//! reported. A ready probe that waits for no answer is switched to the first model a row wants
//! whose efforts the cache lacks and that this probe was not refused, one model at a time. The
//! agent's next options end that wait and fill the cache; a rejection ends it too, and the
//! probe is refused the rejected model from then on.
//!
//! A probe whose backend no row wants any more is closed. A probe whose create or model switch
//! cannot be queued, whose create fails or whose connection closes is failed: it is not started
//! again while its backend stays wanted, and once nothing wants it the failure is forgotten, so
//! a later want starts a fresh probe. A probe closed or forgotten is remembered as deleted, so
//! its late events are ignored.
//!
//! A probe never enters the session list, the store, the tool notes, the tree or the error bar:
//! its events reach it before any other handling, after the cache took the options they
//! report, and none of them fails. Every other event of a probe is ignored.

use std::collections::{HashMap, HashSet};

use super::{App, AppError};
use crate::backend::{AgentUpdate, Backend, BackendEvent, ConfigCategory, ConfigOption};
use crate::ids::{BackendId, ConfigId, ConfigValueId, RepositoryId, SessionId};
use crate::proposal_settings::ModelCache;
use crate::session::Scope;
use crate::tool_call::ToolRole;

#[cfg(test)]
mod tests;

/// An undecided row of a proposal's card that may want a probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeWant {
    /// The proposer whose card has the row.
    pub session: SessionId,
    /// The backend the row runs on.
    pub backend: BackendId,
    /// The row's repository, the probe's folder.
    pub repository: RepositoryId,
    /// The model the row runs; `None` for the agent's default.
    pub model: Option<ConfigValueId>,
}

/// The probes, by backend.
pub(super) type Probes = HashMap<BackendId, Probe>;

/// One backend's probe.
#[derive(Debug)]
pub(super) struct Probe {
    /// The probe's session id, which no session of the app has.
    id: SessionId,
    /// How far the probe got.
    phase: Phase,
    /// The models the agent refused to switch to.
    refused: HashSet<ConfigValueId>,
}

/// How far a probe got.
#[derive(Debug, PartialEq, Eq)]
enum Phase {
    /// Its create is on its way.
    Starting,
    /// Its agent answered.
    Ready {
        /// The agent's model option, `None` when it offers none.
        model: Option<ConfigId>,
        /// The model it was switched to and whose options it waits for.
        asking: Option<ConfigValueId>,
    },
    /// It could not start, or it stopped.
    Failed,
}

/// The id of the model option among `config`.
fn model_option(config: &[ConfigOption]) -> Option<ConfigId> {
    config
        .iter()
        .find(|option| option.category == ConfigCategory::Model)
        .map(|option| option.id.clone())
}

impl Probe {
    /// Whether the probe is starting or ready.
    fn live(&self) -> bool {
        self.phase != Phase::Failed
    }

    /// Applies `event` of the probe, as the module describes.
    fn apply(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::SessionCreated { config, .. } => {
                self.phase = Phase::Ready {
                    model: model_option(&config),
                    asking: None,
                };
            }
            BackendEvent::Update {
                update: AgentUpdate::ConfigOptions(options),
                ..
            } => {
                if let Phase::Ready { model, asking } = &mut self.phase {
                    if let Some(id) = model_option(&options) {
                        *model = Some(id);
                    }
                    *asking = None;
                }
            }
            BackendEvent::Update {
                update: AgentUpdate::ConfigRejected { value, .. },
                ..
            } => {
                if let Phase::Ready { asking, .. } = &mut self.phase {
                    *asking = None;
                }
                self.refused.insert(value);
            }
            BackendEvent::RequestFailed { .. } | BackendEvent::SessionClosed { .. } => {
                self.phase = Phase::Failed;
            }
            BackendEvent::Update { .. } | BackendEvent::SessionLoaded { .. } => {}
        }
    }

    /// Switches the probe of `backend`, when it is ready and waits for no answer, through
    /// `port` to the first model of `wants` whose efforts `cache` lacks at `now` and that it
    /// was not refused; a switch that cannot be queued fails it.
    fn ask(
        &mut self,
        backend: &BackendId,
        wants: &[ProbeWant],
        port: &dyn Backend,
        cache: &ModelCache,
        now: u64,
    ) {
        let Phase::Ready {
            model: Some(option),
            asking: asking @ None,
        } = &mut self.phase
        else {
            return;
        };
        let refused = &self.refused;
        let Some(model) = wants
            .iter()
            .filter(|want| want.backend == *backend)
            .filter_map(|want| want.model.as_ref())
            .find(|model| cache.efforts(backend, model, now).is_none() && !refused.contains(*model))
            .cloned()
        else {
            return;
        };
        match port.set_config(self.id.clone(), option, &model) {
            Ok(()) => *asking = Some(model),
            Err(_) => self.phase = Phase::Failed,
        }
    }
}

impl App {
    /// Starts, asks and closes the probes for `wants`, every undecided row of the open cards,
    /// as the module describes.
    pub fn sync_probes(&mut self, wants: &[ProbeWant]) {
        let unwanted: Vec<BackendId> = self
            .probes
            .keys()
            .filter(|backend| !wants.iter().any(|want| want.backend == **backend))
            .cloned()
            .collect();
        for backend in unwanted {
            if let Some(probe) = self.probes.remove(&backend) {
                if probe.live() {
                    self.backend.close_session(probe.id.clone()).ok();
                }
                self.deleted.insert(probe.id);
            }
        }
        let now = self.clock.now();
        for want in wants {
            if let Some(probe) = self.probes.get_mut(&want.backend) {
                probe.ask(&want.backend, wants, &*self.backend, &self.model_cache, now);
            } else if self.needs_probe(&want.backend, wants) {
                self.start_probe(want);
            }
        }
    }

    /// Whether `session` is a probe's.
    pub(super) fn is_probe(&self, session: &SessionId) -> bool {
        self.probe_backend_of(session).is_some()
    }

    /// The backend the probe `session` runs on, `None` when it is no probe's.
    pub(super) fn probe_backend_of(&self, session: &SessionId) -> Option<&BackendId> {
        self.probes
            .iter()
            .find(|(_, probe)| probe.id == *session)
            .map(|(backend, _)| backend)
    }

    /// Applies `event` of a probe, as the module describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the event's session is no probe's.
    pub(super) fn probe_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        let session = super::event_session(&event);
        let probe = self
            .probes
            .values_mut()
            .find(|probe| probe.id == *session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        probe.apply(event);
        Ok(())
    }

    /// Whether `backend` has a probe that is starting or ready.
    pub(super) fn probe_live(&self, backend: &BackendId) -> bool {
        self.probes.get(backend).is_some_and(Probe::live)
    }

    /// Whether `backend`'s probe was refused `model`.
    pub(super) fn probe_refused(&self, backend: &BackendId, model: &ConfigValueId) -> bool {
        self.probes
            .get(backend)
            .is_some_and(|probe| probe.refused.contains(model))
    }

    /// Whether the cache lacks `backend`'s models, or the efforts of a model a row of `wants`
    /// runs on it.
    fn needs_probe(&self, backend: &BackendId, wants: &[ProbeWant]) -> bool {
        self.cached_models(backend).is_none()
            || wants
                .iter()
                .filter(|want| want.backend == *backend)
                .filter_map(|want| want.model.as_ref())
                .any(|model| self.cached_efforts(backend, model).is_none())
    }

    /// Starts the probe of `want`'s backend in the folder of its repository, unless that
    /// folder cannot be found; a create that cannot be queued fails it.
    fn start_probe(&mut self, want: &ProbeWant) {
        let Ok(project) = self
            .session(&want.session)
            .map(|session| session.project.clone())
        else {
            return;
        };
        let scope = Scope::Repository(want.repository.clone());
        let Ok(folder) = self.working_directory(&project, &scope) else {
            return;
        };
        let id = SessionId::new();
        let request = self.next_request();
        let phase = match self.backend.new_session(
            request,
            id.clone(),
            &want.backend,
            &folder,
            ToolRole::Plain,
        ) {
            Ok(()) => Phase::Starting,
            Err(_) => Phase::Failed,
        };
        self.probes.insert(
            want.backend.clone(),
            Probe {
                id,
                phase,
                refused: HashSet::new(),
            },
        );
    }
}
