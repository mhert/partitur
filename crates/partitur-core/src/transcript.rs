//! Turns a stream of [`TranscriptRecord`]s into the entries a session view renders. A tool call
//! entry also carries the drawing its call shows the user, read again whenever the call's title
//! or input changes.

use std::path::{Path, PathBuf};

use crate::backend::{
    ChildOutcome, ChildState, Decision, GateDecision, PermissionOption, ProposedChild,
    SentAttachment, StopReason, TitleProposal, ToolContent, ToolKind, ToolStatus, TurnOrigin,
    WidgetSlot,
};
use crate::child_settings::ProposedSettings;
use crate::command_check::CheckOutcome;
use crate::drawing::{Drawing, KeptImage, ShownMark, ToShow};
use crate::ids::{
    PermissionId, PermissionOptionId, ProposalId, QuestionId, RepositoryId, ReviewId, SessionId,
    ToolCallId,
};
use crate::question::{Question, QuestionOutcome};
use crate::record::TranscriptRecord;
use crate::review::{OpenReview, ReviewDecision};
use crate::workflow::display::WorkflowRow;
use crate::workflow::{self, Decider, WorkflowEvent, WorkflowStatus};

/// One rendered item of a session's transcript.
///
/// Entries are derived from updates and are never persisted; persist the updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A message from the user.
    User {
        /// What the user typed.
        text: String,
        /// The files and images sent with it.
        attachments: Vec<SentAttachment>,
    },
    /// The agent's answer.
    Agent(String),
    /// The agent's reasoning.
    Thought(String),
    /// A tool call and its latest state.
    ToolCall {
        /// Identifies the call.
        id: ToolCallId,
        /// Human-readable summary.
        title: String,
        /// What the call does.
        kind: ToolKind,
        /// How far the call has progressed.
        status: ToolStatus,
        /// Output produced so far.
        content: Vec<ToolContent>,
        /// Files the call touches.
        locations: Vec<PathBuf>,
        /// The tool's input as JSON text.
        raw_input: Option<String>,
        /// The MCP tool's `CallToolResult` as JSON text.
        call_result: Option<String>,
        /// The MCP App widget the tool declares, and where its reading stands.
        widget: Option<WidgetSlot>,
        /// The SVG or HTML page the call shows the user, read from its title and input.
        drawing: Option<Drawing>,
    },
    /// A permission request and, once settled, its outcome.
    Permission {
        /// Identifies the request.
        id: PermissionId,
        /// The call that needs permission.
        tool_call_id: ToolCallId,
        /// Human-readable summary of the call.
        title: String,
        /// What the call does.
        kind: ToolKind,
        /// The choices offered to the user.
        options: Vec<PermissionOption>,
        /// `None` while unanswered; `Some(None)` when cancelled; `Some(Some(option))` when
        /// the user picked an option.
        answer: Option<Option<PermissionOptionId>>,
        /// What the check of its command came to, `None` when none ended.
        check: Option<CheckOutcome>,
    },
    /// An informational message.
    Notice(String),
    /// A turn the agent started without a prompt.
    AgentTurn,
    /// The end of an agent turn.
    TurnEnded(StopReason),
    /// A session failure.
    Failed(String),
    /// An orchestrator's proposal of child sessions and, once decided, the decision.
    Proposal {
        /// Identifies the proposal.
        id: ProposalId,
        /// The proposed children.
        children: Vec<ProposedChild>,
        /// `None` while the user has not decided.
        decision: Option<Decision>,
    },
    /// An orchestrator's proposal of new settings for running children and, once decided,
    /// the decision.
    Settings {
        /// Identifies the proposal.
        id: ProposalId,
        /// The proposed settings, one per child.
        children: Vec<ProposedSettings>,
        /// `None` while the user has not decided.
        decision: Option<Decision>,
    },
    /// A question the session asked the user and, once closed, how it was closed and by
    /// whom.
    Question {
        /// Identifies the question.
        id: QuestionId,
        /// The question and its options.
        question: Question,
        /// `None` while the question is open.
        outcome: Option<QuestionOutcome>,
        /// Who closed the question: the orchestrator when it answered for the user, else the
        /// user, and the user while it is open.
        decider: Decider,
    },
    /// A prompt the session's orchestrator sent it.
    OrchestratorPrompt(String),
    /// A prompt Partitur generated for an orchestrator.
    PartiturPrompt(String),
    /// The result of a child session's turn, as its orchestrator received it.
    ChildResult {
        /// The child session.
        child: SessionId,
        /// The repository the child works in.
        repository: RepositoryId,
        /// The child's display title.
        title: String,
        /// Who started the child's turn.
        origin: TurnOrigin,
        /// How the child's turn ended.
        outcome: ChildOutcome,
        /// The child's final answer of the turn.
        text: String,
        /// Where the child stood in its workflow, and what it waits for.
        state: ChildState,
    },
    /// A prompt the orchestrator sent one of its children with `send_to_child`.
    ChildPrompted {
        /// The child the prompt is for.
        child: SessionId,
        /// The prompt as the orchestrator wrote it.
        prompt: String,
        /// The decision on the child's gate the prompt came with, `None` for a plain prompt.
        decision: Option<GateDecision>,
    },
    /// A title one of the orchestrator's children proposed for itself.
    TitleProposal(TitleProposal),
    /// A picture file the agent showed the user.
    ShownImage(KeptImage),
    /// A step of the session's workflow, or the user's answer to one of its gates.
    Workflow {
        /// When it happened, in seconds since the Unix epoch.
        at: u64,
        /// What happened.
        event: WorkflowEvent,
        /// The row of its own the event shows in the transcript, `None` for an event without
        /// one.
        row: Option<WorkflowRow>,
    },
}

/// The renderable state of one session, rebuilt by applying [`TranscriptRecord`]s in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Transcript {
    entries: Vec<Entry>,
    usage: Option<(u64, u64)>,
    revision: u64,
    workflow: Option<WorkflowStatus>,
    reviews: Vec<ReviewEvent>,
}

/// A review request or decision of the session, in the order the records came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewEvent {
    /// A review was requested.
    Requested(OpenReview),
    /// The review `id` closed as `decision`, decided by `decider`.
    Closed {
        /// The review that closed.
        id: ReviewId,
        /// How it ended.
        decision: ReviewDecision,
        /// Who decided.
        decider: Decider,
    },
}

impl Entry {
    /// A message from the user with no attachments.
    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self::User {
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    /// The drawing this tool call showed the user: `None` for a call that carries none or
    /// failed, and for any other entry.
    #[must_use]
    pub fn shown_drawing(&self) -> Option<&Drawing> {
        match self {
            Self::ToolCall {
                drawing, status, ..
            } if *status != ToolStatus::Failed => drawing.as_ref(),
            _ => None,
        }
    }

    /// What this entry showed the user, ready to be shown again: a drawing, or a picture whose
    /// copy lies in the session's attachment folder `attachments`; `None` for an entry that
    /// showed nothing.
    #[must_use]
    pub fn to_show(&self, attachments: &Path) -> Option<ToShow> {
        match self {
            Self::ShownImage(image) => Some(ToShow::Image(attachments.join(&image.copy))),
            _ => self.shown_drawing().cloned().map(ToShow::Drawing),
        }
    }
}

impl Transcript {
    /// The review requests and decisions of the session, oldest first.
    #[must_use]
    pub fn reviews(&self) -> &[ReviewEvent] {
        &self.reviews
    }

    /// Records the child result `update` as its entry; any other update is left alone.
    fn push_child_result(&mut self, update: &TranscriptRecord) {
        if let TranscriptRecord::ChildResult {
            child,
            repository,
            title,
            origin,
            outcome,
            text,
            state,
        } = update
        {
            self.entries.push(Entry::ChildResult {
                child: child.clone(),
                repository: repository.clone(),
                title: title.clone(),
                origin: *origin,
                outcome: outcome.clone(),
                text: text.clone(),
                state: state.clone(),
            });
        }
    }

    /// Applies one update.
    ///
    /// Consecutive agent text (or thought) chunks merge into one entry, tool call updates
    /// patch the matching entry, a permission answer settles the latest still unanswered
    /// request with its id (a backend may reuse ids, for example after a restart), a
    /// proposal's decision likewise settles the latest undecided proposal with its id, a
    /// config change the agent rejected becomes a notice `could not change <option>:
    /// <error>`, and every call increments [`revision`](Self::revision).
    ///
    /// ```
    /// use partitur_core::{Entry, Transcript, TranscriptRecord};
    ///
    /// let mut transcript = Transcript::default();
    /// transcript.apply(&TranscriptRecord::AgentText("Hel".into()));
    /// transcript.apply(&TranscriptRecord::AgentText("lo".into()));
    /// assert_eq!(transcript.entries(), [Entry::Agent("Hello".into())]);
    /// ```
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per kind of update, each only handing its fields on"
    )]
    pub fn apply(&mut self, update: &TranscriptRecord) {
        self.revision = self.revision.saturating_add(1);
        match update {
            TranscriptRecord::UserText(text) => self.entries.push(Entry::user(text.clone())),
            TranscriptRecord::UserAttachments(list) => self.attach(list),
            TranscriptRecord::AgentText(chunk) => self.append_answer(chunk),
            TranscriptRecord::AgentThought(chunk) => self.append_thought(chunk),
            TranscriptRecord::ToolCall {
                id,
                title,
                kind,
                status,
                content,
                locations,
                raw_input,
                call_result,
                widget,
            } => {
                let drawing = Drawing::from_call(title, raw_input.as_deref());
                let entry = Entry::ToolCall {
                    id: id.clone(),
                    title: title.clone(),
                    kind: *kind,
                    status: *status,
                    content: content.clone(),
                    locations: locations.clone(),
                    raw_input: raw_input.clone(),
                    call_result: call_result.clone(),
                    widget: widget.clone(),
                    drawing,
                };
                self.replace_tool_call(id, entry);
            }
            TranscriptRecord::ToolCallUpdate {
                id,
                title,
                kind,
                status,
                content,
                raw_output,
                raw_input,
                call_result,
                widget,
            } => {
                let patch = ToolPatch {
                    title,
                    kind,
                    status,
                    content,
                    raw_output,
                    raw_input,
                    call_result,
                    widget,
                };
                self.patch_tool_call(id, &patch);
            }
            TranscriptRecord::PermissionRequested {
                id,
                tool_call_id,
                title,
                kind,
                options,
                ..
            } => self.entries.push(Entry::Permission {
                id: *id,
                tool_call_id: tool_call_id.clone(),
                title: title.clone(),
                kind: *kind,
                options: options.clone(),
                answer: None,
                check: None,
            }),
            TranscriptRecord::PermissionAnswered { id, option } => {
                self.answer_permission(*id, option.clone());
            }
            TranscriptRecord::CommandChecked { id, outcome } => {
                self.command_checked(*id, outcome.clone());
            }
            TranscriptRecord::Usage { used, size } => self.usage = Some((*used, *size)),
            TranscriptRecord::ConfigOptions(_)
            | TranscriptRecord::Title(_)
            | TranscriptRecord::RunningBackground(_)
            | TranscriptRecord::StartCommit { .. } => {}
            TranscriptRecord::ReviewRequested { review } => {
                self.reviews.push(ReviewEvent::Requested(review.clone()));
            }
            TranscriptRecord::ReviewClosed {
                id,
                decision,
                decider,
            } => self.reviews.push(ReviewEvent::Closed {
                id: id.clone(),
                decision: *decision,
                decider: *decider,
            }),
            TranscriptRecord::ConfigRejected { option, error, .. } => self
                .entries
                .push(Entry::Notice(format!("could not change {option}: {error}"))),
            TranscriptRecord::Notice(text) => self.entries.push(Entry::Notice(text.clone())),
            TranscriptRecord::TurnStarted => self.entries.push(Entry::AgentTurn),
            TranscriptRecord::TurnEnded(reason) => self.entries.push(Entry::TurnEnded(*reason)),
            TranscriptRecord::Failed(text) => self.entries.push(Entry::Failed(text.clone())),
            TranscriptRecord::ChildrenProposed { id, children } => {
                self.entries.push(Entry::Proposal {
                    id: id.clone(),
                    children: children.clone(),
                    decision: None,
                });
            }
            TranscriptRecord::SettingsProposed { id, children } => {
                self.entries.push(Entry::Settings {
                    id: id.clone(),
                    children: children.clone(),
                    decision: None,
                });
            }
            TranscriptRecord::ProposalDecided { id, decision } => {
                self.decide_proposal(id, decision);
            }
            TranscriptRecord::QuestionAsked { id, question } => self.ask_question(id, question),
            TranscriptRecord::QuestionClosed {
                id,
                outcome,
                decider,
            } => self.close_question(id, outcome, *decider),
            TranscriptRecord::OrchestratorPrompt(text) => {
                self.entries.push(Entry::OrchestratorPrompt(text.clone()));
            }
            TranscriptRecord::PartiturPrompt(text) => {
                self.entries.push(Entry::PartiturPrompt(text.clone()));
            }
            TranscriptRecord::ChildResult { .. } => self.push_child_result(update),
            TranscriptRecord::ChildPrompted {
                child,
                prompt,
                decision,
            } => self.entries.push(Entry::ChildPrompted {
                child: child.clone(),
                prompt: prompt.clone(),
                decision: *decision,
            }),
            TranscriptRecord::TitleProposed(title) => {
                self.entries.push(Entry::TitleProposal(title.clone()));
            }
            TranscriptRecord::ImageShown(image) => {
                self.entries.push(Entry::ShownImage(image.clone()));
            }
            TranscriptRecord::Workflow { at, event } => self.apply_workflow(*at, event),
        }
    }

    /// Records a workflow event with the row it shows, folding it into the transcript's own
    /// view of the workflow: the row is worded from the view after the event, so a started
    /// task's row names the latest plan's task of that number.
    fn apply_workflow(&mut self, at: u64, event: &WorkflowEvent) {
        self.workflow = workflow::apply(self.workflow.take(), event, at);
        let row = self
            .workflow
            .as_ref()
            .and_then(|status| workflow::transcript_row(status, event));
        self.entries.push(Entry::Workflow {
            at,
            event: event.clone(),
            row,
        });
    }

    /// Adds `list` to the prompt just before it, or to a prompt of its own when the last
    /// entry is not one.
    fn attach(&mut self, list: &[SentAttachment]) {
        if let Some(Entry::User { attachments, .. }) = self.entries.last_mut() {
            attachments.extend_from_slice(list);
        } else {
            self.entries.push(Entry::User {
                text: String::new(),
                attachments: list.to_vec(),
            });
        }
    }

    /// Adds `chunk` to the answer the transcript ends with, or starts a new answer with it.
    fn append_answer(&mut self, chunk: &str) {
        if let Some(Entry::Agent(text)) = self.entries.last_mut() {
            text.push_str(chunk);
        } else {
            self.entries.push(Entry::Agent(chunk.to_owned()));
        }
    }

    /// Adds `chunk` to the thought the transcript ends with, or starts a new thought with
    /// it.
    fn append_thought(&mut self, chunk: &str) {
        if let Some(Entry::Thought(text)) = self.entries.last_mut() {
            text.push_str(chunk);
        } else {
            self.entries.push(Entry::Thought(chunk.to_owned()));
        }
    }

    /// Builds a transcript by applying `updates` in order.
    pub fn from_updates<'a>(updates: impl IntoIterator<Item = &'a TranscriptRecord>) -> Self {
        let mut transcript = Self::default();
        for update in updates {
            transcript.apply(update);
        }
        transcript
    }

    /// The entries to render, oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The latest context usage as `(used, size)` tokens, if the agent reported any.
    pub fn usage(&self) -> Option<(u64, u64)> {
        self.usage
    }

    /// How many workflow events were applied.
    pub fn workflow_events(&self) -> u64 {
        self.workflow.as_ref().map_or(0, |status| status.applied)
    }

    /// The newest of the things `waiting` names, which are ordered oldest first, that the
    /// transcript holds, its pictures being kept in the session's attachment folder
    /// `attachments`; `None` when it holds none of them.
    #[must_use]
    pub fn newest_waiting(&self, waiting: &[ShownMark], attachments: &Path) -> Option<ToShow> {
        waiting.iter().rev().find_map(|mark| {
            self.entries
                .iter()
                .rev()
                .filter_map(|entry| entry.to_show(attachments))
                .find(|shown| shown.mark() == *mark)
        })
    }

    /// A counter that changes with every applied update, so views can tell when to redraw.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The children of the latest undecided proposal `id`, `None` when every proposal with
    /// that id is decided or there is none.
    pub fn pending_proposal(&self, id: &ProposalId) -> Option<&[ProposedChild]> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Proposal {
                id: existing,
                children,
                decision: None,
            } if existing == id => Some(children.as_slice()),
            _ => None,
        })
    }

    /// The settings of the latest undecided settings proposal `id`, `None` when every
    /// settings proposal with that id is decided or there is none.
    pub fn pending_settings_proposal(&self, id: &ProposalId) -> Option<&[ProposedSettings]> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Settings {
                id: existing,
                children,
                decision: None,
            } if existing == id => Some(children.as_slice()),
            _ => None,
        })
    }

    /// The latest question the user has not closed yet.
    pub fn open_question(&self) -> Option<(&QuestionId, &Question)> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Question {
                id,
                question,
                outcome: None,
                ..
            } => Some((id, question)),
            _ => None,
        })
    }

    /// The permission requests nobody has answered yet, oldest first.
    pub fn unanswered_permissions(&self) -> impl Iterator<Item = PermissionId> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Permission {
                id, answer: None, ..
            } => Some(*id),
            _ => None,
        })
    }

    /// The proposals the user has not decided yet, oldest first, with their children.
    pub fn pending_proposals(&self) -> impl Iterator<Item = (&ProposalId, &[ProposedChild])> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Proposal {
                id,
                children,
                decision: None,
            } => Some((id, children.as_slice())),
            _ => None,
        })
    }

    /// The settings proposals the user has not decided yet, oldest first, with their settings.
    pub fn pending_settings_proposals(
        &self,
    ) -> impl Iterator<Item = (&ProposalId, &[ProposedSettings])> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Settings {
                id,
                children,
                decision: None,
            } => Some((id, children.as_slice())),
            _ => None,
        })
    }

    /// Settles the latest unanswered permission request `id` with `option`; does nothing
    /// when none is open.
    fn answer_permission(&mut self, id: PermissionId, option: Option<PermissionOptionId>) {
        let request = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Permission {
                id: existing,
                answer,
                ..
            } if *existing == id && answer.is_none() => Some(answer),
            _ => None,
        });
        if let Some(answer) = request {
            *answer = Some(option);
        }
    }

    /// Keeps the `outcome` of a check on the latest unanswered permission request `id`; does
    /// nothing when none is open. An older request can have the same id, since they start again
    /// with each run of Partitur.
    fn command_checked(&mut self, id: PermissionId, outcome: CheckOutcome) {
        let request = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Permission {
                id: existing,
                answer: None,
                check,
                ..
            } if *existing == id => Some(check),
            _ => None,
        });
        if let Some(check) = request {
            *check = Some(outcome);
        }
    }

    /// Records `decision` on the latest undecided proposal `id`; does nothing when none is
    /// open.
    fn decide_proposal(&mut self, id: &ProposalId, decision: &Decision) {
        let open = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Proposal {
                id: existing,
                decision,
                ..
            }
            | Entry::Settings {
                id: existing,
                decision,
                ..
            } if existing == id && decision.is_none() => Some(decision),
            _ => None,
        });
        if let Some(open) = open {
            *open = Some(decision.clone());
        }
    }

    /// Appends the open question `id`.
    fn ask_question(&mut self, id: &QuestionId, question: &Question) {
        self.entries.push(Entry::Question {
            id: id.clone(),
            question: question.clone(),
            outcome: None,
            decider: Decider::User,
        });
    }

    /// Records `outcome` and `decider` on the question `id` while it is still open.
    fn close_question(&mut self, id: &QuestionId, outcome: &QuestionOutcome, decider: Decider) {
        let open = self.entries.iter_mut().rev().find_map(|entry| match entry {
            Entry::Question {
                id: existing,
                outcome,
                decider,
                ..
            } if existing == id && outcome.is_none() => Some((outcome, decider)),
            _ => None,
        });
        if let Some((open, closer)) = open {
            *open = Some(outcome.clone());
            *closer = decider;
        }
    }

    fn tool_call_entry(&mut self, id: &ToolCallId) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .find(|entry| matches!(entry, Entry::ToolCall { id: existing, .. } if existing == id))
    }

    /// Replaces the entry of the tool call `id` with `entry`, or appends `entry` when the
    /// call is new.
    fn replace_tool_call(&mut self, id: &ToolCallId, entry: Entry) {
        match self.tool_call_entry(id) {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
    }

    /// Overwrites the given fields of the tool call `id`, creating the entry with defaults
    /// for the missing fields when the call is unknown.
    fn patch_tool_call(&mut self, id: &ToolCallId, patch: &ToolPatch<'_>) {
        if let Some(Entry::ToolCall {
            title,
            kind,
            status,
            content,
            raw_input,
            call_result,
            widget,
            drawing,
            ..
        }) = self.tool_call_entry(id)
        {
            if let Some(new) = patch.title {
                title.clone_from(new);
            }
            if let Some(new) = patch.kind {
                *kind = *new;
            }
            if let Some(new) = patch.status {
                *status = *new;
            }
            if let Some(new) = patch.content {
                content.clone_from(new);
            }
            fill_from_raw_output(content, patch.raw_output.as_ref());
            if let Some(new) = patch.raw_input {
                *raw_input = Some(new.clone());
            }
            if let Some(new) = patch.call_result {
                *call_result = Some(new.clone());
            }
            if let Some(new) = patch.widget {
                *widget = Some(new.clone());
            }
            if patch.title.is_some() || patch.raw_input.is_some() {
                *drawing = Drawing::from_call(title, raw_input.as_deref());
            }
        } else {
            let mut content = patch.content.clone().unwrap_or_default();
            fill_from_raw_output(&mut content, patch.raw_output.as_ref());
            let title = patch.title.clone().unwrap_or_default();
            let drawing = Drawing::from_call(&title, patch.raw_input.as_deref());
            self.entries.push(Entry::ToolCall {
                id: id.clone(),
                title,
                kind: patch.kind.unwrap_or(ToolKind::Other),
                status: patch.status.unwrap_or(ToolStatus::Pending),
                content,
                locations: Vec::new(),
                raw_input: patch.raw_input.clone(),
                call_result: patch.call_result.clone(),
                widget: patch.widget.clone(),
                drawing,
            });
        }
    }
}

/// The fields a [`TranscriptRecord::ToolCallUpdate`] changes; `None` leaves a field as it is.
struct ToolPatch<'a> {
    title: &'a Option<String>,
    kind: &'a Option<ToolKind>,
    status: &'a Option<ToolStatus>,
    content: &'a Option<Vec<ToolContent>>,
    raw_output: &'a Option<String>,
    raw_input: &'a Option<String>,
    call_result: &'a Option<String>,
    widget: &'a Option<WidgetSlot>,
}

/// Shows a tool's raw output as its text when the entry has no content: content such as a diff
/// is never replaced by the raw result that accompanies it.
fn fill_from_raw_output(content: &mut Vec<ToolContent>, raw_output: Option<&String>) {
    if let (true, Some(text)) = (content.is_empty(), raw_output) {
        content.push(ToolContent::Text(text.clone()));
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;
    use crate::backend::{PermissionKind, SentAttachment, Widget};
    use crate::question::QuestionOption;
    use crate::workflow::display::{PhasePill, Tone};
    use crate::{GateKind, ModuleId, PlannedTask, SuperpowersV7Event};

    #[test]
    fn attachments_join_the_prompt_before_them() {
        let mut transcript = Transcript::default();
        let shot = SentAttachment::Image {
            name: "shot.png".into(),
            copy: "1-shot.png".into(),
            preview: Some("1-shot.preview.png".into()),
        };
        transcript.apply(&TranscriptRecord::UserText("look".into()));
        transcript.apply(&TranscriptRecord::UserAttachments(vec![shot.clone()]));
        assert_eq!(
            transcript.entries(),
            [Entry::User {
                text: "look".into(),
                attachments: vec![shot]
            }]
        );
    }

    #[test]
    fn attachments_without_a_prompt_before_them_make_their_own() {
        let mut transcript = Transcript::default();
        let file = SentAttachment::File {
            name: "a.rs".into(),
            path: "/w/a.rs".into(),
        };
        transcript.apply(&TranscriptRecord::AgentText("hi".into()));
        transcript.apply(&TranscriptRecord::UserAttachments(vec![file.clone()]));
        assert_eq!(
            transcript.entries()[1],
            Entry::User {
                text: String::new(),
                attachments: vec![file]
            }
        );
    }

    #[test]
    fn attachments_change_the_revision() {
        let mut transcript = Transcript::default();
        transcript.apply(&TranscriptRecord::UserText("look".into()));
        let before = transcript.revision();
        transcript.apply(&TranscriptRecord::UserAttachments(Vec::new()));
        assert_ne!(transcript.revision(), before);
    }

    fn agent(text: &str) -> TranscriptRecord {
        TranscriptRecord::AgentText(text.into())
    }

    fn tool_call(id: &str, title: &str) -> TranscriptRecord {
        TranscriptRecord::ToolCall {
            id: ToolCallId::new(id),
            title: title.into(),
            kind: ToolKind::Read,
            status: ToolStatus::Pending,
            content: vec![ToolContent::Text("first".into())],
            locations: vec![PathBuf::from("a.rs")],
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    fn tool_update(id: &str) -> TranscriptRecord {
        TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new(id),
            title: None,
            kind: None,
            status: None,
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    fn drawing_of(transcript: &Transcript) -> Option<crate::Drawing> {
        match transcript.entries() {
            [Entry::ToolCall { drawing, .. }] => drawing.clone(),
            other => panic!("expected one tool call, got {other:?}"),
        }
    }

    fn svg(markup: &str) -> crate::Drawing {
        crate::Drawing {
            kind: crate::DrawingKind::Svg,
            markup: markup.into(),
        }
    }

    /// A call record of `title` with `input`.
    fn call_with(title: &str, input: Option<&str>) -> TranscriptRecord {
        let TranscriptRecord::ToolCall {
            id,
            kind,
            status,
            content,
            locations,
            call_result,
            widget,
            ..
        } = tool_call("d", title)
        else {
            panic!("not a call");
        };
        TranscriptRecord::ToolCall {
            id,
            title: title.into(),
            kind,
            status,
            content,
            locations,
            raw_input: input.map(Into::into),
            call_result,
            widget,
        }
    }

    /// An update of call `d` that sets only `title`, `raw_input` and `status`.
    fn update_with(
        title: Option<&str>,
        input: Option<&str>,
        status: Option<ToolStatus>,
    ) -> TranscriptRecord {
        TranscriptRecord::ToolCallUpdate {
            title: title.map(Into::into),
            raw_input: input.map(Into::into),
            status,
            kind: None,
            content: None,
            raw_output: None,
            call_result: None,
            widget: None,
            id: ToolCallId::new("d"),
        }
    }

    const SVG_INPUT: &str = r#"{"svg":"<svg/>"}"#;

    #[test]
    fn a_drawing_call_carries_its_drawing_once_its_input_arrives() {
        let mut transcript =
            Transcript::from_updates(&[call_with("mcp__partitur__show_svg", None)]);
        assert_eq!(drawing_of(&transcript), None);
        transcript.apply(&update_with(None, Some(SVG_INPUT), None));
        assert_eq!(drawing_of(&transcript), Some(svg("<svg/>")));
        transcript.apply(&update_with(None, None, Some(ToolStatus::Completed)));
        assert_eq!(drawing_of(&transcript), Some(svg("<svg/>")));
    }

    #[test]
    fn a_title_that_arrives_after_the_input_makes_the_drawing() {
        let mut transcript = Transcript::from_updates(&[call_with("Tool", Some(SVG_INPUT))]);
        assert_eq!(drawing_of(&transcript), None);
        transcript.apply(&update_with(Some("mcp__partitur__show_svg"), None, None));
        assert_eq!(drawing_of(&transcript), Some(svg("<svg/>")));
        transcript.apply(&update_with(Some("Other"), None, None));
        assert_eq!(drawing_of(&transcript), None);
    }

    #[test]
    fn a_stored_drawing_call_and_an_update_creating_one_carry_the_drawing() {
        let input = r#"{"html":"<p/>"}"#;
        let created =
            Transcript::from_updates(&[call_with("mcp__partitur__show_html", Some(input))]);
        let from_update = Transcript::from_updates(&[update_with(
            Some("mcp__partitur__show_html"),
            Some(input),
            None,
        )]);
        for transcript in [created, from_update] {
            assert_eq!(
                drawing_of(&transcript).map(|drawing| drawing.kind),
                Some(crate::DrawingKind::Html)
            );
        }
    }

    fn image(n: u32) -> KeptImage {
        KeptImage {
            path: "/work/shot.png".into(),
            copy: format!("{n}-shot.png").into(),
        }
    }

    /// The newest of `waiting` that `records` showed, their pictures being kept in `/a`.
    fn newest(records: &[TranscriptRecord], waiting: &[&ToShow]) -> Option<ToShow> {
        let waiting: Vec<_> = waiting.iter().map(|shown| shown.mark()).collect();
        Transcript::from_updates(records).newest_waiting(&waiting, Path::new("/a"))
    }

    #[test]
    fn an_image_shown_is_an_entry_of_its_own() {
        let transcript = Transcript::from_updates(&[TranscriptRecord::ImageShown(image(1))]);
        assert_eq!(transcript.entries(), [Entry::ShownImage(image(1))]);
        assert_eq!(transcript.entries()[0].shown_drawing(), None);
    }

    #[test]
    fn the_newest_waiting_thing_the_transcript_holds_is_found() {
        let drawing = ToShow::Drawing(svg("<svg/>"));
        let picture = |n: u32| ToShow::Image(format!("/a/{n}-shot.png").into());
        let records = [
            TranscriptRecord::ImageShown(image(1)),
            call_with("mcp__partitur__show_svg", Some(SVG_INPUT)),
            TranscriptRecord::ImageShown(image(2)),
            agent("done"),
        ];

        // The order they wait in counts, not the transcript's.
        assert_eq!(
            newest(&records, &[&picture(2), &drawing]),
            Some(drawing.clone())
        );
        // One the transcript does not hold is passed over.
        assert_eq!(
            newest(&records, &[&picture(1), &picture(3)]),
            Some(picture(1))
        );
        assert_eq!(newest(&records, &[&picture(3)]), None);
        assert_eq!(newest(&records, &[]), None);
    }

    #[test]
    fn a_failed_drawing_was_not_shown() {
        let call = call_with("mcp__partitur__show_svg", Some(SVG_INPUT));
        for status in [
            ToolStatus::Pending,
            ToolStatus::InProgress,
            ToolStatus::Completed,
        ] {
            let transcript =
                Transcript::from_updates(&[call.clone(), update_with(None, None, Some(status))]);
            assert_eq!(
                transcript.entries()[0].shown_drawing(),
                Some(&svg("<svg/>")),
                "{status:?}"
            );
        }

        let failed = [call, update_with(None, None, Some(ToolStatus::Failed))];

        let transcript = Transcript::from_updates(&failed);
        assert_eq!(transcript.entries()[0].shown_drawing(), None);
        assert_eq!(newest(&failed, &[&ToShow::Drawing(svg("<svg/>"))]), None);
    }

    fn permission(id: u64) -> TranscriptRecord {
        TranscriptRecord::PermissionRequested {
            id: PermissionId(id),
            tool_call_id: ToolCallId::new("t-1"),
            title: "Run tests".into(),
            kind: ToolKind::Execute,
            options: vec![PermissionOption {
                id: PermissionOptionId::new("allow"),
                name: "Allow".into(),
                kind: PermissionKind::AllowOnce,
            }],
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        }
    }

    fn child(repository: &str, title: &str) -> ProposedChild {
        ProposedChild {
            suggested: crate::Suggested::default(),
            repository: RepositoryId::try_from(repository).unwrap(),
            prompt: format!("Work on {repository}"),
            title: title.into(),
            title_source: crate::TitleSource::Given,
            base: None,
        }
    }

    /// The row each workflow entry shows, `None` for every other entry.
    fn rows(transcript: &Transcript) -> Vec<Option<WorkflowRow>> {
        let workflow = |entry: &Entry| match entry.clone() {
            Entry::Workflow { row, .. } => row,
            _ => None,
        };
        transcript.entries().iter().map(workflow).collect()
    }

    /// The row of a started task without a remark.
    fn task_row(label: &str, title: Option<&str>, files: Vec<String>) -> WorkflowRow {
        WorkflowRow::Task {
            label: label.into(),
            title: title.map(str::to_owned),
            files,
            note: None,
        }
    }

    #[test]
    fn workflow_events_are_counted_and_tasks_resolve_their_title() {
        let planned = PlannedTask {
            n: 4,
            title: "Add WorktreeFate".into(),
            files: vec!["src/session.rs".into()],
        };
        let start = |n| TranscriptRecord::Workflow {
            at: 2,
            event: WorkflowEvent::from(SuperpowersV7Event::StartTask { n, note: None }),
        };
        let transcript = Transcript::from_updates(&[
            TranscriptRecord::Workflow {
                at: 1,
                event: WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                    path: "plan.md".into(),
                    tasks: vec![planned.clone()],
                    checkpoints: Vec::new(),
                }),
            },
            start(4),
            start(9),
            TranscriptRecord::Workflow {
                at: 3,
                event: WorkflowEvent::GateClosed {
                    module: ModuleId::SuperpowersV7,
                    gate: GateKind::new(crate::workflow::superpowers_v7::PLAN),
                    by: crate::GateCloser::Approve,
                    decider: crate::Decider::User,
                },
            },
            TranscriptRecord::Notice("n".into()),
        ]);
        assert_eq!(transcript.workflow_events(), 4);

        assert_eq!(
            rows(&transcript),
            [
                None,
                Some(task_row(
                    "task 4",
                    Some(&planned.title),
                    planned.files.clone()
                )),
                Some(task_row("task 9", None, Vec::new())),
                None,
                None
            ]
        );
    }

    #[test]
    fn the_phases_of_a_task_show_their_pill() {
        let mut updates = vec![TranscriptRecord::Workflow {
            at: 1,
            event: WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                path: "plan.md".into(),
                tasks: Vec::new(),
                checkpoints: Vec::new(),
            }),
        }];
        for event in [
            SuperpowersV7Event::WriteFailingTest { n: 2, note: None },
            SuperpowersV7Event::MakeTestPass { n: 2, note: None },
            SuperpowersV7Event::StartRefactoring { n: 2, note: None },
            SuperpowersV7Event::FinishTask { n: 2, note: None },
            SuperpowersV7Event::StartBrainstorming,
        ] {
            updates.push(TranscriptRecord::Workflow {
                at: 2,
                event: WorkflowEvent::from(event),
            });
        }
        let transcript = Transcript::from_updates(&updates);
        let phase = |text: &str, tone| {
            Some(WorkflowRow::Phase {
                label: "tdd".into(),
                pill: PhasePill {
                    text: text.into(),
                    tone,
                },
                note: None,
            })
        };
        assert_eq!(
            rows(&transcript),
            [
                None,
                phase("red", Tone::Red),
                phase("green", Tone::Green),
                phase("refactor", Tone::Neutral),
                None,
                None
            ]
        );
    }

    #[test]
    fn a_new_workflow_forgets_the_tasks_of_the_last_plan() {
        let planned = PlannedTask {
            n: 1,
            title: "Old task".into(),
            files: Vec::new(),
        };
        let workflow = |event| TranscriptRecord::Workflow {
            at: 1,
            event: WorkflowEvent::from(event),
        };
        let transcript = Transcript::from_updates(&[
            workflow(SuperpowersV7Event::RequestPlanApproval {
                path: "plan.md".into(),
                tasks: vec![planned],
                checkpoints: Vec::new(),
            }),
            workflow(SuperpowersV7Event::StartSession {
                topic: "Next".into(),
            }),
            workflow(SuperpowersV7Event::StartTask { n: 1, note: None }),
        ]);

        assert_eq!(
            rows(&transcript),
            [None, None, Some(task_row("task 1", None, Vec::new()))]
        );
    }

    #[test]
    fn a_question_entry_closes_with_its_outcome() {
        let id = QuestionId::new();
        let question = Question {
            text: "Which?".into(),
            options: vec![
                QuestionOption {
                    label: "a".into(),
                    description: None,
                },
                QuestionOption {
                    label: "b".into(),
                    description: None,
                },
            ],
        };
        let mut transcript = Transcript::default();
        transcript.apply(&TranscriptRecord::QuestionAsked {
            id: id.clone(),
            question: question.clone(),
        });
        assert_eq!(transcript.open_question(), Some((&id, &question)));

        transcript.apply(&TranscriptRecord::QuestionClosed {
            id: QuestionId::new(),
            outcome: QuestionOutcome::Superseded,
            decider: crate::Decider::User,
        });
        assert!(transcript.open_question().is_some());

        transcript.apply(&TranscriptRecord::QuestionClosed {
            id: id.clone(),
            outcome: QuestionOutcome::Cancelled,
            decider: crate::Decider::User,
        });
        transcript.apply(&TranscriptRecord::QuestionClosed {
            id: id.clone(),
            outcome: QuestionOutcome::Answered("a".into()),
            decider: crate::Decider::User,
        });
        assert_eq!(transcript.open_question(), None);
        assert_eq!(
            transcript.entries(),
            [Entry::Question {
                id,
                question,
                outcome: Some(QuestionOutcome::Cancelled),
                decider: crate::Decider::User,
            }]
        );
    }

    #[test]
    fn a_question_entry_names_who_answered_it() {
        let question = Question {
            text: "Which?".into(),
            options: Vec::new(),
        };
        for decider in [crate::Decider::Orchestrator, crate::Decider::User] {
            let id = QuestionId::new();
            let mut transcript = Transcript::default();
            transcript.apply(&TranscriptRecord::QuestionAsked {
                id: id.clone(),
                question: question.clone(),
            });
            assert!(matches!(
                transcript.entries(),
                [Entry::Question {
                    decider: crate::Decider::User,
                    ..
                }]
            ));

            transcript.apply(&TranscriptRecord::QuestionClosed {
                id: id.clone(),
                outcome: QuestionOutcome::Answered("a".into()),
                decider,
            });

            assert_eq!(
                transcript.entries(),
                [Entry::Question {
                    id,
                    question: question.clone(),
                    outcome: Some(QuestionOutcome::Answered("a".into())),
                    decider,
                }]
            );
        }
    }

    #[test]
    fn a_proposal_is_decided_once_and_pending_proposal_finds_the_latest_open_one() {
        let id = ProposalId::new();
        let children = vec![child("api", "API endpoint")];
        let children2 = vec![child("api", "API endpoint"), child("web", "Web page")];
        let rejected = Decision::Rejected {
            note: Some("later".into()),
        };
        let mut transcript = Transcript::from_updates(&[
            TranscriptRecord::ChildrenProposed {
                id: id.clone(),
                children: children.clone(),
            },
            TranscriptRecord::ProposalDecided {
                id: id.clone(),
                decision: rejected.clone(),
            },
            TranscriptRecord::ChildrenProposed {
                id: id.clone(),
                children: children2.clone(),
            },
        ]);
        assert_eq!(
            transcript.entries(),
            [
                Entry::Proposal {
                    id: id.clone(),
                    children,
                    decision: Some(rejected.clone()),
                },
                Entry::Proposal {
                    id: id.clone(),
                    children: children2.clone(),
                    decision: None,
                },
            ]
        );
        assert_eq!(transcript.pending_proposal(&id), Some(children2.as_slice()));

        transcript.apply(&TranscriptRecord::ProposalDecided {
            id: id.clone(),
            decision: Decision::Approved(Vec::new()),
        });
        assert_eq!(transcript.pending_proposal(&id), None);
        assert!(matches!(
            transcript.entries(),
            [
                Entry::Proposal { decision: Some(first), .. },
                Entry::Proposal { decision: Some(Decision::Approved(_)), .. },
            ] if *first == rejected
        ));

        let decided = transcript.entries().to_vec();
        let unknown = ProposalId::new();
        transcript.apply(&TranscriptRecord::ProposalDecided {
            id: unknown.clone(),
            decision: Decision::Rejected { note: None },
        });
        assert_eq!(transcript.entries(), decided);
        assert_eq!(transcript.pending_proposal(&unknown), None);
    }

    #[test]
    fn a_settings_proposal_is_pending_until_decided() {
        let id = ProposalId::new();
        let children = vec![ProposedSettings {
            child: SessionId::new(),
            suggested: crate::Suggested::default(),
        }];
        let mut transcript = Transcript::from_updates(&[TranscriptRecord::SettingsProposed {
            id: id.clone(),
            children: children.clone(),
        }]);
        assert_eq!(
            transcript.pending_settings_proposal(&id),
            Some(children.as_slice())
        );
        assert_eq!(
            transcript.pending_settings_proposals().collect::<Vec<_>>(),
            vec![(&id, children.as_slice())]
        );
        assert_eq!(transcript.pending_proposal(&id), None);

        transcript.apply(&TranscriptRecord::ProposalDecided {
            id: id.clone(),
            decision: Decision::Configured(vec![]),
        });

        assert_eq!(transcript.pending_settings_proposal(&id), None);
        assert_eq!(transcript.pending_settings_proposals().count(), 0);
        assert!(matches!(
            transcript.entries(),
            [Entry::Settings {
                decision: Some(Decision::Configured(_)),
                ..
            }]
        ));
    }

    #[test]
    fn pending_proposals_lists_the_undecided_ones_oldest_first() {
        let (decided, first, second) = (ProposalId::new(), ProposalId::new(), ProposalId::new());
        let transcript = Transcript::from_updates(&[
            TranscriptRecord::ChildrenProposed {
                id: decided.clone(),
                children: vec![child("api", "API endpoint")],
            },
            TranscriptRecord::ChildrenProposed {
                id: first.clone(),
                children: vec![child("web", "Web page")],
            },
            TranscriptRecord::ProposalDecided {
                id: decided,
                decision: Decision::Rejected { note: None },
            },
            TranscriptRecord::ChildrenProposed {
                id: second.clone(),
                children: vec![child("api", "API test")],
            },
        ]);

        let pending: Vec<_> = transcript.pending_proposals().collect();

        assert_eq!(
            pending,
            [
                (&first, [child("web", "Web page")].as_slice()),
                (&second, [child("api", "API test")].as_slice()),
            ]
        );
        assert_eq!(
            transcript.pending_proposal(&first),
            Some([child("web", "Web page")].as_slice())
        );
        assert_eq!(transcript.pending_proposal(&ProposalId::new()), None);
    }

    #[test]
    fn prompts_and_results_become_their_own_entries() {
        let child = SessionId::new();
        let api = RepositoryId::try_from("api").unwrap();
        let proposal = TitleProposal {
            child: child.clone(),
            repository: api.clone(),
            title: "API endpoint".into(),
            proposed: "Auth endpoint".into(),
            by_user: true,
        };
        let state = ChildState {
            step: Some("execute · 4/11".into()),
            waits: None,
        };
        let transcript = Transcript::from_updates(&[
            TranscriptRecord::OrchestratorPrompt("do it".into()),
            TranscriptRecord::PartiturPrompt("children started".into()),
            agent("working"),
            TranscriptRecord::ChildResult {
                child: child.clone(),
                repository: api.clone(),
                title: "API endpoint".into(),
                origin: TurnOrigin::User,
                outcome: ChildOutcome::Failed("boom".into()),
                text: "half done".into(),
                state: state.clone(),
            },
            agent("next"),
            TranscriptRecord::ChildPrompted {
                child: child.clone(),
                prompt: "Also add tests".into(),
                decision: Some(GateDecision::Approve),
            },
            TranscriptRecord::TitleProposed(proposal.clone()),
        ]);
        assert_eq!(
            transcript.entries(),
            [
                Entry::OrchestratorPrompt("do it".into()),
                Entry::PartiturPrompt("children started".into()),
                Entry::Agent("working".into()),
                Entry::ChildResult {
                    child: child.clone(),
                    repository: api.clone(),
                    title: "API endpoint".into(),
                    origin: TurnOrigin::User,
                    outcome: ChildOutcome::Failed("boom".into()),
                    text: "half done".into(),
                    state,
                },
                Entry::Agent("next".into()),
                Entry::ChildPrompted {
                    child: child.clone(),
                    prompt: "Also add tests".into(),
                    decision: Some(GateDecision::Approve),
                },
                Entry::TitleProposal(proposal),
            ]
        );
    }

    #[test]
    fn consecutive_agent_chunks_merge_into_one_entry() {
        let transcript = Transcript::from_updates(&[agent("Hel"), agent("lo"), agent("!")]);
        assert_eq!(transcript.entries(), [Entry::Agent("Hello!".into())]);
    }

    #[test]
    fn a_user_message_between_chunks_starts_a_new_agent_entry() {
        let transcript = Transcript::from_updates(&[
            agent("one"),
            TranscriptRecord::UserText("question".into()),
            agent("two"),
        ]);
        assert_eq!(
            transcript.entries(),
            [
                Entry::Agent("one".into()),
                Entry::user("question"),
                Entry::Agent("two".into()),
            ]
        );
    }

    #[test]
    fn thought_chunks_merge_separately_from_text() {
        let thought = |text: &str| TranscriptRecord::AgentThought(text.into());
        let transcript = Transcript::from_updates(&[
            thought("hm"),
            thought("m"),
            agent("answer"),
            thought("again"),
        ]);
        assert_eq!(
            transcript.entries(),
            [
                Entry::Thought("hmm".into()),
                Entry::Agent("answer".into()),
                Entry::Thought("again".into()),
            ]
        );
    }

    #[test]
    fn a_repeated_tool_call_replaces_the_entry_in_place() {
        let transcript = Transcript::from_updates(&[
            tool_call("t-1", "old"),
            TranscriptRecord::Notice("between".into()),
            tool_call("t-2", "other"),
            tool_call("t-1", "new"),
        ]);
        let titles: Vec<_> = transcript
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                Entry::ToolCall { title, .. } => Some(title.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(titles, ["new", "other"]);
    }

    #[test]
    fn a_tool_call_update_patches_only_the_given_fields() {
        let mut transcript = Transcript::from_updates(&[tool_call("t-1", "Read a.rs")]);
        transcript.apply(&TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: None,
            kind: None,
            status: Some(ToolStatus::InProgress),
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        });
        let expected = |title: &str, kind, status, content: &str| Entry::ToolCall {
            id: ToolCallId::new("t-1"),
            title: title.into(),
            kind,
            status,
            content: vec![ToolContent::Text(content.into())],
            locations: vec![PathBuf::from("a.rs")],
            raw_input: None,
            call_result: None,
            widget: None,
            drawing: None,
        };
        assert_eq!(
            transcript.entries(),
            [expected(
                "Read a.rs",
                ToolKind::Read,
                ToolStatus::InProgress,
                "first"
            )]
        );

        transcript.apply(&TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: Some("Edit a.rs".into()),
            kind: Some(ToolKind::Edit),
            status: Some(ToolStatus::Completed),
            content: Some(vec![ToolContent::Text("second".into())]),
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        });
        assert_eq!(
            transcript.entries(),
            [expected(
                "Edit a.rs",
                ToolKind::Edit,
                ToolStatus::Completed,
                "second"
            )]
        );
    }

    #[test]
    fn raw_output_fills_an_empty_tool_entry_but_never_replaces_a_diff() {
        let raw = |content, raw_output: &str| TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("t-1"),
            title: None,
            kind: None,
            status: None,
            content,
            raw_output: Some(raw_output.into()),
            raw_input: None,
            call_result: None,
            widget: None,
        };
        let entry = |title: &str, content| {
            [Entry::ToolCall {
                id: ToolCallId::new("t-1"),
                title: title.into(),
                kind: if title.is_empty() {
                    ToolKind::Other
                } else {
                    ToolKind::Edit
                },
                status: if title.is_empty() {
                    ToolStatus::Pending
                } else {
                    ToolStatus::InProgress
                },
                content,
                locations: Vec::new(),
                raw_input: None,
                call_result: None,
                widget: None,
                drawing: None,
            }]
        };
        let diff = ToolContent::Diff {
            path: PathBuf::from("a.rs"),
            old: None,
            new: "x".into(),
        };
        let call = |content| TranscriptRecord::ToolCall {
            id: ToolCallId::new("t-1"),
            title: "Edit".into(),
            kind: ToolKind::Edit,
            status: ToolStatus::InProgress,
            content,
            locations: Vec::new(),
            raw_input: None,
            call_result: None,
            widget: None,
        };

        let mut transcript = Transcript::from_updates(&[call(vec![diff.clone()])]);
        transcript.apply(&raw(None, "ok"));
        assert_eq!(transcript.entries(), entry("Edit", vec![diff]));

        let mut transcript = Transcript::from_updates(&[call(Vec::new())]);
        transcript.apply(&raw(None, "ok"));
        assert_eq!(
            transcript.entries(),
            entry("Edit", vec![ToolContent::Text("ok".into())])
        );

        let mut transcript = Transcript::from_updates(&[call(Vec::new())]);
        transcript.apply(&raw(Some(vec![ToolContent::Text("new".into())]), "raw"));
        assert_eq!(
            transcript.entries(),
            entry("Edit", vec![ToolContent::Text("new".into())])
        );

        let mut transcript = Transcript::default();
        transcript.apply(&raw(None, "ok"));
        assert_eq!(
            transcript.entries(),
            entry("", vec![ToolContent::Text("ok".into())])
        );
    }

    /// The Jira issue widget of the `atlassian` server.
    fn jira_widget() -> Widget {
        Widget {
            server: "atlassian".into(),
            uri: "ui://jira/issue".into(),
            html: "<p>issue</p>".into(),
            meta: "{}".into(),
        }
    }

    /// The updates of a widget tool call: announced loading its widget, the widget read, then
    /// completed with its result.
    fn widget_updates() -> Vec<TranscriptRecord> {
        let change = |widget, call_result: Option<&str>| TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("w1"),
            title: None,
            kind: None,
            status: call_result.map(|_| ToolStatus::Completed),
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: call_result.map(str::to_owned),
            widget,
        };
        vec![
            TranscriptRecord::ToolCall {
                id: ToolCallId::new("w1"),
                title: "getJiraIssue".into(),
                kind: ToolKind::Other,
                status: ToolStatus::Pending,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: Some(r#"{"issueKey":"PROJ-1"}"#.into()),
                call_result: None,
                widget: Some(WidgetSlot::Loading {
                    server: "atlassian".into(),
                    uri: "ui://jira/issue".into(),
                }),
            },
            change(Some(WidgetSlot::Ready(jira_widget())), None),
            change(None, Some(r#"{"isError":false}"#)),
        ]
    }

    /// The entry of the widget tool call once all of [`widget_updates`] applied.
    fn widget_entry() -> Entry {
        Entry::ToolCall {
            id: ToolCallId::new("w1"),
            title: "getJiraIssue".into(),
            kind: ToolKind::Other,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: Some(r#"{"issueKey":"PROJ-1"}"#.into()),
            call_result: Some(r#"{"isError":false}"#.into()),
            widget: Some(WidgetSlot::Ready(jira_widget())),
            drawing: None,
        }
    }

    #[test]
    fn widget_update_fills_the_entry() {
        let updates = widget_updates();
        let mut transcript = Transcript::default();
        transcript.apply(&updates[0]);
        let loading = Some(WidgetSlot::Loading {
            server: "atlassian".into(),
            uri: "ui://jira/issue".into(),
        });
        assert!(matches!(
            &transcript.entries()[0],
            Entry::ToolCall { widget, raw_input: Some(_), .. } if *widget == loading
        ));
        transcript.apply(&updates[1]);
        transcript.apply(&updates[2]);
        // A later input overwrites the one the call was announced with.
        transcript.apply(&TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("w1"),
            title: None,
            kind: None,
            status: None,
            content: None,
            raw_output: None,
            raw_input: Some("{}".into()),
            call_result: None,
            widget: None,
        });
        assert_eq!(
            transcript.entries(),
            [Entry::ToolCall {
                id: ToolCallId::new("w1"),
                title: "getJiraIssue".into(),
                kind: ToolKind::Other,
                status: ToolStatus::Completed,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: Some("{}".into()),
                call_result: Some(r#"{"isError":false}"#.into()),
                widget: Some(WidgetSlot::Ready(jira_widget())),
                drawing: None,
            }]
        );
    }

    #[test]
    fn persisted_widget_replays_without_requests() {
        let stored: Vec<TranscriptRecord> = widget_updates()
            .iter()
            .map(|update| {
                let line = serde_json::to_string(update).unwrap();
                serde_json::from_str(&line).unwrap()
            })
            .collect();
        let transcript = Transcript::from_updates(&stored);
        assert_eq!(transcript.entries(), [widget_entry()]);
    }

    #[test]
    fn a_widget_update_for_an_unknown_call_creates_the_entry_with_it() {
        let mut transcript = Transcript::default();
        transcript.apply(&TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("w1"),
            title: None,
            kind: None,
            status: None,
            content: None,
            raw_output: None,
            raw_input: Some("{}".into()),
            call_result: Some("{}".into()),
            widget: Some(WidgetSlot::Ready(jira_widget())),
        });
        assert_eq!(
            transcript.entries(),
            [Entry::ToolCall {
                id: ToolCallId::new("w1"),
                title: String::new(),
                kind: ToolKind::Other,
                status: ToolStatus::Pending,
                content: Vec::new(),
                locations: Vec::new(),
                raw_input: Some("{}".into()),
                call_result: Some("{}".into()),
                widget: Some(WidgetSlot::Ready(jira_widget())),
                drawing: None,
            }]
        );
    }

    #[test]
    fn an_update_for_an_unknown_tool_call_creates_the_entry() {
        let mut transcript = Transcript::from_updates(&[agent("text")]);
        transcript.apply(&tool_update("t-9"));
        transcript.apply(&TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("t-8"),
            title: Some("Run".into()),
            kind: Some(ToolKind::Execute),
            status: Some(ToolStatus::Failed),
            content: Some(vec![ToolContent::Terminal("boom".into())]),
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        });
        assert_eq!(
            transcript.entries(),
            [
                Entry::Agent("text".into()),
                Entry::ToolCall {
                    id: ToolCallId::new("t-9"),
                    title: String::new(),
                    kind: ToolKind::Other,
                    status: ToolStatus::Pending,
                    content: Vec::new(),
                    locations: Vec::new(),
                    raw_input: None,
                    call_result: None,
                    widget: None,
                    drawing: None,
                },
                Entry::ToolCall {
                    id: ToolCallId::new("t-8"),
                    title: "Run".into(),
                    kind: ToolKind::Execute,
                    status: ToolStatus::Failed,
                    content: vec![ToolContent::Terminal("boom".into())],
                    locations: Vec::new(),
                    raw_input: None,
                    call_result: None,
                    widget: None,
                    drawing: None,
                },
            ]
        );
    }

    #[test]
    fn a_permission_answer_marks_the_request_and_unknown_ids_are_ignored() {
        let mut transcript = Transcript::from_updates(&[
            TranscriptRecord::Notice("before".into()),
            permission(1),
            permission(2),
        ]);
        let answers = |transcript: &Transcript| -> Vec<Option<Option<PermissionOptionId>>> {
            transcript
                .entries()
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Permission { answer, .. } => Some(answer.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(answers(&transcript), [None, None]);

        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(2),
            option: Some(PermissionOptionId::new("allow")),
        });
        assert_eq!(
            answers(&transcript),
            [None, Some(Some(PermissionOptionId::new("allow")))]
        );

        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        });
        assert_eq!(
            answers(&transcript),
            [Some(None), Some(Some(PermissionOptionId::new("allow")))]
        );

        let before = transcript.entries().to_vec();
        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(99),
            option: None,
        });
        assert_eq!(transcript.entries(), before);
    }

    #[test]
    fn a_repeated_permission_id_answers_the_latest_open_request() {
        let answers = |transcript: &Transcript| -> Vec<Option<Option<PermissionOptionId>>> {
            transcript
                .entries()
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Permission { answer, .. } => Some(answer.clone()),
                    _ => None,
                })
                .collect()
        };
        let allow = Some(PermissionOptionId::new("allow"));
        let mut transcript = Transcript::from_updates(&[
            TranscriptRecord::Notice("before".into()),
            permission(1),
            TranscriptRecord::PermissionAnswered {
                id: PermissionId(1),
                option: allow.clone(),
            },
            permission(1),
            permission(1),
        ]);

        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        });
        assert_eq!(
            answers(&transcript),
            [Some(allow.clone()), None, Some(None)]
        );

        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: allow.clone(),
        });
        assert_eq!(
            answers(&transcript),
            [Some(allow.clone()), Some(allow.clone()), Some(None)]
        );

        let settled = transcript.entries().to_vec();
        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        });
        assert_eq!(transcript.entries(), settled);
    }

    #[test]
    fn a_checks_outcome_lands_on_the_latest_open_request_of_its_id() {
        let checks = |transcript: &Transcript| -> Vec<Option<CheckOutcome>> {
            transcript
                .entries()
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Permission { check, .. } => Some(check.clone()),
                    _ => None,
                })
                .collect()
        };
        let checked = |id: u64, outcome: CheckOutcome| TranscriptRecord::CommandChecked {
            id: PermissionId(id),
            outcome,
        };
        let answered = TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        };
        let mut transcript = Transcript::from_updates(&[
            permission(1),
            answered.clone(),
            TranscriptRecord::Notice("the agent was restarted".into()),
            permission(2),
            permission(1),
        ]);

        transcript.apply(&checked(1, CheckOutcome::TimedOut));
        assert_eq!(
            checks(&transcript),
            [None, None, Some(CheckOutcome::TimedOut)]
        );

        // It stays once the request is answered, and a later one changes nothing.
        transcript.apply(&answered);
        transcript.apply(&checked(1, CheckOutcome::Failed));
        transcript.apply(&checked(9, CheckOutcome::Failed));
        assert_eq!(
            checks(&transcript),
            [None, None, Some(CheckOutcome::TimedOut)]
        );
    }

    #[test]
    fn usage_is_recorded_and_config_options_do_not_add_entries() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.usage(), None);
        transcript.apply(&TranscriptRecord::Usage {
            used: 10,
            size: 100,
        });
        assert_eq!(transcript.usage(), Some((10, 100)));
        transcript.apply(&TranscriptRecord::Usage {
            used: 20,
            size: 100,
        });
        assert_eq!(transcript.usage(), Some((20, 100)));
        transcript.apply(&TranscriptRecord::ConfigOptions(Vec::new()));
        assert!(transcript.entries().is_empty());
        transcript.apply(&TranscriptRecord::Title("Worktree support".into()));
        assert!(transcript.entries().is_empty());
    }

    #[test]
    fn every_applied_update_bumps_the_revision() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.revision(), 0);
        transcript.apply(&agent("a"));
        assert_eq!(transcript.revision(), 1);
        transcript.apply(&agent("b"));
        assert_eq!(transcript.revision(), 2);
        transcript.apply(&TranscriptRecord::ConfigOptions(Vec::new()));
        assert_eq!(transcript.revision(), 3);
        transcript.apply(&TranscriptRecord::PermissionAnswered {
            id: PermissionId(5),
            option: None,
        });
        assert_eq!(transcript.revision(), 4);
    }

    #[test]
    fn from_updates_replays_in_order() {
        let transcript = Transcript::from_updates(&[
            TranscriptRecord::UserText("hi".into()),
            TranscriptRecord::Notice("note".into()),
            agent("hello"),
            TranscriptRecord::Failed("bad".into()),
            TranscriptRecord::TurnEnded(StopReason::Refusal),
        ]);
        assert_eq!(
            transcript.entries(),
            [
                Entry::user("hi"),
                Entry::Notice("note".into()),
                Entry::Agent("hello".into()),
                Entry::Failed("bad".into()),
                Entry::TurnEnded(StopReason::Refusal),
            ]
        );
        assert_eq!(transcript.revision(), 5);
    }

    #[test]
    fn a_turn_the_agent_starts_is_marked_in_the_transcript() {
        let mut transcript = Transcript::from_updates(&[
            TranscriptRecord::AgentText("waiting".into()),
            TranscriptRecord::TurnEnded(StopReason::EndTurn),
        ]);

        transcript.apply(&TranscriptRecord::TurnStarted);
        transcript.apply(&TranscriptRecord::AgentText("done".into()));

        assert_eq!(
            transcript.entries(),
            [
                Entry::Agent("waiting".into()),
                Entry::TurnEnded(StopReason::EndTurn),
                Entry::AgentTurn,
                Entry::Agent("done".into()),
            ]
        );
    }
}
