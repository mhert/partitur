//! The hidden sessions ("checkers") that judge the commands an orchestrator's allowlist did not
//! pass.
//!
//! Each orchestrator has at most one checker: a session of the backend the `command_check_model`
//! setting names, opened in the checker's role, which offers it no tools. A check of a command
//! starts the orchestrator's checker when it has none, or when it has one on another backend or
//! model, which is then closed first and hands its checks over to the new one. Checks wait their
//! turn: one runs at a time, and the others are queued in the order they came.
//!
//! Once the agent answers the create, the checker looks for the model among the choices of the
//! agent's model option. When the agent does not offer it, the checker is unavailable: that is
//! reported once, every queued check has failed, and the checker is closed. Otherwise it is
//! switched to the model, and the first queued check is prompted. A check that is prompted
//! gathers the agent's text as its reply until the turn ends; a turn that ends normally is
//! decided by [`read_answer`] on the reply, and a check whose turn ends otherwise or fails has
//! failed. Then the next queued check is prompted. Every permission request of the checker is
//! rejected: it may do nothing.
//!
//! A check that runs [`CHECK_TIMEOUT`] seconds or longer is cancelled and timed out. What the
//! agent still says in the cancelled turn is ignored, and the next check is prompted once that
//! turn ended. A checker whose cancelled turn does not end within another [`CHECK_TIMEOUT`] seconds is
//! taken as failed, and so is one whose agent does not answer its create within
//! [`CHECK_TIMEOUT`] seconds. A reply stops taking text once it is longer than [`read_answer`]
//! reads.
//!
//! A checker fails when its create fails, its connection closes, its agent refuses the model,
//! or the backend refuses its create, its model switch or a prompt. Its failure is reported
//! once, its running and queued checks have failed, and it is dropped, closed first when its agent
//! may still run; the next check starts a new one. Closing an orchestrator closes its checker
//! and forgets its checks: the orchestrator's requests are settled elsewhere.
//!
//! A check that cannot go ahead before any checker, because the setting names a backend that
//! is not configured or that the project does not allow, tells the orchestrator once
//! ([`Checkers::unusable`]): the same error is not told again until a check goes ahead or the
//! orchestrator is closed, so a changed setting is told anew. A check whose request was
//! settled without its verdict (the user answered it, or its turn ended) is taken off the
//! queue and never prompted ([`Checkers::withdraw`]); a running one finishes, and its verdict
//! changes nothing.
//!
//! A checker never enters the session list, the store or the tree. Every event of a checker
//! session goes to the checkers alone; the events of a checker that was closed or dropped are
//! ignored.
//!
//! The checkers see no port and no clock. They are handed the time in Unix seconds, draw their
//! ids from [`Ids`] and return [`CheckerEffect`]s, which the router in `app/route/checks.rs`
//! performs in order. An effect the backend refuses is handed back through
//! [`Checkers::refused`].

use std::collections::{HashMap, HashSet, VecDeque};

use super::ids::Ids;
use crate::backend::{AgentUpdate, BackendEvent, ConfigCategory, PermissionOption, StopReason};
use crate::command_check::{CheckOutcome, read_answer};
use crate::ids::{BackendId, ConfigId, ConfigValueId, PermissionId, RequestId, SessionId};
use crate::machine_path::MachinePath;
use crate::project::Repository;
use crate::proposal_settings::find_choice;

#[cfg(test)]
mod tests;

/// How long, in seconds, a check may run before it is cancelled as timed out.
pub(super) const CHECK_TIMEOUT: u64 = 30;

/// The error of a check whose `backend` is not configured.
pub(super) fn no_backend_error(backend: &str) -> String {
    format!("no backend \"{backend}\" is configured")
}

/// The error of a check whose `backend` the project's `backends` setting does not allow.
pub(super) fn disallowed_backend_error(backend: &str) -> String {
    format!("backend \"{backend}\" is not allowed in this project")
}

/// The notice that tells the user the command check is unavailable for `error`.
pub(super) fn unavailable_notice(error: &str) -> String {
    format!("command check unavailable: {error}; commands are asked")
}

/// The folders whose files must not change for an orchestrator working in `cwd`: that folder,
/// the folders of its project's `repositories` and its children's `worktrees`.
pub(super) fn protected_folders(
    cwd: &MachinePath,
    repositories: &[Repository],
    worktrees: &[&MachinePath],
) -> Vec<MachinePath> {
    std::iter::once(cwd.clone())
        .chain(
            repositories
                .iter()
                .map(|repository| repository.path.clone()),
        )
        .chain(worktrees.iter().copied().cloned())
        .collect()
}

/// The workflow folders under an orchestrator's folder `cwd`, where the workflows' own files
/// may change.
pub(super) fn workflow_folders(cwd: &MachinePath) -> [MachinePath; 2] {
    [cwd.join("docs/superpowers"), cwd.join(".superpowers")]
}

/// The error of a checker whose agent does not offer `model` on `backend`.
fn model_not_offered(model: &str, backend: &BackendId) -> String {
    format!("the model \"{model}\" is not offered by {backend}")
}

/// The error of a checker whose cancelled turn did not end.
const STUCK: &str = "the checker did not stop a check that took too long";

/// The error of a checker whose agent did not answer its create in time.
const NOT_STARTED: &str = "the checker did not start in time";

/// The length, in bytes, past which a check's reply takes no more text: a reply longer than
/// [`read_answer`] reads is unreadable however it goes on.
const MAX_REPLY_KEPT: usize = 4096;

/// One command to judge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckRequest {
    /// The orchestrator whose command it is.
    pub(super) orchestrator: SessionId,
    /// The orchestrator's permission request that runs the command.
    pub(super) permission: PermissionId,
    /// The backend the checker runs on.
    pub(super) backend: BackendId,
    /// The model the checker runs.
    pub(super) model: String,
    /// The folder the checker is opened in.
    pub(super) cwd: MachinePath,
    /// The prompt that asks the checker to judge the command.
    pub(super) prompt: String,
}

/// What the checkers ask to happen outside them, in the order they return them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CheckerEffect {
    /// Create the checker's session on `backend` in `cwd`, in the checker's role.
    Start {
        /// The request the create is made under.
        request: RequestId,
        /// The checker's session.
        session: SessionId,
        /// The backend the checker runs on.
        backend: BackendId,
        /// The folder the checker is opened in.
        cwd: MachinePath,
    },
    /// Switch the checker's model option to `value`.
    SetModel {
        /// The checker's session.
        session: SessionId,
        /// The agent's model option.
        option: ConfigId,
        /// The model to switch to.
        value: ConfigValueId,
    },
    /// Prompt the checker with `text`.
    Prompt {
        /// The checker's session.
        session: SessionId,
        /// The prompt.
        text: String,
    },
    /// Cancel the checker's running turn; a cancel that cannot be queued is ignored.
    Cancel {
        /// The checker's session.
        session: SessionId,
    },
    /// Close the checker's session; a close that cannot be queued is ignored.
    Close {
        /// The checker's session.
        session: SessionId,
    },
    /// Reject the checker's permission request `permission`, which offers `options`.
    Reject {
        /// The checker's session.
        session: SessionId,
        /// The request.
        permission: PermissionId,
        /// The options it offers.
        options: Vec<PermissionOption>,
    },
    /// The check of the orchestrator's request `permission` came to `outcome`.
    Decided {
        /// The orchestrator whose command was checked.
        orchestrator: SessionId,
        /// Its request.
        permission: PermissionId,
        /// What the check came to.
        outcome: CheckOutcome,
    },
    /// The orchestrator's checker is unavailable for `error`.
    Unavailable {
        /// The orchestrator whose checker it is.
        orchestrator: SessionId,
        /// Why it is unavailable.
        error: String,
    },
}

/// The checkers, by orchestrator, and the sessions of the ones closed or dropped.
#[derive(Debug, Default)]
pub(super) struct Checkers {
    /// Each orchestrator's checker.
    by_orchestrator: HashMap<SessionId, Checker>,
    /// The sessions of checkers closed or dropped, whose late events are ignored.
    retired: HashSet<SessionId>,
    /// The error each orchestrator was last told when a check could not go ahead before any
    /// checker, until a check goes ahead or the orchestrator is closed.
    unusable: HashMap<SessionId, String>,
}

/// One orchestrator's checker.
#[derive(Debug)]
struct Checker {
    /// The checker's session id, which no session of the app has.
    session: SessionId,
    /// The backend it runs on.
    backend: BackendId,
    /// The model it runs.
    model: String,
    /// When it counts as failed if its agent has not answered its create by then; `None` once
    /// the agent answered and was switched to the model.
    starting: Option<u64>,
    /// What its agent's turn is doing.
    turn: Turn,
    /// The checks that wait their turn, oldest first.
    queue: VecDeque<Queued>,
}

/// A check that waits its turn.
#[derive(Debug)]
struct Queued {
    /// The orchestrator's request.
    permission: PermissionId,
    /// The prompt that asks for the verdict.
    prompt: String,
}

/// What a checker's turn is doing.
#[derive(Debug)]
enum Turn {
    /// No turn runs.
    Idle,
    /// A check was prompted and its reply gathers.
    Checking {
        /// The orchestrator's request.
        permission: PermissionId,
        /// The prompt that asked for the verdict, handed over when the checker is replaced.
        prompt: String,
        /// The agent's text so far.
        reply: String,
        /// When the check times out.
        deadline: u64,
    },
    /// A check timed out and was cancelled; its turn has not ended yet.
    Cancelled {
        /// When the checker counts as failed if the turn still has not ended.
        deadline: u64,
    },
}

impl Checker {
    /// Prompts the next queued check at `now` when the checker is ready and no turn runs,
    /// adding the prompt to `effects`.
    fn prompt_next(&mut self, now: u64, effects: &mut Vec<CheckerEffect>) {
        if self.starting.is_some() || !matches!(self.turn, Turn::Idle) {
            return;
        }
        let Some(next) = self.queue.pop_front() else {
            return;
        };
        effects.push(CheckerEffect::Prompt {
            session: self.session.clone(),
            text: next.prompt.clone(),
        });
        self.turn = Turn::Checking {
            permission: next.permission,
            prompt: next.prompt,
            reply: String::new(),
            deadline: now.saturating_add(CHECK_TIMEOUT),
        };
    }

    /// Ends the running turn: a running check comes to `outcome` of its reply, added to
    /// `effects` for `orchestrator`; a cancelled one is over. The next check is prompted at
    /// `now`.
    fn turn_ended(
        &mut self,
        orchestrator: &SessionId,
        outcome: impl FnOnce(&str) -> CheckOutcome,
        now: u64,
        effects: &mut Vec<CheckerEffect>,
    ) {
        match std::mem::replace(&mut self.turn, Turn::Idle) {
            Turn::Checking {
                permission, reply, ..
            } => effects.push(CheckerEffect::Decided {
                orchestrator: orchestrator.clone(),
                permission,
                outcome: outcome(&reply),
            }),
            Turn::Cancelled { .. } => {}
            Turn::Idle => return,
        }
        self.prompt_next(now, effects);
    }

    /// Whether a check runs, waits its turn, or a cancelled turn has not ended.
    fn pending(&self) -> bool {
        !matches!(self.turn, Turn::Idle) || !self.queue.is_empty()
    }

    /// The running check and the queued ones, as the queue the replacing checker starts with.
    fn handed_over(self) -> VecDeque<Queued> {
        let mut queue = self.queue;
        if let Turn::Checking {
            permission, prompt, ..
        } = self.turn
        {
            queue.push_front(Queued { permission, prompt });
        }
        queue
    }

    /// The requests of the running and the queued checks, running first.
    fn permissions(&self) -> Vec<PermissionId> {
        let running = match &self.turn {
            Turn::Checking { permission, .. } => Some(*permission),
            Turn::Idle | Turn::Cancelled { .. } => None,
        };
        running
            .into_iter()
            .chain(self.queue.iter().map(|queued| queued.permission))
            .collect()
    }
}

impl Checkers {
    /// Queues the check `request` at `now` and starts, replaces or prompts the orchestrator's
    /// checker for it, as the module describes.
    pub(super) fn check(
        &mut self,
        request: CheckRequest,
        now: u64,
        ids: &mut Ids,
    ) -> Vec<CheckerEffect> {
        let mut effects = Vec::new();
        self.unusable.remove(&request.orchestrator);
        let queued = Queued {
            permission: request.permission,
            prompt: request.prompt,
        };
        let same = self
            .by_orchestrator
            .get(&request.orchestrator)
            .map(|checker| checker.backend == request.backend && checker.model == request.model);
        if same == Some(true) {
            if let Some(checker) = self.by_orchestrator.get_mut(&request.orchestrator) {
                checker.queue.push_back(queued);
                checker.prompt_next(now, &mut effects);
            }
            return effects;
        }
        let mut queue = VecDeque::new();
        if let Some(old) = self.by_orchestrator.remove(&request.orchestrator) {
            effects.push(CheckerEffect::Close {
                session: old.session.clone(),
            });
            self.retired.insert(old.session.clone());
            queue = old.handed_over();
        }
        queue.push_back(queued);
        let session = ids.session();
        effects.push(CheckerEffect::Start {
            request: ids.request(),
            session: session.clone(),
            backend: request.backend.clone(),
            cwd: request.cwd,
        });
        self.by_orchestrator.insert(
            request.orchestrator,
            Checker {
                session,
                backend: request.backend,
                model: request.model,
                starting: Some(now.saturating_add(CHECK_TIMEOUT)),
                turn: Turn::Idle,
                queue,
            },
        );
        effects
    }

    /// Whether `session` is a checker's, open or closed.
    pub(super) fn is_checker(&self, session: &SessionId) -> bool {
        self.retired.contains(session) || self.find(session).is_some()
    }

    /// Applies `event` of a checker at `now`, as the module describes. An event of a checker
    /// that was closed or dropped, or of no checker, changes nothing.
    pub(super) fn event(&mut self, event: BackendEvent, now: u64) -> Vec<CheckerEffect> {
        let session = super::event_session(&event).clone();
        let Some(orchestrator) = self.find(&session) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        match event {
            BackendEvent::SessionCreated { config, .. } => {
                let Some(checker) = self.by_orchestrator.get_mut(&orchestrator) else {
                    return effects;
                };
                let offered = config
                    .iter()
                    .find(|option| option.category == ConfigCategory::Model)
                    .and_then(|option| {
                        let choice = find_choice(&option.choices, &checker.model)?;
                        Some((option.id.clone(), choice.id.clone()))
                    });
                let Some((option, value)) = offered else {
                    let error = model_not_offered(&checker.model, &checker.backend);
                    return self.fail(&orchestrator, error, true);
                };
                checker.starting = None;
                effects.push(CheckerEffect::SetModel {
                    session,
                    option,
                    value,
                });
                checker.prompt_next(now, &mut effects);
            }
            BackendEvent::Update { update, .. } => {
                return self.update(&orchestrator, update, now);
            }
            BackendEvent::RequestFailed { error, .. }
            | BackendEvent::SessionClosed { error, .. } => {
                return self.fail(&orchestrator, error.to_string(), false);
            }
            BackendEvent::SessionLoaded { .. } | BackendEvent::ToolReported { .. } => {}
        }
        effects
    }

    /// Applies the agent's `update` of `orchestrator`'s checker at `now`.
    fn update(
        &mut self,
        orchestrator: &SessionId,
        update: AgentUpdate,
        now: u64,
    ) -> Vec<CheckerEffect> {
        let mut effects = Vec::new();
        let Some(checker) = self.by_orchestrator.get_mut(orchestrator) else {
            return effects;
        };
        match update {
            AgentUpdate::AgentText(text) => {
                if let Turn::Checking { reply, .. } = &mut checker.turn
                    && reply.len() <= MAX_REPLY_KEPT
                {
                    reply.push_str(&text);
                }
            }
            AgentUpdate::TurnEnded(StopReason::EndTurn) => {
                checker.turn_ended(orchestrator, read_answer, now, &mut effects);
            }
            AgentUpdate::TurnEnded(_) | AgentUpdate::Failed(_) => {
                checker.turn_ended(orchestrator, |_| CheckOutcome::Failed, now, &mut effects);
            }
            AgentUpdate::PermissionRequested { id, options, .. } => {
                effects.push(CheckerEffect::Reject {
                    session: checker.session.clone(),
                    permission: id,
                    options,
                });
            }
            AgentUpdate::ConfigRejected { error, .. } => {
                return self.fail(orchestrator, error, true);
            }
            _ => {}
        }
        effects
    }

    /// Cancels every check that ran [`CHECK_TIMEOUT`] seconds by `now` as timed out, and fails
    /// every checker whose agent did not answer its create or end its cancelled turn in time,
    /// as the module describes.
    pub(super) fn tick(&mut self, now: u64) -> Vec<CheckerEffect> {
        let mut effects = Vec::new();
        let mut stuck = Vec::new();
        for (orchestrator, checker) in &mut self.by_orchestrator {
            if checker.starting.is_some_and(|deadline| now >= deadline) {
                stuck.push((orchestrator.clone(), NOT_STARTED));
                continue;
            }
            match &checker.turn {
                Turn::Checking {
                    permission,
                    deadline,
                    ..
                } if now >= *deadline => {
                    effects.push(CheckerEffect::Cancel {
                        session: checker.session.clone(),
                    });
                    effects.push(CheckerEffect::Decided {
                        orchestrator: orchestrator.clone(),
                        permission: *permission,
                        outcome: CheckOutcome::TimedOut,
                    });
                    checker.turn = Turn::Cancelled {
                        deadline: now.saturating_add(CHECK_TIMEOUT),
                    };
                }
                Turn::Cancelled { deadline } if now >= *deadline => {
                    stuck.push((orchestrator.clone(), STUCK));
                }
                _ => {}
            }
        }
        for (orchestrator, error) in stuck {
            effects.extend(self.fail(&orchestrator, error.to_owned(), true));
        }
        effects
    }

    /// The backend refused `effect` for `error`: a refused create, model switch or prompt fails
    /// its checker, as the module describes; whether its agent may run is told by the effect. A
    /// refused effect of a checker that is gone changes nothing.
    pub(super) fn refused(&mut self, effect: &CheckerEffect, error: String) -> Vec<CheckerEffect> {
        let (session, open) = match effect {
            CheckerEffect::Start { session, .. } => (session, false),
            CheckerEffect::SetModel { session, .. } | CheckerEffect::Prompt { session, .. } => {
                (session, true)
            }
            // The router hands back no other refusal.
            _ => return Vec::new(),
        };
        match self.find(session) {
            Some(orchestrator) => self.fail(&orchestrator, error, open),
            None => Vec::new(),
        }
    }

    /// A check of `orchestrator`'s could not go ahead for `error`, before any checker (its
    /// backend is not configured or not allowed): tells the orchestrator so unless the last
    /// such error it was told is the same, as the module describes.
    pub(super) fn unusable(
        &mut self,
        orchestrator: &SessionId,
        error: String,
    ) -> Vec<CheckerEffect> {
        if self.unusable.get(orchestrator) == Some(&error) {
            return Vec::new();
        }
        self.unusable.insert(orchestrator.clone(), error.clone());
        vec![CheckerEffect::Unavailable {
            orchestrator: orchestrator.clone(),
            error,
        }]
    }

    /// Takes the check of `orchestrator`'s request `permission` off its checker's queue: the
    /// request was settled without its verdict. A running check is left to finish, and its
    /// verdict then changes nothing.
    pub(super) fn withdraw(&mut self, orchestrator: &SessionId, permission: PermissionId) {
        if let Some(checker) = self.by_orchestrator.get_mut(orchestrator) {
            checker
                .queue
                .retain(|queued| queued.permission != permission);
        }
    }

    /// Closes `orchestrator`'s checker and forgets its checks and the error it was last told.
    pub(super) fn close(&mut self, orchestrator: &SessionId) -> Vec<CheckerEffect> {
        self.unusable.remove(orchestrator);
        let Some(checker) = self.by_orchestrator.remove(orchestrator) else {
            return Vec::new();
        };
        self.retired.insert(checker.session.clone());
        vec![CheckerEffect::Close {
            session: checker.session,
        }]
    }

    /// Whether a check runs or waits anywhere, or a cancelled turn has not ended yet: the clock
    /// matters then.
    pub(super) fn pending(&self) -> bool {
        self.by_orchestrator.values().any(Checker::pending)
    }

    /// The orchestrator whose checker's session is `session`, `None` when no open checker has
    /// it.
    fn find(&self, session: &SessionId) -> Option<SessionId> {
        self.by_orchestrator
            .iter()
            .find(|(_, checker)| checker.session == *session)
            .map(|(orchestrator, _)| orchestrator.clone())
    }

    /// Drops `orchestrator`'s checker, which failed for `error`: the failure is reported, its
    /// running and queued checks have failed, and it is closed when its agent may still run
    /// (`open`).
    fn fail(&mut self, orchestrator: &SessionId, error: String, open: bool) -> Vec<CheckerEffect> {
        let Some(checker) = self.by_orchestrator.remove(orchestrator) else {
            return Vec::new();
        };
        self.retired.insert(checker.session.clone());
        let mut effects = vec![CheckerEffect::Unavailable {
            orchestrator: orchestrator.clone(),
            error,
        }];
        effects.extend(checker.permissions().into_iter().map(|permission| {
            CheckerEffect::Decided {
                orchestrator: orchestrator.clone(),
                permission,
                outcome: CheckOutcome::Failed,
            }
        }));
        if open {
            effects.push(CheckerEffect::Close {
                session: checker.session,
            });
        }
        effects
    }
}
