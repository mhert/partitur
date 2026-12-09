//! Antigravity CLI's profile: what Partitur does differently for Antigravity CLI (`agy acp`),
//! which speaks ACP v1.
//!
//! [`Antigravity`] is the [`AgentProfile`] of an agent whose name in its `initialize` answer
//! contains `antigravity`, whatever its case ([`crate::agent::for_agent`]; the answer is
//! expected to name it `Antigravity ACP Server`). Antigravity CLI reads no memory file Partitur
//! can point it at and takes no `_meta` for instructions, and it offers no mode over ACP. So
//! what it gets is text, and what keeps its orchestrator from acting is its own plan mode. The
//! hooks it overrides are these:
//!
//! - [`AgentProfile::prompt_preamble`]: the session's instructions
//!   ([`partitur_core::SessionSetup::instructions`]) are put ahead of the first prompt of each
//!   session it creates, and ahead of none of a session it loads, whose history already holds them.
//! - [`AgentProfile::orchestrator_restart_args`]: an orchestrator's agent is started again with
//!   `--mode plan` in place of any other `--mode`, so that it cannot edit files or run
//!   commands; it is not restarted when the last mode its arguments select is `plan`. Were `--mode` not
//!   accepted, the restarted agent fails to start, so the failure is loud.
//! - [`AgentProfile::args_notice`]: a session started without [`PROCESS_PER_SESSION`] among the
//!   arguments reports that Partitur's tools may not reach the agent.
//! - [`AgentProfile::titled_tool_name`]: a call of kind `other` without a name, titled
//!   `mcp_partitur_<tool>` or `partitur/<tool>` with `<tool>` one of Partitur's own tools, is
//!   named `mcp__partitur__<tool>`. Only a title that names the server counts: a bare `<tool>`
//!   or another server's tool of that name is not Partitur's, since the name decides which
//!   permissions the core allows unasked.
//! - [`AgentProfile::adapt_update`]: such a call, of kind `other` or of no kind given, is also
//!   titled `mcp__partitur__<tool>`, as opencode's and Gemini CLI's are, since the core
//!   recognises the drawings of `show_svg` and `show_html` by their title.
//!
//! It keeps the default of every other hook. In particular its `mode` option, if it offers one,
//! is switched to `default` like any agent's ([`crate::agent::Asking::ByConfigOptions`]); and
//! without one, the session shows the notice that the agent offers no way to keep it asking.
//!
//! ## Not verified
//!
//! Built from what the documentation of Antigravity CLI says, not against a running Antigravity
//! CLI, which was not available:
//!
//! - That `agy acp` answers `initialize` with protocol version 1 and a name that contains
//!   `antigravity`, and that it takes no `authenticate` from Partitur.
//! - That the arguments `--process-per-session` and `--mode plan` exist as named, and that
//!   `--process-per-session` is what lets Partitur's HTTP tool server reach it.
//! - That a plan mode keeps the agent from editing files and running commands.
//! - That the instructions put into the first prompt are kept when the agent compacts its
//!   history, and that the titles of its MCP tool calls are the ones [`antigravity_tool_name`]
//!   reads.

use agent_client_protocol::v2::schema as two;
use partitur_core::{SessionSetup, TOOL_SERVER};

use super::{AgentProfile, last_selection, partiturs_tool_names, without_flag};

/// What a name must contain, whatever its case, for an agent to be Antigravity CLI.
const NAME: &str = "antigravity";
/// The argument that gives each ACP session a process of its own.
pub(crate) const PROCESS_PER_SESSION: &str = "--process-per-session";
/// The argument naming the mode the agent starts in.
const MODE: &str = "--mode";
/// The mode in which the agent edits no file and runs no command.
const PLAN: &str = "plan";
/// What starts the title of a call of a tool of a server `<server>`: `mcp_<server>_<tool>`.
const MCP_PREFIX: &str = "mcp_";

/// Antigravity CLI's profile.
pub(crate) struct Antigravity;

impl AgentProfile for Antigravity {
    fn label(&self) -> &'static str {
        "antigravity"
    }

    fn matches_name(&self, name: &str) -> bool {
        name.to_ascii_lowercase().contains(NAME)
    }

    fn prompt_preamble(&self, setup: &SessionSetup) -> Option<String> {
        Some(setup.instructions.clone())
    }

    fn orchestrator_restart_args(&self, args: &[String]) -> Option<Vec<String>> {
        if last_selection(args, MODE) == Some(PLAN) {
            return None;
        }
        let mut restart = without_flag(args, MODE);
        restart.extend([MODE.to_owned(), PLAN.to_owned()]);
        Some(restart)
    }

    fn args_notice(&self, args: &[String]) -> Option<&'static str> {
        (!args.iter().any(|arg| arg == PROCESS_PER_SESSION)).then_some(
            "Antigravity was started without --process-per-session, so Partitur's tools may \
             not reach it. Add it to the backend's args.",
        )
    }

    fn titled_tool_name(&self, title: &str) -> Option<String> {
        antigravity_tool_name(title)
    }

    fn adapt_update(&self, update: two::SessionUpdate) -> two::SessionUpdate {
        match update {
            two::SessionUpdate::ToolCallUpdate(call) => {
                two::SessionUpdate::ToolCallUpdate(partiturs_call_retitled(call))
            }
            update => update,
        }
    }
}

/// `call` titled by the name of Partitur's tool its title names ([`antigravity_tool_name`]),
/// when its kind is `other` or not given, as every MCP tool's call is, so that the core
/// recognises the drawings of `show_svg` and `show_html` by their title. Any other call is left
/// as it is.
fn partiturs_call_retitled(call: two::ToolCallUpdate) -> two::ToolCallUpdate {
    let mcp = matches!(call.kind.value(), None | Some(two::ToolKind::Other));
    let name = call
        .title
        .value()
        .filter(|_| mcp)
        .and_then(|title| antigravity_tool_name(title));
    match name {
        Some(name) => call.title(name),
        None => call,
    }
}

/// The name the core knows a tool of Partitur's server by that an Antigravity CLI call is
/// titled with: `mcp__partitur__<tool>` for the title `mcp_partitur_<tool>` or
/// `partitur/<tool>`, when `<tool>` is one of Partitur's own tools ([`partiturs_tool_names`] of
/// every role). Any other title, a bare `<tool>` and another server's tool included, gives
/// `None`.
fn antigravity_tool_name(title: &str) -> Option<String> {
    let tool = title
        .strip_prefix(MCP_PREFIX)
        .and_then(|rest| rest.strip_prefix(TOOL_SERVER)?.strip_prefix('_'))
        .or_else(|| title.strip_prefix(TOOL_SERVER)?.strip_prefix('/'))?;
    partiturs_tool_names(None)
        .contains(&tool)
        .then(|| format!("mcp__{TOOL_SERVER}__{tool}"))
}

#[cfg(test)]
mod tests;
