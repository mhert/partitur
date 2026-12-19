//! The profile of Claude Code's ACP adapter: what Partitur does differently for Claude.
//!
//! [`Claude`] is the [`AgentProfile`] of an agent that names itself
//! [`CLAUDE_ADAPTER_NAME`] in its `initialize` answer, the name the adapter takes from its
//! package ([`crate::agent::for_agent`]). The hooks it overrides are these:
//!
//! - [`AgentProfile::process_env`]: the process starts with [`THINKING_DISPLAY_VAR`] set
//!   from the configured [`crate::runtime::ThinkingDisplay`], which tells the adapter how to
//!   report reasoning.
//! - [`AgentProfile::session_meta`]: every `session/new` and `session/resume` carries the
//!   `_meta` that appends the session's system-prompt text, the instructions of its
//!   [`SessionSetup`], to the adapter's own system prompt, `systemPrompt.append`. It must be an
//!   object with `append`: a plain string would replace the whole prompt. The adapter keeps nothing between processes, so
//!   every opening request sends it. An orchestrator's also carries
//!   `_meta.claudeCode.options.env` with [`MAINTAIN_WORKING_DIR_VAR`] set, which the adapter
//!   hands to Claude Code's process: its Bash goes back to the session's folder after each
//!   command, so a `cd` never carries over to the next command, which the allowlist or the
//!   checker judged for that folder.
//!   A session in [`ToolRole::Checker`] gets instead `_meta.claudeCode.options` with no built-in
//!   tools, no setting sources, strict MCP configuration, no session file kept
//!   (`persistSession: false`) and the account's claude.ai connector servers switched off
//!   (`ENABLE_CLAUDEAI_MCP_SERVERS=false`), and no system prompt.
//! - [`AgentProfile::checks_commands`]: Claude Code is the one agent that can be opened as a
//!   command checker.
//! - [`AgentProfile::full_command_line`]: the `command` of its Bash call is the whole command
//!   line it runs, so Partitur may judge it.
//! - [`AgentProfile::adapt_update`]: the adapter names a tool call's tool in
//!   `_meta.claudeCode.toolName` rather than in its `name`, so a tool call update without a
//!   name takes that one. A name the update carries wins, and every other update passes
//!   unchanged.
//! - [`AgentProfile::reports_server_status`]: the adapter marks a notice about an MCP server's
//!   status with `_meta.claudeCode.kind` set to `mcpServerStatus`.

use agent_client_protocol::v2::schema as two;
use partitur_core::{SessionSetup, ToolRole};

use super::{AgentProfile, ProcessStart, TokenPlace};

/// The name Claude Code's ACP adapter gives itself in its `initialize` answer.
pub(crate) const CLAUDE_ADAPTER_NAME: &str = "@agentclientprotocol/claude-agent-acp";

/// The environment variable that selects how the adapter reports reasoning.
pub(crate) const THINKING_DISPLAY_VAR: &str = "CLAUDE_CODE_THINKING_DISPLAY";

/// The environment variable that sends Claude Code's Bash back to the session's folder after
/// every command.
pub(crate) const MAINTAIN_WORKING_DIR_VAR: &str = "CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR";

/// The key of the adapter's own `_meta`.
const CLAUDE_META: &str = "claudeCode";

/// Claude Code's ACP adapter's profile.
pub(crate) struct Claude;

impl AgentProfile for Claude {
    fn label(&self) -> &'static str {
        "claude"
    }

    fn token_place(&self) -> TokenPlace {
        TokenPlace::Header
    }

    fn agent_name(&self) -> Option<&'static str> {
        Some(CLAUDE_ADAPTER_NAME)
    }

    fn process_env(&self, start: &ProcessStart<'_>) -> Vec<(String, String)> {
        let display = start.config.thinking_display.env_value();
        vec![(THINKING_DISPLAY_VAR.to_owned(), display.to_owned())]
    }

    fn checks_commands(&self) -> bool {
        true
    }

    fn full_command_line(&self) -> bool {
        true
    }

    fn session_meta(&self, setup: &SessionSetup) -> Option<two::Meta> {
        if setup.role == ToolRole::Checker {
            // No built-in tool, no user, project or local settings, no MCP server beyond the
            // ones named in the request (strict) and none from the account's claude.ai
            // connectors: the checker reads untrusted text and can do nothing. Claude Code
            // keeps no session file of it either.
            return Some(two::Meta::from_iter([(
                "claudeCode".to_owned(),
                serde_json::json!({ "options": {
                    "tools": [],
                    "settingSources": [],
                    "strictMcpConfig": true,
                    "persistSession": false,
                    "env": { "ENABLE_CLAUDEAI_MCP_SERVERS": "false" },
                } }),
            )]));
        }
        let mut meta = two::Meta::from_iter([(
            "systemPrompt".to_owned(),
            serde_json::json!({ "append": setup.instructions }),
        )]);
        if setup.role == ToolRole::Orchestrator {
            // Claude Code's Bash keeps its folder between commands: a `cd` into a folder the
            // orchestrator may write would make the next allowlisted `git status` run the
            // configuration of a repository planted there. Back to its folder after each one.
            meta.insert(
                CLAUDE_META.to_owned(),
                serde_json::json!({ "options": {
                    "env": { MAINTAIN_WORKING_DIR_VAR: "1" },
                } }),
            );
        }
        Some(meta)
    }

    fn adapt_update(&self, update: two::SessionUpdate) -> two::SessionUpdate {
        let two::SessionUpdate::ToolCallUpdate(call) = update else {
            return update;
        };
        if call.name.value().is_some() {
            return two::SessionUpdate::ToolCallUpdate(call);
        }
        let name = call.meta.value().and_then(|meta| {
            let name = meta.get(CLAUDE_META)?.get("toolName")?.as_str()?;
            Some(name.to_owned())
        });
        two::SessionUpdate::ToolCallUpdate(match name {
            Some(name) => call.name(name),
            None => call,
        })
    }

    fn reports_server_status(&self, update: &two::SessionUpdate) -> bool {
        let two::SessionUpdate::Notice(notice) = update else {
            return false;
        };
        let kind = notice.meta.as_ref().and_then(|meta| {
            let kind = meta.get(CLAUDE_META)?.get("kind")?;
            kind.as_str()
        });
        kind == Some("mcpServerStatus")
    }
}

#[cfg(test)]
mod tests;
