//! The backend, model, effort and review each row of a proposal's card starts from, what the
//! row offers to pick, and the notes of the suggestions it could not use.
//!
//! A row starts on the backend the proposer suggested when it names a configured backend the
//! project allows, else on the proposer's own (an orchestrator's children on its backend, a
//! proposed sibling on its proposer's), the default backend when that is no longer configured,
//! and the first allowed backend when the project does not allow that one. Its model is the
//! suggested one when the backend offers it; else the proposer's when the row runs on the
//! proposer's backend and the project allows that model; else the backend's first allowed
//! model when the project restricts its models; else the agent's own default. Its effort is
//! the suggested one when the model's reported efforts offer it, else the proposer's when the
//! row runs the proposer's backend and model (not the agent's default) and the model is not
//! reported to offer no efforts, else the agent's default. Its review is the suggested one,
//! else the proposer's.
//!
//! The models a backend offers are the ones the project allows when it restricts them, named
//! as the agent reported them where it did, and otherwise the ones the agent reported within
//! the last day; an allowed model the agent did not report that is the proposer's own on its
//! backend, spelled otherwise, takes the proposer's id. The efforts are always the reported
//! ones. While the models, or the chosen model's efforts, are not known and a background agent
//! of the backend is finding them, the options say they are loading. A project whose rules
//! cannot be read restricts nothing here: its cards cannot be approved until the settings are
//! fixed.
//!
//! All of these are the backends of the machine the proposer's project is on. While that is a
//! host that is not connected there are none, so a row stays on the proposer's own backend and
//! offers no other.
//!
//! A proposal may not suggest what the rules of its project refuse, as
//! [`ProposalRules::refusal`] tells, a model matched through the models its backend reported
//! within the last day ([`ProposalQuery::refused_suggestion`]); of a call's children the first
//! refused one tells why ([`ProposalQuery::refused_children`]), and of the settings proposed for
//! an orchestrator's children too ([`ProposalQuery::refused_settings`]). Each session's proposal
//! tools carry the note of what its project allows them to suggest ([`tool_notes`]).
//!
//! Each is a pure query of [`ProposalQuery`] over shared references to the sessions, the
//! settings and the probes; the time the cached lists are checked against arrives as a value.
//! The notes need no time and are a pure function over the sessions and the settings.

use std::collections::HashMap;

use crate::app::probes::Probes;
use crate::app::sessions::Sessions;
use crate::app::settings::Settings;
use crate::app::tools::suggestion_backend;
use crate::app::{AppError, ChildChoice};
use crate::backend::{ConfigChoice, ProposedChild};
use crate::child_settings::{ChildSettings, ProposedSettings};
use crate::ids::{BackendId, BackendInfo, ConfigValueId, ProjectId, SessionId};
use crate::machine_path::Machine;
use crate::proposal_settings::{
    Inherited, ProposalOptions, ProposalRules, StartSettings, Suggested, configured_backend,
    find_choice,
};
use crate::session::Session;

/// Whether `choices` lists `wanted` as the choice `value` is.
fn listed(choices: Option<&[ConfigChoice]>, wanted: &str, value: Option<&ConfigValueId>) -> bool {
    choices
        .and_then(|choices| find_choice(choices, wanted))
        .is_some_and(|choice| Some(&choice.id) == value)
}

/// The id of the choice in `choices` that `wanted`, if given, names.
pub(crate) fn chosen(
    choices: Option<&[ConfigChoice]>,
    wanted: Option<&str>,
) -> Option<ConfigValueId> {
    find_choice(choices?, wanted?).map(|choice| choice.id.clone())
}

/// The note of the proposal tools of every session of `sessions` and of the warm session
/// `draft` of the new-session sheet, by session: the backends and models its project allows a
/// proposal to suggest, as `settings` hold its rules. A session of a project whose rules cannot
/// be read gets none. The note of a project is made once.
pub(super) fn tool_notes(
    sessions: &Sessions,
    settings: &Settings,
    draft: Option<(&SessionId, &ProjectId)>,
) -> HashMap<SessionId, String> {
    let mut by_project: HashMap<&ProjectId, Option<String>> = HashMap::new();
    let mut notes = HashMap::new();
    let everyone = sessions
        .all()
        .iter()
        .map(|session| (&session.id, &session.project))
        .chain(draft);
    for (session, project) in everyone {
        let note = by_project.entry(project).or_insert_with(|| {
            let machine = sessions.machine_of(project);
            settings
                .proposal_rules(project, machine)
                .ok()
                .map(|rules| rules.note(settings.backends(machine)))
        });
        if let Some(note) = note {
            notes.insert(session.clone(), note.clone());
        }
    }
    notes
}

/// The components the rules about a proposal's rows read, and the time the cached model and
/// effort lists are checked against.
pub(super) struct ProposalQuery<'a> {
    sessions: &'a Sessions,
    settings: &'a Settings,
    probes: &'a Probes,
    now: u64,
}

impl<'a> ProposalQuery<'a> {
    /// The query over `sessions`, `settings` and `probes`, its cached lists checked against
    /// `now`.
    pub(super) fn new(
        sessions: &'a Sessions,
        settings: &'a Settings,
        probes: &'a Probes,
        now: u64,
    ) -> Self {
        Self {
            sessions,
            settings,
            probes,
            now,
        }
    }

    /// The session `id`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no session has this id.
    fn session(&self, id: &SessionId) -> Result<&'a Session, AppError> {
        self.sessions
            .get(id)
            .ok_or_else(|| AppError::UnknownSession(id.clone()))
    }

    /// The machine `session` runs on, whose backends its rows offer.
    fn machine_of(&self, session: &SessionId) -> &'a Machine {
        self.sessions.machine_of_session(session)
    }

    /// The backends configured on the machine `session` runs on.
    fn backends(&self, session: &SessionId) -> &'a [BackendInfo] {
        self.settings.backends(self.machine_of(session))
    }

    /// The backend the children of the orchestrator `session` run on, and the one a session
    /// `session` proposes runs on unless it suggests another: its own when it is configured,
    /// else its machine's default, else, as that machine is not connected, still its own.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    fn child_backend(&self, session: &SessionId) -> Result<BackendId, AppError> {
        let backend = &self.session(session)?.backend;
        let machine = self.machine_of(session);
        if self.settings.has_backend(machine, backend) {
            return Ok(backend.clone());
        }
        Ok(self
            .settings
            .default_backend(machine)
            .unwrap_or(backend)
            .clone())
    }

    /// The models `backend` on `machine` reported, unless that was more than a day before the
    /// query's time.
    fn cached_models(&self, machine: &Machine, backend: &BackendId) -> Option<&'a [ConfigChoice]> {
        self.probes.cached_models(machine, backend, self.now)
    }

    /// The efforts `model` of `backend` on `machine` reported, unless that was more than a day
    /// before the query's time.
    fn cached_efforts(
        &self,
        machine: &Machine,
        backend: &BackendId,
        model: &ConfigValueId,
    ) -> Option<&'a [ConfigChoice]> {
        self.probes
            .cached_efforts(machine, backend, model, self.now)
    }

    /// The settings the row of `child`, proposed by `session`, starts from, as the module
    /// describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub(super) fn proposal_start(
        &self,
        session: &SessionId,
        child: &ProposedChild,
    ) -> Result<StartSettings, AppError> {
        let proposer = self.session(session)?;
        let suggested = &child.suggested;
        let backend = self.row_backend(session, suggested)?;
        let model = self.row_model(session, &backend, suggested, Some(proposer))?;
        let effort = self.row_effort(session, &backend, model.as_ref(), suggested, Some(proposer));
        let review = suggested.review.unwrap_or(proposer.review);
        Ok(StartSettings {
            backend,
            model,
            effort,
            review,
        })
    }

    /// What a row of a card of `session` offers on `backend` running `model`: the allowed
    /// backends, the backend's models and the model's efforts, as the module describes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub(super) fn proposal_options(
        &self,
        session: &SessionId,
        backend: &BackendId,
        model: Option<&ConfigValueId>,
    ) -> Result<ProposalOptions, AppError> {
        let rules = self.rules_of(session)?;
        let backends = rules
            .allowed_backends(self.backends(session))
            .into_iter()
            .cloned()
            .collect();
        let proposer = self.session(session)?;
        let own = proposer
            .model
            .as_ref()
            .filter(|_| proposer.backend == *backend);
        let machine = self.machine_of(session);
        let cached = self.cached_models(machine, backend);
        let (models, agent_default) = match rules.allowed_models(backend) {
            Some(allowed) => {
                let named = allowed
                    .iter()
                    .map(|entry| {
                        cached
                            .and_then(|cached| find_choice(cached, entry))
                            .cloned()
                            .unwrap_or_else(|| ConfigChoice {
                                id: own
                                    .filter(|own| own.as_str().eq_ignore_ascii_case(entry))
                                    .map_or_else(
                                        || ConfigValueId::new(entry.clone()),
                                        Clone::clone,
                                    ),
                                name: entry.clone(),
                            })
                    })
                    .collect();
                (Some(named), false)
            }
            None => (cached.map(<[ConfigChoice]>::to_vec), true),
        };
        let efforts = model
            .and_then(|model| self.cached_efforts(machine, backend, model))
            .map(<[ConfigChoice]>::to_vec);
        let models_loading = models.is_none() && self.probes.finds_models(machine, backend);
        let efforts_loading = efforts.is_none()
            && model.is_some_and(|model| self.probes.finds_efforts(machine, backend, model));
        Ok(ProposalOptions {
            backends,
            models,
            agent_default,
            efforts,
            models_loading,
            efforts_loading,
        })
    }

    /// The notes of the suggestions the row `child` of a card of `session` does not use, in
    /// the order backend, model, effort: each suggested setting the user did not pick whose
    /// value the row does not have, as `asked for model "opus"`. None for an unknown session.
    #[must_use]
    pub(super) fn asked_notes(&self, session: &SessionId, child: &ChildChoice) -> Vec<String> {
        let Ok(options) = self.proposal_options(session, &child.backend, child.model.as_ref())
        else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        let wanted = &child.suggested;
        if let Some(name) = wanted.backend.as_deref().filter(|_| !child.picked.backend) {
            let same = configured_backend(self.backends(session), name)
                .is_some_and(|info| info.id == child.backend);
            if !same {
                notes.push(format!("asked for backend \"{name}\""));
            }
        }
        let rows = [
            (
                "model",
                &wanted.model,
                child.picked.model,
                options.models.as_deref(),
                child.model.as_ref(),
            ),
            (
                "effort",
                &wanted.effort,
                child.picked.effort,
                options.efforts.as_deref(),
                child.effort.as_ref(),
            ),
        ];
        for (setting, wanted, picked, choices, value) in rows {
            if let Some(name) = wanted.as_deref().filter(|_| !picked)
                && !listed(choices, name, value)
            {
                notes.push(format!("asked for {setting} \"{name}\""));
            }
        }
        notes
    }

    /// Which of the backend, model and effort of the row `child` of a card of `session` equal
    /// the ones the proposer records, as [`Inherited`] describes; none for an unknown session.
    /// The recorded values are compared, never what an attached agent offers, so a proposer
    /// that is not attached after a restart compares the same.
    #[must_use]
    pub(super) fn inherited(&self, session: &SessionId, child: &ChildChoice) -> Inherited {
        let Ok(proposer) = self.session(session) else {
            return Inherited::default();
        };
        let backend = child.backend == proposer.backend;
        let model = backend && child.model == proposer.model;
        let effort = model && child.effort == proposer.effort;
        Inherited {
            backend,
            model,
            effort,
        }
    }

    /// The backend the row of the settings card of `child` that suggests `suggested` starts
    /// on: the suggested one when it names a configured backend the project allows, else the
    /// one the child runs once its pending change applies, `current`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    pub(super) fn settings_backend(
        &self,
        child: &SessionId,
        current: &ChildSettings,
        suggested: &Suggested,
    ) -> Result<BackendId, AppError> {
        let rules = self.rules_of(child)?;
        Ok(suggested
            .backend
            .as_deref()
            .and_then(|name| configured_backend(self.backends(child), name))
            .filter(|info| rules.allows_backend(&info.id))
            .map_or_else(|| current.backend.clone(), |info| info.id.clone()))
    }

    /// The model and effort the row of the settings card of `child` on `backend` that
    /// suggests `suggested` starts from, `current` being the settings the child runs once its
    /// pending change applies. The model is chosen as for a split card's row whose proposer
    /// is the child running `current`: the suggested one when the backend offers it, else the
    /// child's on its own backend, else the backend's first allowed model or the agent's
    /// default. The effort is the suggested one when the model's reported efforts offer it;
    /// else, on the child's backend, the child's effort where the model's reported efforts
    /// offer it or are not known yet (and, for the agent's default model, only while the
    /// child runs that too); else the agent's default.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` does not exist.
    pub(super) fn settings_row(
        &self,
        child: &SessionId,
        current: &ChildSettings,
        backend: &BackendId,
        suggested: &Suggested,
    ) -> Result<(Option<ConfigValueId>, Option<ConfigValueId>), AppError> {
        let mut running = self.session(child)?.clone();
        running.backend.clone_from(&current.backend);
        running.model.clone_from(&current.model);
        running.effort.clone_from(&current.effort);
        running.review = current.review;
        let model = self.row_model(child, backend, suggested, Some(&running))?;
        let efforts = model
            .as_ref()
            .and_then(|model| self.cached_efforts(self.machine_of(child), backend, model));
        if let Some(effort) = chosen(efforts, suggested.effort.as_deref()) {
            return Ok((model, Some(effort)));
        }
        let kept = current
            .effort
            .clone()
            .filter(|_| *backend == current.backend)
            .filter(|_| model.is_some() || current.model.is_none())
            .filter(|own| efforts.is_none_or(|efforts| efforts.iter().any(|it| it.id == *own)));
        Ok((model, kept))
    }

    /// The rules of the project of `session`; none when they cannot be read.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub(super) fn rules_of(&self, session: &SessionId) -> Result<ProposalRules, AppError> {
        let project = &self.session(session)?.project;
        Ok(self
            .settings
            .proposal_rules(project, self.machine_of(session))
            .unwrap_or_default())
    }

    /// Why a proposal in `project` may not suggest `suggested`, whose model is meant for
    /// `default` unless it names an allowed backend; `None` when it may, or when the project's
    /// rules cannot be read (the proposal's card then shows why). A model is matched against
    /// the models the backend reported within the last day before the query's time.
    pub(super) fn refused_suggestion(
        &self,
        project: &ProjectId,
        default: &BackendId,
        suggested: &Suggested,
    ) -> Option<String> {
        let machine = self.sessions.machine_of(project);
        let rules = self.settings.proposal_rules(project, machine).ok()?;
        let configured = self.settings.backends(machine);
        rules.refusal(configured, default, suggested, |backend| {
            self.cached_models(machine, backend)
        })
    }

    /// Why `proposer` may not propose `children`: the first refusal of a child's suggestions
    /// by the rules of its project, the model checked against the backend a card's row starts
    /// on unless a child suggests another; `None` when every child may be proposed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `proposer` does not exist.
    pub(super) fn refused_children(
        &self,
        proposer: &SessionId,
        children: &[ProposedChild],
    ) -> Result<Option<String>, AppError> {
        let project = &self.session(proposer)?.project;
        let default = self.default_row_backend(proposer, &self.rules_of(proposer)?)?;
        Ok(children
            .iter()
            .find_map(|child| self.refused_suggestion(project, &default, &child.suggested)))
    }

    /// Why the settings `children` proposed in `project` are refused: the first refusal of a
    /// child's suggestions by the rules of the project, the model checked against the backend
    /// suggested, else the child's own ([`suggestion_backend`]); `None` when every child's may
    /// be proposed.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when a child reached does not exist.
    pub(super) fn refused_settings(
        &self,
        project: &ProjectId,
        children: &[ProposedSettings],
    ) -> Result<Option<String>, AppError> {
        for settings in children {
            let backend = suggestion_backend(self.session(&settings.child)?);
            if let Some(refusal) = self.refused_suggestion(project, backend, &settings.suggested) {
                return Ok(Some(refusal));
            }
        }
        Ok(None)
    }

    /// The backend a row of `session` that suggests `suggested` starts on.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    fn row_backend(
        &self,
        session: &SessionId,
        suggested: &Suggested,
    ) -> Result<BackendId, AppError> {
        let rules = self.rules_of(session)?;
        let wanted = suggested
            .backend
            .as_deref()
            .and_then(|name| configured_backend(self.backends(session), name))
            .filter(|info| rules.allows_backend(&info.id));
        if let Some(info) = wanted {
            return Ok(info.id.clone());
        }
        self.default_row_backend(session, &rules)
    }

    /// The backend a row of `session` starts on when it suggests none the project `rules`
    /// allow: the proposer's own backend for the session's proposals, or the first allowed
    /// backend when the rules do not allow that one.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub(super) fn default_row_backend(
        &self,
        session: &SessionId,
        rules: &ProposalRules,
    ) -> Result<BackendId, AppError> {
        let default = self.child_backend(session)?;
        if rules.allows_backend(&default) {
            return Ok(default);
        }
        Ok(rules
            .allowed_backends(self.backends(session))
            .first()
            .map_or(default, |info| info.id.clone()))
    }

    /// The model a row of a card of `session` on `backend` that suggests `suggested` runs,
    /// following the `proposer`'s model where given.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    pub(super) fn row_model(
        &self,
        session: &SessionId,
        backend: &BackendId,
        suggested: &Suggested,
        proposer: Option<&Session>,
    ) -> Result<Option<ConfigValueId>, AppError> {
        let options = self.proposal_options(session, backend, None)?;
        let models = options.models.as_deref();
        if let Some(model) = chosen(models, suggested.model.as_deref()) {
            return Ok(Some(model));
        }
        if let Some(proposer) = proposer
            && *backend == proposer.backend
            && let Some(own) = &proposer.model
        {
            if options.agent_default {
                return Ok(Some(own.clone()));
            }
            if let Some(model) = chosen(models, Some(own.as_str())) {
                return Ok(Some(model));
            }
        }
        if options.agent_default {
            return Ok(None);
        }
        Ok(models
            .and_then(<[ConfigChoice]>::first)
            .map(|choice| choice.id.clone()))
    }

    /// The effort a row of a card of `session` on `backend` running `model` that suggests
    /// `suggested` runs at, following the `proposer`'s effort where given; the agent's default
    /// when the model is reported to offer no efforts.
    pub(super) fn row_effort(
        &self,
        session: &SessionId,
        backend: &BackendId,
        model: Option<&ConfigValueId>,
        suggested: &Suggested,
        proposer: Option<&Session>,
    ) -> Option<ConfigValueId> {
        let model = model?;
        let efforts = self.cached_efforts(self.machine_of(session), backend, model);
        if let Some(effort) = chosen(efforts, suggested.effort.as_deref()) {
            return Some(effort);
        }
        if efforts.is_some_and(<[ConfigChoice]>::is_empty) {
            return None;
        }
        proposer
            .filter(|proposer| {
                *backend == proposer.backend && proposer.model.as_ref() == Some(model)
            })
            .and_then(|proposer| proposer.effort.clone())
    }
}

#[cfg(test)]
mod tests;
