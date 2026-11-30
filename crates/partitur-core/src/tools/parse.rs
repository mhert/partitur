//! Reading a call of one of Partitur's own tools into the [`PartiturTool`] it asks for. Each
//! tool is an arm of one exhaustive `match`, so a new tool does not compile without its parser.
//! A call whose arguments do not fit is answered with serde's message; a session id, a
//! repository or a page that is no such thing, and a `session_id` passed to `rename_session` by
//! a session that is no orchestrator, are answered with fixed texts. Whether the caller's role is
//! offered the tool is not checked here.

use serde::de::DeserializeOwned;
use serde_json::Value;

use super::ToolName;
use super::args::{
    AskUserArguments, HtmlArguments, ProposeChildrenArguments, ProposeSessionArguments,
    ReadSessionArguments, RenameArguments, ReportWorkspaceArguments, RequestReviewArguments,
    SendToChildArguments, SessionArguments, SvgArguments, TitleArguments,
};
use crate::backend::{OrchestratorTool, ProposedChild};
use crate::drawing::{Drawing, DrawingKind};
use crate::ids::{RepositoryId, SessionId};
use crate::question::Question;
use crate::session::TitleSource;
use crate::tool_call::{PartiturTool, PeerTool, SessionTool, ToolRole};

/// The error result of a `read_session` call for page 0.
const PAGE_AT_LEAST_ONE: &str = "page must be at least 1";

/// The error result of a `rename_session` call with a `session_id` from a session that is no
/// orchestrator.
const SESSION_ID_FOR_ORCHESTRATORS: &str = "session_id is only for an orchestrator";

/// Parses a call of `name` with `arguments` from a session in `role`.
///
/// # Errors
///
/// Returns the error result text when `arguments` do not fit the tool, name a session id or a
/// repository that is none, ask `read_session` for page 0, or give `rename_session` a
/// `session_id` from a session that is no orchestrator.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per tool, so that a new tool does not compile without its parser"
)]
pub fn parse(name: ToolName, arguments: Value, role: ToolRole) -> Result<PartiturTool, String> {
    Ok(match name {
        ToolName::ProposeChildren => {
            let ProposeChildrenArguments { children } = arguments_of(arguments)?;
            children
                .into_iter()
                .map(|child| {
                    let repository = RepositoryId::try_from(child.repository.as_str())
                        .map_err(|_| invalid_repository(&child.repository))?;
                    Ok(ProposedChild {
                        repository,
                        prompt: child.prompt,
                        title: child.title,
                        title_source: TitleSource::Given,
                        base: None,
                    })
                })
                .collect::<Result<Vec<_>, String>>()
                .map(OrchestratorTool::ProposeChildren)?
                .into()
        }
        ToolName::SendToChild => {
            let SendToChildArguments {
                session_id,
                prompt,
                decision,
            } = arguments_of(arguments)?;
            OrchestratorTool::SendToChild {
                child: session_id_of(&session_id)?,
                prompt,
                decision,
            }
            .into()
        }
        ToolName::ListChildren => OrchestratorTool::ListChildren.into(),
        ToolName::CancelChild => {
            let SessionArguments { session_id } = arguments_of(arguments)?;
            OrchestratorTool::CancelChild {
                child: session_id_of(&session_id)?,
            }
            .into()
        }
        ToolName::GetChildResult => {
            let SessionArguments { session_id } = arguments_of(arguments)?;
            OrchestratorTool::GetChildResult {
                child: session_id_of(&session_id)?,
            }
            .into()
        }
        ToolName::ProposeSession => {
            let ProposeSessionArguments {
                title,
                prompt,
                repository,
                base,
            } = arguments_of(arguments)?;
            PeerTool::ProposeSession {
                repository: repository_of(repository)?,
                title,
                prompt,
                base,
            }
            .into()
        }
        ToolName::ListSessions => PeerTool::ListSessions.into(),
        ToolName::ReadSession => {
            let ReadSessionArguments { session_id, page } = arguments_of(arguments)?;
            let session = session_id_of(&session_id)?;
            if page == Some(0) {
                return Err(PAGE_AT_LEAST_ONE.to_owned());
            }
            PeerTool::ReadSession { session, page }.into()
        }
        ToolName::RenameSession => {
            let RenameArguments { title, session_id } = arguments_of(arguments)?;
            let session = match session_id {
                Some(_) if role != ToolRole::Orchestrator => {
                    return Err(SESSION_ID_FOR_ORCHESTRATORS.to_owned());
                }
                Some(id) => Some(session_id_of(&id)?),
                None => None,
            };
            SessionTool::Rename { title, session }.into()
        }
        ToolName::ProposeTitle => {
            let TitleArguments { title } = arguments_of(arguments)?;
            SessionTool::ProposeTitle { title }.into()
        }
        ToolName::RequestReview => {
            let RequestReviewArguments { summary } = arguments_of(arguments)?;
            PartiturTool::RequestReview { summary }
        }
        ToolName::ReportWorkspace => {
            let ReportWorkspaceArguments {
                branch,
                repository,
                worktree,
            } = arguments_of(arguments)?;
            PartiturTool::ReportWorkspace {
                repository: repository_of(repository)?,
                branch,
                worktree: worktree.map(Into::into),
            }
        }
        ToolName::ShowSvg => {
            let SvgArguments { svg } = arguments_of(arguments)?;
            PartiturTool::Show(Drawing {
                kind: DrawingKind::Svg,
                markup: svg.into(),
            })
        }
        ToolName::ShowHtml => {
            let HtmlArguments { html } = arguments_of(arguments)?;
            PartiturTool::Show(Drawing {
                kind: DrawingKind::Html,
                markup: html.into(),
            })
        }
        ToolName::AskUser => {
            let AskUserArguments { question, options } = arguments_of(arguments)?;
            PartiturTool::AskUser(Question {
                text: question,
                options,
            })
        }
    })
}

/// Reads a tool's `arguments` into `T`.
///
/// # Errors
///
/// Returns serde's message when an argument is missing or of the wrong type.
fn arguments_of<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| error.to_string())
}

/// Reads an optional repository directory name.
///
/// # Errors
///
/// Returns the error result text when `value` is no directory name.
fn repository_of(value: Option<String>) -> Result<Option<RepositoryId>, String> {
    value
        .map(|value| RepositoryId::try_from(value.as_str()).map_err(|_| invalid_repository(&value)))
        .transpose()
}

/// The error result for a repository that is no directory name.
fn invalid_repository(value: &str) -> String {
    format!("repository \"{value}\" must be a directory name")
}

/// The session id `value` names.
///
/// # Errors
///
/// Returns the error result text when `value` is no session id.
fn session_id_of(value: &str) -> Result<SessionId, String> {
    value
        .parse()
        .map_err(|_| format!("session_id \"{value}\" is not a session id"))
}
