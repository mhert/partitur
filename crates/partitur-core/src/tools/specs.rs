//! The facts about each of Partitur's own tools, one exhaustive `match` on [`ToolName`] each:
//! its name on the wire, its signature and descriptions, and, for every role, whether a session
//! in it is offered the tool or refused it with which text. A refusal text is what a session
//! hears when its call reaches the core although its role is not offered the tool.

use super::{Access, ToolName, ToolSpec};
use crate::tool_call::ToolRole;

/// The refusal of an orchestration tool to a session that is not an orchestrator.
pub(crate) const NOT_AN_ORCHESTRATOR: &str = "this session is not an orchestrator";

/// The refusal of `propose_title` to a session that is not a child.
pub(crate) const NOT_A_CHILD: &str = "this session is not a child";

/// The refusal of `rename_session` to a child.
pub(crate) const CHILD_PROPOSES_TITLES: &str =
    "a child cannot rename itself; propose a title with propose_title";

/// The refusal of `propose_session` to an orchestrator.
pub(crate) const ORCHESTRATOR_PROPOSES_CHILDREN: &str =
    "an orchestrator proposes children with propose_children";

/// The refusal of `propose_session` to a child.
pub(crate) const CHILD_CANNOT_START: &str = "a child cannot start sessions; ask your orchestrator";

/// The refusal of `report_workspace` to an orchestrator.
pub(crate) const NOT_FOR_ORCHESTRATORS: &str = "an orchestrator makes no branches or worktrees";

/// The refusal of `request_review` to an orchestrator, and to a session whose reviews are off.
pub(crate) const REVIEWS_OFF: &str = "reviews are off for this session";

impl ToolName {
    /// The tool's name on the wire, without the server prefix.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProposeChildren => "propose_children",
            Self::SendToChild => "send_to_child",
            Self::ListChildren => "list_children",
            Self::CancelChild => "cancel_child",
            Self::GetChildResult => "get_child_result",
            Self::ProposeSession => "propose_session",
            Self::ListSessions => "list_sessions",
            Self::ReadSession => "read_session",
            Self::RenameSession => "rename_session",
            Self::ProposeTitle => "propose_title",
            Self::RequestReview => "request_review",
            Self::ReportWorkspace => "report_workspace",
            Self::ShowSvg => "show_svg",
            Self::ShowHtml => "show_html",
            Self::AskUser => "ask_user",
        }
    }

    /// Whether a session in `role` is offered the tool, or which text refuses its call.
    #[must_use]
    pub fn access(self, role: ToolRole) -> Access {
        use Access::{Offered, Refused};
        use ToolRole::{Child, Orchestrator, Plain};
        match (self, role) {
            (
                Self::ProposeChildren
                | Self::SendToChild
                | Self::ListChildren
                | Self::CancelChild
                | Self::GetChildResult,
                Orchestrator,
            )
            | (Self::ProposeSession, Plain)
            | (
                Self::ListSessions
                | Self::ReadSession
                | Self::ShowSvg
                | Self::ShowHtml
                | Self::AskUser,
                Plain | Orchestrator | Child,
            )
            | (Self::RenameSession, Plain | Orchestrator)
            | (Self::ProposeTitle, Child)
            | (Self::RequestReview | Self::ReportWorkspace, Plain | Child) => Offered,
            (
                Self::ProposeChildren
                | Self::SendToChild
                | Self::ListChildren
                | Self::CancelChild
                | Self::GetChildResult,
                Plain | Child,
            ) => Refused(NOT_AN_ORCHESTRATOR),
            (Self::ProposeSession, Orchestrator) => Refused(ORCHESTRATOR_PROPOSES_CHILDREN),
            (Self::ProposeSession, Child) => Refused(CHILD_CANNOT_START),
            (Self::RenameSession, Child) => Refused(CHILD_PROPOSES_TITLES),
            (Self::ProposeTitle, Plain | Orchestrator) => Refused(NOT_A_CHILD),
            (Self::RequestReview, Orchestrator) => Refused(REVIEWS_OFF),
            (Self::ReportWorkspace, Orchestrator) => Refused(NOT_FOR_ORCHESTRATORS),
        }
    }

    /// What the tool server and the preamble say about the tool.
    #[must_use]
    pub fn spec(self) -> ToolSpec {
        let (signature, description, orchestrator_description) = match self {
            Self::ProposeChildren => (
                "propose_children(children: [{repository, prompt, title}])",
                "proposes one child session per entry. The proposal is shown to the user for approval; end your turn after calling it. You are woken with the started children and their session ids, or with the rejection and the user's note.",
                None,
            ),
            Self::SendToChild => (
                "send_to_child(session_id, prompt, decision?)",
                "sends a follow-up prompt to a child; it is queued while the child is mid-turn unless a gate or question is open. At a gate the child waits at, decision \"approve\" approves it, with the prompt after the approval when given, and \"changes\" asks for the changes the prompt names; a child that asks a question is answered by a prompt without a decision.",
                None,
            ),
            Self::ListChildren => (
                "list_children()",
                "lists your children with their title, repository, session id and status and, for a child that has them, its workflow step and the gate or question it waits at.",
                None,
            ),
            Self::CancelChild => (
                "cancel_child(session_id)",
                "stops a child's current turn; its result then reaches you as a child result marked cancelled.",
                None,
            ),
            Self::GetChildResult => (
                "get_child_result(session_id)",
                "returns a child's last final message and its status and, when it has them, its workflow step and the gate or question it waits at.",
                None,
            ),
            Self::ProposeSession => (
                "propose_session(title, prompt, repository?, base?)",
                "proposes one new session in this project for work that should run on its own, such as a hand-off. The user approves it on a card before it starts; end your turn after calling it. You are woken with its session id, or with the rejection and the user's note. repository defaults to yours; base suggests the branch a new branch starts from.",
                None,
            ),
            Self::ListSessions => (
                "list_sessions()",
                "lists this project's sessions, archived ones included, with their title, repository, session id and status. Use it to find a session to pick up from or learn from.",
                None,
            ),
            Self::ReadSession => (
                "read_session(session_id, page?)",
                "returns a session's conversation as text, a page at a time: the user's prompts, the agent's messages and one line per tool call. Without page it returns the last page; each page names the one before it.",
                None,
            ),
            Self::RenameSession => (
                "rename_session(title, session_id?)",
                "renames this session. The title replaces any earlier one, also one the user typed.",
                Some(
                    "renames this session, or the child session_id. The title replaces any earlier one, also one the user typed: list_children marks such a title \"set by you\", so weigh it against a child's proposal before you replace it.",
                ),
            ),
            Self::ProposeTitle => (
                "propose_title(title)",
                "proposes a new title for this session to your orchestrator, which decides. Call it when your work drifted from your title.",
                None,
            ),
            Self::RequestReview => (
                "request_review(summary)",
                "asks the user to review the commits you made since the last review; call it right after committing, with a one-paragraph summary of what they do. End your turn after calling it: the user's decision arrives as your next prompt.",
                None,
            ),
            Self::ReportWorkspace => (
                "report_workspace(branch, repository?, worktree?)",
                "tells Partitur about a branch you created or switched to, or a worktree you added; call it right after the git command, with the worktree's path when you added one. Partitur checks it against git and records it.",
                None,
            ),
            Self::ShowSvg => (
                "show_svg(svg)",
                "shows the user an SVG you drew, in a viewer over Partitur's window, on a white background in both themes; pass one complete SVG document of at most 2 MB. The call returns at once and nothing comes back from the drawing.",
                None,
            ),
            Self::ShowHtml => (
                "show_html(html)",
                "shows the user an HTML page you wrote, in a viewer over Partitur's window; pass one complete, self-contained HTML document of at most 2 MB. Inline scripts and styles and data: images and fonts work; nothing loads from the network. Style it for light and dark with the prefers-color-scheme media query, which follows the user's desktop. The call returns at once and nothing comes back from the page.",
                None,
            ),
            Self::AskUser => (
                "ask_user(question, options)",
                "asks the user to choose between 2 to 6 named options; the user picks one or answers in their own words. End your turn after calling it: the answer arrives as your next prompt.",
                None,
            ),
        };
        ToolSpec {
            signature,
            description,
            orchestrator_description,
        }
    }
}
