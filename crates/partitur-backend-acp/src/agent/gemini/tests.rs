#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;

fn folder() -> PathBuf {
    PathBuf::from("/instructions/plain")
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
    assert_eq!(
        value["adminPolicyPaths"],
        json!(["/instructions/plain/gemini-policy.toml"])
    );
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
    assert_eq!(
        value["adminPolicyPaths"],
        json!(["/a.toml", "/instructions/plain/gemini-policy.toml"])
    );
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
