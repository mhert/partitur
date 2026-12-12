//! Every session's unsent prompt, as the UI last handed it over.
//!
//! [`App::load`] reads the saved draft of each loaded session; one that cannot be read is left
//! out, so that session starts with an empty prompt and its next save replaces the bad file.
//! [`App::set_prompt_draft`] only keeps a draft in memory and marks it unsaved, since the UI
//! hands one over on every edit; [`App::save_prompt_drafts`] queues one
//! [`StoreCommand::SaveDraft`] per unsaved draft, an empty one included, which removes the
//! saved file. Dropping the app saves what is still unsaved, so closing the window right
//! after typing keeps the draft. A deleted session's draft is forgotten with the session, so
//! nothing is saved for it afterwards.
//!
//! [`App::load`]: crate::App::load
//! [`App::set_prompt_draft`]: crate::App::set_prompt_draft
//! [`App::save_prompt_drafts`]: crate::App::save_prompt_drafts
//! [`StoreCommand::SaveDraft`]: crate::store::StoreCommand::SaveDraft

use std::collections::{HashMap, HashSet};

use crate::ids::{ProjectId, SessionId};
use crate::prompt_draft::PromptDraft;
use crate::session::Session;

/// What the router performs after [`PromptDrafts::save`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DraftEffect {
    /// Queue the save of `draft` as the unsent prompt of `session` of `project`; an empty one
    /// removes the saved file.
    Save {
        /// The project the session belongs to.
        project: ProjectId,
        /// The session whose prompt it is.
        session: SessionId,
        /// What to save.
        draft: PromptDraft,
    },
}

/// The unsent prompts, and which of them changed since they were last saved.
#[derive(Debug)]
pub(super) struct PromptDrafts {
    /// Every session's unsent prompt that is not empty, by session.
    drafts: HashMap<SessionId, PromptDraft>,
    /// The sessions whose draft changed since it was last handed out for saving.
    unsaved: HashSet<SessionId>,
}

impl PromptDrafts {
    /// The drafts `saved` as loaded, none of them unsaved. An empty one is not kept, as
    /// [`set`](Self::set) keeps none.
    pub(super) fn new(mut saved: HashMap<SessionId, PromptDraft>) -> Self {
        saved.retain(|_, draft| !draft.is_empty());
        Self {
            drafts: saved,
            unsaved: HashSet::new(),
        }
    }

    /// The unsent prompt of `session`; `None` when it has none.
    pub(super) fn get(&self, session: &SessionId) -> Option<&PromptDraft> {
        self.drafts.get(session)
    }

    /// Keeps `draft` as the unsent prompt of `session`, and marks it unsaved. An empty draft
    /// removes the entry, which is still saved, so the saved file goes too.
    pub(super) fn set(&mut self, session: &SessionId, draft: PromptDraft) {
        if draft.is_empty() {
            self.drafts.remove(session);
        } else {
            self.drafts.insert(session.clone(), draft);
        }
        self.unsaved.insert(session.clone());
    }

    /// One [`DraftEffect::Save`] for each unsaved session that is in `sessions`, in their
    /// order; a session without a draft saves an empty one. Nothing is unsaved afterwards, not
    /// even a session that is not in `sessions`.
    pub(super) fn save(&mut self, sessions: &[Session]) -> Vec<DraftEffect> {
        let unsaved = std::mem::take(&mut self.unsaved);
        sessions
            .iter()
            .filter(|session| unsaved.contains(&session.id))
            .map(|session| DraftEffect::Save {
                project: session.project.clone(),
                session: session.id.clone(),
                draft: self.drafts.get(&session.id).cloned().unwrap_or_default(),
            })
            .collect()
    }

    /// Forgets the draft of `session`, saved or not.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.drafts.remove(session);
        self.unsaved.remove(session);
    }

    /// Whether a draft or an unsaved mark exists for `session`; only the tests ask.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.drafts.contains_key(session) || self.unsaved.contains(session)
    }
}

#[cfg(test)]
mod tests;
