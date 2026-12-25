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
//! A backend is the one of a machine, that of the wanting row's project: backends of the same name
//! on two machines have a probe and cached lists each. When a host is lost, its probes are gone
//! with their agents, so they are dropped without a close, and what the cache has of its backends
//! stays.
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
//!
//! The probes see no port and no clock. They are handed the time in Unix seconds and, with each
//! demand, the folder its probe would start in; they draw their request ids from [`Ids`] and return
//! [`ProbeEffect`]s, which the router in `app/route/probes.rs` performs in order. A create or a
//! model switch the backend refuses is handed back through [`Probes::refused`]. The probes also
//! keep the cache of the models and efforts every agent reported; the backend and machine whose
//! cache takes the options a session reports is [`reporting_backend`], and the options an event
//! reports are [`reported_options`].
//!
//! [`App::check_split`]: super::App::check_split
//! [`App::recheck_split`]: super::App::recheck_split
//! [`App::sync_settings_rows`]: super::App::sync_settings_rows

use std::collections::{HashMap, HashSet};

use super::AppError;
use super::ids::Ids;
use crate::backend::{AgentUpdate, BackendEvent, ConfigCategory, ConfigChoice, ConfigOption};
use crate::ids::{
    BackendId, ConfigId, ConfigValueId, HostId, ProjectId, RepositoryId, RequestId, SessionId,
};
use crate::machine_path::{Machine, MachinePath};
use crate::proposal_settings::{CACHE_TTL, ModelCache};

#[cfg(test)]
mod tests;

/// A backend and the machine whose configuration has it.
pub(super) type MachineBackend = (Machine, BackendId);

/// The backend whose cache takes the options a session reports: the one its probe runs on when
/// `probe` finds one, else the one the new-session sheet's warm session runs on when `draft`
/// finds one, else the one `session` finds in the session's record, `None` when none finds one.
/// Each lookup is made only when the ones before it found nothing.
pub(super) fn reporting_backend<B>(
    probe: impl FnOnce() -> Option<B>,
    draft: impl FnOnce() -> Option<B>,
    session: impl FnOnce() -> Option<B>,
) -> Option<B> {
    probe().or_else(draft).or_else(session)
}

/// The options `event` reports for its session: those a created or loaded session is offered
/// and those an agent's [`ConfigOptions`](AgentUpdate::ConfigOptions) update reports; `None`
/// for any other event.
pub(super) fn reported_options(event: &BackendEvent) -> Option<&[ConfigOption]> {
    match event {
        BackendEvent::SessionCreated { config, .. }
        | BackendEvent::SessionLoaded { config, .. } => Some(config),
        BackendEvent::Update {
            update: AgentUpdate::ConfigOptions(options),
            ..
        } => Some(options),
        _ => None,
    }
}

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

/// A demand with the machine of its project, whose backend is wanted, and the folder a probe for
/// it would start in, `None` when it cannot be resolved.
pub(super) struct Wanted {
    /// What wants the lists.
    pub(super) demand: ModelDemand,
    /// The machine the demand's project is on.
    pub(super) machine: Machine,
    /// The folder of the demand's repository, `None` when it cannot be found.
    pub(super) folder: Option<MachinePath>,
}

impl Wanted {
    /// Whether it is `backend` that is wanted.
    fn is_for(&self, (machine, backend): &MachineBackend) -> bool {
        self.machine == *machine && self.demand.backend == *backend
    }
}

/// What the probes ask to happen outside them, in the order they return them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProbeEffect {
    /// Create the probe's session on `backend` in `folder`, with the plain session's tools.
    Start {
        /// The request the create is made under.
        request: RequestId,
        /// The probe's session.
        session: SessionId,
        /// The backend the probe runs on.
        backend: BackendId,
        /// The folder the probe runs in.
        folder: MachinePath,
    },
    /// Switch the probe's model option to `model`.
    SetModel {
        /// The probe's session.
        session: SessionId,
        /// The agent's model option.
        option: ConfigId,
        /// The model to switch to.
        model: ConfigValueId,
    },
    /// Close the probe's session; a close that cannot be queued is ignored.
    Close {
        /// The probe's session.
        session: SessionId,
    },
    /// The probe's session is gone for good; events for it are to be ignored from now on.
    Dropped {
        /// The probe's session.
        session: SessionId,
    },
}

/// The probes, by machine and backend, and the cache of what the agents reported.
#[derive(Debug, Default)]
pub(super) struct Probes {
    /// Each backend's probe.
    by_backend: HashMap<MachineBackend, Probe>,
    /// The models and efforts the agents reported while they ran.
    cache: ModelCache,
}

/// One backend's probe.
#[derive(Debug)]
struct Probe {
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
            BackendEvent::Update { .. }
            | BackendEvent::SessionLoaded { .. }
            | BackendEvent::ToolReported { .. } => {}
        }
        false
    }

    /// The switch of the probe of the backend `key`, when it is ready and waits for no answer,
    /// to the first model `wanted` wants whose efforts `cache` lacks at `now` and that it was
    /// not switched to before. The model counts as asked, for good, and as waited for until its
    /// options arrive. [`Probes::refused`] does not undo that: it only fails the probe.
    fn ask(
        &mut self,
        key: &MachineBackend,
        wanted: &[Wanted],
        cache: &ModelCache,
        now: u64,
    ) -> Option<ProbeEffect> {
        let Phase::Ready {
            model: option,
            asking: asking @ None,
            ..
        } = &mut self.phase
        else {
            return None;
        };
        let asked = &mut self.asked;
        let (machine, backend) = key;
        let model = wanted
            .iter()
            .filter(|want| want.is_for(key))
            .filter_map(|want| want.demand.model.as_ref())
            .find(|model| {
                cache.efforts(machine, backend, model, now).is_none() && !asked.contains(*model)
            })
            .cloned()?;
        asked.insert(model.clone());
        *asking = Some(model.clone());
        Some(ProbeEffect::SetModel {
            session: self.id.clone(),
            option: option.clone(),
            model,
        })
    }
}

impl Probes {
    /// No probes and an empty cache.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Starts, asks and closes the probes for `wanted` at `now`, as the module describes. The
    /// effects come in the order the backend is to get them: first the probes no demand wants
    /// any more, then one pass over `wanted`. A probe started is starting until
    /// [`Probes::refused`] says its create could not be queued.
    pub(super) fn sync(&mut self, wanted: &[Wanted], ids: &mut Ids, now: u64) -> Vec<ProbeEffect> {
        let mut effects = Vec::new();
        let unwanted: Vec<MachineBackend> = self
            .by_backend
            .keys()
            .filter(|key| !wanted.iter().any(|want| want.is_for(key)))
            .cloned()
            .collect();
        for key in unwanted {
            self.drop_probe(&key, &mut effects);
        }
        for want in wanted {
            let key = (want.machine.clone(), want.demand.backend.clone());
            let stale = self.by_backend.get(&key).map(|probe| probe.stale(now));
            if stale == Some(true) && self.needs_probe(&key, wanted, now) {
                self.drop_probe(&key, &mut effects);
                self.start(key, want, ids, &mut effects);
            } else if let Some(probe) = self.by_backend.get_mut(&key) {
                effects.extend(probe.ask(&key, wanted, &self.cache, now));
            } else if self.needs_probe(&key, wanted, now) {
                self.start(key, want, ids, &mut effects);
            }
        }
        effects
    }

    /// Drops the probes of `host`, whose agents ended with the connection to it, so none is
    /// closed.
    pub(super) fn host_lost(&mut self, host: &HostId) -> Vec<ProbeEffect> {
        self.by_backend
            .extract_if(|(machine, _), _| matches!(machine, Machine::Host(at) if at == host))
            .map(|(_, probe)| ProbeEffect::Dropped { session: probe.id })
            .collect()
    }

    /// The backend refused `effect`: a create fails its probe, which never started, and a model
    /// switch fails its probe, whose agent still runs. A refused close, and an effect of a probe
    /// that is gone, change nothing.
    pub(super) fn refused(&mut self, effect: &ProbeEffect) {
        match effect {
            ProbeEffect::Start { session, .. } => {
                if let Some(probe) = self.probe_mut(session) {
                    probe.phase = Phase::Failed { open: false };
                }
            }
            ProbeEffect::SetModel { session, .. } => {
                if let Some(probe) = self.probe_mut(session) {
                    probe.phase = Phase::Failed { open: true };
                }
            }
            // The router does not report a refused close or a dropped effect.
            ProbeEffect::Close { .. } | ProbeEffect::Dropped { .. } => {}
        }
    }

    /// Applies `event` of a probe at `now`, as the module describes, and returns the close of
    /// a probe whose agent answered its create with no model option.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the event's session is no probe's.
    pub(super) fn event(
        &mut self,
        event: BackendEvent,
        now: u64,
    ) -> Result<Vec<ProbeEffect>, AppError> {
        let session = super::event_session(&event).clone();
        let Some(probe) = self.probe_mut(&session) else {
            return Err(AppError::UnknownSession(session));
        };
        if probe.apply(event, now) {
            return Ok(vec![ProbeEffect::Close { session }]);
        }
        Ok(Vec::new())
    }

    /// Whether `session` is a probe's.
    pub(super) fn is_probe(&self, session: &SessionId) -> bool {
        self.backend_of(session).is_some()
    }

    /// The backend the probe `session` runs on and its machine, `None` when it is no probe's.
    pub(super) fn backend_of(&self, session: &SessionId) -> Option<&MachineBackend> {
        self.by_backend
            .iter()
            .find(|(_, probe)| probe.id == *session)
            .map(|(backend, _)| backend)
    }

    /// Whether the probe of `backend` on `machine` is finding its models, as the module
    /// describes.
    pub(super) fn finds_models(&self, machine: &Machine, backend: &BackendId) -> bool {
        self.probe_of(machine, backend)
            .is_some_and(Probe::finds_models)
    }

    /// Whether the probe of `backend` on `machine` is finding the efforts of `model`, as the
    /// module describes.
    pub(super) fn finds_efforts(
        &self,
        machine: &Machine,
        backend: &BackendId,
        model: &ConfigValueId,
    ) -> bool {
        self.probe_of(machine, backend)
            .is_some_and(|probe| probe.finds_efforts(model))
    }

    /// The models `backend` on `machine` reported, unless that is more than a day before `now`.
    pub(super) fn cached_models(
        &self,
        machine: &Machine,
        backend: &BackendId,
        now: u64,
    ) -> Option<&[ConfigChoice]> {
        self.cache.models(machine, backend, now)
    }

    /// The efforts `model` of `backend` on `machine` reported, unless that is more than a day
    /// before `now`.
    pub(super) fn cached_efforts(
        &self,
        machine: &Machine,
        backend: &BackendId,
        model: &ConfigValueId,
        now: u64,
    ) -> Option<&[ConfigChoice]> {
        self.cache.efforts(machine, backend, model, now)
    }

    /// Remembers the models and efforts `options` of an agent of `backend` on `machine` report,
    /// as heard at `now`.
    pub(super) fn remember(
        &mut self,
        machine: &Machine,
        backend: &BackendId,
        options: &[ConfigOption],
        now: u64,
    ) {
        self.cache.record(machine, backend, options, now);
    }

    /// The probe of `backend` on `machine`.
    fn probe_of(&self, machine: &Machine, backend: &BackendId) -> Option<&Probe> {
        self.by_backend.get(&(machine.clone(), backend.clone()))
    }

    /// The probe whose session is `session`.
    fn probe_mut(&mut self, session: &SessionId) -> Option<&mut Probe> {
        self.by_backend
            .values_mut()
            .find(|probe| probe.id == *session)
    }

    /// Closes the probe of the backend `key`, unless its agent never started or already
    /// stopped, and forgets it, adding the effects to `effects`.
    fn drop_probe(&mut self, key: &MachineBackend, effects: &mut Vec<ProbeEffect>) {
        if let Some(probe) = self.by_backend.remove(key) {
            if probe.open() {
                effects.push(ProbeEffect::Close {
                    session: probe.id.clone(),
                });
            }
            effects.push(ProbeEffect::Dropped { session: probe.id });
        }
    }

    /// Whether the cache lacks the models of the backend `key` at `now`, or the efforts of a
    /// model `wanted` wants on it.
    fn needs_probe(&self, key: &MachineBackend, wanted: &[Wanted], now: u64) -> bool {
        let (machine, backend) = key;
        self.cache.models(machine, backend, now).is_none()
            || wanted
                .iter()
                .filter(|want| want.is_for(key))
                .filter_map(|want| want.demand.model.as_ref())
                .any(|model| self.cache.efforts(machine, backend, model, now).is_none())
    }

    /// Starts the probe of `key`, `want`'s backend, in the folder of `want`, unless that folder
    /// cannot be found, adding the create to `effects`.
    fn start(
        &mut self,
        key: MachineBackend,
        want: &Wanted,
        ids: &mut Ids,
        effects: &mut Vec<ProbeEffect>,
    ) {
        let Some(folder) = &want.folder else {
            return;
        };
        let id = ids.session();
        let request = ids.request();
        self.by_backend.insert(
            key,
            Probe {
                id: id.clone(),
                phase: Phase::Starting,
                asked: HashSet::new(),
            },
        );
        effects.push(ProbeEffect::Start {
            request,
            session: id,
            backend: want.demand.backend.clone(),
            folder: folder.clone(),
        });
    }
}
