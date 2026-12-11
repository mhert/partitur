//! Routes the unsent prompts: loads the saved drafts at start, hands the UI's edits to
//! [`PromptDrafts`], and queues the saves it returns on the store queue, also when the app is
//! dropped.
//!
//! [`PromptDrafts`]: crate::app::prompt_drafts::PromptDrafts

use std::collections::HashMap;

use crate::app::prompt_drafts::DraftEffect;
use crate::app::{App, AppError};
use crate::ids::SessionId;
use crate::prompt_draft::PromptDraft;
use crate::session::Session;
use crate::store::{Store, StoreCommand};

/// The saved drafts of `sessions` that are not empty; one that cannot be read is left out.
pub(in crate::app) fn saved(
    store: &dyn Store,
    sessions: &[Session],
) -> HashMap<SessionId, PromptDraft> {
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
        self.prompt_drafts.set(session, draft);
        Ok(())
    }

    /// Queues the save of every unsaved draft; an empty one removes the saved draft. Nothing
    /// is unsaved afterwards.
    pub fn save_prompt_drafts(&mut self) {
        let effects = self.prompt_drafts.save(&self.sessions);
        self.perform_prompt_drafts(effects);
    }

    /// Forgets the draft of `session`, saved or not.
    pub(in crate::app) fn forget_prompt_draft(&mut self, session: &SessionId) {
        self.prompt_drafts.forget(session);
    }

    /// Performs each effect of the drafts on the store queue, in order.
    fn perform_prompt_drafts(&mut self, effects: Vec<DraftEffect>) {
        for effect in effects {
            match effect {
                DraftEffect::Save {
                    project,
                    session,
                    draft,
                } => self.queue.send(StoreCommand::SaveDraft {
                    project,
                    session,
                    draft,
                }),
            }
        }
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
