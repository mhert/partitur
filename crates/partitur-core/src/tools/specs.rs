//! The facts about each of Partitur's own tools, one exhaustive `match` on [`ToolName`] each:
//! its name on the wire, its signature and descriptions, how a session learns when to use it,
//! and, for every role, whether a session
//! in it is offered the tool or refused it with which text. A refusal text is what a session
//! hears when its call reaches the core although its role is not offered the tool.

use super::{Access, Guidance, ToolName, ToolSpec};
use crate::tool_call::ToolRole;

/// The refusal of an orchestration tool to a session that is not an orchestrator.
pub(crate) const NOT_AN_ORCHESTRATOR: &str = "this session is not an orchestrator";

/// The refusal of `propose_title` to a session that is not a child.
const NOT_A_CHILD: &str = "this session is not a child";

/// The refusal of `rename_session` to a child.
const CHILD_PROPOSES_TITLES: &str =
    "a child cannot rename itself; propose a title with propose_title";

/// The refusal of `propose_session` to an orchestrator.
const ORCHESTRATOR_PROPOSES_CHILDREN: &str =
    "an orchestrator proposes children with propose_children";

/// The refusal of `propose_session` to a child.
const CHILD_CANNOT_START: &str = "a child cannot start sessions; ask your orchestrator";

/// The refusal of `report_workspace` to an orchestrator.
const NOT_FOR_ORCHESTRATORS: &str = "an orchestrator makes no branches or worktrees";

/// The refusal of every tool to a command checker.
const NOT_FOR_CHECKERS: &str = "a command checker has no tools";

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
            Self::ConfigureChildren => "configure_children",
            Self::ProposeSession => "propose_session",
            Self::ListSessions => "list_sessions",
            Self::ReadSession => "read_session",
            Self::RenameSession => "rename_session",
            Self::ProposeTitle => "propose_title",
            Self::RequestReview => "request_review",
            Self::ReportWorkspace => "report_workspace",
            Self::ShowSvg => "show_svg",
            Self::ShowHtml => "show_html",
            Self::ShowImage => "show_image",
            Self::AskUser => "ask_user",
        }
    }

    /// Whether a session in `role` is offered the tool, or which text refuses its call.
    #[must_use]
    pub fn access(self, role: ToolRole) -> Access {
        use Access::{Offered, Refused};
        use ToolRole::{Checker, Child, Orchestrator, Plain};
        match (self, role) {
            (_, Checker) => Refused(NOT_FOR_CHECKERS),
            (
                Self::ProposeChildren
                | Self::SendToChild
                | Self::ListChildren
                | Self::CancelChild
                | Self::GetChildResult
                | Self::ConfigureChildren,
                Orchestrator,
            )
            | (Self::ProposeSession, Plain)
            | (
                Self::ListSessions
                | Self::ReadSession
                | Self::ShowSvg
                | Self::ShowHtml
                | Self::ShowImage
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
                | Self::GetChildResult
                | Self::ConfigureChildren,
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
        let (signature, description, orchestrator_description) = self.descriptions();
        ToolSpec {
            signature,
            description,
            orchestrator_description,
            guidance: self.guidance(),
        }
    }

    /// How a session learns when to use the tool.
    fn guidance(self) -> Guidance {
        use Guidance::{Elsewhere, When};
        match self {
            Self::ProposeChildren
            | Self::SendToChild
            | Self::ListChildren
            | Self::CancelChild
            | Self::GetChildResult
            | Self::ConfigureChildren => Elsewhere("the orchestrator's preamble"),
            Self::RequestReview => {
                Elsewhere("the <partitur-review> block, sent only when reviews are on")
            }
            Self::ProposeTitle => Elsewhere("the note before a child's first prompt"),
            Self::ProposeSession => When(
                "When the user asks to hand work off, or work clearly belongs in a session of its own, propose it with propose_session rather than only describing it.",
            ),
            Self::ListSessions => When(
                "When earlier work in this project may help, find the session with list_sessions.",
            ),
            Self::ReadSession => {
                When("To pick up from or learn from another session, read it with read_session.")
            }
            Self::RenameSession => When(
                "When the user asks you to name or rename this session, do it with rename_session.",
            ),
            Self::ReportWorkspace => When(
                "Right after you create or switch to a branch, or add a worktree, call report_workspace with the branch, and with the worktree's path when you added one.",
            ),
            Self::ShowSvg => When(
                "When you would show the user a mockup, diagram, layout or chart, draw it as an SVG with show_svg instead of ASCII art in your message.",
            ),
            Self::ShowHtml => When(
                "When the user should click through something or see a styled page, write it with show_html if it is among your tools; otherwise draw it with show_svg.",
            ),
            Self::ShowImage => When(
                "When there is a picture file the user should see, such as a screenshot, a rendered image or a plot, show it with show_image instead of only naming its path.",
            ),
            Self::AskUser => When(
                "When you ask the user to choose between named options, call ask_user with the question and the options instead of writing them out, then end your turn. The user's next prompt is the answer: one option's label, or text of their own.",
            ),
        }
    }

    /// The tool's signature, its description and what an orchestrator is told instead.
    fn descriptions(self) -> (&'static str, &'static str, Option<&'static str>) {
        match self {
            Self::ProposeChildren => (
                "propose_children(children: [{repository, prompt, title, base?, backend?, model?, effort?, review?, folder?, branch?, branch_name?}])",
                "proposes one child session per entry. The proposal is shown to the user for approval; end your turn after calling it. You are woken with the started children and their session ids, or with the rejection and the user's note. base suggests the branch a new branch starts from. Settings you leave out follow your own; the user can change every one on the card.",
                None,
            ),
            Self::SendToChild => (
                "send_to_child(session_id, prompt, decision?)",
                "sends a follow-up prompt to a child; it is queued while the child is mid-turn unless a gate or question is open. Prompts still queued when the child's turn was cancelled are held until you or the user prompt it again; then they go out first, oldest first, and this prompt after them (use cancel_child to drop them instead). At a gate the child waits at, decision \"approve\" approves it, with the prompt after the approval when given, and \"changes\" asks for the changes the prompt names; a child that asks a question is answered by a prompt without a decision.",
                None,
            ),
            Self::ListChildren => (
                "list_children()",
                "lists your children with their title, repository, session id and status and, for a child that has them, its workflow step and the gate or question it waits at.",
                None,
            ),
            Self::CancelChild => (
                "cancel_child(session_id)",
                "stops a child's current turn; its result then reaches you as a child result marked cancelled. It also drops every prompt you sent the child that has not gone out yet, whether the child is in a turn or idle, and says how many it dropped: call it before you change course with a child that may still hold stale prompts.",
                None,
            ),
            Self::GetChildResult => (
                "get_child_result(session_id)",
                "returns a child's last final message and its status and, when it has them, its workflow step and the gate or question it waits at.",
                None,
            ),
            Self::ConfigureChildren => (
                "configure_children(children: [{session_id, backend?, model?, effort?, review?}])",
                "proposes new settings for running children, one entry per child. The proposal is shown to the user for approval; end your turn after calling it. You are woken with what was approved per child, or with the rejection and the user's note. Settings you leave out stay as the child has them. A change for a child in a turn applies when that turn ends. A backend change starts a new agent that remembers nothing of the child's conversation: send it what it needs with send_to_child afterwards.",
                None,
            ),
            Self::ProposeSession => (
                "propose_session(title, prompt, repository?, base?, backend?, model?, effort?, review?, folder?, branch?, branch_name?)",
                "proposes one new session in this project for work that should run on its own, such as a hand-off. The user approves it on a card before it starts; end your turn after calling it. You are woken with its session id, or with the rejection and the user's note. repository defaults to yours; base suggests the branch a new branch starts from. Settings you leave out follow your own; the user can change every one on the card.",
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
            Self::ShowImage => (
                "show_image(path)",
                "shows the user a picture file, in a viewer over Partitur's window; pass the path of a PNG, JPEG, GIF or WebP file of at most 50 MB, absolute or relative to your working folder. Partitur keeps a copy, so you may change or delete the file afterwards. Nothing comes back from the picture.",
                None,
            ),
            Self::AskUser => (
                "ask_user(question, options)",
                "asks the user to choose between 2 to 6 named options; the user picks one or answers in their own words. End your turn after calling it: the answer arrives as your next prompt.",
                None,
            ),
        }
    }
}
