//! The handlers of the tool calls: the dispatch of every call a session makes, `show_svg` and
//! `show_html`, and the orchestrator's tools. Who may call what and which transcript a call
//! waits for are the rules of [`ToolQuery`]; what `send_to_child` does and the answer texts are
//! pure functions in `tools.rs`, next to the constants.

use crate::app::generated::Generated;
use crate::app::splits::checked_children;
use crate::app::tools::{
    ChildSend, SEND_TO_CHILD_NEEDS_PROMPT, ToolQuery, cancel_requested, checked_drawing,
    child_line, child_result, child_send, children_list, not_running, sent_answer, still_working,
    suggestion_backend,
};
use crate::app::transcripts::AfterLoad;
use crate::app::workflow::Closing;
use crate::app::{App, AppError};
use crate::backend::{GateDecision, OrchestratorTool, ProposedChild, TurnOrigin};
use crate::child_settings::ProposedSettings;
use crate::drawing::Drawing;
use crate::ids::SessionId;
use crate::orchestrator::PROPOSAL_RECORDED;
use crate::question::QuestionOutcome;
use crate::record::TranscriptRecord;
use crate::tool_call::{PartiturTool, SessionTool, ToolCall};
use crate::workflow::Decider;

impl App {
    /// The rules about the tool calls over the components they read: who may call what, which
    /// sessions are the caller's children and which of them are listed, which transcript a
    /// call waits for, and why a `configure_children` call is refused.
    pub(in crate::app) fn tool_query(&self) -> ToolQuery<'_> {
        ToolQuery::new(&self.sessions, &self.agents, &self.transcripts)
    }

    /// Handles a session's tool call: validates it against the core's state, records
    /// what it changes and answers through the call's reply. Never fails on a bad call: the
    /// caller gets the error text.
    ///
    /// A call whose caller stopped waiting, checked when the call is taken up, changes
    /// nothing. A call from a session that was deleted, does not exist or is not attached is
    /// refused, as is a call of a tool the caller's role is refused
    /// ([`access`](crate::tools::ToolName::access)) and, from a session that is not an
    /// orchestrator, a report on a whole run or a rename of another session
    /// ([`ToolQuery::refusal`]); none of them changes anything. A call that is not refused and
    /// reads a transcript that is not loaded ([`ToolQuery::unloaded_for`]) waits for it and is
    /// checked again when taken up. `show_svg` and `show_html` from any session answer `the
    /// drawing is empty` or `the drawing is larger than 2 MB` for a bad drawing, `shown to the
    /// user` when the session is the selected one and `kept in the session; ...` otherwise. A
    /// call whose handling fails is answered with the failure's text before the failure is
    /// returned, so the caller does not wait for an answer that never comes.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when a prompt cannot be queued.
    pub(in crate::app) fn tool_call_received(&mut self, call: ToolCall) -> Result<(), AppError> {
        if !call.reply.is_waiting() {
            return Ok(());
        }
        if self
            .tool_query()
            .refusal(&call.session, &call.tool)
            .is_none()
            && let Some(unloaded) = self.tool_query().unloaded_for(&call.session, &call.tool)
        {
            return self.with_transcript(&unloaded, AfterLoad::Tool(call));
        }
        let ToolCall {
            session,
            tool,
            reply,
        } = call;
        let handled = match (self.tool_query().refusal(&session, &tool), tool) {
            (Some(refusal), _) => Ok(Err(refusal.to_owned())),
            (None, PartiturTool::Workflow(event)) => self.workflow_reported(&session, event),
            (None, PartiturTool::AskUser(question)) => self.ask(&session, question),
            (None, PartiturTool::Show(drawing)) => Ok(self.show(&session, drawing)),
            (
                None,
                PartiturTool::Session(SessionTool::Rename {
                    title,
                    session: target,
                }),
            ) => self.rename_by_agent(&session, target.as_ref(), &title),
            (None, PartiturTool::Session(SessionTool::ProposeTitle { title })) => {
                self.propose_title(&session, &title)
            }
            (None, PartiturTool::RequestReview { summary }) => {
                match self.request_review(&session, summary, &reply).transpose() {
                    Some(handled) => handled,
                    None => return Ok(()),
                }
            }
            (
                None,
                PartiturTool::ReportWorkspace {
                    repository,
                    branch,
                    worktree,
                },
            ) => match self
                .report_workspace(&session, repository, &branch, worktree, &reply)
                .transpose()
            {
                Some(handled) => handled,
                None => return Ok(()),
            },
            (None, PartiturTool::Peers(tool)) => {
                match self.peer_tool(&session, tool, &reply).transpose() {
                    Some(handled) => handled,
                    None => return Ok(()),
                }
            }
            (None, PartiturTool::Orchestrator(tool)) => match tool {
                OrchestratorTool::ProposeChildren(children) => self.propose(&session, children),
                OrchestratorTool::ConfigureChildren(children) => self.configure(&session, children),
                OrchestratorTool::SendToChild {
                    child,
                    prompt,
                    decision,
                } => self.send_to_child(&session, &child, prompt, decision),
                OrchestratorTool::ListChildren => self.list_children(&session).map(Ok),
                OrchestratorTool::CancelChild { child } => self.cancel_child(&session, &child),
                OrchestratorTool::GetChildResult { child } => {
                    self.get_child_result(&session, &child)
                }
            },
        };
        match handled {
            Ok(answer) => {
                reply.send(answer);
                Ok(())
            }
            Err(error) => {
                reply.send(Err(error.to_string()));
                Err(error)
            }
        }
    }

    /// Handles `show_svg` and `show_html`: a blank or oversized drawing is refused
    /// ([`checked_drawing`]); otherwise it is answered as
    /// [`Drawings::show`](crate::app::drawings::Drawings::show) answers, told whether `session`
    /// is the selected one: queued for the UI then, and kept in the transcript only otherwise.
    fn show(&mut self, session: &SessionId, drawing: Drawing) -> Result<String, String> {
        checked_drawing(&drawing).map_err(str::to_owned)?;
        let selected = self.current_session().as_ref() == Some(session);
        Ok(self.drawings.show(drawing, selected).to_owned())
    }

    /// `propose_children`: records the proposal in the orchestrator's transcript and among the
    /// undecided proposals, and answers at once without waiting for the user. A blank title is
    /// derived from the child's prompt.
    ///
    /// The call is refused, and nothing recorded, when it proposes no child, names a
    /// repository that is not one of the project's (the project root is none), gives a
    /// child a blank prompt or suggests a backend or model the project does not allow.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] or [`AppError::UnknownProject`] when the session or its
    /// project does not exist.
    fn propose(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedChild>,
    ) -> Result<Result<String, String>, AppError> {
        let project = self.project(&self.session(session)?.project)?;
        let children = match checked_children(project, children) {
            Ok(children) => children,
            Err(refusal) => return Ok(Err(refusal)),
        };
        if let Some(refusal) = self.refused_children(session, &children)? {
            return Ok(Err(refusal));
        }
        self.record_proposal(session, children)?;
        Ok(Ok(PROPOSAL_RECORDED.to_owned()))
    }

    /// `configure_children`: records the proposal of new settings for the orchestrator's
    /// children in its transcript and among the undecided proposals, and answers at once
    /// without waiting for the user.
    ///
    /// The call is refused, and nothing recorded, when a session is not a child of `session`,
    /// a child is archived or named twice, or a suggestion is not allowed by the project's
    /// rules; a model is checked against the backend suggested, or else the child's own: the
    /// one its pending settings name, or the one it runs on ([`suggestion_backend`]).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] or [`AppError::UnknownProject`] when the session
    /// or its project does not exist.
    fn configure(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedSettings>,
    ) -> Result<Result<String, String>, AppError> {
        let project = self.session(session)?.project.clone();
        if let Some(refusal) = self.tool_query().configure_refusal(session, &children) {
            return Ok(Err(refusal));
        }
        // Every child exists once the call is not refused, so the clock is read after every
        // lookup that can fail, and once for all of them.
        let query = self.proposal_query();
        for settings in &children {
            let backend = suggestion_backend(self.session(&settings.child)?);
            if let Some(refusal) = query.refused_suggestion(&project, backend, &settings.suggested)
            {
                return Ok(Err(refusal));
            }
        }
        self.record_settings_proposal(session, children)?;
        Ok(Ok(PROPOSAL_RECORDED.to_owned()))
    }

    /// `send_to_child`: prompts the orchestrator's child `child`, decides the gate it waits
    /// at or answers its question, and records in the orchestrator's transcript which child it
    /// prompted with what, and with which decision.
    ///
    /// A blank prompt is refused before the child is looked at, unless it comes with an
    /// approval, and so is a session that does not exist or is not a child of `session`. A
    /// plain prompt to a child with neither a gate nor a question open goes out now or is
    /// queued until the child is free, as [`deliver`](Self::deliver) decides. Every other call
    /// is refused while the child is still in its turn, and otherwise:
    ///
    /// - With a question open (which takes precedence over a gate), the prompt answers it, as
    ///   the user's answer does, and closes the gate too; a decision is refused.
    /// - At a gate, an approval sends the gate's approval text, followed by the prompt after a
    ///   blank line when it is not blank, and closes the gate as approved; a request for changes
    ///   sends the gate's change prefix and the prompt, and closes the gate as a prompt does.
    ///   No decision is refused.
    /// - A decision for a child with no open gate is refused.
    /// - A decision, or a prompt that would answer a question, is refused when the child's
    ///   wait is not the one its last `child waits` told the orchestrator about: the child
    ///   moved on to a newer gate or question, whose own `child waits` reaches the
    ///   orchestrator, so a stale decision never closes a wait it has not seen.
    ///
    /// The orchestrator is recorded as the one that decided. A child that takes no prompt
    /// (archived, or its backend gone) refuses a decision or an answer with the reason. A
    /// refused call records nothing. What the call does is [`child_send`]'s decision.
    ///
    /// # Errors
    ///
    /// As [`deliver`](Self::deliver).
    fn send_to_child(
        &mut self,
        session: &SessionId,
        child: &SessionId,
        prompt: String,
        decision: Option<GateDecision>,
    ) -> Result<Result<String, String>, AppError> {
        if prompt.trim().is_empty() && decision != Some(GateDecision::Approve) {
            return Ok(Err(SEND_TO_CHILD_NEEDS_PROMPT.to_owned()));
        }
        if let Err(refusal) = self.tool_query().check_child(session, child) {
            return Ok(Err(refusal));
        }
        let question = self.question_open(child);
        let gate = self.gate_open(child);
        let decided = child_send(
            child,
            &prompt,
            decision,
            question,
            gate,
            || self.in_turn(child),
            || self.standing().wait_reported(child),
        )?;
        let sent = match decided {
            ChildSend::Deliver => {
                self.deliver(child, Generated::FromOrchestrator(prompt.clone()))?
            }
            ChildSend::Refuse(refusal) => return Ok(Err(refusal)),
            ChildSend::Start {
                text,
                by,
                answers_question,
            } => {
                if let Err(refusal) = self.check_promptable(child) {
                    return Ok(Err(refusal.to_string()));
                }
                self.start_turn(
                    child,
                    &[TranscriptRecord::OrchestratorPrompt(text.clone())],
                    text,
                    Vec::new(),
                    TurnOrigin::Orchestrator,
                    Some(Closing {
                        by,
                        decider: Decider::Orchestrator,
                        review: None,
                    }),
                )?;
                if answers_question {
                    self.close_question(
                        child,
                        QuestionOutcome::Answered(prompt.clone()),
                        Decider::Orchestrator,
                    )?;
                }
                true
            }
        };
        let prompted = TranscriptRecord::ChildPrompted {
            child: child.clone(),
            prompt,
            decision,
        };
        self.apply_update(session, &prompted)?;
        Ok(Ok(sent_answer(child, sent)))
    }

    /// Whether `child` works: it is in a turn or has a prompt that has not gone out.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the child does not exist.
    fn child_works(&self, child: &SessionId) -> Result<bool, AppError> {
        Ok(self.in_turn(child)? || self.has_queued(child))
    }

    /// `cancel_child`: stops the current turn of `child` when it is in a turn or has a prompt
    /// that has not gone out; any other child is reported as not running.
    ///
    /// # Errors
    ///
    /// As [`stop_turn`](Self::stop_turn).
    fn cancel_child(
        &mut self,
        session: &SessionId,
        child: &SessionId,
    ) -> Result<Result<String, String>, AppError> {
        if let Err(refusal) = self.tool_query().check_child(session, child) {
            return Ok(Err(refusal));
        }
        if self.child_works(child)? {
            self.stop_turn(child.clone())?;
            return Ok(Ok(cancel_requested(child)));
        }
        Ok(Ok(not_running(child, self.session(child)?.status)))
    }

    /// `get_child_result`: the last final message of `child` with its status and, for a child
    /// with a workflow or a wait, the lines of its [`child_state`](Self::child_state) under
    /// the header; or a note that the child is still working or has not answered yet
    /// ([`still_working`], [`child_result`]).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the child does not exist.
    fn get_child_result(
        &mut self,
        session: &SessionId,
        child: &SessionId,
    ) -> Result<Result<String, String>, AppError> {
        if let Err(refusal) = self.tool_query().check_child(session, child) {
            return Ok(Err(refusal));
        }
        let status = self.session(child)?.status;
        if self.child_works(child)? {
            return Ok(Ok(still_working(child, status)));
        }
        let text = self.final_message_of(child);
        let state = self.child_state(child)?;
        Ok(Ok(child_result(child, status, &state, &text)))
    }

    /// `list_children`: one line per direct child of the orchestrator `session` that works in a
    /// repository ([`ToolQuery::listed_children`]), in session-list order, with its title,
    /// repository, session id and status, then the state line of a child with a workflow or a
    /// wait, `set by you` after a title the user typed and `waits for user review` for a child
    /// with a review open ([`child_line`]); a note when it has none ([`children_list`]).
    ///
    /// # Errors
    ///
    /// As [`child_state`](Self::child_state).
    fn list_children(&mut self, session: &SessionId) -> Result<String, AppError> {
        let mut lines = Vec::new();
        for (child, repository) in self.tool_query().listed_children(session) {
            let state = self.child_state(&child.id)?;
            let review_open = self.review_open(&child.id).is_some();
            lines.push(child_line(child, repository, &state, review_open));
        }
        Ok(children_list(&lines))
    }
}

#[cfg(test)]
mod tests;
