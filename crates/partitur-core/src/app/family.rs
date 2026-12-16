//! What may be done to a family of sessions, and which sessions are at work.
//!
//! A family is a top-level session with every session below it; it is archived, restored and
//! deleted as one, from its top. [`check_family`] refuses a child, and for archiving an
//! archived family as well, in that order; [`restores_anything`] tells that restoring a live
//! family changes nothing.
//!
//! A session is at work by [`at_work`]: running, waiting for you, or done or idle while its
//! agent runs background tasks. [`members_at_work`] are the members archiving stops, and
//! [`summary_work`] is what the archive and delete confirmations show of the family;
//! [`summary`] builds the whole `SessionSummary` of a top-level session from it: the session's
//! id, title, project name, whether it is an orchestrator, its own background tasks and the
//! family's work.
//! The background tasks are handed in by the caller as a closure. Closing a project asks
//! something else: [`closing_stops`] are the sessions running or waiting for you, by status
//! alone, so a `Done` session whose background tasks run is not stopped there.

use crate::app::AppError;
use crate::app::sessions::Sessions;
use crate::ids::{ProjectId, SessionId};
use crate::project::Project;
use crate::session::{Session, Status};
use crate::view_model::{SessionSummary, at_work};

#[cfg(test)]
mod tests;

/// What is done to a family from its top session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FamilyAction {
    /// Archiving it, or showing what archiving it does.
    Archive,
    /// Restoring it.
    Restore,
    /// Deleting it, or showing what deleting it does.
    Delete,
}

/// Whether `action` may be done to the family of `session`.
///
/// # Errors
///
/// Returns, for a child, [`AppError::ArchiveChild`] when `action` archives or restores and
/// [`AppError::DeleteChild`] when it deletes; then, for an archived session,
/// [`AppError::Archived`] when `action` archives.
pub(super) fn check_family(session: &Session, action: FamilyAction) -> Result<(), AppError> {
    if session.role.parent().is_some() {
        return Err(match action {
            FamilyAction::Archive | FamilyAction::Restore => {
                AppError::ArchiveChild(session.id.clone())
            }
            FamilyAction::Delete => AppError::DeleteChild(session.id.clone()),
        });
    }
    if action == FamilyAction::Archive && session.archived.is_some() {
        return Err(AppError::Archived(session.id.clone()));
    }
    Ok(())
}

/// Whether restoring the family of `session` changes anything: only when it is archived.
pub(super) fn restores_anything(session: &Session) -> bool {
    session.archived.is_some()
}

/// The sessions of `project` whose turns closing it stops, in the order they were added: those
/// [`Running`](Status::Running) or [`WaitingForYou`](Status::WaitingForYou), by status alone.
/// Background tasks are not looked at, unlike in [`members_at_work`].
pub(super) fn closing_stops(sessions: &Sessions, project: &ProjectId) -> Vec<SessionId> {
    sessions
        .of(project)
        .filter(|session| matches!(session.status, Status::Running | Status::WaitingForYou))
        .map(|session| session.id.clone())
        .collect()
}

/// The members of `family` that are [at work](at_work), `background` telling how many
/// background tasks a session's agent runs, in the order of the session list.
pub(super) fn members_at_work(
    sessions: &Sessions,
    family: &[SessionId],
    background: impl Fn(&SessionId) -> usize,
) -> Vec<SessionId> {
    sessions
        .all()
        .iter()
        .filter(|member| {
            family.contains(&member.id) && at_work(member.status, background(&member.id))
        })
        .map(|member| member.id.clone())
        .collect()
}

/// What a confirmation shows of a family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FamilySummary {
    /// The status shown for the top session.
    pub(super) status: Status,
    /// Whether any member, the top included, is at work, so archiving or deleting stops it.
    pub(super) stops: bool,
    /// How many sessions are below the top, at any depth.
    pub(super) children: usize,
}

/// What a confirmation shows of the family of `top`, `background` telling how many background
/// tasks a session's agent runs. A member is at work when it exists and is [at work](at_work).
/// The top shows [`Running`](Status::Running) when it is [`Done`](Status::Done) and a member
/// below it is at work, else its own status; the family stops something when any member, the
/// top included, is at work; `children` counts the members below the top, none for a family of
/// the top alone.
pub(super) fn summary_work(
    sessions: &Sessions,
    top: &Session,
    background: impl Fn(&SessionId) -> usize,
) -> FamilySummary {
    let family = sessions.family(&top.id);
    let active = |member: &SessionId| {
        sessions
            .get(member)
            .is_some_and(|found| at_work(found.status, background(member)))
    };
    let below_is_active = family.iter().skip(1).any(active);
    FamilySummary {
        status: if top.status == Status::Done && below_is_active {
            Status::Running
        } else {
            top.status
        },
        stops: family.iter().any(active),
        children: family.len().saturating_sub(1),
    }
}

/// What the archive and delete confirmations show of the top-level session `top`, a session of
/// `project`: its id, title, project name and whether it is an orchestrator, what its family
/// does as [`summary_work`] tells, and the background tasks its own agent runs, `background`
/// telling how many a session's agent runs. It offers nothing to remove from git.
pub(super) fn summary(
    sessions: &Sessions,
    top: &Session,
    project: &Project,
    background: impl Fn(&SessionId) -> usize,
) -> SessionSummary {
    let work = summary_work(sessions, top, &background);
    SessionSummary {
        id: top.id.clone(),
        title: top.title.clone(),
        project: project.name.clone(),
        orchestrator: top.role.is_orchestrator(),
        children: work.children,
        status: work.status,
        background: background(&top.id),
        stops: work.stops,
        cleanup: Vec::new(),
    }
}
