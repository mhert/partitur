//! The tool guide of a role: the text that tells a session when to use Partitur's tools.
//!
//! It starts with the `<partitur-tools>` block: one line for each tool the session's role is
//! offered whose guidance is a [`Guidance::When`] sentence, in listing order, under a line that
//! names the tool server. An agent sees a tool's full description only once it looks the tool
//! up, so this block is what tells it the tool exists and when to use it. The tools promoted
//! elsewhere (the orchestration tools in an orchestrator's role text, `request_review` in the
//! review block, `propose_title` in a child's first prompt) are left out.
//!
//! The workflow modules' blocks follow, one `<partitur-workflow>` block per module, an
//! orchestrator's with what each module tells an orchestrator on top. A command checker is
//! offered no tool and has no guide.

use super::{Guidance, ToolName, offered};
use crate::blocks::Block;
use crate::text::text;
use crate::tool_call::ToolRole;
use crate::workflow;

/// The block's first line, the file `prompts/guide/header.md`.
const HEADER: &str = text!("guide/header.md");

/// The `<partitur-tools>` block for a session in `role`.
#[must_use]
pub(super) fn tools_block(role: ToolRole) -> String {
    offered(role)
        .filter_map(|tool: ToolName| match tool.spec().guidance {
            Guidance::When(text) => Some(format!("- {text}")),
            Guidance::Elsewhere(_) => None,
        })
        .fold(Block::new("partitur-tools").text(HEADER), |block, line| {
            block.text(&line)
        })
        .to_string()
}

/// The tool guide of a session in `role`: its `<partitur-tools>` block, then the workflow
/// modules' blocks, an orchestrator's with each module's note for an orchestrator. It is empty
/// for a command checker, which is offered no tool.
///
/// ```
/// use partitur_core::{ToolRole, tool_guide};
///
/// let guide = tool_guide(ToolRole::Plain);
/// assert!(guide.starts_with("<partitur-tools>\n"));
/// assert!(guide.ends_with("\n</partitur-workflow>"));
/// assert!(tool_guide(ToolRole::Checker).is_empty());
/// ```
#[must_use]
pub fn tool_guide(role: ToolRole) -> String {
    match role {
        ToolRole::Checker => String::new(),
        ToolRole::Plain | ToolRole::Orchestrator | ToolRole::Child => format!(
            "{}\n{}",
            tools_block(role),
            workflow::instructions(role == ToolRole::Orchestrator)
        ),
    }
}
