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

use std::collections::HashMap;

use crate::app::{App, AppError};
use crate::ids::SessionId;
use crate::prompt_draft::PromptDraft;
use crate::session::Session;
use crate::store::{Store, StoreCommand};

/// The saved drafts of `sessions` that are not empty; one that cannot be read is left out.
pub(super) fn saved(store: &dyn Store, sessions: &[Session]) -> HashMap<SessionId, PromptDraft> {
    sessions
        .iter()
        .filter_map(|session| {
            let draft = store
                .load_prompt_draft(session.project.clone(), session.id.clone())
                .ok()?;
            (!draft.is_empty()).then(|| (session.id.clone(), draft))
        })
        .collect()
}

impl App {
    /// The unsent prompt of `session`; `None` when it has none or no such session exists.
    #[must_use]
    pub fn prompt_draft(&self, session: &SessionId) -> Option<&PromptDraft> {
        self.prompt_drafts.get(session)
    }

    /// Keeps `draft` as the unsent prompt of `session` and marks it unsaved; nothing is
    /// queued until [`save_prompt_drafts`](Self::save_prompt_drafts).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, as after it was
    /// deleted.
    pub fn set_prompt_draft(
        &mut self,
        session: &SessionId,
        draft: PromptDraft,
    ) -> Result<(), AppError> {
        self.session(session)?;
        if draft.is_empty() {
            self.prompt_drafts.remove(session);
        } else {
            self.prompt_drafts.insert(session.clone(), draft);
        }
        self.unsaved_drafts.insert(session.clone());
        Ok(())
    }

    /// Queues the save of every unsaved draft; an empty one removes the saved draft. Nothing
    /// is unsaved afterwards.
    pub fn save_prompt_drafts(&mut self) {
        let unsaved = std::mem::take(&mut self.unsaved_drafts);
        let saves: Vec<StoreCommand> = self
            .sessions
            .iter()
            .filter(|session| unsaved.contains(&session.id))
            .map(|session| StoreCommand::SaveDraft {
                project: session.project.clone(),
                session: session.id.clone(),
                draft: self
                    .prompt_drafts
                    .get(&session.id)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect();
        for save in saves {
            self.queue.send(save);
        }
    }

    /// Forgets the draft of `session`, saved or not.
    pub(super) fn forget_prompt_draft(&mut self, session: &SessionId) {
        self.prompt_drafts.remove(session);
        self.unsaved_drafts.remove(session);
    }
}

impl Drop for App {
    /// Queues every unsaved draft before the fields drop, so the queue, dropped first among
    /// them, still carries it out.
    fn drop(&mut self) {
        self.save_prompt_drafts();
    }
}

#[cfg(test)]
mod tests;
