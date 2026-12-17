#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;
use crate::runtime::AcpConfig;

fn folder() -> PathBuf {
    PathBuf::from("/instructions/plain")
}

/// The policy file in [`folder`], as the settings name it, with the platform's separator.
fn policy_path() -> String {
    folder().join(POLICY_FILE).to_str().unwrap().to_owned()
}

fn settings(base: Option<&Value>) -> Value {
    serde_json::from_str(&settings_content(base, &folder())).unwrap()
}

fn policy(role: ToolRole) -> Vec<toml::Table> {
    let table: toml::Table = policy_content(role).parse().unwrap();
    table["rule"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| rule.as_table().unwrap().clone())
        .collect()
}

/// The decision of the rule that names `tool`.
fn decision(rules: &[toml::Table], tool: &str) -> String {
    let rule = rules
        .iter()
        .find(|rule| rule["toolName"].as_str() == Some(tool))
        .unwrap();
    assert_eq!(rule["priority"].as_integer(), Some(999));
    assert!(!rule.contains_key("modes"));
    rule["decision"].as_str().unwrap().to_owned()
}

#[test]
fn the_settings_load_the_role_instructions_from_its_folder() {
    let value = settings(None);
    assert_eq!(
        value["context"]["includeDirectories"],
        json!(["/instructions/plain"])
    );
    assert_eq!(value["context"]["loadMemoryFromIncludeDirectories"], true);
    let names = value["context"]["fileName"].as_array().unwrap();
    for name in ["GEMINI.md", "AGENTS.md", "partitur.instructions.md"] {
        assert!(names.contains(&json!(name)), "{name}");
    }
}

#[test]
fn the_settings_name_the_policy_as_admin_and_disable_yolo() {
    let value = settings(None);
    assert_eq!(value["adminPolicyPaths"], json!([policy_path()]));
    assert!(value.get("policyPaths").is_none());
    assert_eq!(value["security"]["disableYoloMode"], true);
}

#[test]
fn the_platform_settings_stay_beneath_partiturs() {
    let base = json!({
        "general": {"x": 1},
        "security": {"disableYoloMode": false},
        "adminPolicyPaths": ["/a.toml"],
        "context": {"fileName": "TEAM.md"},
    });
    let value = settings(Some(&base));
    assert_eq!(value["general"]["x"], 1);
    assert_eq!(value["security"]["disableYoloMode"], true);
    assert_eq!(value["adminPolicyPaths"], json!(["/a.toml", policy_path()]));
    let names = value["context"]["fileName"].as_array().unwrap();
    assert_eq!(names.iter().filter(|name| **name == "TEAM.md").count(), 1);
    assert!(names.contains(&json!("GEMINI.md")));
}

#[test]
fn a_base_that_is_no_object_is_ignored() {
    let value = settings(Some(&json!([1, 2])));
    assert_eq!(value["security"]["disableYoloMode"], true);
}

#[test]
fn plain_and_child_sessions_ask_before_editing_and_commands() {
    for role in [ToolRole::Plain, ToolRole::Child] {
        let rules = policy(role);
        for tool in EDITING_TOOLS.iter().chain(&SHELL_TOOLS) {
            assert_eq!(decision(&rules, tool), "ask_user", "{role:?} {tool}");
        }
    }
}

#[test]
fn an_orchestrator_is_denied_editing_and_commands() {
    let rules = policy(ToolRole::Orchestrator);
    for tool in EDITING_TOOLS.iter().chain(&SHELL_TOOLS) {
        assert_eq!(decision(&rules, tool), "deny", "{tool}");
    }
}

#[test]
fn the_tool_names_are_geminis() {
    assert_eq!(EDITING_TOOLS, ["replace", "write_file"]);
    assert_eq!(SHELL_TOOLS, ["run_shell_command"]);
}

#[test]
fn partiturs_tools_are_allowed() {
    for role in [ToolRole::Plain, ToolRole::Orchestrator, ToolRole::Child] {
        let rules = policy(role);
        let rule = rules
            .iter()
            .find(|rule| rule.get("mcpName").and_then(toml::Value::as_str) == Some("partitur"))
            .unwrap();
        assert_eq!(rule["toolName"].as_str(), Some("mcp_partitur_*"));
        assert_eq!(rule["decision"].as_str(), Some("allow"));
        assert_eq!(rule["priority"].as_integer(), Some(999));
    }
}

#[test]
fn the_base_settings_are_the_ones_partiturs_own_variable_names() {
    let mine = std::ffi::OsString::from("/srv/gemini/settings.json");
    assert_eq!(
        base_settings_path(Some(mine)),
        PathBuf::from("/srv/gemini/settings.json")
    );
    // A file of one's own is one, whatever its name, outside a role's folder.
    let named = std::ffi::OsString::from("/srv/mine/gemini-settings.json");
    assert_eq!(
        base_settings_path(Some(named)),
        PathBuf::from("/srv/mine/gemini-settings.json")
    );
    let other = std::ffi::OsString::from("/srv/plain/settings.json");
    assert_eq!(
        base_settings_path(Some(other)),
        PathBuf::from("/srv/plain/settings.json")
    );
}

#[test]
fn without_a_variable_of_ones_own_the_base_settings_are_the_platforms() {
    assert_eq!(base_settings_path(None), platform_settings_path());
    assert_eq!(
        base_settings_path(Some(std::ffi::OsString::new())),
        platform_settings_path()
    );
    // A settings file Partitur wrote for a connection, which a Partitur started inside a
    // session of another one inherits, is no base of one's own; nor is one an earlier version
    // wrote for a role.
    let written = Path::new("/data/agent-instructions")
        .join("sessions")
        .join("4711")
        .join("s.3")
        .join(SETTINGS_FILE);
    let old = ["plain", "orchestrator", "child"].map(|role| {
        Path::new("/data/agent-instructions")
            .join(role)
            .join(SETTINGS_FILE)
    });
    for path in std::iter::once(written).chain(old) {
        assert_eq!(
            base_settings_path(Some(path.clone().into_os_string())),
            platform_settings_path(),
            "{}",
            path.display()
        );
    }
    // A file of one's own in a folder merely named `sessions`, or in a folder of one, is one.
    for near in [
        Path::new("/srv/sessions").join(SETTINGS_FILE),
        Path::new("/srv/sessions/mine").join(SETTINGS_FILE),
    ] {
        assert_eq!(
            base_settings_path(Some(near.clone().into_os_string())),
            near
        );
    }
}

#[test]
fn the_platform_policies_folder_is_this_systems() {
    assert_eq!(
        platform_policies_dir(),
        platform_policies_dir_for(std::env::consts::OS)
    );
}

#[test]
fn the_platform_policies_folder_follows_the_os() {
    assert_eq!(
        platform_policies_dir_for("linux"),
        PathBuf::from("/etc/gemini-cli/policies")
    );
    assert_eq!(
        platform_policies_dir_for("macos"),
        PathBuf::from("/Library/Application Support/GeminiCli/policies")
    );
    assert_eq!(
        platform_policies_dir_for("windows"),
        PathBuf::from(r"C:\ProgramData\gemini-cli\policies")
    );
    assert_eq!(
        platform_policies_dir_for("freebsd"),
        platform_policies_dir_for("linux")
    );
}

#[test]
fn the_platform_settings_path_is_this_systems() {
    assert_eq!(
        platform_settings_path(),
        platform_settings_path_for(std::env::consts::OS)
    );
}

#[test]
fn the_platform_settings_path_follows_the_os() {
    assert_eq!(
        platform_settings_path_for("linux"),
        PathBuf::from("/etc/gemini-cli/settings.json")
    );
    assert_eq!(
        platform_settings_path_for("macos"),
        PathBuf::from("/Library/Application Support/GeminiCli/settings.json")
    );
    assert_eq!(
        platform_settings_path_for("windows"),
        PathBuf::from(r"C:\ProgramData\gemini-cli\settings.json")
    );
    assert_eq!(
        platform_settings_path_for("freebsd"),
        platform_settings_path_for("linux")
    );
}

#[test]
fn the_platform_include_directories_are_kept() {
    let base = json!({"context": {"includeDirectories": ["/x"]}});
    let value = settings(Some(&base));
    assert_eq!(
        value["context"]["includeDirectories"],
        json!(["/x", "/instructions/plain"])
    );
}

#[test]
fn gemini_is_chosen_by_its_name() {
    assert_eq!(
        crate::agent::for_agent(Some("gemini-cli")).label(),
        "gemini"
    );
    assert_eq!(Gemini.agent_name(), Some(GEMINI_NAME));
    // The name is matched exactly.
    assert_eq!(crate::agent::for_agent(Some("Gemini")).label(), "generic");
}

/// What Gemini's profile starts a process for `config` in `role` with, its files written to
/// `instructions`.
fn process_env_of(
    config: &AcpConfig,
    role: ToolRole,
    instructions: Option<&Path>,
) -> Vec<(String, String)> {
    let configured = |_: &str| Some("/inherited/settings.json".to_owned());
    Gemini.process_env(&ProcessStart {
        config,
        role,
        tools: &partitur_core::ToolEndpoint::default(),
        instructions,
        inherited: &configured,
    })
}

#[test]
fn the_process_gets_the_settings_file_of_the_sessions_folder() {
    let config = AcpConfig {
        instructions_dir: Some(PathBuf::from("/data/agent-instructions")),
        env: vec![(SETTINGS_VAR.to_owned(), "/mine/settings.json".to_owned())],
        ..AcpConfig::default()
    };
    let folder = Path::new("/data/agent-instructions")
        .join("sessions")
        .join("s.1");
    let file = folder.join("gemini-settings.json");
    // A configured or inherited value is replaced.
    assert_eq!(
        process_env_of(&config, ToolRole::Child, Some(&folder)),
        [(
            "GEMINI_CLI_SYSTEM_SETTINGS_PATH".to_owned(),
            file.display().to_string()
        )]
    );
    assert_eq!(SETTINGS_VAR, "GEMINI_CLI_SYSTEM_SETTINGS_PATH");
}

#[test]
fn no_written_folder_means_no_settings() {
    let config = AcpConfig {
        instructions_dir: Some(PathBuf::from("/data/agent-instructions")),
        ..AcpConfig::default()
    };
    assert!(process_env_of(&config, ToolRole::Plain, None).is_empty());
}

#[test]
fn partiturs_tools_are_named_from_their_titles() {
    for (title, name) in [
        (r#"show_svg({"svg":"<svg/>"})"#, "mcp__partitur__show_svg"),
        ("ask_user (partitur MCP Server)", "mcp__partitur__ask_user"),
        ("propose_children()", "mcp__partitur__propose_children"),
    ] {
        assert_eq!(gemini_tool_name(title), Some(name.to_owned()), "{title}");
    }
}

#[test]
fn a_foreign_servers_tool_keeps_its_title_when_the_server_is_named() {
    assert_eq!(gemini_tool_name("show_svg (other MCP Server)"), None);
    assert_eq!(gemini_tool_name("show_svg (partiturs MCP Server)"), None);
    assert_eq!(gemini_tool_name("show_svg(partitur MCP Server)"), None);
}

#[test]
fn an_unknown_tool_keeps_its_title() {
    for title in [
        "read_file(a.txt)",
        "nonesuch (partitur MCP Server)",
        "show_svg",
        "show_svg(",
        "show_svg)",
        "(show_svg)",
        "",
    ] {
        assert_eq!(gemini_tool_name(title), None, "{title}");
    }
}

fn message(text: &str) -> two::SessionUpdate {
    two::SessionUpdate::AgentMessageChunk(two::ContentChunk::new(text.into(), "m"))
}

fn thought(text: &str) -> two::ContentChunk {
    two::ContentChunk::new(text.into(), "m")
}

#[test]
fn mode_updates_are_not_shown() {
    assert!(Gemini.drops_update(&message("[MODE_UPDATE] default")));
    assert!(!Gemini.drops_update(&message("[MODE_UPDATE]default")));
    assert!(!Gemini.drops_update(&message("The mode is [MODE_UPDATE] default")));
    let thinking = two::SessionUpdate::AgentThoughtChunk(thought("[MODE_UPDATE] default"));
    assert!(!Gemini.drops_update(&thinking));
    let image = two::ContentBlock::Image(two::ImageContent::new("", "image/png"));
    let image = two::SessionUpdate::AgentMessageChunk(two::ContentChunk::new(image, "m"));
    assert!(!Gemini.drops_update(&image));
    // No other profile drops it.
    assert!(!crate::agent::generic::Generic.drops_update(&message("[MODE_UPDATE] default")));
}

/// The warning a retry shows, with `description`.
fn retrying(description: &str) -> two::SessionUpdate {
    two::SessionUpdate::Notice(
        two::Notice::new(
            two::NoticeSeverity::Warning,
            "The model is unreachable, retrying",
        )
        .description(description.to_owned()),
    )
}

#[test]
fn retries_show_as_a_warning() {
    let text = "[Retry 1/3] fetch failed. Retrying in 5s...";
    assert_eq!(
        Gemini.adapt_update(two::SessionUpdate::AgentThoughtChunk(thought(text))),
        retrying(text)
    );
    let meta = two::Meta::from_iter([("retry".to_owned(), json!(true))]);
    let marked = thought("Quota exceeded").meta(meta);
    assert_eq!(
        Gemini.adapt_update(two::SessionUpdate::AgentThoughtChunk(marked)),
        retrying("Quota exceeded")
    );
    // Any other thought, and a retry marked `false`, stay thoughts.
    let not = two::Meta::from_iter([("retry".to_owned(), json!(false))]);
    for chunk in [
        thought("Thinking about [Retry 1/3]"),
        thought("plain").meta(not),
    ] {
        let update = two::SessionUpdate::AgentThoughtChunk(chunk);
        assert_eq!(Gemini.adapt_update(update.clone()), update);
    }
    let image = two::ContentBlock::Image(two::ImageContent::new("", "image/png"));
    let update = two::SessionUpdate::AgentThoughtChunk(two::ContentChunk::new(image, "m"));
    assert_eq!(Gemini.adapt_update(update.clone()), update);
    // A message is never a retry.
    assert_eq!(Gemini.adapt_update(message(text)), message(text));
}

#[test]
fn a_call_of_partiturs_tool_is_titled_by_its_name() {
    let call = |kind: Option<two::ToolKind>| {
        let call = two::ToolCallUpdate::new("t1").title(r#"show_svg({"svg":"<svg/>"})"#.to_owned());
        match kind {
            Some(kind) => call.kind(kind),
            None => call,
        }
    };
    for kind in [None, Some(two::ToolKind::Other)] {
        let two::SessionUpdate::ToolCallUpdate(renamed) =
            Gemini.adapt_update(two::SessionUpdate::ToolCallUpdate(call(kind)))
        else {
            panic!("no tool call");
        };
        assert_eq!(
            renamed.title.value().map(String::as_str),
            Some("mcp__partitur__show_svg")
        );
        assert_eq!(
            renamed.name.value().map(String::as_str),
            Some("mcp__partitur__show_svg")
        );
    }
    // A built-in tool's call, and one without a title, keep theirs.
    let read = two::SessionUpdate::ToolCallUpdate(call(Some(two::ToolKind::Read)));
    assert_eq!(Gemini.adapt_update(read.clone()), read);
    let untitled = two::SessionUpdate::ToolCallUpdate(two::ToolCallUpdate::new("t1"));
    assert_eq!(Gemini.adapt_update(untitled.clone()), untitled);
    let foreign = two::SessionUpdate::ToolCallUpdate(
        two::ToolCallUpdate::new("t1").title("read_file(a.txt)".to_owned()),
    );
    assert_eq!(Gemini.adapt_update(foreign.clone()), foreign);
}

#[test]
fn gemini_keeps_the_default_hooks() {
    assert_eq!(Gemini.asking(), crate::agent::Asking::ByConfigOptions);
    assert!(Gemini.registers_tools_in_session());
    assert!(Gemini.subagent_marker().is_none());
    assert_eq!(Gemini.orchestrator_restart_args(&[]), None);
    // The name taken from a title is for display only: the call is recorded with none.
    assert_eq!(
        Gemini.titled_tool_name(r#"show_svg({"svg":"<svg/>"})"#),
        None
    );
}

fn args(given: &[&str]) -> Vec<String> {
    given.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn an_uninstructed_orchestrator_starts_in_plan_mode() {
    let restart = |given: &[&str]| Gemini.uninstructed_orchestrator_args(&args(given));
    assert_eq!(
        restart(&["--acp"]),
        Some(args(&["--acp", "--approval-mode", "plan"]))
    );
    // Every other selection goes, in either form, and so does one that ends the arguments.
    assert_eq!(
        restart(&[
            "--approval-mode",
            "yolo",
            "--acp",
            "--approval-mode=default",
            "-m",
            "x",
            "--approval-mode"
        ]),
        Some(args(&["--acp", "-m", "x", "--approval-mode", "plan"]))
    );
    // A later selection overrides an earlier `plan`.
    assert_eq!(
        restart(&["--approval-mode", "plan", "--approval-mode=autoEdit"]),
        Some(args(&["--approval-mode", "plan"]))
    );
    // `plan` after another flag selects nothing.
    assert_eq!(
        restart(&["--acp", "--model", "plan"]),
        Some(args(&[
            "--acp",
            "--model",
            "plan",
            "--approval-mode",
            "plan"
        ]))
    );
}

#[test]
fn an_orchestrator_already_in_plan_mode_is_not_restarted() {
    for given in [
        &["--acp", "--approval-mode", "plan"][..],
        &["--approval-mode=plan", "--acp"],
        &["--approval-mode", "yolo", "--approval-mode=plan"],
        &["--approval-mode=yolo", "--approval-mode", "plan", "--acp"],
    ] {
        assert_eq!(
            Gemini.uninstructed_orchestrator_args(&args(given)),
            None,
            "{given:?}"
        );
    }
}

#[test]
fn the_platform_memory_file_names_are_kept_once() {
    let base = json!({"context": {"fileName": ["TEAM.md", "GEMINI.md", "TEAM.md", 1]}});
    let value = settings(Some(&base));
    assert_eq!(
        value["context"]["fileName"],
        json!([
            "GEMINI.md",
            "AGENTS.md",
            "partitur.instructions.md",
            "TEAM.md"
        ])
    );
}
