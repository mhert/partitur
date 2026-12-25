//! The handlers of the tool calls: the dispatch of every call a session makes, and the
//! orchestrator's tools. Who may call what and which transcript a call
//! waits for are the rules of [`ToolQuery`]; what `send_to_child` does, whether a child works
//! and the answer texts are pure functions in `tools.rs`, next to the constants. Why a
//! suggestion of `configure_children` is refused is `ProposalQuery::refused_settings`.

use std::sync::Arc;

use crate::app::generated::Generated;
use crate::app::splits::checked_children;
use crate::app::tools::{
    ChildSend, ToolQuery, blank_prompt_refusal, cancel_requested, child_line, child_result,
    child_send, children_list, not_running, released_answer, sent_answer, still_working,
    with_dropped,
};
use crate::app::transcripts::AfterLoad;
use crate::app::workflow::Closing;
use crate::app::{App, AppError, tools};
use crate::backend::{GateDecision, OrchestratorTool, ProposedChild, TurnOrigin};
use crate::child_settings::ProposedSettings;
use crate::ids::SessionId;
use crate::orchestrator::PROPOSAL_RECORDED;
use crate::question::QuestionOutcome;
use crate::record::TranscriptRecord;
use crate::tool_call::{PartiturTool, SessionTool, ToolAnswer, ToolCall, ToolReply};
use crate::workflow::Decider;

/// The reply to a tool whose agent was answered before the core heard of it: what the core
/// would answer reaches nobody, so only a refusal is worth a line in the log.
#[derive(Debug)]
struct AlreadyAnswered;

impl ToolReply for AlreadyAnswered {
    fn is_waiting(&self) -> bool {
        true
    }

    fn send(&self, answer: ToolAnswer) {
        if let Err(refusal) = answer {
            tracing::warn!(%refusal, "a reported tool was not taken in");
        }
    }
}

impl App {
    /// The rules about the tool calls over the components they read: who may call what, which
    /// sessions are the caller's children and which of them are listed, which transcript a
    /// call waits for, and why a `configure_children` call is refused.
    pub(in crate::app) fn tool_query(&self) -> ToolQuery<'_> {
        ToolQuery::new(&self.sessions, &self.agents, &self.transcripts)
    }

    /// Takes in a tool that was [answered](PartiturTool::fixed_answer) where the agent of
    /// `session` runs: it is handled as [`tool_call_received`](Self::tool_call_received)
    /// handles a call, but nobody waits for the answer. A refusal is only logged.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist, and the errors of
    /// [`tool_call_received`](Self::tool_call_received).
    pub(in crate::app) fn tool_reported(
        &mut self,
        session: SessionId,
        tool: PartiturTool,
    ) -> Result<(), AppError> {
        self.session(&session)?;
        self.tool_call_received(ToolCall {
            session,
            tool,
            reply: Arc::new(AlreadyAnswered),
        })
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
    /// user` when the session is the selected one and `kept in the session; ...` otherwise;
    /// `show_image` answers the same once its picture is kept. A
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
        if let Some(unloaded) = self.tool_query().waits_for(&call.session, &call.tool) {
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
            (None, PartiturTool::ShowImage { path }) => {
                match self.show_image(&session, &path, &reply).transpose() {
                    Some(handled) => handled,
                    None => return Ok(()),
                }
            }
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
    /// The call is refused, and nothing recorded, when it names no child, a session is not a
    /// child of `session`, a child is archived or named twice, or a suggestion is not allowed
    /// by the project's rules; a model is checked against the backend suggested, or else the
    /// child's own: the one its pending settings name, or the one it runs on
    /// ([`suggestion_backend`](crate::app::tools::suggestion_backend)).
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
        if let Some(refusal) = self
            .proposal_query()
            .refused_settings(&project, &children)?
        {
            return Ok(Err(refusal));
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
        if let Some(refusal) = blank_prompt_refusal(&prompt, decision) {
            return Ok(Err(refusal.to_owned()));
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
        let answer = match decided {
            ChildSend::Deliver => self.deliver_to_child(child, &prompt)?,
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
                    Some(Closing::by_orchestrator(by)),
                )?;
                if answers_question {
                    self.close_question(
                        child,
                        QuestionOutcome::Answered(prompt.clone()),
                        Decider::Orchestrator,
                    )?;
                }
                sent_answer(child, true)
            }
        };
        let prompted = TranscriptRecord::ChildPrompted {
            child: child.clone(),
            prompt,
            decision,
        };
        self.apply_update(session, &prompted)?;
        Ok(Ok(answer))
    }

    /// Delivers the orchestrator's `prompt` to `child` and returns the answer to the call. A
    /// child that holds earlier prompts only because its turn was cancelled
    /// ([`Standing::held_after_stop`](crate::app::Standing::held_after_stop)) takes the
    /// orchestrator's prompt as a decision to go on, as it would take the user's: the held
    /// prompts go out now, oldest first, and `prompt` after them. Any other child is
    /// [delivered](Self::deliver) to as usual.
    ///
    /// # Errors
    ///
    /// As [`deliver`](Self::deliver).
    fn deliver_to_child(&mut self, child: &SessionId, prompt: &str) -> Result<String, AppError> {
        let generated = Generated::FromOrchestrator(prompt.to_owned());
        if let Some(held) = self.standing().held_after_stop(child)? {
            self.turns.defer(child, generated);
            self.deliver_next(child)?;
            return Ok(released_answer(child, held));
        }
        let sent = self.deliver(child, generated)?;
        Ok(sent_answer(child, sent))
    }

    /// [`tools::child_works`] for `child`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the child does not exist.
    fn child_works(&self, child: &SessionId) -> Result<bool, AppError> {
        tools::child_works(|| self.in_turn(child), || self.has_queued(child))
    }

    /// `cancel_child`: drops every prompt the orchestrator sent `child` that has not gone out
    /// yet, then stops the current turn of `child` when it is in a turn or has a prompt that
    /// has not gone out; any other child is reported as not running. The answer names how many
    /// prompts it dropped. What the child holds for its own children stays.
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
        let dropped = self.turns.drop_deferred(child, |generated| {
            matches!(generated, Generated::FromOrchestrator(_))
        });
        let answer = if self.child_works(child)? {
            self.stop_turn(child.clone())?;
            cancel_requested(child)
        } else {
            not_running(child, self.session(child)?.status)
        };
        Ok(Ok(with_dropped(answer, dropped)))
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
