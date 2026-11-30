#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::tool_call::ToolRole::{Child, Orchestrator, Plain};

fn names(tools: impl Iterator<Item = ToolName>) -> Vec<&'static str> {
    tools.map(ToolName::as_str).collect()
}

/// Numbers every variant in listing order; a new variant gets the next number and its place in
/// [`ToolName::ALL`].
fn ordinal(name: ToolName) -> usize {
    match name {
        ToolName::ProposeChildren => 0,
        ToolName::SendToChild => 1,
        ToolName::ListChildren => 2,
        ToolName::CancelChild => 3,
        ToolName::GetChildResult => 4,
        ToolName::ProposeSession => 5,
        ToolName::ListSessions => 6,
        ToolName::ReadSession => 7,
        ToolName::RenameSession => 8,
        ToolName::ProposeTitle => 9,
        ToolName::RequestReview => 10,
        ToolName::ReportWorkspace => 11,
        ToolName::ShowSvg => 12,
        ToolName::ShowHtml => 13,
        ToolName::AskUser => 14,
    }
}

#[test]
fn all_lists_every_variant_once_in_order() {
    for (index, name) in ToolName::ALL.into_iter().enumerate() {
        assert_eq!(ordinal(name), index, "{}", name.as_str());
    }
    assert_eq!(ordinal(ToolName::AskUser) + 1, ToolName::ALL.len());
}

#[test]
fn names_round_trip() {
    for name in ToolName::ALL {
        assert_eq!(ToolName::from_name(name.as_str()), Some(name));
    }
    assert_eq!(ToolName::from_name("rename_child"), None);
    assert_eq!(ToolName::from_name(""), None);
}

#[test]
fn wire_names_are_unchanged() {
    assert_eq!(
        ToolName::ALL.map(ToolName::as_str),
        [
            "propose_children",
            "send_to_child",
            "list_children",
            "cancel_child",
            "get_child_result",
            "propose_session",
            "list_sessions",
            "read_session",
            "rename_session",
            "propose_title",
            "request_review",
            "report_workspace",
            "show_svg",
            "show_html",
            "ask_user",
        ]
    );
}

#[test]
fn each_role_is_offered_its_tools() {
    assert_eq!(
        names(offered(Plain)),
        [
            "propose_session",
            "list_sessions",
            "read_session",
            "rename_session",
            "request_review",
            "report_workspace",
            "show_svg",
            "show_html",
            "ask_user"
        ]
    );
    assert_eq!(
        names(offered(Orchestrator)),
        [
            "propose_children",
            "send_to_child",
            "list_children",
            "cancel_child",
            "get_child_result",
            "list_sessions",
            "read_session",
            "rename_session",
            "show_svg",
            "show_html",
            "ask_user"
        ]
    );
    assert_eq!(
        names(offered(Child)),
        [
            "list_sessions",
            "read_session",
            "propose_title",
            "request_review",
            "report_workspace",
            "show_svg",
            "show_html",
            "ask_user"
        ]
    );
}

#[test]
fn access_names_each_refusal() {
    let refused = |name: ToolName, role| match name.access(role) {
        Access::Refused(text) => text,
        Access::Offered => panic!("{} is offered", name.as_str()),
    };
    for name in [
        ToolName::ProposeChildren,
        ToolName::SendToChild,
        ToolName::ListChildren,
        ToolName::CancelChild,
        ToolName::GetChildResult,
    ] {
        for role in [Plain, Child] {
            assert_eq!(refused(name, role), "this session is not an orchestrator");
        }
    }
    assert_eq!(
        refused(ToolName::ProposeSession, Orchestrator),
        "an orchestrator proposes children with propose_children"
    );
    assert_eq!(
        refused(ToolName::ProposeSession, Child),
        "a child cannot start sessions; ask your orchestrator"
    );
    assert_eq!(
        refused(ToolName::RenameSession, Child),
        "a child cannot rename itself; propose a title with propose_title"
    );
    for role in [Plain, Orchestrator] {
        assert_eq!(
            refused(ToolName::ProposeTitle, role),
            "this session is not a child"
        );
    }
    assert_eq!(
        refused(ToolName::RequestReview, Orchestrator),
        "reviews are off for this session"
    );
    assert_eq!(
        refused(ToolName::ReportWorkspace, Orchestrator),
        "an orchestrator makes no branches or worktrees"
    );
}

#[test]
fn offered_follows_access() {
    for name in ToolName::ALL {
        for role in [Plain, Orchestrator, Child] {
            assert_eq!(
                name.is_offered_to(role),
                name.access(role) == Access::Offered,
                "{} {role:?}",
                name.as_str()
            );
        }
    }
}

#[test]
fn the_orchestration_tools_are_those_only_an_orchestrator_gets() {
    assert_eq!(
        names(orchestration()),
        [
            "propose_children",
            "send_to_child",
            "list_children",
            "cancel_child",
            "get_child_result"
        ]
    );
    assert!(!ToolName::ShowSvg.is_orchestration());
    assert!(!ToolName::ProposeTitle.is_orchestration());
    assert!(!ToolName::ProposeSession.is_orchestration());
}

#[test]
fn only_rename_tells_an_orchestrator_something_else() {
    let rename = ToolName::RenameSession.spec();

    assert!(
        rename
            .description_for(Orchestrator)
            .starts_with("renames this session, or the child session_id.")
    );
    assert_eq!(rename.description_for(Plain), rename.description);
    assert_eq!(rename.description_for(Child), rename.description);
    for name in ToolName::ALL
        .into_iter()
        .filter(|name| *name != ToolName::RenameSession)
    {
        let spec = name.spec();
        assert_eq!(spec.description_for(Orchestrator), spec.description);
    }
}

#[test]
fn signatures_start_with_the_name() {
    for name in ToolName::ALL {
        let signature = name.spec().signature;
        assert!(
            signature.starts_with(&format!("{}(", name.as_str())),
            "{signature}"
        );
    }
}
