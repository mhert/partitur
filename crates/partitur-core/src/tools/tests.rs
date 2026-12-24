#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use serde_json::{Value, json};

use super::*;
use crate::drawing::{Drawing, DrawingKind};
use crate::ids::{RepositoryId, SessionId};
use crate::tool_call::ToolRole::{Child, Orchestrator, Plain};
use crate::tool_call::{PartiturTool, PeerTool, SessionTool};

fn names(tools: impl Iterator<Item = ToolName>) -> Vec<&'static str> {
    tools.map(ToolName::as_str).collect()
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
            "configure_children",
            "propose_session",
            "list_sessions",
            "read_session",
            "rename_session",
            "propose_title",
            "request_review",
            "report_workspace",
            "show_svg",
            "show_html",
            "show_image",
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
            "show_image",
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
            "configure_children",
            "list_sessions",
            "read_session",
            "rename_session",
            "show_svg",
            "show_html",
            "show_image",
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
            "show_image",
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
        ToolName::ConfigureChildren,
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
            "get_child_result",
            "configure_children"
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

/// The schemas `tools/list` showed before the tools moved into core, as the server wrote them.
/// Only `rename_session` differs by role: an orchestrator may name a child.
fn pinned_schema(name: ToolName, role: ToolRole) -> Value {
    let text = match (name, role) {
        (ToolName::RenameSession, Orchestrator) => {
            r#"{"properties":{"session_id":{"type":"string"},"title":{"type":"string"}},"required":["title"],"type":"object"}"#
        }
        (ToolName::ProposeChildren, _) => {
            r#"{"properties":{"children":{"items":{"properties":{"backend":{"description":"A backend name from Partitur's configuration; a suggestion the user can change","type":"string"},"base":{"description":"A local branch a new branch starts from","type":"string"},"branch":{"description":"Which branch the session works on","oneOf":[{"const":"as_is","type":"string"},{"const":"existing","type":"string"},{"const":"new","type":"string"}]},"branch_name":{"description":"The new branch's name, or the existing branch with `branch: existing`","type":"string"},"effort":{"description":"The effort's name as the agent lists it","type":"string"},"folder":{"description":"The folder the session works in","oneOf":[{"const":"main_checkout","type":"string"},{"const":"worktree","type":"string"}]},"model":{"description":"The model's name as the agent lists it","type":"string"},"prompt":{"type":"string"},"repository":{"description":"The repository's directory name","type":"string"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"const":"none","type":"string"},{"const":"each_unit","type":"string"},{"const":"at_end","type":"string"}]},"title":{"description":"A short title for the child session","type":"string"}},"required":["repository","prompt","title"],"type":"object"},"minItems":1,"type":"array"}},"required":["children"],"type":"object"}"#
        }
        (ToolName::ConfigureChildren, _) => {
            r#"{"properties":{"children":{"items":{"properties":{"backend":{"description":"A backend name from Partitur's configuration; a suggestion the user can change","type":"string"},"effort":{"description":"The effort's name as the agent lists it","type":"string"},"model":{"description":"The model's name as the agent lists it","type":"string"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"const":"none","type":"string"},{"const":"each_unit","type":"string"},{"const":"at_end","type":"string"}]},"session_id":{"description":"The child's session id","type":"string"}},"required":["session_id"],"type":"object"},"minItems":1,"type":"array"}},"required":["children"],"type":"object"}"#
        }
        (ToolName::SendToChild, _) => {
            r#"{"properties":{"decision":{"enum":["approve","changes"],"type":"string"},"prompt":{"type":"string"},"session_id":{"type":"string"}},"required":["session_id"],"type":"object"}"#
        }
        (ToolName::ListChildren | ToolName::ListSessions, _) => {
            r#"{"properties":{},"type":"object"}"#
        }
        (ToolName::CancelChild | ToolName::GetChildResult, _) => {
            r#"{"properties":{"session_id":{"type":"string"}},"required":["session_id"],"type":"object"}"#
        }
        (ToolName::ProposeSession, _) => {
            r#"{"properties":{"backend":{"description":"A backend name from Partitur's configuration; a suggestion the user can change","type":"string"},"base":{"description":"A local branch a new branch starts from","type":"string"},"branch":{"description":"Which branch the session works on","oneOf":[{"const":"as_is","type":"string"},{"const":"existing","type":"string"},{"const":"new","type":"string"}]},"branch_name":{"description":"The new branch's name, or the existing branch with `branch: existing`","type":"string"},"effort":{"description":"The effort's name as the agent lists it","type":"string"},"folder":{"description":"The folder the session works in","oneOf":[{"const":"main_checkout","type":"string"},{"const":"worktree","type":"string"}]},"model":{"description":"The model's name as the agent lists it","type":"string"},"prompt":{"type":"string"},"repository":{"description":"The repository's directory name; defaults to yours","type":"string"},"review":{"description":"When the session's commits are reviewed","oneOf":[{"const":"none","type":"string"},{"const":"each_unit","type":"string"},{"const":"at_end","type":"string"}]},"title":{"description":"A short title for the new session","type":"string"}},"required":["prompt"],"type":"object"}"#
        }
        (ToolName::ReadSession, _) => {
            r#"{"properties":{"page":{"minimum":1,"type":"integer"},"session_id":{"type":"string"}},"required":["session_id"],"type":"object"}"#
        }
        (ToolName::RenameSession | ToolName::ProposeTitle, _) => {
            r#"{"properties":{"title":{"type":"string"}},"required":["title"],"type":"object"}"#
        }
        (ToolName::RequestReview, _) => {
            r#"{"properties":{"summary":{"description":"One paragraph on what the commits do","type":"string"}},"required":["summary"],"type":"object"}"#
        }
        (ToolName::ReportWorkspace, _) => {
            r#"{"properties":{"branch":{"description":"The branch you created or switched to","type":"string"},"repository":{"description":"The repository's directory name; defaults to yours","type":"string"},"worktree":{"description":"The path of a worktree you added","type":"string"}},"required":["branch"],"type":"object"}"#
        }
        (ToolName::ShowSvg, _) => {
            r#"{"properties":{"svg":{"type":"string"}},"required":["svg"],"type":"object"}"#
        }
        (ToolName::ShowHtml, _) => {
            r#"{"properties":{"html":{"type":"string"}},"required":["html"],"type":"object"}"#
        }
        (ToolName::ShowImage, _) => {
            r#"{"properties":{"path":{"description":"The path of the picture file, absolute or relative to your working folder","type":"string"}},"required":["path"],"type":"object"}"#
        }
        (ToolName::AskUser, _) => {
            r#"{"properties":{"options":{"items":{"properties":{"description":{"description":"A longer explanation of the choice","type":"string"},"label":{"description":"The choice, which is also the answer when picked","type":"string"}},"required":["label"],"type":"object"},"maxItems":6,"minItems":2,"type":"array"},"question":{"type":"string"}},"required":["question","options"],"type":"object"}"#
        }
    };
    serde_json::from_str(text).unwrap()
}

#[test]
fn schemas_are_pinned() {
    for role in [Plain, Orchestrator, Child] {
        for name in ToolName::ALL {
            assert_eq!(
                name.input_schema(role),
                pinned_schema(name, role),
                "{} {role:?}",
                name.as_str()
            );
        }
    }
}

#[test]
fn the_decision_schema_lists_every_gate_decision() {
    use crate::backend::GateDecision;
    let schema = ToolName::SendToChild.input_schema(Orchestrator);
    let listed: Vec<GateDecision> =
        serde_json::from_value(schema["properties"]["decision"]["enum"].clone()).unwrap();
    // One arm per decision, so that a new one does not compile until the schema lists it.
    let every = [GateDecision::Approve, GateDecision::Changes].map(|decision| match decision {
        GateDecision::Approve | GateDecision::Changes => decision,
    });
    assert_eq!(listed, every);
}

/// One valid call of `name`, from a session in a role it is offered to.
fn example(name: ToolName) -> (Value, ToolRole) {
    let id = SessionId::new().to_string();
    match name {
        ToolName::ProposeChildren => (
            json!({"children": [{"repository": "api", "prompt": "Go", "title": "API"}]}),
            Orchestrator,
        ),
        ToolName::SendToChild => (
            json!({"session_id": id, "prompt": "Go", "decision": "approve"}),
            Orchestrator,
        ),
        ToolName::ConfigureChildren => (
            json!({"children": [{"session_id": id, "effort": "high", "review": "each_unit"}]}),
            Orchestrator,
        ),
        ToolName::ListChildren => (json!({}), Orchestrator),
        ToolName::CancelChild | ToolName::GetChildResult => {
            (json!({"session_id": id}), Orchestrator)
        }
        ToolName::ProposeSession => (
            json!({"title": "T", "prompt": "Go", "repository": "api", "base": "main"}),
            Plain,
        ),
        ToolName::ListSessions => (json!({}), Plain),
        ToolName::ReadSession => (json!({"session_id": id, "page": 2}), Plain),
        ToolName::RenameSession => (json!({"title": "T", "session_id": id}), Orchestrator),
        ToolName::ProposeTitle => (json!({"title": "T"}), Child),
        ToolName::RequestReview => (json!({"summary": "S"}), Plain),
        ToolName::ReportWorkspace => (
            json!({"branch": "b", "repository": "api", "worktree": "/w"}),
            Child,
        ),
        ToolName::ShowSvg => (json!({"svg": "<svg/>"}), Plain),
        ToolName::ShowHtml => (json!({"html": "<p/>"}), Plain),
        ToolName::ShowImage => (json!({"path": "out/a.png"}), Plain),
        ToolName::AskUser => (
            json!({"question": "Q", "options": [{"label": "a"}, {"label": "b"}]}),
            Plain,
        ),
    }
}

#[test]
fn every_tool_parses_to_itself() {
    for name in ToolName::ALL {
        let (arguments, role) = example(name);
        let tool = parse(name, arguments, role).unwrap();
        assert_eq!(tool.name(), Some(name), "{}", name.as_str());
    }
}

#[test]
fn propose_session_reads_every_suggestion() {
    let tool = parse(
        ToolName::ProposeSession,
        json!({"prompt": "p", "backend": "claude-work", "model": "opus", "effort": "high",
               "review": "at_end", "folder": "worktree", "branch": "new",
               "branch_name": "fix-x", "base": "main"}),
        Plain,
    )
    .unwrap();

    let PartiturTool::Peers(PeerTool::ProposeSession {
        suggested, base, ..
    }) = tool
    else {
        panic!("not propose_session: {tool:?}");
    };
    assert_eq!(base.as_deref(), Some("main"));
    assert_eq!(
        suggested,
        crate::Suggested {
            backend: Some("claude-work".into()),
            model: Some("opus".into()),
            effort: Some("high".into()),
            review: Some(crate::ReviewMode::AtEnd),
            folder: Some(crate::Folder::Worktree),
            branch: Some(crate::BranchKind::New),
            branch_name: Some("fix-x".into()),
        }
    );
}

#[test]
fn propose_children_reads_suggestions_per_child() {
    let tool = parse(
        ToolName::ProposeChildren,
        json!({"children": [
            {"repository": "api", "prompt": "a", "title": "A", "model": "sonnet", "base": "dev"},
            {"repository": "web", "prompt": "b", "title": "B"},
        ]}),
        Orchestrator,
    )
    .unwrap();

    let PartiturTool::Orchestrator(crate::backend::OrchestratorTool::ProposeChildren(children)) =
        tool
    else {
        panic!("not propose_children: {tool:?}");
    };
    assert_eq!(children[0].suggested.model.as_deref(), Some("sonnet"));
    assert_eq!(children[0].base.as_deref(), Some("dev"));
    assert_eq!(children[1].suggested, crate::Suggested::default());
    assert_eq!(children[1].base, None);
}

#[test]
fn an_unknown_review_word_is_malformed() {
    let result = parse(
        ToolName::ProposeSession,
        json!({"prompt": "p", "review": "sometimes"}),
        Plain,
    );

    assert!(matches!(result, Err(ArgumentsError::Malformed(_))));
}

#[test]
fn parse_reads_every_argument() {
    let id = SessionId::new();
    let parse = |name, arguments, role| parse(name, arguments, role).ok();
    assert_eq!(
        parse(
            ToolName::ProposeSession,
            json!({"title": "T", "prompt": "Go", "repository": "api", "base": "main"}),
            Plain
        ),
        Some(
            PeerTool::ProposeSession {
                repository: Some(RepositoryId::try_from("api").unwrap()),
                title: "T".into(),
                prompt: "Go".into(),
                base: Some("main".into()),
                suggested: crate::Suggested::default(),
            }
            .into()
        )
    );
    assert_eq!(
        parse(
            ToolName::ReadSession,
            json!({"session_id": id.to_string(), "page": 2}),
            Child
        ),
        Some(
            PeerTool::ReadSession {
                session: id.clone(),
                page: Some(2)
            }
            .into()
        )
    );
    assert_eq!(
        parse(
            ToolName::RenameSession,
            json!({"title": "T", "session_id": id.to_string()}),
            Orchestrator
        ),
        Some(
            SessionTool::Rename {
                title: "T".into(),
                session: Some(id.clone())
            }
            .into()
        )
    );
    assert_eq!(
        parse(ToolName::RenameSession, json!({"title": "T"}), Plain),
        Some(
            SessionTool::Rename {
                title: "T".into(),
                session: None
            }
            .into()
        )
    );
    assert_eq!(
        parse(
            ToolName::ReportWorkspace,
            json!({"branch": "b", "repository": "api", "worktree": "/w"}),
            Plain
        ),
        Some(PartiturTool::ReportWorkspace {
            repository: Some(RepositoryId::try_from("api").unwrap()),
            branch: "b".into(),
            worktree: Some("/w".into()),
        })
    );
    assert_eq!(
        parse(ToolName::ShowHtml, json!({"html": "<p/>"}), Plain),
        Some(PartiturTool::Show(Drawing {
            kind: DrawingKind::Html,
            markup: "<p/>".into()
        }))
    );
}

#[test]
fn show_image_parses_its_path() {
    for role in [Plain, Orchestrator, Child] {
        let call = parse(ToolName::ShowImage, json!({"path": "out/a.png"}), role).unwrap();
        assert_eq!(
            call,
            PartiturTool::ShowImage {
                path: "out/a.png".into()
            }
        );
        assert_eq!(call.name(), Some(ToolName::ShowImage));
    }
    assert!(parse(ToolName::ShowImage, json!({}), Plain).is_err());
}

/// `parse` knows the caller's role but not its id, so a `session_id` from a non-orchestrator is
/// refused whatever session it names, the caller's own included: such a call never reaches the
/// app's own rule about renaming another session.
#[test]
fn rename_session_refuses_a_session_id_from_a_non_orchestrator_own_id_included() {
    let own = SessionId::new().to_string();
    for role in [Plain, Child] {
        assert!(matches!(
            parse(
                ToolName::RenameSession,
                json!({"title": "T", "session_id": own}),
                role
            ),
            Err(ArgumentsError::SessionIdForOrchestrators)
        ));
    }
}

#[test]
fn parse_keeps_todays_error_texts() {
    let id = SessionId::new().to_string();
    let error = |name, arguments, role| parse(name, arguments, role).unwrap_err().to_string();
    assert_eq!(
        error(
            ToolName::ReadSession,
            json!({"session_id": id, "page": 0}),
            Plain
        ),
        "page must be at least 1"
    );
    assert_eq!(
        error(
            ToolName::RenameSession,
            json!({"title": "T", "session_id": id}),
            Plain
        ),
        "session_id is only for an orchestrator"
    );
    assert_eq!(
        error(
            ToolName::CancelChild,
            json!({"session_id": "x"}),
            Orchestrator
        ),
        "session_id \"x\" is not a session id"
    );
    assert_eq!(
        error(
            ToolName::ReportWorkspace,
            json!({"branch": "b", "repository": "a/b"}),
            Plain
        ),
        "repository \"a/b\" must be a directory name"
    );
    assert_eq!(
        error(
            ToolName::ProposeChildren,
            json!({"children": [{"repository": "a/b", "prompt": "p", "title": "t"}]}),
            Orchestrator
        ),
        "repository \"a/b\" must be a directory name"
    );
    assert_eq!(
        error(
            ToolName::ProposeSession,
            json!({"prompt": "p", "repository": "a\\b"}),
            Plain
        ),
        "repository \"a\\b\" must be a directory name"
    );
    assert_eq!(
        error(ToolName::RequestReview, json!({}), Plain),
        "missing field `summary`"
    );
}

#[test]
fn a_workflow_event_has_no_tool_name() {
    let event =
        crate::workflow::parse("superpowers_v7_start_brainstorming", json!({}), false).unwrap();
    assert_eq!(PartiturTool::Workflow(event).name(), None);
}

/// The guidance sentence of `name`, which must be one for the tools block.
fn guidance_text(name: ToolName) -> &'static str {
    match name.spec().guidance {
        Guidance::When(text) => text,
        Guidance::Elsewhere(place) => panic!("{} is promoted in {place}", name.as_str()),
    }
}

#[test]
fn a_plain_session_is_told_its_tools() {
    let text = tools_block(Plain);
    for name in [
        ToolName::ProposeSession,
        ToolName::ListSessions,
        ToolName::ReadSession,
        ToolName::RenameSession,
        ToolName::ReportWorkspace,
        ToolName::ShowSvg,
        ToolName::ShowHtml,
        ToolName::AskUser,
    ] {
        assert!(text.contains(guidance_text(name)), "{}", name.as_str());
    }
    for name in [
        ToolName::ProposeTitle,
        ToolName::RequestReview,
        ToolName::SendToChild,
    ] {
        assert!(!text.contains(name.as_str()), "{}", name.as_str());
    }
}

#[test]
fn an_orchestrator_is_not_told_of_workspaces_or_hand_offs() {
    let text = tools_block(Orchestrator);
    assert!(!text.contains("report_workspace"));
    assert!(!text.contains("propose_session"));
    assert!(!text.contains("request_review"));
    assert!(text.contains(guidance_text(ToolName::RenameSession)));
    assert!(text.contains(guidance_text(ToolName::ShowSvg)));
}

#[test]
fn a_child_is_not_told_to_rename_or_hand_off() {
    let text = tools_block(Child);
    assert!(!text.contains("rename_session"));
    assert!(!text.contains("propose_session"));
    assert!(text.contains(guidance_text(ToolName::ReportWorkspace)));
    assert!(text.contains(guidance_text(ToolName::AskUser)));
}

#[test]
fn the_block_is_framed() {
    let text = tools_block(Plain);
    assert!(text.starts_with(
        "<partitur-tools>\nThe MCP server \"partitur\" gives you these tools. Look a tool up before its first use:\n- "
    ));
    assert!(text.ends_with("\n</partitur-tools>"));
    assert_eq!(
        text.lines().filter(|line| line.starts_with("- ")).count(),
        9
    );
}

#[test]
fn every_when_line_names_its_tool() {
    for name in ToolName::ALL {
        if let Guidance::When(text) = name.spec().guidance {
            assert!(text.contains(name.as_str()), "{}", name.as_str());
        }
    }
}

#[test]
fn a_checker_is_offered_no_tool() {
    for name in ToolName::ALL {
        assert!(
            matches!(
                name.access(crate::tool_call::ToolRole::Checker),
                Access::Refused("a command checker has no tools")
            ),
            "{name:?}"
        );
    }
}

#[test]
fn show_html_is_offered_conditionally() {
    assert!(guidance_text(ToolName::ShowHtml).contains("if it is among your tools"));
    assert!(guidance_text(ToolName::ShowSvg).contains("instead of ASCII art"));
}

#[test]
fn tools_promoted_elsewhere_stay_out_of_the_block() {
    for name in [
        ToolName::ProposeChildren,
        ToolName::SendToChild,
        ToolName::ListChildren,
        ToolName::CancelChild,
        ToolName::GetChildResult,
        ToolName::ConfigureChildren,
        ToolName::RequestReview,
        ToolName::ProposeTitle,
    ] {
        assert!(
            matches!(name.spec().guidance, Guidance::Elsewhere(_)),
            "{}",
            name.as_str()
        );
    }
}

#[test]
fn rename_guidance_waits_for_the_user() {
    // A title the user typed must not be replaced unasked: rename_session overwrites it.
    assert_eq!(
        ToolName::RenameSession.spec().guidance,
        Guidance::When(
            "When the user asks you to name or rename this session, do it with rename_session."
        )
    );
}

#[test]
fn propose_session_guidance_keeps_small_tasks_here() {
    // A side task the user asks for belongs in this session, not on an approval card.
    assert_eq!(
        ToolName::ProposeSession.spec().guidance,
        Guidance::When(
            "When the user asks to hand work off, or work clearly belongs in a session of its own, propose it with propose_session rather than only describing it."
        )
    );
}

#[test]
fn configure_children_is_offered_to_orchestrators_only() {
    assert!(names(offered(Orchestrator)).contains(&"configure_children"));
    for role in [Plain, Child] {
        assert!(!names(offered(role)).contains(&"configure_children"));
        assert_eq!(
            ToolName::ConfigureChildren.access(role),
            Access::Refused("this session is not an orchestrator")
        );
    }
}
