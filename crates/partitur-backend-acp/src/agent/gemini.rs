//! Gemini CLI's settings and policy files: what Partitur writes so that Gemini CLI loads a
//! role's instructions and asks before it edits or runs commands.
//!
//! This module only builds the contents of two files; `write_instructions` writes
//! them beside [`INSTRUCTIONS_FILE`] in each role's folder, as [`SETTINGS_FILE`] and
//! [`POLICY_FILE`], and nothing is written into the user's repository or into `~/.gemini`.
//! Gemini CLI reads [`SETTINGS_FILE`] as its extra system settings file once it is pointed at
//! it through an environment variable; the profile that does so is not part of this module yet.
//!
//! - [`settings_content`] is the platform's own system settings file (see
//!   [`platform_settings_path`]), when there is one, with Partitur's keys set over it. Gemini CLI
//!   merges its system settings last, so they win for scalars. `context.includeDirectories` is
//!   the role's folder and `context.loadMemoryFromIncludeDirectories` is on, so the folder's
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
//! user's own `~/.gemini/policies`.
//!
//! What is not verified against a running Gemini CLI:
//!
//! - Whether the wildcard `mcp_partitur_*` together with `mcpName = "partitur"` matches
//!   Partitur's MCP tools. The wildcard is Gemini CLI's documented form for the tools of one
//!   MCP server, and server names without an underscore are required for it.
//! - Whether Gemini CLI's initial memory load honours
//!   `context.loadMemoryFromIncludeDirectories`, or only `/memory reload` does.
//! - Supplemental admin policies are ignored when the system admin policy folder
//!   (`/etc/gemini-cli/policies`, `/Library/Application Support/GeminiCli/policies` or
//!   `C:\ProgramData\gemini-cli\policies`) already holds `.toml` files. An administrator's own
//!   policies then govern, and [`POLICY_FILE`] has no effect.

use std::path::{Path, PathBuf};

use partitur_core::ToolRole;
use serde_json::{Map, Value, json};

use crate::runtime::INSTRUCTIONS_FILE;

/// The file in a role's folder that holds the system settings for Gemini CLI.
pub(crate) const SETTINGS_FILE: &str = "gemini-settings.json";
/// The file in a role's folder that holds the policy, named by [`SETTINGS_FILE`].
pub(crate) const POLICY_FILE: &str = "gemini-policy.toml";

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

/// The settings for a role whose files are in `folder`: `base`, the platform's system settings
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
        ToolRole::Orchestrator => "deny",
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
