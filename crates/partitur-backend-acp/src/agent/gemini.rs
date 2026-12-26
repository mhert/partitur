//! Gemini CLI's profile: what Partitur does differently for Gemini CLI (`gemini --acp`), which
//! speaks ACP v1, and the settings and policy files Partitur writes for it.
//!
//! [`Gemini`] is the [`AgentProfile`] of an agent that names itself [`GEMINI_NAME`] in its
//! `initialize` answer ([`crate::agent::for_agent`]). Gemini CLI offers its approval modes
//! (`default`, `autoEdit`, `yolo`, and `plan` where enabled) only as the legacy session `modes`,
//! which the v1 client shows as a `mode` config option, and it reads its instructions from
//! memory files. So what keeps it asking is a policy, and what brings it the instructions is a
//! settings file, both of which Partitur writes into the folder of each session's connection.
//! The hooks it overrides are these:
//!
//! - [`AgentProfile::process_env`]: when the session's folder was written, the process starts
//!   with [`SETTINGS_VAR`] naming the [`SETTINGS_FILE`] in it, which Gemini CLI then reads as
//!   its system settings. Since the file is Partitur's, a value the backend's environment, or
//!   Partitur's own, gives the variable is replaced. The file Partitur's own value names is kept beneath Partitur's keys instead, or,
//!   without one, the platform's own system settings file ([`base_settings_path`],
//!   [`settings_content`]); a backend's value is not. Without a written folder the variable is
//!   left alone.
//! - [`AgentProfile::reads_instructions_file`]: those settings have Gemini CLI find the
//!   folder's [`INSTRUCTIONS_FILE`] as a memory file, so a written folder brings it the
//!   session's text and nothing else is sent.
//! - [`AgentProfile::drops_update`]: a message whose text starts with `[MODE_UPDATE] `, which
//!   Gemini CLI sends into its own history when its approval mode changes, is not shown.
//! - [`AgentProfile::adapt_update`]: a thought whose text starts with `[Retry ` or whose
//!   `_meta.retry` is `true`, which Gemini CLI sends while its model is unreachable, becomes a
//!   warning with the thought's text as its description ([`retry_notice`]). Gemini CLI reports
//!   an MCP tool's call with kind `other`, no name and no `_meta`, titled `<tool>(<arguments>)`,
//!   or `<tool> (<server> MCP Server)` when it has no arguments. A call whose title's tool part
//!   is exactly one of Partitur's tool names ([`gemini_tool_name`]; one naming another server
//!   gives none) is named and titled `mcp__partitur__<tool>`, as opencode's are, so that the core
//!   recognises the drawings of `show_svg` and `show_html` by their title. Only a call of kind
//!   `other`, or of no kind given, is renamed: every MCP tool's call has that kind.
//!
//! - [`AgentProfile::uninstructed_orchestrator_args`]: an orchestrator whose instructions folder
//!   could not be written, so that Gemini CLI finds neither Partitur's settings nor its policy,
//!   is started again with `--approval-mode plan` in place of any other `--approval-mode`, so
//!   that it does not run unguarded; it is not restarted when the last approval mode its
//!   arguments select is `plan`. Were the flag or the mode refused, the restarted agent fails to
//!   start, so the failure is loud.
//!
//! That name is for display only. It is put on the update in `connection::forward`, after the v1
//! client recorded the call for its permission bookkeeping, and [`AgentProfile::titled_tool_name`]
//! keeps its default, so the recorded call has no name. A permission Gemini CLI asks about such
//! a call is therefore never taken for one of Partitur's tools, which the core would allow
//! unasked: the user is asked.
//!
//! It keeps the default of every other hook: its `mode` option is switched to `default` like any
//! agent's ([`crate::agent::Asking::ByConfigOptions`]), on top of the policy; Partitur's tool
//! server is named in `session/new` and `session/load`, which take HTTP servers; and an
//! orchestrator whose files were written starts once, since the policy denies it editing and
//! commands ([`AgentProfile::orchestrator_restart_args`] keeps its default).
//!
//! Known limits: a title with arguments does not name its server, so another server's tool that
//! has the same bare name as one of Partitur's is shown under Partitur's name, but it is never
//! allowed unasked. And should Gemini CLI ask about Partitur's own tools, as it does if the
//! policy's rule for them does not match (not verified, below), the user is asked about them.
//!
//! ## The files
//!
//! This module builds the contents of two files; `write_session_folder` writes them beside
//! [`INSTRUCTIONS_FILE`] in each connection's folder (`sessions/<process>/<session>.<n>/` in
//! the instructions folder), as [`SETTINGS_FILE`] and [`POLICY_FILE`], and nothing is written
//! into the user's repository or into `~/.gemini`.
//!
//! - [`settings_content`] is the base settings file ([`base_settings_path`]: the one
//!   [`SETTINGS_VAR`] names in Partitur's own environment, else the platform's own,
//!   [`platform_settings_path`]), when there is one, with Partitur's keys set over it. Gemini CLI
//!   merges its system settings last, so they win for scalars. `context.includeDirectories` is
//!   the connection's folder and `context.loadMemoryFromIncludeDirectories` is on, so the folder's
//!   [`INSTRUCTIONS_FILE`] is found as a memory file; `context.fileName` replaces Gemini CLI's
//!   list of memory file names, so it names `GEMINI.md`, `AGENTS.md` and [`INSTRUCTIONS_FILE`]
//!   and then every name the platform settings give. `adminPolicyPaths` gets [`POLICY_FILE`]
//!   after the platform's own paths, and `security.disableYoloMode` is on, so no session can
//!   skip the questions the policy asks.
//! - [`policy_content`] is that policy: `[[rule]]` tables in the format of Gemini CLI's
//!   `packages/core/src/policy/toml-loader.ts`, whose `toolName`, `decision` and `priority`
//!   (an integer from 0 to 999) are required. The editing tools ([`EDITING_TOOLS`]) and the
//!   shell tool ([`SHELL_TOOLS`]) are asked about (`ask_user`) in a plain or child session and
//!   denied in an orchestrator's, with priority 999 and no `modes`, so the rule holds in every
//!   approval mode, `autoEdit` included. Partitur's own MCP tools are allowed.
//!
//! The policy goes into `adminPolicyPaths`, never into `policyPaths`: Gemini CLI places the
//! admin tier above the user's and workspace policies (its effective priority is the tier,
//! here 5, plus the rule's priority divided by 1000), while `policyPaths` would replace the
//! user's own `~/.gemini/policies`. Supplemental admin policies are ignored when the system
//! admin policy folder (`/etc/gemini-cli/policies`, `/Library/Application
//! Support/GeminiCli/policies` or `C:\ProgramData\gemini-cli\policies`) already holds `.toml`
//! files: an administrator's own policies then govern, and [`POLICY_FILE`] has no effect.
//! `prepare_instructions`, which runs as the backends start or are reloaded, logs a warning when
//! it finds such files ([`platform_policies_dir`]).
//!
//! ## Not verified
//!
//! Built from Gemini CLI's source, not against a running Gemini CLI:
//!
//! - That its ACP SDK answers `initialize` with protocol version 1.
//! - Whether the wildcard `mcp_partitur_*` together with `mcpName = "partitur"` matches
//!   Partitur's MCP tools. The wildcard is Gemini CLI's documented form for the tools of one
//!   MCP server, and server names without an underscore are required for it.
//! - Whether Gemini CLI's initial memory load honours
//!   `context.loadMemoryFromIncludeDirectories`, or only `/memory reload` does, and how arrays
//!   in the system settings merge with the user's.
//! - That a rule of the admin tier asking or denying overrides a user's `allow` and holds in
//!   `autoEdit`.
//! - That `--approval-mode plan` is accepted when plan mode is not enabled in the settings, and
//!   that it keeps Gemini CLI from editing files and running commands.
//! - Whether a subagent's updates reach its parent's session, and with what marking them. No
//!   marker was found in Gemini CLI's ACP code, so none is dropped
//!   ([`AgentProfile::subagent_marker`] keeps its default).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use agent_client_protocol::v2::schema as two;
use partitur_core::{TOOL_SERVER, ToolRole};
use serde_json::{Map, Value, json};

use super::{AgentProfile, ProcessStart, last_selection, partiturs_tool_names, without_flag};
use crate::runtime::{INSTRUCTIONS_FILE, ROLE_FOLDERS, SESSIONS_FOLDER};

/// The name Gemini CLI gives itself in its `initialize` answer.
pub(crate) const GEMINI_NAME: &str = "gemini-cli";
/// The environment variable naming the file Gemini CLI reads as its system settings.
pub(crate) const SETTINGS_VAR: &str = "GEMINI_CLI_SYSTEM_SETTINGS_PATH";

/// The argument naming the approval mode Gemini CLI starts in.
const APPROVAL_MODE: &str = "--approval-mode";
/// The approval mode in which Gemini CLI edits no file and runs no command.
const PLAN: &str = "plan";

/// The file in a connection's folder that holds the system settings for Gemini CLI.
pub(crate) const SETTINGS_FILE: &str = "gemini-settings.json";
/// The file in a connection's folder that holds the policy, named by [`SETTINGS_FILE`].
pub(crate) const POLICY_FILE: &str = "gemini-policy.toml";

/// What starts the text of a message Gemini CLI sends when its approval mode changed, for its
/// own history rather than to be shown.
const MODE_UPDATE: &str = "[MODE_UPDATE] ";
/// What starts the text of a thought Gemini CLI sends while it retries its model.
const RETRY: &str = "[Retry ";
/// The key of the `_meta` that marks a thought as a retry's.
const RETRY_META: &str = "retry";
/// What a server's name is followed by in the title of a call of its tool without arguments.
const SERVER_SUFFIX: &str = " MCP Server)";

/// Gemini CLI's profile.
pub(crate) struct Gemini;

impl AgentProfile for Gemini {
    fn label(&self) -> &'static str {
        "gemini"
    }

    fn agent_name(&self) -> Option<&'static str> {
        Some(GEMINI_NAME)
    }

    fn process_env(&self, start: &ProcessStart<'_>) -> Vec<(String, String)> {
        start
            .instructions
            .iter()
            .map(|folder| {
                let file = folder.join(SETTINGS_FILE);
                (SETTINGS_VAR.to_owned(), file.to_string_lossy().into_owned())
            })
            .collect()
    }

    fn reads_instructions_file(&self) -> bool {
        true
    }

    fn uninstructed_orchestrator_args(&self, args: &[String]) -> Option<Vec<String>> {
        if last_selection(args, APPROVAL_MODE) == Some(PLAN) {
            return None;
        }
        let mut restart = without_flag(args, APPROVAL_MODE);
        restart.extend([APPROVAL_MODE.to_owned(), PLAN.to_owned()]);
        Some(restart)
    }

    fn drops_update(&self, update: &two::SessionUpdate) -> bool {
        matches!(update, two::SessionUpdate::AgentMessageChunk(chunk)
            if text_of(chunk).is_some_and(|text| text.starts_with(MODE_UPDATE)))
    }

    fn adapt_update(&self, update: two::SessionUpdate) -> two::SessionUpdate {
        match update {
            two::SessionUpdate::AgentThoughtChunk(chunk) => match retry_notice(&chunk) {
                Some(notice) => two::SessionUpdate::Notice(notice),
                None => two::SessionUpdate::AgentThoughtChunk(chunk),
            },
            two::SessionUpdate::ToolCallUpdate(call) => {
                two::SessionUpdate::ToolCallUpdate(partiturs_call_renamed(call))
            }
            update => update,
        }
    }
}

/// The text of `chunk`, if it holds text.
fn text_of(chunk: &two::ContentChunk) -> Option<&str> {
    match &chunk.content {
        two::ContentBlock::Text(text) => Some(&text.text),
        _ => None,
    }
}

/// The warning a thought means that Gemini CLI sends while it retries its model: one whose text
/// starts with `[Retry ` or whose `_meta.retry` is `true`. The thought's text is the warning's
/// description. `None` for any other thought.
fn retry_notice(chunk: &two::ContentChunk) -> Option<two::Notice> {
    let text = text_of(chunk)?;
    let marked = chunk
        .meta
        .as_ref()
        .and_then(|meta| meta.get(RETRY_META))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (marked || text.starts_with(RETRY)).then(|| {
        two::Notice::new(
            two::NoticeSeverity::Warning,
            "The model is unreachable, retrying",
        )
        .description(text.to_owned())
    })
}

/// `call` named and titled by the name of Partitur's tool its title names
/// ([`gemini_tool_name`]), when its kind is `other` or not given, as every MCP tool's call is.
/// Any other call is left as it is.
fn partiturs_call_renamed(call: two::ToolCallUpdate) -> two::ToolCallUpdate {
    let mcp = matches!(call.kind.value(), None | Some(two::ToolKind::Other));
    let name = call
        .title
        .value()
        .filter(|_| mcp)
        .and_then(|title| gemini_tool_name(title));
    match name {
        Some(name) => call.name(name.clone()).title(name),
        None => call,
    }
}

/// The name the core knows a tool of Partitur's server by that a Gemini CLI call is titled
/// with: `mcp__partitur__<tool>` for a title `<tool> (partitur MCP Server)`, Gemini CLI's title
/// of a call without arguments, or `<tool>(<arguments>)`, its title of any other call, when
/// `<tool>` is one of Partitur's own tools ([`partiturs_tool_names`] of every role). A title
/// that names another server, or a tool that is not Partitur's, gives `None`.
///
/// A title with arguments does not name the server, so another server's tool of the same name
/// as one of Partitur's is named as Partitur's.
pub(crate) fn gemini_tool_name(title: &str) -> Option<String> {
    let tool = match title.strip_suffix(SERVER_SUFFIX) {
        Some(named) => {
            let (tool, server) = named.rsplit_once(" (")?;
            (server == TOOL_SERVER).then_some(tool)?
        }
        None => title.strip_suffix(')')?.split_once('(')?.0,
    };
    partiturs_tool_names(None)
        .contains(&tool)
        .then(|| format!("mcp__{TOOL_SERVER}__{tool}"))
}

/// Gemini CLI's tools that change files: `EDIT_TOOL_NAME` and `WRITE_FILE_TOOL_NAME`.
pub(crate) const EDITING_TOOLS: [&str; 2] = ["replace", "write_file"];
/// Gemini CLI's tools that run commands: `SHELL_TOOL_NAME`.
pub(crate) const SHELL_TOOLS: [&str; 1] = ["run_shell_command"];

/// The memory file names Partitur lists besides [`INSTRUCTIONS_FILE`]: Gemini CLI's own
/// `GEMINI.md` and the common `AGENTS.md`, which its `context.fileName` would otherwise replace.
const MEMORY_FILES: [&str; 2] = ["GEMINI.md", "AGENTS.md"];

/// Where Gemini CLI reads its system settings on this platform when no variable says otherwise.
#[must_use]
pub(crate) fn platform_settings_path() -> PathBuf {
    platform_settings_path_for(std::env::consts::OS)
}

/// Where Gemini CLI reads its system settings on the operating system `os`, as
/// [`std::env::consts::OS`] names it: macOS and Windows have their own places, every other
/// system uses Linux's.
#[must_use]
pub(crate) fn platform_settings_path_for(os: &str) -> PathBuf {
    match os {
        "macos" => PathBuf::from("/Library/Application Support/GeminiCli/settings.json"),
        "windows" => PathBuf::from(r"C:\ProgramData\gemini-cli\settings.json"),
        _ => PathBuf::from("/etc/gemini-cli/settings.json"),
    }
}

/// The settings file Partitur builds each session's settings over, given `inherited`, the value
/// of [`SETTINGS_VAR`] in Partitur's own environment: the file it names, when it is set, not
/// empty and not a settings file Partitur wrote ([`partiturs_settings`], which a Partitur
/// started inside a session of another one inherits);
/// else the platform's own ([`platform_settings_path`]), as Gemini CLI reads it.
#[must_use]
pub(crate) fn base_settings_path(inherited: Option<OsString>) -> PathBuf {
    inherited
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| !partiturs_settings(path))
        .unwrap_or_else(platform_settings_path)
}

/// Whether `path` names a settings file Partitur writes: [`SETTINGS_FILE`] in a connection's
/// folder, which lies in the folder of a running Partitur under [`SESSIONS_FOLDER`]
/// (`sessions/<process>/<session>.<n>/`), or in a folder named after a role
/// ([`ROLE_FOLDERS`]), where earlier versions wrote it.
fn partiturs_settings(path: &Path) -> bool {
    let folder = path.parent();
    let name = folder.and_then(Path::file_name);
    let sessions = folder
        .and_then(Path::parent)
        .and_then(Path::parent)
        .and_then(Path::file_name);
    path.file_name() == Some(SETTINGS_FILE.as_ref())
        && (sessions == Some(SESSIONS_FOLDER.as_ref())
            || ROLE_FOLDERS.iter().any(|role| name == Some(role.as_ref())))
}

/// The folder of the system admin policies on this platform. When it holds `.toml` files,
/// Gemini CLI ignores the supplemental `adminPolicyPaths`, Partitur's policy among them.
#[must_use]
pub(crate) fn platform_policies_dir() -> PathBuf {
    platform_policies_dir_for(std::env::consts::OS)
}

/// The folder of the system admin policies on the operating system `os`, as
/// [`std::env::consts::OS`] names it: macOS and Windows have their own places, every other
/// system uses Linux's.
#[must_use]
pub(crate) fn platform_policies_dir_for(os: &str) -> PathBuf {
    match os {
        "macos" => PathBuf::from("/Library/Application Support/GeminiCli/policies"),
        "windows" => PathBuf::from(r"C:\ProgramData\gemini-cli\policies"),
        _ => PathBuf::from("/etc/gemini-cli/policies"),
    }
}

/// The settings for a connection whose files are in `folder`: `base`, the platform's system settings
/// when it is a JSON object, with Partitur's keys set over it, as pretty JSON.
#[must_use]
pub(crate) fn settings_content(base: Option<&Value>, folder: &Path) -> String {
    let mut root = match base {
        Some(Value::Object(object)) => object.clone(),
        _ => Map::new(),
    };
    let policy = folder.join(POLICY_FILE).to_string_lossy().into_owned();

    let mut names: Vec<String> = MEMORY_FILES
        .iter()
        .chain(&[INSTRUCTIONS_FILE])
        .map(|name| (*name).to_owned())
        .collect();
    match root
        .get("context")
        .and_then(|context| context.get("fileName"))
    {
        Some(Value::String(name)) => push_new(&mut names, name),
        Some(Value::Array(own)) => own
            .iter()
            .filter_map(Value::as_str)
            .for_each(|name| push_new(&mut names, name)),
        _ => {}
    }

    let mut policies: Vec<String> = Vec::new();
    if let Some(Value::Array(own)) = root.get("adminPolicyPaths") {
        own.iter()
            .filter_map(Value::as_str)
            .for_each(|path| push_new(&mut policies, path));
    }
    push_new(&mut policies, &policy);

    let section = |root: &mut Map<String, Value>, key: &str| -> Map<String, Value> {
        match root.remove(key) {
            Some(Value::Object(object)) => object,
            _ => Map::new(),
        }
    };
    let mut context = section(&mut root, "context");
    let mut directories: Vec<String> = match context.get("includeDirectories") {
        Some(Value::Array(own)) => own
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    push_new(&mut directories, &folder.to_string_lossy());
    context.insert("includeDirectories".to_owned(), json!(directories));
    context.insert("loadMemoryFromIncludeDirectories".to_owned(), json!(true));
    context.insert("fileName".to_owned(), json!(names));
    let mut security = section(&mut root, "security");
    security.insert("disableYoloMode".to_owned(), json!(true));

    root.insert("context".to_owned(), Value::Object(context));
    root.insert("security".to_owned(), Value::Object(security));
    root.insert("adminPolicyPaths".to_owned(), json!(policies));
    // Serializing a value made of strings, booleans and maps cannot fail.
    serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default()
}

/// Appends `item` to `list` unless it is there already.
fn push_new(list: &mut Vec<String>, item: &str) {
    if !list.iter().any(|have| have == item) {
        list.push(item.to_owned());
    }
}

/// The policy for a session in `role`, as TOML.
#[must_use]
pub(crate) fn policy_content(role: ToolRole) -> String {
    let decision = match role {
        ToolRole::Orchestrator | ToolRole::Checker => "deny",
        ToolRole::Plain | ToolRole::Child => "ask_user",
    };
    let mut policy = String::from(
        "# Written by Partitur. It is rewritten whenever Partitur starts, so edits are lost.\n",
    );
    let rules = EDITING_TOOLS.iter().chain(&SHELL_TOOLS).map(|tool| {
        format!("\n[[rule]]\ntoolName = \"{tool}\"\ndecision = \"{decision}\"\npriority = 999\n")
    });
    policy.extend(rules);
    policy.push_str(
        "\n[[rule]]\ntoolName = \"mcp_partitur_*\"\nmcpName = \"partitur\"\n\
         decision = \"allow\"\npriority = 999\n",
    );
    policy
}

#[cfg(test)]
mod tests;
