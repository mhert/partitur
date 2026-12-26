//! What `tools/list` holds for a session, as values: the tool server turns each [`ListedTool`]
//! into JSON and holds no tool of its own.
//!
//! The order is the orchestration tools for an orchestrator, then the workflow modules' report
//! tools, then the other tools the role is offered in the order of [`ToolName::ALL`], without
//! `show_html` unless the session may show HTML. A command checker is listed no tool.
//!
//! The session's note names the backends and models a proposal may ask for. It follows the
//! descriptions of the three tools that propose sessions or their settings, after a blank line,
//! so a tool's own description stays whole and first.
//!
//! The orchestration tools load with the session: an orchestrator needs them from its first
//! turn, and an agent that shows its model only the names of a server's tools until one is looked
//! up would otherwise keep their descriptions from it.

use serde_json::Value;

use super::{ToolName, offered};
use crate::tool_call::ToolRole;
use crate::workflow;

/// One tool as `tools/list` describes it to a session.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListedTool {
    /// The tool's name on the wire, without the server prefix.
    pub name: &'static str,
    /// What the tool does as the session is told, with the session's note after a blank line
    /// where the tool carries it.
    pub description: String,
    /// The JSON schema of the tool's arguments as the session is offered them.
    pub schema: Value,
    /// Whether the tool loads with the session instead of when it is first looked up.
    pub loads_at_start: bool,
}

/// The tools a session in `role` is listed, in the order `tools/list` gives them. `html` says
/// whether the session may show HTML, and `note` is the session's note on the backends and
/// models a proposal may ask for.
///
/// ```
/// use partitur_core::ToolRole;
/// use partitur_core::tools::listing;
///
/// let tools = listing(ToolRole::Orchestrator, false, None);
/// assert_eq!(tools.first().map(|tool| tool.name), Some("propose_children"));
/// assert_eq!(tools.first().map(|tool| tool.loads_at_start), Some(true));
/// assert!(listing(ToolRole::Checker, false, None).is_empty());
/// ```
#[must_use]
pub fn listing(role: ToolRole, html: bool, note: Option<&str>) -> Vec<ListedTool> {
    let orchestrator = match role {
        ToolRole::Checker => return Vec::new(),
        ToolRole::Orchestrator => true,
        ToolRole::Plain | ToolRole::Child => false,
    };
    let listed = |tool: ToolName| ListedTool {
        name: tool.as_str(),
        description: description(tool, role, note),
        schema: tool.input_schema(role),
        loads_at_start: tool.is_orchestration(),
    };
    let (orchestration, others): (Vec<_>, Vec<_>) = offered(role)
        .filter(|tool| html || *tool != ToolName::ShowHtml)
        .partition(|tool| tool.is_orchestration());
    let reporting = workflow::tools(orchestrator)
        .into_iter()
        .map(|tool| ListedTool {
            name: tool.name,
            description: tool.description.to_owned(),
            schema: (tool.schema)(),
            loads_at_start: false,
        });
    orchestration
        .into_iter()
        .map(listed)
        .chain(reporting)
        .chain(others.into_iter().map(listed))
        .collect()
}

/// What `tool` says about itself to a session in `role`, followed by the session's `note` after
/// a blank line when the tool proposes sessions or their settings.
fn description(tool: ToolName, role: ToolRole, note: Option<&str>) -> String {
    let own = tool.spec().description_for(role);
    match note {
        Some(note)
            if matches!(
                tool,
                ToolName::ProposeSession | ToolName::ProposeChildren | ToolName::ConfigureChildren
            ) =>
        {
            format!("{own}\n\n{note}")
        }
        Some(_) | None => own.to_owned(),
    }
}
