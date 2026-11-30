//! The arguments of Partitur's own tools: one struct per tool as a call carries them, before
//! the core checks them, and the JSON schema the tool server lists for them. Every tool's
//! schema is an arm of one exhaustive `match`, so a new tool does not compile without one.
//! `rename_session` has two shapes: an orchestrator may name a child with `session_id`, every
//! other role only gives a title.

use serde::Deserialize;
use serde_json::{Value, json};

use super::ToolName;
use crate::backend::GateDecision;
use crate::question::QuestionOption;
use crate::tool_call::ToolRole;

/// The arguments of `propose_children`, before the repositories are checked.
#[derive(Debug, Deserialize)]
pub(super) struct ProposeChildrenArguments {
    pub(super) children: Vec<ChildArguments>,
}

/// One proposed child, before its repository is checked.
#[derive(Debug, Deserialize)]
pub(super) struct ChildArguments {
    pub(super) repository: String,
    pub(super) prompt: String,
    pub(super) title: String,
}

/// The arguments of `send_to_child`, before the session id is parsed.
#[derive(Debug, Deserialize)]
pub(super) struct SendToChildArguments {
    pub(super) session_id: String,
    /// The prompt; may be left out with an approval.
    #[serde(default)]
    pub(super) prompt: String,
    /// The decision on the child's open gate, `approve` or `changes`.
    #[serde(default)]
    pub(super) decision: Option<GateDecision>,
}

/// The arguments of `cancel_child` and `get_child_result`, before the session id is parsed.
#[derive(Debug, Deserialize)]
pub(super) struct SessionArguments {
    pub(super) session_id: String,
}

/// The arguments of `propose_session`, before the repository is checked.
#[derive(Debug, Deserialize)]
pub(super) struct ProposeSessionArguments {
    /// The title; left out, the core derives one from the prompt.
    #[serde(default)]
    pub(super) title: String,
    pub(super) prompt: String,
    pub(super) repository: Option<String>,
    pub(super) base: Option<String>,
}

/// The arguments of `read_session`, before the session id is parsed.
#[derive(Debug, Deserialize)]
pub(super) struct ReadSessionArguments {
    pub(super) session_id: String,
    pub(super) page: Option<usize>,
}

/// The arguments of `rename_session`, before the session id is parsed. Every role's call is
/// read in this shape, so that a `session_id` from a session that is no orchestrator is refused
/// rather than ignored.
#[derive(Debug, Deserialize)]
pub(super) struct RenameArguments {
    pub(super) title: String,
    pub(super) session_id: Option<String>,
}

/// The arguments of `propose_title`.
#[derive(Debug, Deserialize)]
pub(super) struct TitleArguments {
    pub(super) title: String,
}

/// The arguments of `request_review`.
#[derive(Debug, Deserialize)]
pub(super) struct RequestReviewArguments {
    pub(super) summary: String,
}

/// The arguments of `report_workspace`, before the repository is checked.
#[derive(Debug, Deserialize)]
pub(super) struct ReportWorkspaceArguments {
    pub(super) branch: String,
    pub(super) repository: Option<String>,
    pub(super) worktree: Option<String>,
}

/// The arguments of `show_svg`; the core checks the markup.
#[derive(Debug, Deserialize)]
pub(super) struct SvgArguments {
    pub(super) svg: String,
}

/// The arguments of `show_html`; the core checks the markup.
#[derive(Debug, Deserialize)]
pub(super) struct HtmlArguments {
    pub(super) html: String,
}

/// The arguments of `ask_user`; the core checks the question and the options.
#[derive(Debug, Deserialize)]
pub(super) struct AskUserArguments {
    pub(super) question: String,
    pub(super) options: Vec<QuestionOption>,
}

impl ToolName {
    /// The JSON schema of the tool's arguments as a session in `role` is offered them:
    /// `rename_session` takes a `session_id` from an orchestrator alone.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per tool, so that a new tool does not compile without its schema"
    )]
    pub fn input_schema(self, role: ToolRole) -> Value {
        let string = json!({ "type": "string" });
        let session_only = json!({
            "type": "object",
            "properties": { "session_id": string },
            "required": ["session_id"],
        });
        let markup = |argument: &str| {
            json!({
                "type": "object",
                "properties": { argument: string },
                "required": [argument],
            })
        };
        match self {
            Self::ProposeChildren => json!({
                "type": "object",
                "properties": {
                    "children": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "repository": {
                                    "type": "string",
                                    "description": "The repository's directory name",
                                },
                                "prompt": string,
                                "title": {
                                    "type": "string",
                                    "description": "A short title for the child session",
                                },
                            },
                            "required": ["repository", "prompt", "title"],
                        },
                    },
                },
                "required": ["children"],
            }),
            Self::SendToChild => json!({
                "type": "object",
                "properties": {
                    "session_id": string,
                    "prompt": string,
                    "decision": { "type": "string", "enum": ["approve", "changes"] },
                },
                "required": ["session_id"],
            }),
            Self::ListChildren | Self::ListSessions => {
                json!({ "type": "object", "properties": {} })
            }
            Self::CancelChild | Self::GetChildResult => session_only,
            Self::ProposeSession => json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "A short title for the new session" },
                    "prompt": string,
                    "repository": {
                        "type": "string",
                        "description": "The repository's directory name; defaults to yours",
                    },
                    "base": {
                        "type": "string",
                        "description": "A local branch a new branch starts from",
                    },
                },
                "required": ["prompt"],
            }),
            Self::ReadSession => json!({
                "type": "object",
                "properties": {
                    "session_id": string,
                    "page": { "type": "integer", "minimum": 1 },
                },
                "required": ["session_id"],
            }),
            Self::RenameSession if role == ToolRole::Orchestrator => json!({
                "type": "object",
                "properties": { "title": string, "session_id": string },
                "required": ["title"],
            }),
            Self::RenameSession | Self::ProposeTitle => json!({
                "type": "object",
                "properties": { "title": string },
                "required": ["title"],
            }),
            Self::RequestReview => json!({
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "One paragraph on what the commits do",
                    },
                },
                "required": ["summary"],
            }),
            Self::ReportWorkspace => json!({
                "type": "object",
                "properties": {
                    "branch": {
                        "type": "string",
                        "description": "The branch you created or switched to",
                    },
                    "repository": {
                        "type": "string",
                        "description": "The repository's directory name; defaults to yours",
                    },
                    "worktree": {
                        "type": "string",
                        "description": "The path of a worktree you added",
                    },
                },
                "required": ["branch"],
            }),
            Self::ShowSvg => markup("svg"),
            Self::ShowHtml => markup("html"),
            Self::AskUser => json!({
                "type": "object",
                "properties": {
                    "question": string,
                    "options": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 6,
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": {
                                    "type": "string",
                                    "description": "The choice, which is also the answer when picked",
                                },
                                "description": {
                                    "type": "string",
                                    "description": "A longer explanation of the choice",
                                },
                            },
                            "required": ["label"],
                        },
                    },
                },
                "required": ["question", "options"],
            }),
        }
    }
}
