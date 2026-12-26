//! Partitur's own tools, keyed by [`ToolName`]: every tool's name on the wire, the call as the
//! orchestrator's preamble shows it, its description and whether a session in a given role is
//! offered it or refused it, with which text. The tool server lists and accepts a tool by these,
//! and the preamble lists the orchestration tools from them. The workflow reporting tools are not
//! among them: each workflow module describes its own (`WorkflowModule::tools`).
//!
//! Every fact about a tool is an exhaustive `match` on its [`ToolName`] (in `specs`), so a new
//! tool does not compile until each of them is written. This is the description of the tools,
//! not their handling: what a call does once it reached the core is `app::tools`.
//!
//! Two things are built from these facts per role, with the workflow modules' tools and texts
//! among them: the tool guide ([`tool_guide`], in `guide`), which tells a session when to use the
//! tools, and the listing ([`listing()`], in `listing`), which is what `tools/list` holds.

mod args;
mod guide;
mod listing;
mod parse;
mod specs;

pub use guide::tool_guide;
pub(crate) use guide::tools_block;
pub use listing::{ListedTool, listing};
pub use parse::{ArgumentsError, parse};

pub(crate) use specs::{NOT_AN_ORCHESTRATOR, REVIEWS_OFF};

use crate::tool_call::ToolRole;

/// Declares [`ToolName`] and [`ToolName::ALL`] from one list, so that every variant is in
/// `ALL`, once and in the order of the list.
macro_rules! tool_names {
    ($($(#[$doc:meta])* $variant:ident,)+) => {
        /// One of Partitur's own tools.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum ToolName {
            $($(#[$doc])* $variant,)+
        }

        impl ToolName {
            /// Every tool, in the order the tool server lists them: the orchestration tools,
            /// the peer tools, the title tools, the review and workspace tools, the drawing
            /// tools and `ask_user` last.
            pub const ALL: [ToolName; [$(stringify!($variant)),+].len()] = [$(Self::$variant),+];
        }
    };
}

tool_names! {
    /// `propose_children`.
    ProposeChildren,
    /// `send_to_child`.
    SendToChild,
    /// `list_children`.
    ListChildren,
    /// `cancel_child`.
    CancelChild,
    /// `get_child_result`.
    GetChildResult,
    /// `configure_children`.
    ConfigureChildren,
    /// `propose_session`.
    ProposeSession,
    /// `list_sessions`.
    ListSessions,
    /// `read_session`.
    ReadSession,
    /// `rename_session`.
    RenameSession,
    /// `propose_title`.
    ProposeTitle,
    /// `request_review`.
    RequestReview,
    /// `report_workspace`.
    ReportWorkspace,
    /// `show_svg`.
    ShowSvg,
    /// `show_html`.
    ShowHtml,
    /// `show_image`.
    ShowImage,
    /// `ask_user`.
    AskUser,
}

/// Whether a session in a role may call a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The tool is listed for the role and its calls are taken up.
    Offered,
    /// The tool is not listed for the role, and a call that reaches the core anyway is answered
    /// with this text.
    Refused(&'static str),
}

/// How a session learns when to use a tool. An agent sees a tool's description only once it
/// looks the tool up, so each tool is named in its system prompt or somewhere else it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guidance {
    /// One sentence, "When …, call <tool> …", in the `<partitur-tools>` block of the system
    /// prompt of every session whose role is offered the tool.
    When(&'static str),
    /// The tool is promoted elsewhere; the text says where, for the reader of the code.
    Elsewhere(&'static str),
}

/// What the tool server and the preamble say about one of Partitur's own tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    /// The call as the preamble shows it: the name and its parameters. Only the orchestration
    /// tools' signatures reach the preamble; the others are kept for completeness.
    pub signature: &'static str,
    /// What the tool does, as one sentence fragment following the signature.
    pub description: &'static str,
    /// What the tool does as an orchestrator is told, when that differs from
    /// [`description`](Self::description).
    pub orchestrator_description: Option<&'static str>,
    /// How a session learns when to use the tool.
    pub guidance: Guidance,
}

impl ToolSpec {
    /// What the tool does as a session in `role` is told.
    #[must_use]
    pub fn description_for(&self, role: ToolRole) -> &'static str {
        match self.orchestrator_description {
            Some(description) if role == ToolRole::Orchestrator => description,
            _ => self.description,
        }
    }
}

impl ToolName {
    /// The tool named `name` on the wire, `None` when there is none.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.as_str() == name)
    }

    /// Whether a session in `role` is offered the tool.
    #[must_use]
    pub fn is_offered_to(self, role: ToolRole) -> bool {
        self.access(role) == Access::Offered
    }

    /// Whether the tool is an orchestration tool, which means one offered to an orchestrator
    /// and to no other role. Every such tool is listed in the orchestrator's preamble and before
    /// the workflow tools, so a future orchestrator-only tool lands there too.
    #[must_use]
    pub fn is_orchestration(self) -> bool {
        self.is_offered_to(ToolRole::Orchestrator)
            && !self.is_offered_to(ToolRole::Plain)
            && !self.is_offered_to(ToolRole::Child)
    }
}

/// The tools a session in `role` is offered, in listing order.
pub fn offered(role: ToolRole) -> impl Iterator<Item = ToolName> {
    ToolName::ALL
        .into_iter()
        .filter(move |tool| tool.is_offered_to(role))
}

/// The orchestration tools, in listing order. The preamble lists them, and the tool server
/// lists them before the workflow tools.
pub fn orchestration() -> impl Iterator<Item = ToolName> {
    ToolName::ALL
        .into_iter()
        .filter(|tool| tool.is_orchestration())
}

#[cfg(test)]
mod tests;
