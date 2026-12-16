//! The handlers of the tools that change session titles from inside a session; the rules of
//! cleaning a title and of what a proposal carries are in `titles.rs`.

use crate::app::generated::Generated;
use crate::app::titles::{
    NO_PROPOSED_TITLE, NO_RENAME_TITLE, NO_REPOSITORY, PROPOSAL_SENT, clean_title, proposal,
    renamed_answer,
};
use crate::app::{App, AppError};
use crate::ids::SessionId;
use crate::session::TitleSource;
use crate::tool_call::ToolAnswer;

impl App {
    /// `rename_session`: gives `target`, one of the children of the orchestrator `caller`,
    /// or `caller` itself when `target` is `None` or names it, the cleaned `title`, and
    /// answers with the old title and the new one.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session to rename does not exist.
    pub(in crate::app) fn rename_by_agent(
        &mut self,
        caller: &SessionId,
        target: Option<&SessionId>,
        title: &str,
    ) -> Result<ToolAnswer, AppError> {
        let title = clean_title(title);
        if title.is_empty() {
            return Ok(Err(NO_RENAME_TITLE.to_owned()));
        }
        let renamed = match target.filter(|target| *target != caller) {
            Some(child) => {
                if let Err(refusal) = self.tool_query().check_child(caller, child) {
                    return Ok(Err(refusal));
                }
                child
            }
            None => caller,
        };
        let old = self.session(renamed)?.title.clone();
        self.change_session(renamed.clone(), |session| {
            session.title.clone_from(&title);
            session.title_source = TitleSource::Chosen;
        })?;
        Ok(Ok(renamed_answer(&old, &title)))
    }

    /// `propose_title`: brings the cleaned `title` the child `child` proposes for itself to
    /// its orchestrator, with the child's current title and whether the user typed it, and
    /// answers that it was sent. While the orchestrator is busy the proposal waits, replacing
    /// one the child made before, and takes the child's title as it is when it goes out. A
    /// session without a parent and a child that works in no repository propose nothing and
    /// get the same error result, [`NO_REPOSITORY`]; the caller's role is checked before.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `child` or its parent does not exist and
    /// [`AppError::Backend`] when the backend cannot queue the prompt.
    pub(in crate::app) fn propose_title(
        &mut self,
        child: &SessionId,
        title: &str,
    ) -> Result<ToolAnswer, AppError> {
        let proposed = clean_title(title);
        if proposed.is_empty() {
            return Ok(Err(NO_PROPOSED_TITLE.to_owned()));
        }
        let session = self.session(child)?;
        let Some((parent, repository)) = self.standing().reports_to(child) else {
            return Ok(Err(NO_REPOSITORY.to_owned()));
        };
        let proposal = Generated::TitleProposal(proposal(session, repository, proposed));
        let parent = parent.clone();
        self.deliver(&parent, proposal)?;
        Ok(Ok(PROPOSAL_SENT.to_owned()))
    }
}
