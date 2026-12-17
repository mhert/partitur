//! The link to each session's agent in this process: the options its backend offers, whether
//! it is attached, the prompts waiting for it, whether a model change waits for the agent's
//! answer, its unanswered option changes and its background tasks.
//!
//! A session gets an entry with the first change that records something for it: it is
//! attached, a prompt waits for it, its options are reported, a change of an option is on its
//! way as a warm session is adopted, its effort waits for a new model or its agent reports
//! background tasks. The resets ([`closed`](Agents::closed), [`failed`](Agents::failed),
//! [`backend_switched`](Agents::backend_switched)), a change of an option
//! ([`changed`](Agents::changed)) and its end ([`rejected`](Agents::rejected)), the end of a
//! wait ([`effort_settled`](Agents::effort_settled)), taking the waiting prompts and a report
//! of no background tasks change only an entry there is; the entry stays until the session is
//! [forgotten](Agents::forget). A session without an entry reads as the empty value of each:
//! not attached, no prompts, no options, no change on its way, no background tasks. Kept in
//! memory only: a restart attaches no session.

use std::collections::HashMap;

use super::QueuedPrompt;
use crate::backend::{ConfigCategory, ConfigOption};
use crate::ids::{ConfigId, ConfigValueId, SessionId};
use crate::view_model::BackgroundTasks;

/// The link to one session's agent.
#[derive(Debug, Default)]
struct Agent {
    /// The options the session's backend offers.
    options: Vec<ConfigOption>,
    /// Whether the session's backend session was created or loaded by this process, so
    /// prompts can go to it directly. A backend id restored from the store is not attached.
    attached: bool,
    /// Prompts waiting for the agent to take them, oldest first: for the session to be
    /// attached or for the agent to answer a model change.
    queued: Vec<QueuedPrompt>,
    /// Whether a model change waits for the agent's answer: until the options for the new
    /// model arrive, or the agent rejects the change, the recorded effort is kept as it is and
    /// the prompts waiting for the session stay queued.
    effort_pending: bool,
    /// For each option Partitur changed and the agent has not answered yet, the value the
    /// agent reported last: a change the agent rejects puts it back.
    unconfirmed: HashMap<ConfigId, ConfigValueId>,
    /// How many background tasks the session's agent runs. The background tasks end with the
    /// agent's process.
    background: usize,
}

/// The link to each session's agent, by session.
#[derive(Debug, Default)]
pub(super) struct Agents {
    /// The entry of each session something was recorded for.
    by_session: HashMap<SessionId, Agent>,
}

impl Agents {
    /// The entry of `session`, made empty when there is none yet.
    fn entry(&mut self, session: &SessionId) -> &mut Agent {
        self.by_session.entry(session.clone()).or_default()
    }

    /// Records that `session`'s backend session is attached.
    pub(super) fn attached(&mut self, session: &SessionId) {
        self.entry(session).attached = true;
    }

    /// Records that `session`'s connection to its agent closed: it is not attached, runs no
    /// background tasks and no prompt waits for it any more. Its options stay.
    pub(super) fn closed(&mut self, session: &SessionId) {
        if let Some(agent) = self.by_session.get_mut(session) {
            agent.attached = false;
            agent.background = 0;
            agent.queued.clear();
        }
    }

    /// Records that `session`'s backend session could not be created: no prompt waits for it
    /// any more and it runs no background tasks. Whether it is attached and its options stay.
    pub(super) fn failed(&mut self, session: &SessionId) {
        if let Some(agent) = self.by_session.get_mut(session) {
            agent.queued.clear();
            agent.background = 0;
        }
    }

    /// Records that `session` moved to another backend: as [`closed`](Self::closed), and its
    /// options are dropped as well.
    pub(super) fn backend_switched(&mut self, session: &SessionId) {
        if let Some(agent) = self.by_session.get_mut(session) {
            agent.attached = false;
            agent.background = 0;
            agent.queued.clear();
            agent.options.clear();
        }
    }

    /// Keeps `prompt` waiting for `session`'s agent to take it, after the ones waiting already.
    pub(super) fn queue(&mut self, session: &SessionId, prompt: QueuedPrompt) {
        self.entry(session).queued.push(prompt);
    }

    /// Takes the prompts waiting for `session`, oldest first; empty when none waits.
    pub(super) fn take_queued(&mut self, session: &SessionId) -> Vec<QueuedPrompt> {
        self.by_session
            .get_mut(session)
            .map(|agent| std::mem::take(&mut agent.queued))
            .unwrap_or_default()
    }

    /// Takes `options`, a full report from the agent, as `session`'s options. The values kept
    /// for its unanswered changes are dropped: the report says what the agent runs now.
    pub(super) fn options_reported(&mut self, session: &SessionId, options: Vec<ConfigOption>) {
        let agent = self.entry(session);
        agent.unconfirmed.clear();
        agent.options = options;
    }

    /// Records `value` as the current one of `session`'s option `option`, and keeps the value
    /// the agent reported last for it unless one is kept already. Option ids are unique within
    /// a session's options. Changes nothing when the session has no such option.
    pub(super) fn changed(
        &mut self,
        session: &SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) {
        let Some(agent) = self.by_session.get_mut(session) else {
            return;
        };
        let Some(changed) = agent.options.iter_mut().find(|found| found.id == *option) else {
            return;
        };
        agent
            .unconfirmed
            .entry(option.clone())
            .or_insert_with(|| changed.current.clone());
        changed.current = value.clone();
    }

    /// Keeps `reported` as the value the agent reported last for `session`'s option `option`,
    /// whose change is on its way.
    pub(super) fn change_on_its_way(
        &mut self,
        session: &SessionId,
        option: ConfigId,
        reported: ConfigValueId,
    ) {
        self.entry(session).unconfirmed.insert(option, reported);
    }

    /// Undoes the change of `session`'s option `option` to `value`, which the agent refused,
    /// when `value` is the option's current one and a value is kept for it: the option goes
    /// back to the kept value, the change ends and the option's category is returned.
    /// Otherwise nothing changes and `None` is returned.
    pub(super) fn rejected(
        &mut self,
        session: &SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Option<ConfigCategory> {
        let agent = self.by_session.get_mut(session)?;
        let rejected = agent
            .options
            .iter_mut()
            .find(|found| found.id == *option)
            .filter(|found| found.current == *value)?;
        rejected.current = agent.unconfirmed.remove(option)?;
        Some(rejected.category.clone())
    }

    /// Records that a model change of `session` waits for the agent's answer.
    pub(super) fn effort_waits(&mut self, session: &SessionId) {
        self.entry(session).effort_pending = true;
    }

    /// Ends the wait of a model change of `session`; whether one was pending.
    pub(super) fn effort_settled(&mut self, session: &SessionId) -> bool {
        self.by_session
            .get_mut(session)
            .is_some_and(|agent| std::mem::take(&mut agent.effort_pending))
    }

    /// Records that `session`'s agent runs `count` background tasks.
    pub(super) fn background_reported(&mut self, session: &SessionId, count: usize) {
        if count == 0 {
            if let Some(agent) = self.by_session.get_mut(session) {
                agent.background = 0;
            }
        } else {
            self.entry(session).background = count;
        }
    }

    /// Drops everything kept for `session`.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.by_session.remove(session);
    }

    /// Whether `session`'s backend session is attached.
    pub(super) fn is_attached(&self, session: &SessionId) -> bool {
        self.by_session
            .get(session)
            .is_some_and(|agent| agent.attached)
    }

    /// Whether `session`'s agent takes the prompts waiting for it once nothing else holds them:
    /// it is attached and no model change waits for its answer.
    pub(super) fn takes_prompts(&self, session: &SessionId) -> bool {
        self.is_attached(session) && !self.effort_pending(session)
    }

    /// Whether prompts wait for `session`'s agent to take them: for the session to be attached
    /// or for the agent to answer a model change.
    pub(super) fn has_queued(&self, session: &SessionId) -> bool {
        self.by_session
            .get(session)
            .is_some_and(|agent| !agent.queued.is_empty())
    }

    /// Whether a model change of `session` waits for the agent's answer.
    pub(super) fn effort_pending(&self, session: &SessionId) -> bool {
        self.by_session
            .get(session)
            .is_some_and(|agent| agent.effort_pending)
    }

    /// The options `session`'s backend offers; empty when none.
    pub(super) fn options(&self, session: &SessionId) -> &[ConfigOption] {
        self.by_session
            .get(session)
            .map_or(&[], |agent| agent.options.as_slice())
    }

    /// `session`'s option of `category`, when it has one.
    pub(super) fn option_of(
        &self,
        session: &SessionId,
        category: &ConfigCategory,
    ) -> Option<&ConfigOption> {
        self.options(session)
            .iter()
            .find(|option| option.category == *category)
    }

    /// How many background tasks `session`'s agent runs; 0 when none.
    pub(super) fn background(&self, session: &SessionId) -> usize {
        self.by_session
            .get(session)
            .map_or(0, |agent| agent.background)
    }

    /// Whether `session` has an entry here.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.by_session.contains_key(session)
    }

    /// Whether no prompt waits for any session.
    #[cfg(test)]
    pub(super) fn nothing_queued(&self) -> bool {
        self.by_session
            .values()
            .all(|agent| agent.queued.is_empty())
    }

    /// Whether no session has options.
    #[cfg(test)]
    pub(super) fn no_options(&self) -> bool {
        self.by_session
            .values()
            .all(|agent| agent.options.is_empty())
    }

    /// The sessions that have an entry here, in no particular order.
    #[cfg(test)]
    pub(super) fn sessions(&self) -> impl Iterator<Item = &SessionId> {
        self.by_session.keys()
    }
}

impl BackgroundTasks for Agents {
    fn background(&self, session: &SessionId) -> usize {
        Agents::background(self, session)
    }
}

#[cfg(test)]
mod tests;
