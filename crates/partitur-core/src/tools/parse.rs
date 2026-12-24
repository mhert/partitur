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
    AskUserArguments, ChildArguments, ConfigureArguments, ConfigureChildrenArguments,
    HtmlArguments, ImageArguments, ProposeChildrenArguments, ProposeSessionArguments,
    ReadSessionArguments, RenameArguments, ReportWorkspaceArguments, RequestReviewArguments,
    SendToChildArguments, SessionArguments, SvgArguments, TitleArguments,
};
use crate::backend::{OrchestratorTool, ProposedChild};
use crate::child_settings::ProposedSettings;
use crate::drawing::{Drawing, DrawingKind};
use crate::ids::{RepositoryId, SessionId};
use crate::proposal_settings::Suggested;
use crate::question::Question;
use crate::session::TitleSource;
use crate::tool_call::{PartiturTool, PeerTool, SessionTool, ToolRole};

/// Why a call's arguments were refused; its text is the call's error result.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ArgumentsError {
    /// An argument is missing or of the wrong type; the text is serde's.
    #[error(transparent)]
    Malformed(#[from] serde_json::Error),
    /// A `session_id` is no session id.
    #[error("session_id \"{0}\" is not a session id")]
    SessionId(String),
    /// A `repository` is no directory name.
    #[error("repository \"{0}\" must be a directory name")]
    Repository(String),
    /// `read_session` was asked for page 0.
    #[error("page must be at least 1")]
    PageZero,
    /// `rename_session` got a `session_id` from a session that is no orchestrator.
    #[error("session_id is only for an orchestrator")]
    SessionIdForOrchestrators,
}

/// Parses a call of `name` with `arguments` from a session in `role`.
///
/// # Errors
///
/// Returns an [`ArgumentsError`] when `arguments` do not fit the tool, name a session id or a
/// repository that is none, ask `read_session` for page 0, or give `rename_session` a
/// `session_id` from a session that is no orchestrator.
pub fn parse(
    name: ToolName,
    arguments: Value,
    role: ToolRole,
) -> Result<PartiturTool, ArgumentsError> {
    Ok(match name {
        ToolName::ProposeChildren => propose_children(arguments_of(arguments)?)?,
        ToolName::SendToChild => send_to_child(arguments_of(arguments)?)?,
        ToolName::ConfigureChildren => configure_children(arguments_of(arguments)?)?,
        ToolName::ListChildren => OrchestratorTool::ListChildren.into(),
        ToolName::CancelChild => {
            let SessionArguments { session_id } = arguments_of(arguments)?;
            let child = session_id_of(&session_id)?;
            OrchestratorTool::CancelChild { child }.into()
        }
        ToolName::GetChildResult => {
            let SessionArguments { session_id } = arguments_of(arguments)?;
            let child = session_id_of(&session_id)?;
            OrchestratorTool::GetChildResult { child }.into()
        }
        ToolName::ProposeSession => propose_session(arguments_of(arguments)?)?,
        ToolName::ListSessions => PeerTool::ListSessions.into(),
        ToolName::ReadSession => read_session(arguments_of(arguments)?)?,
        ToolName::RenameSession => rename_session(arguments_of(arguments)?, role)?,
        ToolName::ProposeTitle => {
            let TitleArguments { title } = arguments_of(arguments)?;
            SessionTool::ProposeTitle { title }.into()
        }
        ToolName::RequestReview => {
            let RequestReviewArguments { summary } = arguments_of(arguments)?;
            PartiturTool::RequestReview { summary }
        }
        ToolName::ReportWorkspace => report_workspace(arguments_of(arguments)?)?,
        ToolName::ShowSvg => {
            let SvgArguments { svg } = arguments_of(arguments)?;
            drawing(DrawingKind::Svg, svg)
        }
        ToolName::ShowHtml => {
            let HtmlArguments { html } = arguments_of(arguments)?;
            drawing(DrawingKind::Html, html)
        }
        ToolName::ShowImage => {
            let ImageArguments { path } = arguments_of(arguments)?;
            PartiturTool::ShowImage { path }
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
/// Returns [`ArgumentsError::Malformed`] when an argument is missing or of the wrong type.
fn arguments_of<T: DeserializeOwned>(arguments: Value) -> Result<T, ArgumentsError> {
    Ok(serde_json::from_value(arguments)?)
}

/// The `propose_children` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::Repository`] for the first child whose repository is no
/// directory name.
fn propose_children(arguments: ProposeChildrenArguments) -> Result<PartiturTool, ArgumentsError> {
    let children = arguments
        .children
        .into_iter()
        .map(
            |ChildArguments {
                 repository,
                 prompt,
                 title,
                 base,
                 suggested,
             }| {
                Ok(ProposedChild {
                    repository: repository_named(repository)?,
                    prompt,
                    title,
                    title_source: TitleSource::Given,
                    base,
                    suggested: suggested.into(),
                })
            },
        )
        .collect::<Result<_, ArgumentsError>>()?;
    Ok(OrchestratorTool::ProposeChildren(children).into())
}

/// The `configure_children` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::Malformed`] when no child is listed and
/// [`ArgumentsError::SessionId`] for the first session id that is none.
fn configure_children(
    arguments: ConfigureChildrenArguments,
) -> Result<PartiturTool, ArgumentsError> {
    if arguments.children.is_empty() {
        return Err(ArgumentsError::Malformed(serde::de::Error::custom(
            "children must list at least one child",
        )));
    }
    let children = arguments
        .children
        .into_iter()
        .map(
            |ConfigureArguments {
                 session_id,
                 backend,
                 model,
                 effort,
                 review,
             }| {
                Ok(ProposedSettings {
                    child: session_id_of(&session_id)?,
                    suggested: Suggested {
                        backend,
                        model,
                        effort,
                        review,
                        ..Suggested::default()
                    },
                })
            },
        )
        .collect::<Result<_, ArgumentsError>>()?;
    Ok(OrchestratorTool::ConfigureChildren(children).into())
}

/// The `send_to_child` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::SessionId`] when the session id is none.
fn send_to_child(arguments: SendToChildArguments) -> Result<PartiturTool, ArgumentsError> {
    let SendToChildArguments {
        session_id,
        prompt,
        decision,
    } = arguments;
    Ok(OrchestratorTool::SendToChild {
        child: session_id_of(&session_id)?,
        prompt,
        decision,
    }
    .into())
}

/// The `propose_session` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::Repository`] when the repository is no directory name.
fn propose_session(arguments: ProposeSessionArguments) -> Result<PartiturTool, ArgumentsError> {
    let ProposeSessionArguments {
        title,
        prompt,
        repository,
        base,
        suggested,
    } = arguments;
    Ok(PeerTool::ProposeSession {
        repository: repository.map(repository_named).transpose()?,
        title,
        prompt,
        base,
        suggested: suggested.into(),
    }
    .into())
}

/// The `read_session` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::SessionId`] when the session id is none, and
/// [`ArgumentsError::PageZero`] for page 0.
fn read_session(arguments: ReadSessionArguments) -> Result<PartiturTool, ArgumentsError> {
    let ReadSessionArguments { session_id, page } = arguments;
    let session = session_id_of(&session_id)?;
    if page == Some(0) {
        return Err(ArgumentsError::PageZero);
    }
    Ok(PeerTool::ReadSession { session, page }.into())
}

/// The `rename_session` call of `arguments` from a session in `role`.
///
/// # Errors
///
/// Returns [`ArgumentsError::SessionIdForOrchestrators`] for a `session_id` from a session that
/// is no orchestrator, and [`ArgumentsError::SessionId`] when the session id is none.
fn rename_session(
    arguments: RenameArguments,
    role: ToolRole,
) -> Result<PartiturTool, ArgumentsError> {
    let RenameArguments { title, session_id } = arguments;
    let session = match session_id {
        Some(_) if role != ToolRole::Orchestrator => {
            return Err(ArgumentsError::SessionIdForOrchestrators);
        }
        Some(id) => Some(session_id_of(&id)?),
        None => None,
    };
    Ok(SessionTool::Rename { title, session }.into())
}

/// The `report_workspace` call of `arguments`.
///
/// # Errors
///
/// Returns [`ArgumentsError::Repository`] when the repository is no directory name.
fn report_workspace(arguments: ReportWorkspaceArguments) -> Result<PartiturTool, ArgumentsError> {
    let ReportWorkspaceArguments {
        branch,
        repository,
        worktree,
    } = arguments;
    Ok(PartiturTool::ReportWorkspace {
        repository: repository.map(repository_named).transpose()?,
        branch,
        worktree: worktree.map(Into::into),
    })
}

/// The call that shows `markup` as a drawing of `kind`.
fn drawing(kind: DrawingKind, markup: String) -> PartiturTool {
    PartiturTool::Show(Drawing {
        kind,
        markup: markup.into(),
    })
}

/// The repository the directory name `value` names.
///
/// # Errors
///
/// Returns [`ArgumentsError::Repository`] when `value` is no directory name.
fn repository_named(value: String) -> Result<RepositoryId, ArgumentsError> {
    RepositoryId::try_from(value.as_str()).map_err(|_| ArgumentsError::Repository(value))
}

/// The session id `value` names.
///
/// # Errors
///
/// Returns [`ArgumentsError::SessionId`] when `value` is no session id.
fn session_id_of(value: &str) -> Result<SessionId, ArgumentsError> {
    value
        .parse()
        .map_err(|_| ArgumentsError::SessionId(value.to_owned()))
}
