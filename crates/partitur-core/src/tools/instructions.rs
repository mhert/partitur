//! The `<partitur-tools>` block of a session's system prompt: one line for each tool the
//! session's role is offered whose guidance is a [`Guidance::When`] sentence, in listing order,
//! under a line that names the tool server. An agent sees a tool's full description only once it
//! looks the tool up, so this block is what tells it the tool exists and when to use it. The
//! tools promoted elsewhere (the orchestration tools in the preamble, `request_review` in the
//! review block, `propose_title` in a child's first prompt) are left out.

use super::{Guidance, ToolName, offered};
use crate::tool_call::ToolRole;

/// The block's first line.
const HEADER: &str = "The MCP server \"partitur\" gives you these tools. Look a tool up before \
its first use:";

/// The `<partitur-tools>` block for a session in `role`.
#[must_use]
pub fn tools_block(role: ToolRole) -> String {
    let lines = offered(role).filter_map(|tool: ToolName| match tool.spec().guidance {
        Guidance::When(text) => Some(format!("- {text}")),
        Guidance::Elsewhere(_) => None,
    });
    let mut block = vec!["<partitur-tools>".to_owned(), HEADER.to_owned()];
    block.extend(lines);
    block.push("</partitur-tools>".to_owned());
    block.join("\n")
}
