//! Deciding an orchestrator's permission requests on what the files port found about the
//! paths they name.
//!
//! An orchestrator's read or edit that names paths is decided on where those paths really
//! lead: a read inside its children's worktrees is allowed without asking, and an edit inside
//! its workflow folders is not denied. Resolving them would wait on the disk, so the request
//! asks the files port in the background, in one request that resolves every path the
//! decision looks at and reads the workflow modules' configuration files in the working
//! folder, which name BMAD's output folder as it is when the call is made.
//!
//! Until the answer arrives the request waits, as it would for the user, but nothing grants
//! it: an answer that allows it is ignored, and so is turning on auto-allow, which the
//! decision reads when the answer comes. It can still be cancelled, and the end of its turn
//! keeps, cancels or lapses it like any other request. The answer then decides it exactly as
//! the check of the same facts always did: allowed, denied for the orchestrator, or asked. A
//! resolution that failed resolves nothing, so the request is decided as one whose paths
//! cannot be resolved. An answer for a request that was answered, lapsed or whose session was
//! deleted meanwhile is dropped.

use crate::app::permissions::PermissionCall;
use crate::app::{App, AppError};
use crate::backend::PermissionOption;
use crate::files::{FilesAnswer, FilesError, FilesRequestId};
use crate::ids::{PermissionId, SessionId};
use crate::orchestrator::PathCheck;

impl App {
    /// Keeps the request `permission` of `session` for `call`, offering `options`, waiting
    /// while the files port answers what `check` needs, as the [module](self) describes.
    pub(in crate::app) fn resolve_paths(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
        check: PathCheck,
    ) {
        let ask =
            self.permissions
                .resolve(session, permission, call, options, check, &mut self.ids);
        self.perform_files([ask]);
    }

    /// Decides the permission request that waits for `request` on its `answers`, and returns
    /// `None`; answers no request waits for are returned back untouched.
    ///
    /// # Errors
    ///
    /// As [`answer_permission`](Self::answer_permission), and [`AppError::UnknownSession`]
    /// when the session is gone.
    pub(in crate::app) fn paths_resolved(
        &mut self,
        request: FilesRequestId,
        answers: Vec<Result<FilesAnswer, FilesError>>,
    ) -> Result<Option<Vec<Result<FilesAnswer, FilesError>>>, AppError> {
        let Some(resolved) = self.permissions.resolved(request) else {
            return Ok(Some(answers));
        };
        let decision = resolved.check.decide(answers);
        // Only an orchestrator's request waits for its paths (`path_check`).
        self.permission_decided(
            &resolved.session,
            resolved.permission,
            &resolved.call,
            resolved.options,
            true,
            decision,
        )?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
