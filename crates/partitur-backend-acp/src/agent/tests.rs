#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use partitur_core::{ToolEndpoint, ToolRole, workflow};

use super::copilot::{Copilot, EXCLUDED_FOR_ORCHESTRATOR, INSTRUCTIONS_DIRS_VAR};
use super::generic::Generic;
use super::opencode::{CONFIG_CONTENT_VAR, config_content};
use super::*;
use crate::runtime::{AcpConfig, ThinkingDisplay};

#[test]
fn every_named_profile_is_chosen_by_its_name() {
    let named: Vec<_> = PROFILES
        .iter()
        .filter_map(|profile| Some((profile.agent_name()?, profile.label())))
        .collect();
    assert_eq!(
        named,
        [
            ("@agentclientprotocol/claude-agent-acp", "claude"),
            ("Copilot", "copilot"),
            ("OpenCode", "opencode"),
            ("gemini-cli", "gemini")
        ]
    );
    for (name, label) in named {
        assert_eq!(for_agent(Some(name)).label(), label);
    }
}

#[test]
fn another_name_is_generic() {
    assert_eq!(for_agent(Some("Other")).label(), "generic");
    // A name is matched exactly, case included.
    assert_eq!(for_agent(Some("copilot")).label(), "generic");
    assert_eq!(for_agent(Some("claude-agent-acp")).label(), "generic");
}

#[test]
fn an_agent_without_info_is_generic() {
    assert_eq!(for_agent(None).label(), "generic");
}

#[test]
fn generic_has_no_ways() {
    let p = for_agent(None);
    assert_eq!(p.agent_name(), None);
    assert!(!p.holds_prompts());
    assert_eq!(p.asking(), Asking::ByConfigOptions);
    assert_eq!(p.titled_tool_name("partitur-ask_user"), None);
    assert!(p.subagent_marker().is_none());
    assert!(p.initialize_meta().is_none());
    let config = instructed();
    let start = ProcessStart {
        config: &config,
        role: ToolRole::Orchestrator,
        tools: &tools(),
        instructions: Some(Path::new("/data/agent-instructions/sessions/s.1")),
        inherited: &|_| None,
    };
    assert!(p.registers_tools_in_session());
    assert!(p.process_env(&start).is_empty());
    let all = vec![format!(
        "--excluded-tools={}",
        EXCLUDED_FOR_ORCHESTRATOR.join(",")
    )];
    assert_eq!(p.orchestrator_restart_args(&all), None);
    assert_eq!(p.orchestrator_restart_args(&[]), None);
    assert_eq!(p.uninstructed_orchestrator_args(&[]), None);
    let idle = serde_json::json!({"sessionId": "s", "type": "session.idle"});
    assert_eq!(
        p.vendor_notification("github.com/copilot/sessionEvent", &idle),
        None
    );
}

#[test]
fn only_an_orchestrator_restarts_without_its_profiles_tools() {
    let all = vec![format!(
        "--excluded-tools={}",
        EXCLUDED_FOR_ORCHESTRATOR.join(",")
    )];
    for uninstructed in [false, true] {
        assert_eq!(
            restart_args(&Copilot, ToolRole::Orchestrator, uninstructed, &[]),
            Some(all.clone())
        );
        assert_eq!(
            restart_args(&Copilot, ToolRole::Plain, uninstructed, &[]),
            None
        );
        assert_eq!(
            restart_args(&Copilot, ToolRole::Child, uninstructed, &[]),
            None
        );
        assert_eq!(
            restart_args(&Generic, ToolRole::Orchestrator, uninstructed, &[]),
            None
        );
        assert_eq!(
            restart_args(&Copilot, ToolRole::Orchestrator, uninstructed, &all),
            None
        );
    }
}

#[test]
fn only_the_flag_itself_selects() {
    let args: Vec<String> = [
        "--modes",
        "plan",
        "--modes=x",
        "--mode=y",
        "--mode",
        "z",
        "a",
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect();
    assert_eq!(last_selection(&args, "--mode"), Some("z"));
    assert_eq!(last_selection(args.get(..4).unwrap(), "--mode"), Some("y"));
    assert_eq!(last_selection(args.get(..3).unwrap(), "--mode"), None);
    assert_eq!(
        without_flag(&args, "--mode"),
        ["--modes", "plan", "--modes=x", "a"]
    );
}

#[test]
fn only_an_uninstructed_orchestrator_takes_its_profiles_uninstructed_args() {
    let plan = vec!["--approval-mode".to_owned(), "plan".to_owned()];
    assert_eq!(
        restart_args(&Gemini, ToolRole::Orchestrator, true, &[]),
        Some(plan.clone())
    );
    assert_eq!(
        restart_args(&Gemini, ToolRole::Orchestrator, false, &[]),
        None
    );
    assert_eq!(restart_args(&Gemini, ToolRole::Plain, true, &[]), None);
    assert_eq!(restart_args(&Gemini, ToolRole::Child, true, &[]), None);
    // Without an answer of that hook, the orchestrator's usual restart applies.
    assert_eq!(
        restart_args(&Gemini, ToolRole::Orchestrator, true, &plan),
        None
    );
    assert_eq!(
        restart_args(&Antigravity, ToolRole::Orchestrator, true, &[]),
        Some(vec!["--mode".to_owned(), "plan".to_owned()])
    );
}

#[test]
fn only_a_profile_with_a_subagent_marker_drops_an_update() {
    let update = serde_json::json!({"_meta": {"github.com/copilot": {"agentId": "sub-1"}}});
    assert!(dropped(&Copilot, &update));
    assert!(!dropped(&Generic, &update));
}

/// What a process for `config` is started with, its session's instructions in
/// [`session_dir`], with `inherited` as Partitur's own value of every variable.
fn started_with(config: &AcpConfig, inherited: Option<&str>) -> Vec<(String, String)> {
    started_in(config, Some(&session_dir()), inherited)
}

/// What a process for `config` is started with, its session's instructions in
/// `instructions`, with `inherited` as Partitur's own value of every variable.
fn started_in(
    config: &AcpConfig,
    instructions: Option<&Path>,
    inherited: Option<&str>,
) -> Vec<(String, String)> {
    let inherited = |_: &str| inherited.map(str::to_owned);
    process_env(&ProcessStart {
        config,
        role: ToolRole::Plain,
        tools: &tools(),
        instructions,
        inherited: &inherited,
    })
}

/// The last value `env` gives `name`, as the process would see it.
fn value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
    env.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// The folder a session's instructions were written to, joined as the platform joins it.
fn session_dir() -> PathBuf {
    Path::new("/data/agent-instructions")
        .join("sessions")
        .join("s.1")
}

fn instructed() -> AcpConfig {
    AcpConfig {
        env: vec![("AGENT_LOG".into(), "1".into())],
        thinking_display: ThinkingDisplay::Summarized,
        instructions_dir: Some(PathBuf::from("/data/agent-instructions")),
        // Not known before it answers `initialize`, so every profile contributes.
        agent: None,
        ..AcpConfig::default()
    }
}

#[test]
fn an_unknown_agents_process_gets_every_profiles_variables() {
    let env = started_with(&instructed(), None);
    assert_eq!(
        env,
        [
            ("AGENT_LOG".to_owned(), "1".to_owned()),
            (
                "CLAUDE_CODE_THINKING_DISPLAY".to_owned(),
                "summarized".to_owned()
            ),
            (
                INSTRUCTIONS_DIRS_VAR.to_owned(),
                session_dir().display().to_string()
            ),
            (
                CONFIG_CONTENT_VAR.to_owned(),
                config_content(
                    None,
                    ToolRole::Plain,
                    Some(&session_dir().join("partitur.instructions.md")),
                    Some(&tools())
                )
            ),
            (
                "GEMINI_CLI_SYSTEM_SETTINGS_PATH".to_owned(),
                session_dir()
                    .join("gemini-settings.json")
                    .display()
                    .to_string()
            ),
        ]
    );
}

#[test]
fn a_profiles_variable_wins_over_a_configured_one() {
    let mut config = instructed();
    config.thinking_display = ThinkingDisplay::Omitted;
    config
        .env
        .push(("CLAUDE_CODE_THINKING_DISPLAY".into(), "summarized".into()));
    let env = started_with(&config, None);
    assert_eq!(value(&env, "CLAUDE_CODE_THINKING_DISPLAY"), Some("omitted"));
}

#[test]
fn a_configured_instructions_folder_is_kept_first() {
    let mut config = instructed();
    config
        .env
        .push((INSTRUCTIONS_DIRS_VAR.into(), "/old".into()));
    config
        .env
        .push((INSTRUCTIONS_DIRS_VAR.into(), "/mine".into()));
    let env = started_with(&config, Some("/inherited"));
    assert_eq!(
        value(&env, INSTRUCTIONS_DIRS_VAR),
        Some(format!("/mine,{}", session_dir().display()).as_str())
    );
}

#[test]
fn an_inherited_instructions_folder_is_kept_first() {
    let env = started_with(&instructed(), Some("/inherited"));
    assert_eq!(
        value(&env, INSTRUCTIONS_DIRS_VAR),
        Some(format!("/inherited,{}", session_dir().display()).as_str())
    );
}

#[test]
fn without_a_folder_no_instructions_variable_is_set() {
    // The config's folder alone names nothing: only the session's written folder does.
    let env = started_in(&instructed(), None, Some("/inherited"));
    assert_eq!(value(&env, INSTRUCTIONS_DIRS_VAR), None);
    let content: serde_json::Value =
        serde_json::from_str(value(&env, CONFIG_CONTENT_VAR).unwrap()).unwrap();
    assert!(content.get("instructions").is_none(), "{content}");
}

#[test]
fn an_unknown_agents_initialize_carries_copilots_opt_in() {
    assert_eq!(initialize_meta(None), Some(crate::agent::copilot::opt_in()));
}

#[test]
fn without_any_profiles_meta_initialize_carries_none() {
    assert_eq!(union_of_meta(&[&Generic, &Claude]), None);
}

#[test]
fn a_tool_of_partiturs_server_gets_its_mcp_name() {
    assert_eq!(
        partitur_tool_name("partitur-ask_user"),
        Some("mcp__partitur__ask_user".to_owned())
    );
    assert_eq!(
        partitur_tool_name("partitur-v7_x9"),
        Some("mcp__partitur__v7_x9".to_owned())
    );
    for other in [
        "partitur_ask_user",
        "partitur-",
        "other-ask_user",
        "partitur-Ask",
        "partitur-a-b",
    ] {
        assert_eq!(partitur_tool_name(other), None, "{other}");
    }
}

#[test]
fn a_variable_is_configured_by_the_last_entry_else_inherited() {
    let config = AcpConfig {
        env: vec![("V".into(), "a".into()), ("V".into(), "b".into())],
        ..AcpConfig::default()
    };
    let inherited = |name: &str| (name == "V" || name == "W").then(|| "i".to_owned());
    let start = ProcessStart {
        config: &config,
        role: ToolRole::Plain,
        tools: &tools(),
        instructions: None,
        inherited: &inherited,
    };
    assert_eq!(start.configured("V").as_deref(), Some("b"));
    assert_eq!(start.configured("W").as_deref(), Some("i"));
    assert_eq!(start.configured("X"), None);
}

/// A profile that matches any name containing an `x`, in any case.
struct Loose;

impl AgentProfile for Loose {
    fn label(&self) -> &'static str {
        "loose"
    }

    fn matches_name(&self, name: &str) -> bool {
        name.to_ascii_lowercase().contains('x')
    }
}

#[test]
fn a_profile_may_match_names_loosely() {
    let profiles: [&dyn AgentProfile; 2] = [&Loose, &Copilot];
    assert_eq!(choose(&profiles, Some("Foo-X-bar")).label(), "loose");
    // The first match wins, and a name no profile matches is generic.
    assert_eq!(choose(&profiles, Some("Copilot")).label(), "copilot");
    assert_eq!(choose(&profiles, Some("Other")).label(), "generic");
    assert_eq!(choose(&profiles, None).label(), "generic");
}

#[test]
fn a_profile_has_no_args_notice_by_default() {
    for profile in PROFILES
        .iter()
        .filter(|profile| profile.label() != "antigravity")
    {
        assert_eq!(profile.args_notice(&[]), None, "{}", profile.label());
    }
}

#[test]
fn antigravity_is_chosen_by_a_name_containing_it_and_notes_its_arguments() {
    for name in ["Antigravity ACP Server", "antigravity", "My ANTIGRAVITY"] {
        assert_eq!(for_agent(Some(name)).label(), "antigravity", "{name}");
    }
    assert!(for_agent(Some("antigravity")).args_notice(&[]).is_some());
}

#[test]
fn a_profile_reads_the_instructions_file_exactly_when_its_environment_names_the_folder() {
    // One unusual word, so the check depends neither on separators nor on JSON escaping.
    let folder = "partitur-folder-of-the-session";
    let (config, tools) = (instructed(), tools());
    let start = ProcessStart {
        config: &config,
        role: ToolRole::Plain,
        tools: &tools,
        instructions: Some(Path::new(folder)),
        inherited: &|_| None,
    };
    for profile in PROFILES {
        let names = profile
            .process_env(&start)
            .iter()
            .any(|(_, value)| value.contains(folder));
        assert_eq!(
            profile.reads_instructions_file(),
            names,
            "{}",
            profile.label()
        );
    }
}

#[test]
fn only_claude_shows_its_model_a_servers_instructions() {
    let showing: Vec<_> = PROFILES
        .iter()
        .filter(|profile| profile.shows_server_instructions())
        .map(|profile| profile.label())
        .collect();
    assert_eq!(showing, ["claude"]);
}

#[test]
fn the_tool_names_of_a_role_are_its_catalog_and_workflow_tools() {
    let plain = partiturs_tool_names(Some(ToolRole::Plain));
    let orchestrator = partiturs_tool_names(Some(ToolRole::Orchestrator));
    let every = partiturs_tool_names(None);
    assert!(plain.contains(&"propose_session"));
    assert!(!plain.contains(&"propose_children"));
    assert!(orchestrator.contains(&"propose_children"));
    assert!(!orchestrator.contains(&"propose_session"));
    for name in plain.iter().chain(&orchestrator) {
        assert!(every.contains(name), "{name}");
    }
    let run_level = workflow::tools(true).len() > workflow::tools(false).len();
    assert!(run_level);
    for tool in workflow::tools(true) {
        assert!(every.contains(&tool.name), "{}", tool.name);
        assert!(orchestrator.contains(&tool.name), "{}", tool.name);
    }
    for tool in workflow::tools(false) {
        assert!(plain.contains(&tool.name), "{}", tool.name);
    }
}

#[test]
fn claude_and_opencode_are_given_their_token_in_a_header() {
    for profile in PROFILES {
        let expected = if matches!(profile.label(), "claude" | "opencode") {
            TokenPlace::Header
        } else {
            TokenPlace::Url
        };
        assert_eq!(profile.token_place(), expected, "{}", profile.label());
    }
}

/// The endpoint the process starts of these tests are for.
fn tools() -> ToolEndpoint {
    ToolEndpoint {
        url: "http://tools".to_owned(),
        token: "abc".to_owned(),
    }
}

/// `instructed` with the backend known to run `agent`.
fn hinted(agent: AgentKind) -> AcpConfig {
    AcpConfig {
        agent: Some(agent),
        ..instructed()
    }
}

#[test]
fn a_known_agents_process_gets_only_its_own_profiles_variables() {
    assert_eq!(
        started_with(&hinted(AgentKind::Claude), None),
        [
            ("AGENT_LOG".to_owned(), "1".to_owned()),
            (
                "CLAUDE_CODE_THINKING_DISPLAY".to_owned(),
                "summarized".to_owned()
            ),
        ]
    );
    let opencode = started_with(&hinted(AgentKind::OpenCode), None);
    assert!(value(&opencode, CONFIG_CONTENT_VAR).is_some());
    assert_eq!(value(&opencode, "CLAUDE_CODE_THINKING_DISPLAY"), None);
    assert_eq!(value(&opencode, INSTRUCTIONS_DIRS_VAR), None);
}

#[test]
fn only_opencodes_process_is_given_the_sessions_token() {
    let token = tools().token;
    for agent in [
        AgentKind::Claude,
        AgentKind::Copilot,
        AgentKind::Gemini,
        AgentKind::Antigravity,
    ] {
        let env = started_with(&hinted(agent), None);
        assert!(
            env.iter().all(|(_, value)| !value.contains(&token)),
            "{agent:?}: {env:?}"
        );
    }
    let opencode = started_with(&hinted(AgentKind::OpenCode), None);
    assert!(
        value(&opencode, CONFIG_CONTENT_VAR)
            .unwrap()
            .contains(&token)
    );
}

#[test]
fn a_known_agents_initialize_carries_only_its_own_meta() {
    assert_eq!(
        initialize_meta(Some(AgentKind::Copilot)),
        Some(crate::agent::copilot::opt_in())
    );
    assert_eq!(initialize_meta(Some(AgentKind::Claude)), None);
    assert_eq!(initialize_meta(Some(AgentKind::OpenCode)), None);
}

#[test]
fn a_known_orchestrators_agent_starts_with_its_restart_arguments() {
    let args = ["--acp".to_owned()];
    let copilot = hinted(AgentKind::Copilot);
    assert_eq!(
        start_args(&copilot, ToolRole::Orchestrator, false, &args),
        restart_args(&Copilot, ToolRole::Orchestrator, false, &args)
    );
    assert!(start_args(&copilot, ToolRole::Orchestrator, false, &args).is_some());
    assert_eq!(start_args(&copilot, ToolRole::Plain, false, &args), None);
    // An agent that is not known is started as configured and restarted once it named itself.
    assert_eq!(
        start_args(&instructed(), ToolRole::Orchestrator, false, &args),
        None
    );
}

#[test]
fn an_agent_is_known_by_the_name_of_its_command() {
    let of = |command: &str| AgentKind::of_command(Path::new(command));
    assert_eq!(of("claude-agent-acp"), Some(AgentKind::Claude));
    assert_eq!(of("copilot"), Some(AgentKind::Copilot));
    assert_eq!(of("/opt/bin/opencode"), Some(AgentKind::OpenCode));
    assert_eq!(of("gemini"), Some(AgentKind::Gemini));
    assert_eq!(of("agy"), Some(AgentKind::Antigravity));
    assert_eq!(of("Copilot.EXE"), Some(AgentKind::Copilot));
    assert_eq!(of("gemini.cmd"), Some(AgentKind::Gemini));
    assert_eq!(of("my-wrapper"), None);
    assert_eq!(of("copilot-wrapper"), None);
    assert_eq!(of("npx"), None);
    assert_eq!(of(""), None);
}
