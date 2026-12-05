#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::agent::choose;
use crate::agent::gemini::Gemini;
use crate::agent::generic::Generic;

fn args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn antigravity_is_chosen_by_any_name_naming_it() {
    let profiles: [&dyn AgentProfile; 3] = [&Gemini, &Antigravity, &Generic];
    for name in [
        "Antigravity ACP Server",
        "antigravity",
        "Google Antigravity",
    ] {
        assert_eq!(
            choose(&profiles, Some(name)).label(),
            "antigravity",
            "{name}"
        );
    }
    assert_eq!(choose(&profiles, Some("gemini-cli")).label(), "gemini");
    assert_eq!(choose(&profiles, Some("other")).label(), "generic");
    assert_eq!(Antigravity.agent_name(), None);
}

#[test]
fn a_new_session_is_prefaced_with_the_role_instructions() {
    for role in [ToolRole::Plain, ToolRole::Orchestrator, ToolRole::Child] {
        assert_eq!(
            Antigravity.prompt_preamble(role),
            Some(tool_instructions(role))
        );
    }
}

#[test]
fn an_orchestrator_restarts_in_plan_mode() {
    assert_eq!(
        Antigravity.orchestrator_restart_args(&args(&["acp"])),
        Some(args(&["acp", "--mode", "plan"]))
    );
}

#[test]
fn plan_args_need_no_restart() {
    for given in [&["acp", "--mode", "plan"][..], &["acp", "--mode=plan"]] {
        assert_eq!(Antigravity.orchestrator_restart_args(&args(given)), None);
    }
    // `plan` after another flag is not a mode.
    assert!(
        Antigravity
            .orchestrator_restart_args(&args(&["acp", "--x", "plan"]))
            .is_some()
    );
    // A `--mode` that ends the arguments selects nothing.
    assert!(
        Antigravity
            .orchestrator_restart_args(&args(&["acp", "--mode"]))
            .is_some()
    );
}

#[test]
fn another_mode_is_replaced() {
    assert_eq!(
        Antigravity.orchestrator_restart_args(&args(&[
            "acp",
            "--mode",
            "auto",
            "--process-per-session"
        ])),
        Some(args(&["acp", "--process-per-session", "--mode", "plan"]))
    );
    assert_eq!(
        Antigravity.orchestrator_restart_args(&args(&["--mode=auto", "acp", "--mode=x", "--mode"])),
        Some(args(&["acp", "--mode", "plan"]))
    );
}

#[test]
fn only_the_last_mode_counts() {
    // Plan, then another mode: the other wins in the agent, so the restart is needed.
    for given in [
        &["acp", "--mode=plan", "--mode", "auto"][..],
        &["acp", "--mode", "plan", "--mode=yolo"],
        &["acp", "--mode", "plan", "--mode"],
    ] {
        assert_eq!(
            Antigravity.orchestrator_restart_args(&args(given)),
            Some(args(&["acp", "--mode", "plan"])),
            "{given:?}"
        );
    }
    // Another mode, then plan: plan wins, so nothing is restarted.
    for given in [
        &["acp", "--mode", "auto", "--mode=plan"][..],
        &["acp", "--mode=yolo", "--mode", "plan"],
    ] {
        assert_eq!(
            Antigravity.orchestrator_restart_args(&args(given)),
            None,
            "{given:?}"
        );
    }
}

#[test]
fn missing_process_per_session_is_noted() {
    let notice = Antigravity.args_notice(&args(&["acp"])).unwrap();
    assert!(notice.contains("--process-per-session"));
    assert!(Antigravity.args_notice(&[]).is_some());
}

#[test]
fn present_is_not() {
    assert_eq!(
        Antigravity.args_notice(&args(&["acp", "--process-per-session"])),
        None
    );
}

#[test]
fn partiturs_tools_are_named_from_their_titles() {
    for title in ["mcp_partitur_show_svg", "partitur/show_svg"] {
        assert_eq!(
            Antigravity.titled_tool_name(title).as_deref(),
            Some("mcp__partitur__show_svg"),
            "{title}"
        );
    }
}

#[test]
fn others_keep_theirs() {
    for title in [
        "show_svg",
        "mcp_other_show_svg",
        "other/show_svg",
        "mcp_partitur_nothing",
        "partitur/nothing",
        "mcp_partitur_",
        "mcp_partitur",
        "read_file",
    ] {
        assert_eq!(Antigravity.titled_tool_name(title), None, "{title}");
    }
}

#[test]
fn antigravity_keeps_the_default_hooks() {
    assert_eq!(Antigravity.asking(), crate::agent::Asking::ByConfigOptions);
    assert!(Antigravity.registers_tools_in_session());
    assert!(Antigravity.subagent_marker().is_none());
}
