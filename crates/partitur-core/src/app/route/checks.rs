//! Routes the checks of an orchestrator's commands: builds the check of a command the allowlist
//! did not pass, hands it and the checkers' events to [`Checkers`] with the time, performs the
//! effects it returns on the backend, and decides the waiting request on the outcome.
//!
//! A command to check names the backend and model of the `command_check_model` setting, a backend
//! of the machine the orchestrator runs on, where its checker runs too. When no backend configured
//! there has that name, or the project's `backends` setting does not allow it, the check is
//! unavailable: the request is asked of the user, and the orchestrator is told so once until the
//! error changes, a check goes ahead or it is closed. Any other command waits, as a request whose
//! paths are resolved does: nothing grants it until the verdict, but it may be rejected or
//! cancelled, and a turn's end settles it as any other request.
//!
//! It waits first for the files port to read the configuration files that name the free folders,
//! the ones an edit is allowed in too ([`free_folders`]); one that cannot be read counts as
//! absent. Then the checker is told the command, the orchestrator's folder, the folders that must
//! not change (that folder, the project's repositories and the worktrees of the orchestrator's
//! children) and the free folders. A command that could break out of the checker's prompt is asked
//! of the user without a check.
//!
//! What a check came to is recorded in the orchestrator's transcript before its request is
//! decided, an unavailable checker as a failed check. A command the allowlist passed, or one no
//! model judges, has no such record.
//!
//! A verdict that the command writes rejects the request and tells the user why in the
//! orchestrator's transcript. A verdict that it does not write decides it as any request of the
//! orchestrator: allowed with auto-allow, else asked. An unsure verdict, and a check that came
//! to no verdict, asks it of the user, and auto-allow turned on later leaves it waiting. A
//! verdict on a request that no longer waits
//! for one (the user answered it, it lapsed, or the orchestrator was deleted) changes nothing.
//! The checker's own permission requests are rejected. A checker that is unavailable tells the
//! orchestrator so while it exists. A request settled without its verdict is withdrawn from its
//! checker's queue. Closing a project closes its orchestrators' checkers and asks the user
//! about the requests that waited for their verdicts. A create, model switch or prompt the
//! backend refuses fails the checker; a refused cancel, close or rejection is ignored.
//!
//! [`Checkers`]: crate::app::checkers::Checkers

use crate::app::checkers::{
    CheckRequest, CheckerEffect, disallowed_backend_error, no_backend_error, protected_folders,
    unavailable_notice,
};
use crate::app::permissions::{PendingCheck, PermissionCall, rejecting_option};
use crate::app::{App, AppError, FilesAnswers};
use crate::backend::{BackendEvent, PermissionOption, PromptContent, SessionSetup};
use crate::command_check::{CheckFacts, CheckModel, CheckOutcome, CommandVerdict, check_prompt};
use crate::files::FilesRequestId;
use crate::ids::{PermissionId, ProjectId, SessionId};
use crate::machine_path::MachinePath;
use crate::orchestrator::{PathDecision, command_denial_notice, config_context, free_folders};
use crate::proposal_settings::configured_backend;
use crate::record::TranscriptRecord;
use crate::session::Status;
use crate::tool_call::ToolRole;

impl App {
    /// Whether a check of a command runs or waits, so the UI ticks often enough for its
    /// timeout.
    #[must_use]
    pub fn checks_pending(&self) -> bool {
        self.checkers.pending()
    }

    /// Starts the check of the command `command` of `session`'s request `permission` for `call`,
    /// offering `options`, with `model`, as [the module](self) describes: the request waits, and
    /// the free folders are read, which [`check_folders_read`](Self::check_folders_read) goes on
    /// with.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session is gone, and the first error of
    /// performing the checkers' effects.
    pub(in crate::app) fn check_command(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
        command: String,
        model: &CheckModel,
    ) -> Result<(), AppError> {
        let found = self.session(session)?;
        let machine = self.sessions.machine_of(&found.project);
        let configured = self.settings.backends(machine);
        let usable = match configured_backend(configured, &model.backend) {
            None => Err(no_backend_error(&model.backend)),
            Some(info) if !self.settings.project_allows(&found.project, machine, info) => {
                Err(disallowed_backend_error(&model.backend))
            }
            Some(info) => Ok(info.id.clone()),
        };
        let backend = match usable {
            Ok(backend) => backend,
            Err(error) => {
                let told = self.checkers.unusable(session, error);
                self.perform_checkers(told)?;
                self.record_check(session, permission, &CheckOutcome::Failed)?;
                return self.ask_of_user(session, permission, call, options);
            }
        };
        let check = PendingCheck {
            command,
            backend,
            model: model.model.clone(),
            cwd: self.session(session)?.cwd.clone(),
        };
        let ask = self.permissions.check_command(
            session,
            permission,
            call,
            options,
            check,
            &mut self.ids,
        );
        self.perform_files([ask]);
        Ok(())
    }

    /// Queues the check that waited for `request` at its orchestrator's checker, now that the
    /// `answers` tell which folders are free. A command that cannot be put into the prompt is
    /// asked of the user. Answers no check waits for change nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] or [`AppError::UnknownProject`] when the session or
    /// its project is gone, and the first error of performing the checkers' effects.
    pub(in crate::app) fn check_folders_read(
        &mut self,
        request: FilesRequestId,
        answers: FilesAnswers,
    ) -> Result<(), AppError> {
        let Some((session, permission, check)) = self.permissions.folders_read(request) else {
            return Ok(());
        };
        let protected = protected_folders(
            &check.cwd,
            &self.project(&self.session(&session)?.project)?.repositories,
            &self.sessions.child_worktrees(&session),
        );
        let free: Vec<MachinePath> = free_folders(&config_context(answers))
            .iter()
            .map(|folder| check.cwd.join(folder))
            .collect();
        let facts = CheckFacts {
            command: &check.command,
            folder: &check.cwd,
            protected: &protected,
            free: &free,
        };
        let Some(prompt) = check_prompt(&facts) else {
            return self.command_checked(&session, permission, &CheckOutcome::NotSent);
        };
        let request = CheckRequest {
            orchestrator: session,
            permission,
            backend: check.backend,
            model: check.model,
            cwd: check.cwd,
            prompt,
        };
        let now = self.clock.now();
        let effects = self.checkers.check(request, now, &mut self.ids);
        self.perform_checkers(effects)
    }

    /// Asks the user about `session`'s request `permission` for `call`, offering `options`, as
    /// a request only the user may grant, and the session waits for you.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session is gone.
    pub(in crate::app) fn ask_of_user(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
    ) -> Result<(), AppError> {
        self.permissions
            .asked_of_user(session, permission, options, call.title);
        self.set_status(session.clone(), Status::WaitingForYou)
    }

    /// Applies `event` of a checker, as [`Checkers`](crate::app::checkers::Checkers)
    /// describes; the event of a checker closed or dropped changes nothing.
    ///
    /// # Errors
    ///
    /// Returns the first error of performing the checkers' effects.
    pub(in crate::app) fn checker_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        let now = self.clock.now();
        let effects = self.checkers.event(event, now);
        self.perform_checkers(effects)
    }

    /// Times out the checks that ran too long.
    pub(in crate::app) fn tick_checks(&mut self) {
        let now = self.clock.now();
        let effects = self.checkers.tick(now);
        // A tick only cancels, closes and asks: a check that timed out or whose checker failed
        // is asked of the user, with a notice in its orchestrator, which exists while its
        // checker does. None of that fails, and `tick` has no way to report it if it did.
        let _ = self.perform_checkers(effects);
    }

    /// Closes the checker of `orchestrator`, if it has one.
    pub(in crate::app) fn close_checker(&mut self, orchestrator: &SessionId) {
        let effects = self.checkers.close(orchestrator);
        // `close` returns only the close of the checker's session, whose refusal is ignored.
        let _ = self.perform_checkers(effects);
    }

    /// Closes the checkers of the sessions of `project` and asks the user about each request
    /// that waited for a verdict of one, so none of them waits for good. An error asking one
    /// leaves the others to be closed and asked all the same.
    ///
    /// # Errors
    ///
    /// Returns the first error of asking a request: [`AppError::UnknownSession`] when its
    /// session is gone.
    pub(in crate::app) fn close_checkers_of(
        &mut self,
        project: &ProjectId,
    ) -> Result<(), AppError> {
        let sessions: Vec<SessionId> = self
            .sessions
            .all()
            .iter()
            .filter(|session| &session.project == project)
            .map(|session| session.id.clone())
            .collect();
        let mut outcome = Ok(());
        for session in sessions {
            self.close_checker(&session);
            for permission in self.permissions.checking_of(&session) {
                let asked = self.command_checked(&session, permission, &CheckOutcome::Failed);
                // The first error is kept, and the other requests are asked all the same.
                outcome = outcome.and(asked);
            }
        }
        outcome
    }

    /// Performs each effect of the checkers, in order, as [the module](self) describes, and
    /// hands a refused create, model switch or prompt back to the checkers, performing what
    /// they return.
    ///
    /// # Errors
    ///
    /// Returns the first error of deciding a request on a verdict; every effect is performed
    /// regardless.
    fn perform_checkers(&mut self, effects: Vec<CheckerEffect>) -> Result<(), AppError> {
        let mut first_error = None;
        let mut pending = std::collections::VecDeque::from(effects);
        while let Some(effect) = pending.pop_front() {
            let queued = match &effect {
                CheckerEffect::Start {
                    request,
                    session,
                    backend,
                    cwd,
                } => self.backend.new_session(
                    *request,
                    session.clone(),
                    backend,
                    cwd,
                    SessionSetup {
                        role: ToolRole::Checker,
                        instructions: String::new(),
                    },
                ),
                CheckerEffect::SetModel {
                    session,
                    option,
                    value,
                } => self.backend.set_config(session.clone(), option, value),
                CheckerEffect::Prompt { session, text } => self
                    .backend
                    .prompt(session.clone(), vec![PromptContent::Text(text.clone())]),
                CheckerEffect::Cancel { session } => {
                    self.backend.cancel(session.clone()).ok();
                    Ok(())
                }
                CheckerEffect::Close { session } => {
                    self.backend.close_session(session.clone()).ok();
                    Ok(())
                }
                CheckerEffect::Reject {
                    session,
                    permission,
                    options,
                } => {
                    let option = rejecting_option(options);
                    self.backend
                        .respond_permission(session.clone(), *permission, option.into())
                        .ok();
                    Ok(())
                }
                CheckerEffect::Decided {
                    orchestrator,
                    permission,
                    outcome,
                } => {
                    if let Err(error) = self.command_checked(orchestrator, *permission, outcome) {
                        first_error.get_or_insert(error);
                    }
                    Ok(())
                }
                CheckerEffect::Unavailable {
                    orchestrator,
                    error,
                } => {
                    if self.sessions.get(orchestrator).is_some() {
                        let notice = TranscriptRecord::Notice(unavailable_notice(error));
                        if let Err(error) = self.apply_update(orchestrator, &notice) {
                            first_error.get_or_insert(error);
                        }
                    }
                    Ok(())
                }
            };
            if let Err(error) = queued {
                pending.extend(self.checkers.refused(&effect, error.to_string()));
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Keeps the `outcome` of the check of `session`'s request `permission` in its transcript.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session is gone.
    fn record_check(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        outcome: &CheckOutcome,
    ) -> Result<(), AppError> {
        let checked = TranscriptRecord::CommandChecked {
            id: permission,
            outcome: outcome.clone(),
        };
        self.apply_update(session, &checked)
    }

    /// Records the `outcome` and decides `orchestrator`'s request `permission` on it, as [the module](self)
    /// describes; a request that no longer waits for one changes nothing.
    ///
    /// # Errors
    ///
    /// As [`answer_permission`](Self::answer_permission).
    fn command_checked(
        &mut self,
        orchestrator: &SessionId,
        permission: PermissionId,
        outcome: &CheckOutcome,
    ) -> Result<(), AppError> {
        let Some((call, options)) = self.permissions.checked(orchestrator, permission) else {
            return Ok(());
        };
        self.record_check(orchestrator, permission, outcome)?;
        match outcome {
            CheckOutcome::Judged {
                verdict: CommandVerdict::Writes,
                reason,
            } => {
                let option = rejecting_option(&options);
                self.permissions.held(orchestrator, permission, options);
                self.answer_permission(orchestrator.clone(), permission, option)?;
                let notice = command_denial_notice(&call.title, reason.as_str());
                self.apply_update(orchestrator, &TranscriptRecord::Notice(notice))
            }
            CheckOutcome::Judged {
                verdict: CommandVerdict::NoWrites,
                ..
            } => {
                let decision = PathDecision::default();
                self.permission_decided(orchestrator, permission, &call, options, true, decision)
            }
            CheckOutcome::Judged {
                verdict: CommandVerdict::Unsure,
                ..
            }
            | CheckOutcome::TimedOut
            | CheckOutcome::Unreadable
            | CheckOutcome::Failed
            | CheckOutcome::NotSent => self.ask_of_user(orchestrator, permission, call, options),
        }
    }
}

#[cfg(test)]
mod tests;
