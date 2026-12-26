//! The facts about each of Partitur's own tools, one exhaustive `match` on [`ToolName`] each:
//! its name on the wire, its signature and descriptions, how a session learns when to use it,
//! and, for every role, whether a session
//! in it is offered the tool or refused it with which text. A refusal text is what a session
//! hears when its call reaches the core although its role is not offered the tool.
//!
//! What a tool says about itself and the sentence on when to use it are files under
//! `prompts/tools/`, which [`text!`] compiles in; a tool's `match` arm names its files. The
//! signatures, the refusals and the notes on where a tool is promoted instead stay here.

use super::{Access, Guidance, ToolName, ToolSpec};
use crate::text::text;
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

    /// How a session learns when to use the tool. A sentence on when is a file under
    /// `prompts/tools/`, named `<tool>.when.md`.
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
            Self::ProposeSession => When(text!("tools/propose_session.when.md")),
            Self::ListSessions => When(text!("tools/list_sessions.when.md")),
            Self::ReadSession => When(text!("tools/read_session.when.md")),
            Self::RenameSession => When(text!("tools/rename_session.when.md")),
            Self::ReportWorkspace => When(text!("tools/report_workspace.when.md")),
            Self::ShowSvg => When(text!("tools/show_svg.when.md")),
            Self::ShowHtml => When(text!("tools/show_html.when.md")),
            Self::ShowImage => When(text!("tools/show_image.when.md")),
            Self::AskUser => When(text!("tools/ask_user.when.md")),
        }
    }

    /// The tool's signature, its description and what an orchestrator is told instead. A
    /// description is a file under `prompts/tools/`, named `<tool>.md`, and what an orchestrator
    /// is told instead is `<tool>.orchestrator.md`.
    fn descriptions(self) -> (&'static str, &'static str, Option<&'static str>) {
        match self {
            Self::ProposeChildren => (
                "propose_children(children: [{repository, prompt, title, base?, backend?, model?, effort?, review?, folder?, branch?, branch_name?}])",
                text!("tools/propose_children.md"),
                None,
            ),
            Self::SendToChild => (
                "send_to_child(session_id, prompt, decision?)",
                text!("tools/send_to_child.md"),
                None,
            ),
            Self::ListChildren => ("list_children()", text!("tools/list_children.md"), None),
            Self::CancelChild => (
                "cancel_child(session_id)",
                text!("tools/cancel_child.md"),
                None,
            ),
            Self::GetChildResult => (
                "get_child_result(session_id)",
                text!("tools/get_child_result.md"),
                None,
            ),
            Self::ConfigureChildren => (
                "configure_children(children: [{session_id, backend?, model?, effort?, review?}])",
                text!("tools/configure_children.md"),
                None,
            ),
            Self::ProposeSession => (
                "propose_session(title, prompt, repository?, base?, backend?, model?, effort?, review?, folder?, branch?, branch_name?)",
                text!("tools/propose_session.md"),
                None,
            ),
            Self::ListSessions => ("list_sessions()", text!("tools/list_sessions.md"), None),
            Self::ReadSession => (
                "read_session(session_id, page?)",
                text!("tools/read_session.md"),
                None,
            ),
            Self::RenameSession => (
                "rename_session(title, session_id?)",
                text!("tools/rename_session.md"),
                Some(text!("tools/rename_session.orchestrator.md")),
            ),
            Self::ProposeTitle => (
                "propose_title(title)",
                text!("tools/propose_title.md"),
                None,
            ),
            Self::RequestReview => (
                "request_review(summary)",
                text!("tools/request_review.md"),
                None,
            ),
            Self::ReportWorkspace => (
                "report_workspace(branch, repository?, worktree?)",
                text!("tools/report_workspace.md"),
                None,
            ),
            Self::ShowSvg => ("show_svg(svg)", text!("tools/show_svg.md"), None),
            Self::ShowHtml => ("show_html(html)", text!("tools/show_html.md"), None),
            Self::ShowImage => ("show_image(path)", text!("tools/show_image.md"), None),
            Self::AskUser => (
                "ask_user(question, options)",
                text!("tools/ask_user.md"),
                None,
            ),
        }
    }
}
