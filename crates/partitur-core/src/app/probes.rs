//! The background agent sessions ("probes") that find the models and efforts a proposal card's
//! rows need. The app derives this demand itself, each as a [`ModelDemand`], from the rows of
//! every undecided proposal a card checked (through [`App::check_split`] or
//! [`App::recheck_split`]) whose proposer still exists: the row's backend, the proposer's
//! project, the row's repository and model. The current session's proposals come first, then
//! the others in a fixed order, and a row on a backend that is not configured is left out. A
//! check that fails keeps the rows of the last one that succeeded; the rows stay demanded while
//! the approval is in flight, until the proposal is decided or superseded or its proposer goes.
//! The app syncs the probes with that demand at the end of every public method that can change
//! it or the cache: a card's check, a decision, a newer proposal, a deletion, a selection and
//! every backend event. The cards of undecided settings proposals are a second source: the
//! rows each last reported through [`App::sync_settings_rows`] come after the split cards' rows
//! and in the same order, each wanting the backend and model it sets, from a probe in the row's
//! child's repository, until the proposal is decided or its orchestrator goes. The open
//! settings dialog's project pages are a third source: each configured backend a page whose
//! file was read shows a block for wants its models, never efforts, from a probe in the
//! project's first repository; the dialog's opening and closing, the answers of its files and
//! a project's closing sync the probes too. A failed probe is
//! forgotten once the dialog closes, so reopening it retries, unless a card row still wants
//! that backend. The rows of a card whose proposer's project is closed want nothing; they stay
//! saved and want their models again at the next sync once the project is open.
//!
//! A backend some row wants gets at most one probe. It is started when the backend's models are
//! not in the cache, or when the efforts of a model a row of it runs are not: a project that
//! restricts a backend's models lists them from its settings, but their efforts still come from
//! the agent. A probe is a new session of the backend with the plain session's tools, in the
//! folder of the repository of the first row that wants it; a row whose folder cannot be found
//! starts none. Once its agent answers, the cache has what the agent reported, and the probe is
//! ready when its agent offers a model option; an agent that offers none can find nothing, so it
//! is closed at once and the probe is failed. A ready probe that waits for no answer is switched
//! to the first model a row wants whose efforts the cache lacks and that this probe was not
//! switched to before, one model at a time, so it asks for each model at most once. The agent's
//! next options end that wait and fill the cache under the model the agent reports, and the
//! agent's rejection of a change of its model option ends it too. An agent that never answers a
//! switch keeps that model's efforts loading as long as the probe lives.
//!
//! The cache forgets what it was told after a day, and a ready probe reports nothing unasked.
//! So a ready probe that waits for no answer, whose agent answered its create more than a day
//! ago and whose backend would start a probe again, is closed and a fresh one started in its
//! place; it asks again for each model the rows want, at most once a day.
//!
//! A probe is finding a backend's models while it starts or is ready; it is finding a model's
//! efforts in the same states as long as it was not switched to that model before or waits for
//! the answer to that switch.
//!
//! A probe whose backend no row wants any more is closed, unless its agent never started or
//! already stopped. A probe whose create or model switch cannot be queued, whose create fails
//! or whose connection closes is failed: it is not started again while its backend stays
//! wanted, and once nothing wants it the failure is forgotten, so a later want starts a fresh
//! probe. A probe closed or forgotten is remembered as deleted, so its late events are ignored.
//!
//! A probe never enters the session list, the store, the tool notes, the tree or the error bar:
//! its events reach it before any other handling, after the cache took the options they
//! report, and none of them fails. Every other event of a probe is ignored.

use std::collections::{HashMap, HashSet};

use super::{App, AppError};
use crate::backend::{
    AgentUpdate, Backend, BackendEvent, ConfigCategory, ConfigOption, SessionSetup,
};
use crate::ids::{BackendId, ConfigId, ConfigValueId, ProjectId, RepositoryId, SessionId};
use crate::proposal_settings::{CACHE_TTL, ModelCache};
use crate::session::Scope;
use crate::tool_call::ToolRole;

#[cfg(test)]
mod tests;

/// What wants a backend's model lists: an undecided row of a checked proposal card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelDemand {
    /// The backend whose lists are wanted.
    pub(super) backend: BackendId,
    /// The project of the probe that finds them.
    pub(super) project: ProjectId,
    /// The repository of `project` whose folder the probe runs in.
    pub(super) repository: RepositoryId,
    /// The model whose efforts are wanted; `None` when only the models are.
    pub(super) model: Option<ConfigValueId>,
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
    /// The models the probe was switched to, answered or not.
    asked: HashSet<ConfigValueId>,
}

/// How far a probe got.
#[derive(Debug, PartialEq, Eq)]
enum Phase {
    /// Its create is on its way.
    Starting,
    /// Its agent answered and offers a model option.
    Ready {
        /// The agent's model option.
        model: ConfigId,
        /// The model it was switched to and whose options it waits for.
        asking: Option<ConfigValueId>,
        /// When its agent answered its create.
        since: u64,
    },
    /// It could not start, it stopped, its agent offers no model option, or a model switch
    /// could not be queued.
    Failed {
        /// Whether its agent still runs, so closing it is up to the app.
        open: bool,
    },
}

/// The id of the model option among `config`.
fn model_option(config: &[ConfigOption]) -> Option<ConfigId> {
    config
        .iter()
        .find(|option| option.category == ConfigCategory::Model)
        .map(|option| option.id.clone())
}

impl Probe {
    /// Whether the probe's agent was started and has not stopped.
    fn open(&self) -> bool {
        self.phase != Phase::Failed { open: false }
    }

    /// Whether the probe is finding its backend's models, as the module describes.
    fn finds_models(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Ready { .. })
    }

    /// Whether the probe is finding the efforts of `wanted`, as the module describes.
    fn finds_efforts(&self, wanted: &ConfigValueId) -> bool {
        match &self.phase {
            Phase::Starting => true,
            Phase::Ready { asking, .. } => {
                !self.asked.contains(wanted) || asking.as_ref() == Some(wanted)
            }
            Phase::Failed { .. } => false,
        }
    }

    /// Whether the probe is ready, waits for no answer and its agent answered its create
    /// more than [`CACHE_TTL`] before `now`, so what it reported may have left the cache.
    fn stale(&self, now: u64) -> bool {
        matches!(
            self.phase,
            Phase::Ready { asking: None, since, .. } if now.saturating_sub(since) > CACHE_TTL
        )
    }

    /// Applies `event` of the probe at `now`, as the module describes, and returns whether
    /// its agent is to be closed at once: it answered its create with no model option.
    fn apply(&mut self, event: BackendEvent, now: u64) -> bool {
        match event {
            BackendEvent::SessionCreated { config, .. } => {
                let Some(model) = model_option(&config) else {
                    self.phase = Phase::Failed { open: false };
                    return true;
                };
                self.phase = Phase::Ready {
                    model,
                    asking: None,
                    since: now,
                };
            }
            BackendEvent::Update {
                update: AgentUpdate::ConfigOptions(options),
                ..
            } => {
                if let Phase::Ready { model, asking, .. } = &mut self.phase {
                    if let Some(id) = model_option(&options) {
                        *model = id;
                    }
                    *asking = None;
                }
            }
            BackendEvent::Update {
                update: AgentUpdate::ConfigRejected { option, .. },
                ..
            } => {
                if let Phase::Ready { model, asking, .. } = &mut self.phase
                    && *model == option
                {
                    *asking = None;
                }
            }
            BackendEvent::RequestFailed { .. } | BackendEvent::SessionClosed { .. } => {
                self.phase = Phase::Failed { open: false };
            }
            BackendEvent::Update { .. } | BackendEvent::SessionLoaded { .. } => {}
        }
        false
    }

    /// Switches the probe of `backend`, when it is ready and waits for no answer, through
    /// `port` to the first model of `demand` whose efforts `cache` lacks at `now` and that it
    /// was not switched to before; a switch that cannot be queued fails it.
    fn ask(
        &mut self,
        backend: &BackendId,
        demand: &[ModelDemand],
        port: &dyn Backend,
        cache: &ModelCache,
        now: u64,
    ) {
        let Phase::Ready {
            model: option,
            asking: asking @ None,
            ..
        } = &mut self.phase
        else {
            return;
        };
        let asked = &mut self.asked;
        let Some(model) = demand
            .iter()
            .filter(|wanted| wanted.backend == *backend)
            .filter_map(|wanted| wanted.model.as_ref())
            .find(|model| cache.efforts(backend, model, now).is_none() && !asked.contains(*model))
            .cloned()
        else {
            return;
        };
        match port.set_config(self.id.clone(), option, &model) {
            Ok(()) => {
                asked.insert(model.clone());
                *asking = Some(model);
            }
            Err(_) => self.phase = Phase::Failed { open: true },
        }
    }
}

impl App {
    /// Starts, asks and closes the probes for what wants model lists now, as the module
    /// describes.
    pub(super) fn sync_probes(&mut self) {
        let demand = self.model_demand();
        self.sync_to(&demand);
    }

    /// What wants model lists now, in the order the module describes.
    fn model_demand(&self) -> Vec<ModelDemand> {
        let mut demand = self.card_demand();
        demand.extend(self.settings_card_demand());
        demand.extend(self.settings_demand());
        demand
    }

    /// Starts, asks and closes the probes for `demand`, as the module describes.
    fn sync_to(&mut self, demand: &[ModelDemand]) {
        let unwanted: Vec<BackendId> = self
            .probes
            .keys()
            .filter(|backend| !demand.iter().any(|wanted| wanted.backend == **backend))
            .cloned()
            .collect();
        for backend in unwanted {
            self.drop_probe(&backend);
        }
        let now = self.clock.now();
        for wanted in demand {
            let stale = self
                .probes
                .get(&wanted.backend)
                .map(|probe| probe.stale(now));
            if stale == Some(true) && self.needs_probe(&wanted.backend, demand) {
                self.drop_probe(&wanted.backend);
                self.start_probe(wanted);
            } else if let Some(probe) = self.probes.get_mut(&wanted.backend) {
                probe.ask(
                    &wanted.backend,
                    demand,
                    &*self.backend,
                    &self.model_cache,
                    now,
                );
            } else if self.needs_probe(&wanted.backend, demand) {
                self.start_probe(wanted);
            }
        }
    }

    /// Closes `backend`'s probe, unless its agent never started or already stopped, and
    /// forgets it, remembering it as deleted.
    fn drop_probe(&mut self, backend: &BackendId) {
        if let Some(probe) = self.probes.remove(backend) {
            if probe.open() {
                self.backend.close_session(probe.id.clone()).ok();
            }
            self.deleted.insert(probe.id);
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
        let now = self.clock.now();
        let session = super::event_session(&event);
        let probe = self
            .probes
            .values_mut()
            .find(|probe| probe.id == *session)
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        if probe.apply(event, now) {
            self.backend.close_session(probe.id.clone()).ok();
        }
        Ok(())
    }

    /// Whether `backend`'s probe is finding its models, as the module describes.
    pub(super) fn probe_finds_models(&self, backend: &BackendId) -> bool {
        self.probes.get(backend).is_some_and(Probe::finds_models)
    }

    /// Whether `backend`'s probe is finding the efforts of `model`, as the module describes.
    pub(super) fn probe_finds_efforts(&self, backend: &BackendId, model: &ConfigValueId) -> bool {
        self.probes
            .get(backend)
            .is_some_and(|probe| probe.finds_efforts(model))
    }

    /// Whether the cache lacks `backend`'s models, or the efforts of a model `demand` wants
    /// on it.
    fn needs_probe(&self, backend: &BackendId, demand: &[ModelDemand]) -> bool {
        self.cached_models(backend).is_none()
            || demand
                .iter()
                .filter(|wanted| wanted.backend == *backend)
                .filter_map(|wanted| wanted.model.as_ref())
                .any(|model| self.cached_efforts(backend, model).is_none())
    }

    /// Starts the probe of `demand`'s backend in the folder of its repository, unless that
    /// folder cannot be found; a create that cannot be queued fails it.
    fn start_probe(&mut self, demand: &ModelDemand) {
        let scope = Scope::Repository(demand.repository.clone());
        let Ok(folder) = self.working_directory(&demand.project, &scope) else {
            return;
        };
        let id = SessionId::new();
        let request = self.next_request();
        let phase = match self.backend.new_session(
            request,
            id.clone(),
            &demand.backend,
            &folder,
            SessionSetup::for_role(ToolRole::Plain),
        ) {
            Ok(()) => Phase::Starting,
            Err(_) => Phase::Failed { open: false },
        };
        self.probes.insert(
            demand.backend.clone(),
            Probe {
                id,
                phase,
                asked: HashSet::new(),
            },
        );
    }
}
