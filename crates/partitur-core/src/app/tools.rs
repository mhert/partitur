//! How Partitur answers the tool calls of its sessions: each call is checked against the
//! session that makes it, handled, and answered through its reply. An orchestrator proposes
//! children, prompts them, lists them, cancels them and reads their last result; a session that
//! may not use a tool is told why, and nothing changes. Any session may show the user a
//! drawing with `show_svg` or `show_html`, or a picture file with `show_image`: the app queues it
//! for the UI when the session is the selected one and answers that it kept it otherwise.
//!
//! The child list and a child's last result name where the child stands in its workflow, as
//! its child results do. The orchestrator decides for a waiting child with `send_to_child`: a
//! decision approves the child's gate or asks for changes, and a prompt answers its question;
//! either is recorded as the orchestrator's.
//!
//! The handlers of the tool calls are in `route/tools.rs`. This file holds the answers that are
//! constants, the rules that read the sessions, as the query [`ToolQuery`] over shared
//! references to the sessions, their agents and their transcripts (who may call what, which
//! sessions are the caller's children, which of them `list_children` lists, which transcript a
//! call waits for and why a `configure_children` call is refused), and the decisions and answer
//! texts as pure functions of the values the router read: whether a drawing is shown
//! ([`checked_drawing`]), what `send_to_child` does ([`blank_prompt_refusal`], [`child_send`],
//! [`sent_answer`]), whether a child works ([`child_works`]), what `cancel_child` and
//! `get_child_result` answer ([`cancel_requested`], [`not_running`], [`still_working`],
//! [`child_result`]), the lines of `list_children` ([`child_line`],
//! [`children_list`]) and the backend a suggestion of `configure_children` is checked against
//! ([`suggestion_backend`]).

use super::AppError;
use super::agents::Agents;
use super::generated::NO_FINAL_MESSAGE;
use super::sessions::Sessions;
use super::transcripts::Transcripts;
use crate::backend::{ChildState, GateDecision, OrchestratorTool};
use crate::child_settings::ProposedSettings;
use crate::drawing::{Drawing, EMPTY, MAX_DRAWING_BYTES, TOO_LARGE};
use crate::ids::{BackendId, RepositoryId, SessionId};
use crate::orchestrator::{state_line, state_lines};
use crate::peers::status_word;
use crate::session::{Scope, Session, Status, TitleSource};
use crate::tool_call::{PartiturTool, SessionTool, ToolRole};
use crate::tools::{Access, NOT_AN_ORCHESTRATOR};
use crate::workflow::{self, GateCloser, GateKind, ModuleId};

/// The answer to a tool call from a session that does not exist or is not attached.
const UNKNOWN_SESSION: &str = "unknown session";

/// The answer to a tool call from a session that was deleted.
pub(super) const DELETED_SESSION: &str = "the session was deleted";

/// The answer to a `send_to_child` call with a blank prompt.
pub(super) const SEND_TO_CHILD_NEEDS_PROMPT: &str = "send_to_child needs a prompt";

/// The components the rules about the tool calls read: who may call what, which sessions are
/// the caller's children and which of them are listed, which transcript a call waits for, and
/// why a `configure_children` call is refused.
pub(super) struct ToolQuery<'a> {
    sessions: &'a Sessions,
    agents: &'a Agents,
    transcripts: &'a Transcripts,
}

impl<'a> ToolQuery<'a> {
    /// The query over `sessions`, their `agents` and their `transcripts`.
    pub(super) fn new(
        sessions: &'a Sessions,
        agents: &'a Agents,
        transcripts: &'a Transcripts,
    ) -> Self {
        Self {
            sessions,
            agents,
            transcripts,
        }
    }

    /// The role of the session a call comes from, or why the call is refused whatever it asks
    /// for: the session was deleted, or does not exist or is not attached.
    fn caller_role(&self, session: &SessionId) -> Result<ToolRole, &'static str> {
        if self.sessions.is_deleted(session) {
            return Err(DELETED_SESSION);
        }
        match self.sessions.get(session) {
            Some(caller) if self.agents.is_attached(session) => Ok(caller.tool_role()),
            _ => Err(UNKNOWN_SESSION),
        }
    }

    /// Why a call of `tool` from `session` is refused before looking at it, or `None` when it
    /// is taken up: the caller's own refusal ([`caller_role`](Self::caller_role)) first.
    /// Whether the caller's role may call the tool at all is the tool's
    /// [`access`](crate::tools::ToolName::access); beyond that, only an orchestrator may report
    /// on a whole run or name the session to rename, its own included (the parser refuses a
    /// `session_id` from any other caller first), and every other report about the workflow is
    /// taken from every session.
    pub(super) fn refusal(&self, session: &SessionId, tool: &PartiturTool) -> Option<&'static str> {
        let role = match self.caller_role(session) {
            Ok(role) => role,
            Err(refusal) => return Some(refusal),
        };
        if let Some(Access::Refused(text)) = tool.name().map(|name| name.access(role)) {
            return Some(text);
        }
        let orchestrators_only = match tool {
            PartiturTool::Workflow(event) => event.run_level(),
            PartiturTool::Session(SessionTool::Rename {
                session: Some(_), ..
            }) => true,
            _ => false,
        };
        (orchestrators_only && role != ToolRole::Orchestrator).then_some(NOT_AN_ORCHESTRATOR)
    }

    /// Whether `child` is a session of this app whose parent is the orchestrator `session`;
    /// otherwise the refusal text for the tool call: `unknown child`, then `is not a child`.
    pub(super) fn check_child(&self, session: &SessionId, child: &SessionId) -> Result<(), String> {
        let Some(target) = self.sessions.get(child) else {
            return Err(format!("unknown child {child}"));
        };
        if target.role.parent() != Some(session) {
            return Err(format!("{child} is not a child of this session"));
        }
        Ok(())
    }

    /// Why a `configure_children` call of the orchestrator `session` is refused for its
    /// children, or `None` when none is: [`NO_CHILDREN`] for an empty list, else per child, in
    /// the order named, that it is not a child of `session`
    /// ([`check_child`](Self::check_child)), then that it is archived, then that it is named
    /// twice. The first child with a refusal decides; a later child's refusal is reached only
    /// when the earlier ones are clean. What each suggestion is checked against is not decided
    /// here.
    pub(super) fn configure_refusal(
        &self,
        session: &SessionId,
        children: &[ProposedSettings],
    ) -> Option<String> {
        if children.is_empty() {
            return Some(NO_CHILDREN.to_owned());
        }
        let mut named: Vec<&SessionId> = Vec::new();
        for settings in children {
            let child = &settings.child;
            if let Err(refusal) = self.check_child(session, child) {
                return Some(refusal);
            }
            if self
                .sessions
                .get(child)
                .is_some_and(|target| target.archived.is_some())
            {
                return Some(archived_child(child));
            }
            if named.contains(&child) {
                return Some(named_twice(child));
            }
            named.push(child);
        }
        None
    }

    /// The first session whose transcript the answer to `tool`, called by `caller`, reads and
    /// that is not loaded: the child of `get_child_result` when it is the caller's child
    /// ([`check_child`](Self::check_child)), a child `list_children` lists
    /// ([`listed_children`](Self::listed_children)) with a question open, and the parent
    /// `propose_title` delivers to when it exists, whose undecided proposals decide how the
    /// turn the proposal starts ends. The call waits for that transcript. No other tool waits.
    pub(super) fn unloaded_for(
        &self,
        caller: &SessionId,
        tool: &PartiturTool,
    ) -> Option<SessionId> {
        let read: Vec<SessionId> = match tool {
            PartiturTool::Orchestrator(OrchestratorTool::GetChildResult { child }) => self
                .check_child(caller, child)
                .map_or_else(|_| Vec::new(), |()| vec![child.clone()]),
            PartiturTool::Orchestrator(OrchestratorTool::ListChildren) => self
                .listed_children(caller)
                .into_iter()
                .filter(|(child, _)| child.question.is_some())
                .map(|(child, _)| child.id.clone())
                .collect(),
            PartiturTool::Session(SessionTool::ProposeTitle { .. }) => self
                .sessions
                .get(caller)
                .and_then(|child| child.role.parent())
                .filter(|parent| self.sessions.get(parent).is_some())
                .into_iter()
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        read.into_iter()
            .find(|session| self.transcripts.get(session).is_none())
    }

    /// The transcript a call of `tool` from `caller` waits for before it is handled: none for a
    /// call that is refused ([`refusal`](Self::refusal)), else the first one the answer reads
    /// that is not loaded ([`unloaded_for`](Self::unloaded_for)).
    pub(super) fn waits_for(&self, caller: &SessionId, tool: &PartiturTool) -> Option<SessionId> {
        if self.refusal(caller, tool).is_some() {
            return None;
        }
        self.unloaded_for(caller, tool)
    }

    /// The children `list_children` called by `orchestrator` lists, each with the repository it
    /// works in: its direct children that work in a repository, in the order the sessions were
    /// added.
    pub(super) fn listed_children(
        &self,
        orchestrator: &SessionId,
    ) -> Vec<(&'a Session, &'a RepositoryId)> {
        self.sessions
            .all()
            .iter()
            .filter_map(|child| match (child.role.parent(), &child.scope) {
                (Some(parent), Scope::Repository(repository)) if parent == orchestrator => {
                    Some((child, repository))
                }
                _ => None,
            })
            .collect()
    }
}

/// Whether `drawing` may be shown: [`EMPTY`] when its markup is blank, else [`TOO_LARGE`] when
/// it is larger than [`MAX_DRAWING_BYTES`].
pub(super) fn checked_drawing(drawing: &Drawing) -> Result<(), &'static str> {
    if drawing.markup.trim().is_empty() {
        return Err(EMPTY);
    }
    if drawing.markup.len() > MAX_DRAWING_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(())
}

/// Why a `send_to_child` call with `prompt` and `decision` is refused before the child is
/// looked at: [`SEND_TO_CHILD_NEEDS_PROMPT`] for a blank prompt that comes without an approval.
pub(super) fn blank_prompt_refusal(
    prompt: &str,
    decision: Option<GateDecision>,
) -> Option<&'static str> {
    (prompt.trim().is_empty() && decision != Some(GateDecision::Approve))
        .then_some(SEND_TO_CHILD_NEEDS_PROMPT)
}

/// Whether a child works, for `cancel_child` and `get_child_result`: `in_turn` says it is in a
/// turn, else `has_queued` says it has a prompt that has not gone out. `has_queued` is asked
/// only when the child is not in a turn.
///
/// # Errors
///
/// Returns what `in_turn` fails with.
pub(super) fn child_works(
    in_turn: impl FnOnce() -> Result<bool, AppError>,
    has_queued: impl FnOnce() -> bool,
) -> Result<bool, AppError> {
    Ok(in_turn()? || has_queued())
}

/// What a `send_to_child` call does with the child, as [`child_send`] decides it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ChildSend {
    /// The prompt goes out as a plain generated prompt, now or once the child is free.
    Deliver,
    /// The call is refused with this text, and nothing is recorded.
    Refuse(String),
    /// A turn of the child starts with `text`, closing its gate `by` the orchestrator, and its
    /// open question closes as answered with the prompt when `answers_question` is set.
    Start {
        /// The text the turn starts with.
        text: String,
        /// How the turn closes the child's open gate.
        by: GateCloser,
        /// Whether the prompt answers the child's open question.
        answers_question: bool,
    },
}

/// What `send_to_child` does with `child` for `prompt` and `decision`, given whether a
/// `question` of the child is open and the `gate` it waits at.
///
/// A plain prompt to a child with neither is delivered; nothing else is read. Otherwise, in
/// this order: a child still `in_turn` refuses; a wait that is not the one `reported` to the
/// orchestrator refuses with the question's text, else the gate's (neither when the child has
/// neither); a decision for a question refuses; no gate refuses; a gate without decision
/// refuses; an approval starts with the gate's approval text, followed by the prompt after a
/// blank line when it is not blank, closing the gate as approved; a request for changes starts
/// with the gate's change prefix and the prompt; a prompt for a question starts with the
/// prompt. `in_turn` is called only after the plain prompt is ruled out, and `reported` only
/// after `in_turn` answered `false`.
///
/// # Errors
///
/// What `in_turn` or `reported` returns.
pub(super) fn child_send(
    child: &SessionId,
    prompt: &str,
    decision: Option<GateDecision>,
    question: bool,
    gate: Option<(ModuleId, GateKind)>,
    in_turn: impl FnOnce() -> Result<bool, AppError>,
    reported: impl FnOnce() -> Result<bool, AppError>,
) -> Result<ChildSend, AppError> {
    if decision.is_none() && !question && gate.is_none() {
        return Ok(ChildSend::Deliver);
    }
    if in_turn()? {
        return Ok(ChildSend::Refuse(format!(
            "child {child} is still in its turn"
        )));
    }
    if !reported()? {
        if question {
            return Ok(ChildSend::Refuse(format!(
                "child {child} now asks another question; it reaches you as a child waits prompt"
            )));
        }
        if let Some((module, kind)) = &gate {
            let word = workflow::gate_texts(*module, kind).word;
            return Ok(ChildSend::Refuse(format!(
                "child {child} now waits at its {word}; that wait reaches you as a child waits \
                 prompt"
            )));
        }
    }
    let (text, by) = match (question, gate, decision) {
        (true, _, None) => (prompt.to_owned(), GateCloser::Prompt),
        (true, _, Some(_)) => {
            return Ok(ChildSend::Refuse(format!(
                "child {child} asks a question; answer it with a prompt and no decision"
            )));
        }
        (false, None, _) => {
            return Ok(ChildSend::Refuse(format!("child {child} has no open gate")));
        }
        (false, Some((module, kind)), None) => {
            let word = workflow::gate_texts(module, &kind).word;
            return Ok(ChildSend::Refuse(format!(
                "child {child} waits at its {word}; send decision \"approve\" or \"changes\""
            )));
        }
        (false, Some((module, kind)), Some(GateDecision::Approve)) => {
            let approval = workflow::gate_texts(module, &kind).approval_text;
            let text = if prompt.trim().is_empty() {
                approval.to_owned()
            } else {
                format!("{approval}\n\n{prompt}")
            };
            (text, GateCloser::Approve)
        }
        (false, Some((module, kind)), Some(GateDecision::Changes)) => {
            let prefix = workflow::gate_texts(module, &kind).change_prefix;
            (format!("{prefix}{prompt}"), GateCloser::Prompt)
        }
    };
    Ok(ChildSend::Start {
        text,
        by,
        answers_question: question,
    })
}

/// The answer to a `send_to_child` call that went through: the prompt was `sent` to `child`,
/// or queued until the child is free.
pub(super) fn sent_answer(child: &SessionId, sent: bool) -> String {
    if sent {
        format!("prompt sent to child {child}")
    } else {
        format!("prompt queued for child {child}; it goes out when the child is free")
    }
}

/// The answer to a `send_to_child` call to a `child` that held `held` earlier prompts since
/// its turn was cancelled: they go out now, the call's prompt after them.
pub(super) fn released_answer(child: &SessionId, held: usize) -> String {
    if held == 1 {
        format!(
            "child {child} held 1 earlier prompt since its turn was cancelled; it goes out now \
             and this one follows it"
        )
    } else {
        format!(
            "child {child} held {held} earlier prompts since its turn was cancelled; they go out \
             now, oldest first, and this one follows them"
        )
    }
}

/// `answer` to `cancel_child`, followed by how many of the orchestrator's prompts it
/// `dropped` when it dropped any.
pub(super) fn with_dropped(answer: String, dropped: usize) -> String {
    match dropped {
        0 => answer,
        1 => format!("{answer}; dropped 1 prompt you sent that had not gone out"),
        _ => format!("{answer}; dropped {dropped} prompts you sent that had not gone out"),
    }
}

/// The answer to `cancel_child` for a `child` whose turn is stopped.
pub(super) fn cancel_requested(child: &SessionId) -> String {
    format!("cancel requested for child {child}; its result follows as a child result")
}

/// The answer to `cancel_child` for a `child` that is neither in a turn nor has a prompt that
/// has not gone out, with the word of its `status`.
pub(super) fn not_running(child: &SessionId, status: Status) -> String {
    format!("child {child} is not running ({})", status_word(status))
}

/// The answer to `get_child_result` for a `child` that is in a turn or has a prompt that has
/// not gone out, with the word of its `status`.
pub(super) fn still_working(child: &SessionId, status: Status) -> String {
    format!(
        "child {child} is still working ({}); its result follows as a child result",
        status_word(status)
    )
}

/// The answer to `get_child_result` for a `child` that is not working, with `status`: its
/// `final_message` under a header naming the child and the word of its status, followed by the
/// [`state_lines`] of `state`; when it has no final message, that it failed without one for a
/// failed child, else that it has no result yet.
pub(super) fn child_result(
    child: &SessionId,
    status: Status,
    state: &ChildState,
    final_message: &str,
) -> String {
    let word = status_word(status);
    let header = std::iter::once(format!("child {child} · {word}"))
        .chain(state_lines(state))
        .collect::<Vec<_>>()
        .join("\n");
    if final_message != NO_FINAL_MESSAGE {
        format!("{header}\n\n{final_message}")
    } else if status == Status::Failed {
        format!("child {child} failed without a final message")
    } else {
        format!("child {child} has no result yet ({word})")
    }
}

/// The line of `list_children` for `child`, which works in `repository`: its title,
/// repository, session id and status word, then the [`state_line`] of `state` when there is
/// one, `set by you` after a title the user typed and `waits for user review` when
/// `review_open`.
pub(super) fn child_line(
    child: &Session,
    repository: &RepositoryId,
    state: &ChildState,
    review_open: bool,
) -> String {
    let state = state_line(state).map_or_else(String::new, |state| format!(" · {state}"));
    let by_user = if child.title_source == TitleSource::Given {
        " · set by you"
    } else {
        ""
    };
    let review = if review_open {
        " · waits for user review"
    } else {
        ""
    };
    format!(
        "- {} · {repository} · session {} · {}{state}{by_user}{review}",
        child.title,
        child.id,
        status_word(child.status)
    )
}

/// The answer to `list_children`: `lines` under `children:`, or `no children yet` when there
/// are none.
pub(super) fn children_list(lines: &[String]) -> String {
    if lines.is_empty() {
        return "no children yet".to_owned();
    }
    format!("children:\n{}", lines.join("\n"))
}

/// The refusal of a `configure_children` call that names no child.
const NO_CHILDREN: &str = "configure_children needs at least one child";

/// The refusal of `configure_children` for a `child` that is archived.
fn archived_child(child: &SessionId) -> String {
    format!("child {child} is archived")
}

/// The refusal of `configure_children` for a `child` named more than once.
fn named_twice(child: &SessionId) -> String {
    format!("{child} is named twice")
}

/// The backend a suggestion of `configure_children` for `child` is checked against: the one
/// its pending settings name, else the one it runs on: the rule of
/// [`effective`](super::configure::effective), "pending, else own", for the backend alone.
pub(super) fn suggestion_backend(child: &Session) -> &BackendId {
    child
        .pending_settings
        .as_ref()
        .map_or(&child.backend, |pending| &pending.backend)
}

#[cfg(test)]
mod tests;
