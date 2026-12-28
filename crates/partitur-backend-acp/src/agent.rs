//! What Partitur does differently for one agent, behind one trait with a module per agent.
//!
//! An [`AgentProfile`] is a set of synchronous hooks over plain values that the protocol code
//! calls instead of knowing any agent. Every hook's default is the behaviour of an agent that
//! speaks ACP as it is, so a profile overrides only what differs for its agent: [`Generic`]
//! overrides nothing, [`Claude`] overrides what Claude Code's ACP adapter needs, [`Copilot`]
//! what GitHub Copilot CLI needs, [`OpenCode`] what opencode needs, [`Gemini`] what Gemini CLI
//! needs, and [`Antigravity`] what Antigravity CLI needs.
//!
//! A session's profile is chosen from the agent's `initialize` answer, whichever protocol
//! version it speaks ([`for_agent`]), by the name the agent gives itself there. The first
//! profile in [`PROFILES`] that [`AgentProfile::matches_name`] the name is chosen; by default
//! a profile matches its [`AgentProfile::agent_name`] exactly, and one may match loosely:
//!
//! | `agentInfo.name`                        | profile         |
//! |-----------------------------------------|-----------------|
//! | `@agentclientprotocol/claude-agent-acp` | [`Claude`]      |
//! | `Copilot`                               | [`Copilot`]     |
//! | `OpenCode`                              | [`OpenCode`]    |
//! | `gemini-cli`                            | [`Gemini`]      |
//! | contains `antigravity`, in any case     | [`Antigravity`] |
//! | anything else, or none                  | [`Generic`]     |
//!
//! Until that answer arrives a connection uses [`Generic`]. Two helpers apply a profile's hooks
//! where more than the hook is involved: [`dropped`] tells whether an update is dropped as a
//! subagent's, and [`restart_args`] whether an orchestrator's agent is started again, and with
//! which arguments, those of [`AgentProfile::uninstructed_orchestrator_args`] first when its
//! instructions folder could not be written. An update the agent sends for its own use rather
//! than to be shown, such as Gemini CLI's `[MODE_UPDATE]` message, is dropped by
//! [`AgentProfile::drops_update`] before the profile adapts any update.
//!
//! One hook serves an agent that needs a flag: [`AgentProfile::args_notice`] is a notice about
//! the arguments the agent was started with.
//!
//! Both protocol clients hand every notification they have no typed handler for, whatever its
//! method, to [`AgentProfile::vendor_notification`], so the protocol code names no agent's
//! vendor notification and no agent's command line.
//!
//! What goes out before that answer, the process environment and the `initialize`, cannot
//! follow the answer. It follows the backend's [`AgentKind`] instead, which whoever resolves
//! the backend sets in [`AcpConfig::agent`] when the configured command names a known agent
//! ([`AgentKind::of_command`]): the process starts with the configured environment and then
//! that one profile's variables ([`process_env`]), which win over a configured one of the same
//! name, the `initialize` carries that profile's `_meta` keys ([`initialize_meta`]), and an
//! orchestrator's agent is started with the arguments it would otherwise be started again
//! with ([`start_args`]). So opencode's `OPENCODE_CONFIG_CONTENT`, which carries the session's
//! tools token, is only in the environment of a process started as opencode.
//!
//! Only a backend whose agent is not known, such as one started through a wrapper script,
//! gets the union of every profile's variables and `_meta` keys, in the order of
//! [`PROFILES`], each agent being expected to ignore the others'. Such a process, and every
//! command it runs, does inherit opencode's `OPENCODE_CONFIG_CONTENT` with the session's
//! tools token and Gemini CLI's `GEMINI_CLI_SYSTEM_SETTINGS_PATH`.
//!
//! A session's text comes from the core: the system text in its [`SessionSetup`] and its role's
//! tool guide. Which channel carries it is one rule's to say ([`crate::delivery`]), and a
//! profile answers two questions for it. [`AgentProfile::reads_instructions_file`] says the
//! agent reads the file the runtime wrote for the session's connection, whose folder
//! ([`ProcessStart::instructions`]) its process environment names.
//! [`AgentProfile::shows_server_instructions`] says the agent shows its model what a tool
//! server sends as its instructions, where Partitur's sends the guide, so that the agent's text
//! is the system text alone. [`AgentProfile::session_meta`] carries no text.

pub(crate) mod antigravity;
pub(crate) mod claude;
pub(crate) mod copilot;
pub(crate) mod gemini;
pub(crate) mod generic;
pub(crate) mod opencode;

use agent_client_protocol::v2::schema as two;
use std::path::Path;

use partitur_core::{SessionSetup, TOOL_SERVER, ToolEndpoint, ToolName, ToolRole, workflow};
use serde::Serialize;
use serde_json::Value;

use crate::runtime::AcpConfig;

use antigravity::Antigravity;
use claude::Claude;
use copilot::Copilot;
use gemini::Gemini;
use generic::Generic;
use opencode::OpenCode;

/// Every profile, in the order their contributions before `initialize` are made, the one
/// place a new profile is added: [`for_agent`] chooses from it by
/// [`AgentProfile::matches_name`], with [`Generic`] for a name none of them matches.
const PROFILES: [&dyn AgentProfile; 6] = [
    &Claude,
    &Copilot,
    &OpenCode,
    &Gemini,
    &Antigravity,
    &Generic,
];

/// The agent a backend runs, as far as it is known before the agent answered `initialize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AgentKind {
    /// Claude Code, through its ACP adapter.
    Claude,
    /// GitHub Copilot CLI.
    Copilot,
    /// opencode.
    OpenCode,
    /// Gemini CLI.
    Gemini,
    /// Antigravity CLI.
    Antigravity,
}

impl AgentKind {
    /// The agent a backend configured to run `command` runs, told by the command's file name
    /// without its folder and extension, whatever its case: `claude-agent-acp`, `copilot`,
    /// `opencode`, `gemini` or `agy`. `None` for any other command, such as a wrapper script,
    /// whose agent is only known once it answered `initialize`.
    #[must_use]
    pub fn of_command(command: &Path) -> Option<Self> {
        let name = command.file_stem()?.to_str()?.to_ascii_lowercase();
        match name.as_str() {
            crate::runtime::ADAPTER_COMMAND => Some(Self::Claude),
            "copilot" => Some(Self::Copilot),
            "opencode" => Some(Self::OpenCode),
            "gemini" => Some(Self::Gemini),
            "agy" => Some(Self::Antigravity),
            _ => None,
        }
    }

    /// The agent's profile.
    fn profile(self) -> &'static dyn AgentProfile {
        match self {
            Self::Claude => &Claude,
            Self::Copilot => &Copilot,
            Self::OpenCode => &OpenCode,
            Self::Gemini => &Gemini,
            Self::Antigravity => &Antigravity,
        }
    }
}

/// The profiles whose contributions go out before the agent answered `initialize`: the one
/// of `agent` when the backend's agent is known, else every profile.
fn early_profiles(agent: Option<AgentKind>) -> Vec<&'static dyn AgentProfile> {
    agent.map_or_else(|| PROFILES.to_vec(), |agent| vec![agent.profile()])
}

/// What a session's process is started for, before the agent is known.
pub(crate) struct ProcessStart<'a> {
    /// How the process is started.
    pub(crate) config: &'a AcpConfig,
    /// The part the session plays.
    pub(crate) role: ToolRole,
    /// Where the session reaches its tools, and with which token.
    pub(crate) tools: &'a ToolEndpoint,
    /// The folder the session's instructions were written to for this connection; `None`
    /// without an instructions folder or when they could not be written.
    pub(crate) instructions: Option<&'a Path>,
    /// The value a variable has in Partitur's own environment.
    pub(crate) inherited: &'a dyn Fn(&str) -> Option<String>,
}

impl ProcessStart<'_> {
    /// The value `var` already has for the process: the last one the configured environment
    /// gives it, else Partitur's own.
    pub(crate) fn configured(&self, var: &str) -> Option<String> {
        self.config
            .env
            .iter()
            .rev()
            .find(|(name, _)| name == var)
            .map(|(_, value)| value.clone())
            .or_else(|| (self.inherited)(var))
    }
}

/// Where an agent is given the token of its session's tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenPlace {
    /// In the `Authorization` header of the tool server's entry, as a bearer token. Only for
    /// an agent known to send an entry's headers on.
    Header,
    /// As the last segment of the tool server's URL, which no agent can drop.
    Url,
}

/// What Partitur does differently for one agent. Every hook has the behaviour of an agent that
/// speaks ACP as it is; a profile overrides only what differs.
pub(crate) trait AgentProfile: Send + Sync + 'static {
    /// The profile's name in logs: "claude", "copilot", "opencode", "gemini", "antigravity",
    /// "generic".
    fn label(&self) -> &'static str;

    /// The `agentInfo.name` of the agent this profile is for, in its `initialize` answer;
    /// `None` for a profile no agent is chosen for by name.
    fn agent_name(&self) -> Option<&'static str> {
        None
    }

    /// Whether an agent that named itself `name` in its `initialize` answer is this profile's.
    /// By default the name is [`AgentProfile::agent_name`], exactly; a profile for an agent
    /// whose name varies overrides it to match loosely.
    fn matches_name(&self, name: &str) -> bool {
        self.agent_name() == Some(name)
    }

    /// The environment variables this agent needs its process started with. They go to every
    /// agent's process, since it starts before the agent is known.
    fn process_env(&self, _start: &ProcessStart<'_>) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The `_meta` keys this agent needs in the `initialize` client capabilities. They go to
    /// every agent, since `initialize` asks who the agent is.
    fn initialize_meta(&self) -> Option<two::Meta> {
        None
    }

    /// Whether Partitur's tool server is named in the requests that open a session; `false`
    /// for an agent that learns of it from its process environment instead (opencode).
    fn registers_tools_in_session(&self) -> bool {
        true
    }

    /// Where the agent is given its session's token when the tool server is named in the
    /// requests that open a session. By default in the URL: an agent that is not known to send
    /// the entry's headers on must keep its tools. Claude Code and opencode are known to.
    fn token_place(&self) -> TokenPlace {
        TokenPlace::Url
    }

    /// Whether the agent can be opened as a command checker: a session with no tools of its own
    /// and no settings, in an empty folder. Only Claude Code can.
    fn checks_commands(&self) -> bool {
        false
    }

    /// Whether the agent takes the text of a rejection beside the answer to a permission request,
    /// in `_meta.partitur.rejection`. Only Claude Code's adapter does, by Partitur's patch.
    fn takes_rejections(&self) -> bool {
        false
    }

    /// Whether the `command` string in a tool call's raw input, or a command subject's
    /// command, is the whole command line the agent runs, so that Partitur may judge it. An
    /// agent may run more than that string says (an argument list, a folder of its own), so
    /// only Claude Code's is trusted, and every other agent's command is asked.
    fn full_command_line(&self) -> bool {
        false
    }

    /// The `_meta` of `session/new` and `session/resume` for a session opened with `setup`
    /// (Claude's `claudeCode.options` for an orchestrator and for a command checker).
    fn session_meta(&self, _setup: &SessionSetup) -> Option<two::Meta> {
        None
    }

    /// Whether the agent reads Partitur's instructions file from the folder its process
    /// environment names ([`ProcessStart::instructions`]), so that a written folder brings it
    /// the session's text and nothing else is sent. GitHub Copilot CLI, opencode and Gemini CLI
    /// do.
    fn reads_instructions_file(&self) -> bool {
        false
    }

    /// Whether the agent shows its model the instructions a tool server sends in its
    /// `initialize` answer, where Partitur's sends the tool guide, so that the session's text
    /// is sent without the guide. Only Claude Code is known to.
    fn shows_server_instructions(&self) -> bool {
        false
    }

    /// Whether the update is the agent's own bookkeeping rather than anything to show, and is
    /// dropped before [`AgentProfile::adapt_update`] sees it (Gemini CLI's `[MODE_UPDATE]`
    /// message).
    fn drops_update(&self, _update: &two::SessionUpdate) -> bool {
        false
    }

    /// The update as the generic mapping should read it (Claude: the name from
    /// `_meta.claudeCode.toolName`).
    fn adapt_update(&self, update: two::SessionUpdate) -> two::SessionUpdate {
        update
    }

    /// Whether the update is an MCP server's status notice.
    fn reports_server_status(&self, _update: &two::SessionUpdate) -> bool {
        false
    }

    /// The v2 update a notification of `method` with `params` means, one that neither protocol
    /// version defines (Copilot's `github.com/copilot/sessionEvent`); `None` for one this agent
    /// reads nothing of.
    fn vendor_notification(
        &self,
        _method: &str,
        _params: &Value,
    ) -> Option<two::UpdateSessionNotification> {
        None
    }

    /// The test that tells a subagent's update from its wire form, if this agent's are dropped.
    fn subagent_marker(&self) -> Option<fn(&Value) -> bool> {
        None
    }

    /// The name of a v1 tool call of kind `other` that has no name, from its title.
    fn titled_tool_name(&self, _title: &str) -> Option<String> {
        None
    }

    /// Whether a prompt waits while an earlier one is unanswered.
    fn holds_prompts(&self) -> bool {
        false
    }

    /// The arguments an orchestrator's agent, started with `args`, must be started again with
    /// so that it cannot edit files or run commands (Copilot's `--excluded-tools=`); `None` when
    /// it needs no restart, as its denied permission requests are enough or `args` already
    /// keep it from them.
    fn orchestrator_restart_args(&self, _args: &[String]) -> Option<Vec<String>> {
        None
    }

    /// The arguments an orchestrator's agent, started with `args`, must be started again with
    /// when its instructions folder could not be written, so that it cannot edit files or run
    /// commands without the files Partitur writes for it (Gemini CLI's `--approval-mode plan`);
    /// `None` when `args` already keep it from them, or when this agent needs nothing beyond
    /// [`AgentProfile::orchestrator_restart_args`].
    fn uninstructed_orchestrator_args(&self, _args: &[String]) -> Option<Vec<String>> {
        None
    }

    /// A notice for the user about the arguments the agent was started with, reported once
    /// when the session is, if they lack what this agent needs.
    fn args_notice(&self, _args: &[String]) -> Option<&'static str> {
        None
    }

    /// How this agent is kept asking before it acts.
    fn asking(&self) -> Asking {
        Asking::ByConfigOptions
    }
}

/// How an agent is kept asking before it acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asking {
    /// Config options are switched as `asking_settings` says, with a notice if none fit.
    ByConfigOptions,
    /// The process environment already ensures it; no option is switched and no notice shown.
    EnsuredAtStart,
}

/// The profile of the agent that named itself `name` in its `initialize` answer: the first in
/// [`PROFILES`] whose [`AgentProfile::matches_name`] holds, else [`Generic`].
pub(crate) fn for_agent(name: Option<&str>) -> &'static dyn AgentProfile {
    choose(&PROFILES, name)
}

/// The first of `profiles` that matches `name`, else [`Generic`]; [`Generic`] for no name.
fn choose<'a>(profiles: &[&'a dyn AgentProfile], name: Option<&str>) -> &'a dyn AgentProfile {
    name.and_then(|name| profiles.iter().find(|profile| profile.matches_name(name)))
        .copied()
        .unwrap_or(&Generic)
}

/// Whether `profile` drops `update`, a session update of either protocol version, as a
/// subagent's: its [`AgentProfile::subagent_marker`] holds for the update's wire form. Without
/// a marker nothing is dropped, and the update is not serialized.
///
/// The wire form costs one serialization per update but covers every kind of update, those of
/// later schema versions included, with no arm per kind to keep in step.
pub(crate) fn dropped(profile: &dyn AgentProfile, update: &impl Serialize) -> bool {
    profile
        .subagent_marker()
        .is_some_and(|marker| marker(&serde_json::to_value(update).unwrap_or_default()))
}

/// The arguments a session in `role` on `profile`, started with `args`, must be started again
/// with: for an orchestrator, its profile's [`AgentProfile::uninstructed_orchestrator_args`]
/// when its instructions folder could not be written (`uninstructed`) and the profile answers,
/// else its profile's [`AgentProfile::orchestrator_restart_args`]; `None` for any other role,
/// as children and plain sessions start once, unchanged.
pub(crate) fn restart_args(
    profile: &dyn AgentProfile,
    role: ToolRole,
    uninstructed: bool,
    args: &[String],
) -> Option<Vec<String>> {
    if role != ToolRole::Orchestrator {
        return None;
    }
    uninstructed
        .then(|| profile.uninstructed_orchestrator_args(args))
        .flatten()
        .or_else(|| profile.orchestrator_restart_args(args))
}

/// The value the last selection of `flag` in `args` gives it, `<flag> <value>` or
/// `<flag>=<value>`; `None` when `args` select none. A later selection overrides an earlier one,
/// and a `<flag>` that ends the arguments selects nothing.
pub(crate) fn last_selection<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let last = args.iter().enumerate().rev().find_map(|(at, arg)| {
        if arg == flag {
            Some(args.get(at + 1).map(String::as_str))
        } else {
            arg.strip_prefix(flag)?.strip_prefix('=').map(Some)
        }
    });
    last.flatten()
}

/// `args` without any selection of `flag`: every `<flag> <value>` pair, `<flag>=<value>` and
/// trailing `<flag>`, the others kept in order.
pub(crate) fn without_flag(args: &[String], flag: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == flag {
            rest.next();
        } else if arg
            .strip_prefix(flag)
            .is_none_or(|tail| !tail.starts_with('='))
        {
            kept.push(arg.clone());
        }
    }
    kept
}

/// The name the core knows a tool of Partitur's MCP server ([`TOOL_SERVER`]) by that an agent
/// names `named`, `partitur-<tool>`: `mcp__partitur__<tool>`, or `None` for any other name.
/// Partitur's tools are named with lowercase ASCII letters, digits and `_` only, so a name whose
/// `<tool>` has any other character, such as `partitur-dev-exec` for the tool `exec` of a server
/// `partitur-dev`, names none.
pub(crate) fn partitur_tool_name(named: &str) -> Option<String> {
    let tool = named.strip_prefix(TOOL_SERVER)?.strip_prefix('-')?;
    let partiturs = !tool.is_empty()
        && tool
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    partiturs.then(|| format!("mcp__{TOOL_SERVER}__{tool}"))
}

/// The names of Partitur's own tools a session in `role` is offered: every [`ToolName`]
/// offered to `role`, then the workflow tools. `None` stands for every role, the union of all
/// of them.
pub(crate) fn partiturs_tool_names(role: Option<ToolRole>) -> Vec<&'static str> {
    let catalog = ToolName::ALL
        .into_iter()
        .filter(|tool| role.is_none_or(|role| tool.is_offered_to(role)))
        .map(ToolName::as_str);
    let workflow = workflow::tools(role.is_none_or(|role| role == ToolRole::Orchestrator))
        .into_iter()
        .map(|tool| tool.name);
    catalog.chain(workflow).collect()
}

/// The environment of a process started for `start`: the configured variables, then the
/// [`AgentProfile::process_env`] of the backend's profile, or of every profile in the order
/// of [`PROFILES`] when its agent is not known ([`AcpConfig::agent`]), so that a profile's
/// variable wins over a configured one of the same name.
pub(crate) fn process_env(start: &ProcessStart<'_>) -> Vec<(String, String)> {
    let configured = start.config.env.iter().cloned();
    configured
        .chain(
            early_profiles(start.config.agent)
                .into_iter()
                .flat_map(|profile| profile.process_env(start)),
        )
        .collect()
}

/// The `_meta` of the `initialize` client capabilities of a backend running `agent`: its
/// profile's [`AgentProfile::initialize_meta`] keys, or the union of every profile's when the
/// agent is not known; `None` when there are none.
pub(crate) fn initialize_meta(agent: Option<AgentKind>) -> Option<two::Meta> {
    union_of_meta(&early_profiles(agent))
}

/// The arguments a session in `role` on the backend `config` is started with instead of
/// `args`: for a backend whose agent is known, what [`restart_args`] would start it again
/// with, so that it is started once. `None` when `args` stand, as they do for a backend whose
/// agent is not known, which is started again once it named itself.
pub(crate) fn start_args(
    config: &AcpConfig,
    role: ToolRole,
    uninstructed: bool,
    args: &[String],
) -> Option<Vec<String>> {
    restart_args(config.agent?.profile(), role, uninstructed, args)
}

/// The union of the `initialize` `_meta` keys of `profiles`, a later profile's key winning;
/// `None` when they have none.
fn union_of_meta(profiles: &[&dyn AgentProfile]) -> Option<two::Meta> {
    let meta: two::Meta = profiles
        .iter()
        .filter_map(|profile| profile.initialize_meta())
        .flatten()
        .collect();
    (!meta.is_empty()).then_some(meta)
}

#[cfg(test)]
mod tests;
