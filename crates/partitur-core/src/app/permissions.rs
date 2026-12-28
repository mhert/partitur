//! The permission requests waiting for an answer.
//!
//! A request of a session waits, under its session and its id, with the options it offers,
//! until it is answered, lapses or its session is forgotten. Partitur answers some at once:
//! they wait only for that answer. The others wait for the user and are listed in the order
//! they arrived, with their titles. An orchestrator's request that names paths waits for the
//! files port to resolve them first: [`Permissions::resolve`] draws the id of that request
//! from [`Ids`] and returns it with the check's queries as a [`FilesAsk`], and
//! [`Permissions::resolved`] finds the request again by that id. Until then nothing grants
//! it: only a rejection or a cancel may answer it. An orchestrator's command a checker judges
//! waits the same way: [`Permissions::check_command`] returns the [`FilesAsk`] that reads which
//! folders are free, [`Permissions::folders_read`] hands the check out once that is answered,
//! and the request goes on waiting until [`Permissions::checked`] takes it for the outcome.
//!
//! What happens to a new request is a rule without state: [`own_tool`] finds the option that
//! allows a Partitur tool at once, [`path_check`] tells whose paths wait for the files port,
//! [`command_step`] tells what happens to an orchestrator's command (the allowlist passes it,
//! the model judges it or the user decides), and [`verdict`] decides any other request on the
//! facts the router gathers. A command the allowlist did not pass is kept as one only the user
//! may grant ([`Permissions::asked_of_user`]), which turning auto-allow on leaves waiting. An
//! orchestrator's execute request offers no option that allows always
//! ([`drop_lasting_grants`]), so every command it runs is granted one at a time.
//!
//! [`Permissions`] also keeps the status a session returns to once none of its requests
//! waits: the one its turn's end gave it, or the one it had when a request arrived outside a
//! turn. None is kept while the requests belong to a running turn. Kept in memory only: after
//! a restart no request waits. What that status leads to is a rule without state too:
//! [`after_last_answer`] once the last request is answered, [`after_close`] once the
//! connection to the agent closed. The two differ when no status is kept. A request that lapses
//! is recorded as [`lapsed`].

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::files_ask::FilesAsk;
use super::ids::{FilesOwner, Ids};
use super::sessions::Sessions;
use crate::backend::{AgentUpdate, PermissionKind, PermissionOption, ToolKind};
use crate::command_check::{AllowedCommands, CheckModel, passes};
use crate::files::FilesRequestId;
use crate::ids::{BackendId, PermissionId, PermissionOptionId, SessionId};
use crate::machine_path::MachinePath;
use crate::orchestrator::{PathCheck, PathDecision, config_queries, denial_notice, restrained};
use crate::record::TranscriptRecord;
use crate::session::{Session, Status};
use crate::transcript::Transcript;
use crate::view_model::{ChildPermission, scope_label};

/// The tool call a permission request is about.
#[derive(Debug)]
pub(super) struct PermissionCall {
    /// Human-readable summary of the call.
    pub(super) title: String,
    /// What the call does.
    pub(super) kind: ToolKind,
    /// Whether the tool belongs to Partitur's own tool server.
    pub(super) partitur_tool: bool,
    /// The paths the call is about.
    pub(super) locations: Vec<PathBuf>,
    /// The shell command the call runs, when it is one and the agent sent it.
    pub(super) command: Option<String>,
}

/// What happens to an orchestrator's execute request before [`verdict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CommandStep {
    /// The allowlist reads it as not writing: [`verdict`] decides it like a read.
    Passes,
    /// The model judges it.
    Check {
        /// The command text.
        command: String,
        /// The model that judges it.
        model: CheckModel,
    },
    /// The user decides: no command text, or no model.
    Ask,
}

/// What happens to the orchestrator's execute request for `call`: it passes when the
/// `allowed` patterns and the built-in read-only commands read it as not writing, else the
/// `model` judges it, and the user decides when it has no command text or there is no model.
pub(super) fn command_step(
    call: &PermissionCall,
    allowed: &AllowedCommands,
    model: Option<CheckModel>,
) -> CommandStep {
    let Some(command) = call.command.clone() else {
        return CommandStep::Ask;
    };
    if passes(&command, allowed) {
        return CommandStep::Passes;
    }
    match model {
        Some(model) => CommandStep::Check { command, model },
        None => CommandStep::Ask,
    }
}

/// A permission request of an orchestrator waiting for the paths it names to be resolved.
#[derive(Debug)]
struct Resolving {
    /// The request to the files port; only its answer decides.
    request: FilesRequestId,
    /// The tool call the permission is asked for.
    call: PermissionCall,
    /// What the decision looks at.
    check: PathCheck,
}

/// A request whose paths the files port answered, taken off the waiting ones to be decided.
#[derive(Debug)]
pub(super) struct Resolved {
    /// The session that asked.
    pub(super) session: SessionId,
    /// The request.
    pub(super) permission: PermissionId,
    /// The tool call the permission is asked for.
    pub(super) call: PermissionCall,
    /// The options the request offers.
    pub(super) options: Vec<PermissionOption>,
    /// What the decision looks at.
    pub(super) check: PathCheck,
}

/// The check of an orchestrator's command that waits for the free folders to be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingCheck {
    /// The command to judge.
    pub(super) command: String,
    /// The backend the checker runs on.
    pub(super) backend: BackendId,
    /// The model that judges it.
    pub(super) model: String,
    /// The orchestrator's working folder.
    pub(super) cwd: MachinePath,
}

/// A request whose command a checker judges.
#[derive(Debug)]
struct Checking {
    /// The tool call the permission is asked for.
    call: PermissionCall,
    /// The check and the request to the files port it waits for, until that is answered.
    pending: Option<(FilesRequestId, PendingCheck)>,
}

/// A request that waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Asked<'a> {
    /// The session that asked.
    pub(super) session: &'a SessionId,
    /// The request.
    pub(super) permission: PermissionId,
    /// Its title.
    pub(super) title: &'a str,
    /// The options it offers.
    pub(super) options: &'a [PermissionOption],
}

/// The permission requests waiting for an answer, and the status each session returns to once
/// none of them waits.
#[derive(Debug, Default)]
pub(super) struct Permissions {
    /// Every waiting request, by session and request, with the options it offers.
    waiting: HashMap<(SessionId, PermissionId), Vec<PermissionOption>>,
    /// The requests of `waiting` that wait for the user, in the order they arrived, with
    /// their titles; a request Partitur answers at once never joins them.
    asked: Vec<(SessionId, PermissionId, String)>,
    /// The requests of `waiting` whose decision waits for the files port to resolve the paths
    /// they name; none of them is granted until it is decided.
    resolving: HashMap<(SessionId, PermissionId), Resolving>,
    /// The status a session takes once none of its requests waits, kept only while requests
    /// that outlasted their turn's end or arrived outside a turn may wait.
    after: HashMap<SessionId, Status>,
    /// The requests of `waiting` that only the user may grant: an orchestrator's command the
    /// allowlist did not pass. Turning auto-allow on leaves them waiting.
    user_only: HashSet<(SessionId, PermissionId)>,
    /// The requests of `waiting` whose command a checker judges, the read of the free folders
    /// before it included; none of them is granted until the verdict.
    checking: HashMap<(SessionId, PermissionId), Checking>,
}

impl Permissions {
    /// Keeps the request `permission` of `session`, offering `options`, waiting for an answer
    /// Partitur gives at once.
    pub(super) fn held(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        options: Vec<PermissionOption>,
    ) {
        self.waiting.insert((session.clone(), permission), options);
    }

    /// Keeps the request `permission` of `session`, offering `options` and titled `title`,
    /// waiting for the user, last in arrival order.
    pub(super) fn asked(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        options: Vec<PermissionOption>,
        title: String,
    ) {
        self.held(session, permission, options);
        self.asked.push((session.clone(), permission, title));
    }

    /// Like [`asked`](Self::asked), but only the user may grant it: turning auto-allow on
    /// leaves it waiting.
    pub(super) fn asked_of_user(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        options: Vec<PermissionOption>,
        title: String,
    ) {
        self.asked(session, permission, options, title);
        self.user_only.insert((session.clone(), permission));
    }

    /// Keeps the request `permission` of `session` for `call`, offering `options`, waiting
    /// for the paths `check` needs, and returns the request that asks the files port for them,
    /// under an id drawn for [`FilesOwner::Paths`].
    pub(super) fn resolve(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
        check: PathCheck,
        ids: &mut Ids,
    ) -> FilesAsk {
        let request = ids.files(FilesOwner::Paths);
        let queries = check.queries();
        let key = (session.clone(), permission);
        self.waiting.insert(key.clone(), options);
        self.resolving.insert(
            key,
            Resolving {
                request,
                call,
                check,
            },
        );
        FilesAsk { request, queries }
    }

    /// Takes the request that waited for the files `request` off the waiting and the
    /// resolving ones, to be decided; `None` when none waits for it. A request being resolved
    /// always waits too: every insert into the resolving ones inserts into the waiting ones,
    /// and every removal from the waiting ones removes from the resolving ones, so a request
    /// resolving without waiting cannot arise.
    pub(super) fn resolved(&mut self, request: FilesRequestId) -> Option<Resolved> {
        let key = self
            .resolving
            .iter()
            .find(|(_, resolving)| resolving.request == request)
            .map(|(key, _)| key.clone())?;
        let resolving = self.resolving.remove(&key)?;
        let options = self.waiting.remove(&key)?;
        let (session, permission) = key;
        Some(Resolved {
            session,
            permission,
            call: resolving.call,
            options,
            check: resolving.check,
        })
    }

    /// Keeps the request `permission` of `session` for `call`, offering `options`, waiting
    /// for a checker's verdict on its command, and returns the request that reads the
    /// configuration files naming the free folders `check` needs first, under an id drawn for
    /// [`FilesOwner::CheckFolders`].
    pub(super) fn check_command(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
        check: PendingCheck,
        ids: &mut Ids,
    ) -> FilesAsk {
        let request = ids.files(FilesOwner::CheckFolders);
        let queries = config_queries(&check.cwd);
        let key = (session.clone(), permission);
        self.waiting.insert(key.clone(), options);
        self.checking.insert(
            key,
            Checking {
                call,
                pending: Some((request, check)),
            },
        );
        FilesAsk { request, queries }
    }

    /// Hands out the check that waited for the files `request`, with its session and request,
    /// which goes on waiting for the verdict; `None` when none waits for it any more: it was
    /// answered, lapsed or its session forgotten.
    pub(super) fn folders_read(
        &mut self,
        request: FilesRequestId,
    ) -> Option<(SessionId, PermissionId, PendingCheck)> {
        self.checking
            .iter_mut()
            .find_map(|((session, permission), checking)| {
                let (_, check) = checking.pending.take_if(|(asked, _)| *asked == request)?;
                Some((session.clone(), *permission, check))
            })
    }

    /// Takes the request `permission` of `session` that waited for a checker's verdict off
    /// the waiting and the checking ones, to be decided, with its call and options; `None`
    /// when it no longer waits for one: it was answered, lapsed or its session forgotten. A
    /// request being checked always waits too, as one being resolved does.
    pub(super) fn checked(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
    ) -> Option<(PermissionCall, Vec<PermissionOption>)> {
        let key = (session.clone(), permission);
        let Checking { call, .. } = self.checking.remove(&key)?;
        let options = self.waiting.remove(&key)?;
        Some((call, options))
    }

    /// Takes the request `permission` of `session` off the waiting ones, the resolving and
    /// checking ones and the ones asked of the user.
    pub(super) fn answered(&mut self, session: &SessionId, permission: PermissionId) {
        let key = (session.clone(), permission);
        self.waiting.remove(&key);
        self.resolving.remove(&key);
        self.checking.remove(&key);
        self.user_only.remove(&key);
        self.asked
            .retain(|(asked, id, _)| (asked, *id) != (session, permission));
    }

    /// Remembers `status` as the one `session` returns to, unless one is remembered: a
    /// request arrived outside a turn.
    pub(super) fn outside_turn(&mut self, session: &SessionId, status: Status) {
        self.after.entry(session.clone()).or_insert(status);
    }

    /// Remembers `status` as the one `session` returns to, replacing an earlier one: its
    /// requests outlasted the end of its turn.
    pub(super) fn outlast(&mut self, session: &SessionId, status: Status) {
        self.after.insert(session.clone(), status);
    }

    /// Takes the status `session` returns to, `None` when its requests belong to a running
    /// turn.
    pub(super) fn returned(&mut self, session: &SessionId) -> Option<Status> {
        self.after.remove(session)
    }

    /// Forgets the status `session` returns to: its requests belong to the turn that started,
    /// or lapse.
    pub(super) fn turn_started(&mut self, session: &SessionId) {
        self.after.remove(session);
    }

    /// Drops every request of `session` and the status it returns to.
    pub(super) fn forget(&mut self, session: &SessionId) {
        self.waiting.retain(|(waiting, _), _| waiting != session);
        self.asked.retain(|(asked, _, _)| asked != session);
        self.resolving
            .retain(|(resolving, _), _| resolving != session);
        self.checking.retain(|(checking, _), _| checking != session);
        self.user_only.retain(|(held, _)| held != session);
        self.after.remove(session);
    }

    /// The waiting requests of `session` that auto-allow may grant, oldest by id, with their
    /// options: [`of`](Self::of) without those only the user may grant.
    pub(super) fn grantable_of(
        &self,
        session: &SessionId,
    ) -> Vec<(PermissionId, Vec<PermissionOption>)> {
        let mut waiting = self.of(session);
        waiting.retain(|(permission, _)| !self.user_only.contains(&(session.clone(), *permission)));
        waiting
    }

    /// Whether a request of `session` waits for an answer.
    pub(super) fn any_of(&self, session: &SessionId) -> bool {
        self.waiting.keys().any(|(waiting, _)| waiting == session)
    }

    /// Whether the request `permission` of `session` may be answered with `option`: it waits,
    /// and while its paths are being resolved or its command checked `option` is none or
    /// rejects the call.
    pub(super) fn may_answer(
        &self,
        session: &SessionId,
        permission: PermissionId,
        option: Option<&PermissionOptionId>,
    ) -> bool {
        let key = (session.clone(), permission);
        let Some(options) = self.waiting.get(&key) else {
            return false;
        };
        !((self.resolving.contains_key(&key) || self.checking.contains_key(&key))
            && option.is_some_and(|chosen| !rejects(options, chosen)))
    }

    /// The waiting requests of `session`, oldest first by id, with their options.
    pub(super) fn of(&self, session: &SessionId) -> Vec<(PermissionId, Vec<PermissionOption>)> {
        let mut waiting: Vec<_> = self
            .waiting
            .iter()
            .filter(|((waiting, _), _)| waiting == session)
            .map(|((_, permission), options)| (*permission, options.clone()))
            .collect();
        waiting.sort_by_key(|(permission, _)| permission.0);
        waiting
    }

    /// The requests of `session` whose paths are being resolved, oldest first by id.
    pub(super) fn resolving_of(&self, session: &SessionId) -> Vec<PermissionId> {
        let mut resolving: Vec<PermissionId> = self
            .resolving
            .keys()
            .filter(|(resolving, _)| resolving == session)
            .map(|(_, permission)| *permission)
            .collect();
        resolving.sort_by_key(|permission| permission.0);
        resolving
    }

    /// The requests of `session` whose command a checker judges, oldest first by id.
    pub(super) fn checking_of(&self, session: &SessionId) -> Vec<PermissionId> {
        let mut checking: Vec<PermissionId> = self
            .checking
            .keys()
            .filter(|(checking, _)| checking == session)
            .map(|(_, permission)| *permission)
            .collect();
        checking.sort_by_key(|permission| permission.0);
        checking
    }

    /// The requests of every session that wait for the user, in the order they arrived; one
    /// that no longer waits is left out.
    pub(super) fn asked_of_all(&self) -> impl Iterator<Item = Asked<'_>> {
        self.asked
            .iter()
            .filter_map(|(session, permission, title)| {
                let options = self.waiting.get(&(session.clone(), *permission))?;
                Some(Asked {
                    session,
                    permission: *permission,
                    title,
                    options,
                })
            })
    }

    /// The requests of the direct children of `orchestrator` among `sessions` that wait for
    /// the user, in the order they arrived, each with the [label](scope_label) of the child's
    /// repository, the request's title and its options. A request of a session `sessions` does
    /// not hold, or of one whose project it does not hold, is left out.
    pub(super) fn of_children(
        &self,
        sessions: &Sessions,
        orchestrator: &SessionId,
    ) -> Vec<ChildPermission> {
        self.asked_of_all()
            .filter_map(|asked| {
                let session = sessions.get(asked.session)?;
                if session.role.parent() != Some(orchestrator) {
                    return None;
                }
                let project = sessions.project(&session.project)?;
                Some(ChildPermission {
                    child: asked.session.clone(),
                    repository: scope_label(project, &session.scope),
                    permission: asked.permission,
                    title: asked.title.to_owned(),
                    options: asked.options.to_vec(),
                })
            })
            .collect()
    }

    /// The title of the first request of `session` that waits for the user.
    pub(super) fn asked_title(&self, session: &SessionId) -> Option<&str> {
        self.asked
            .iter()
            .find(|(asked, _, _)| asked == session)
            .map(|(_, _, title)| title.as_str())
    }

    /// Whether a status is remembered for `session` to return to: its requests outlasted
    /// their turn's end or arrived outside a turn.
    pub(super) fn outlasted(&self, session: &SessionId) -> bool {
        self.after.contains_key(session)
    }

    /// The requests `transcript`, the loaded history of `session`, holds unanswered that no
    /// longer wait here, in the order the history asked them: a quit left them unanswered.
    pub(super) fn stale_in(
        &self,
        session: &SessionId,
        transcript: &Transcript,
    ) -> Vec<PermissionId> {
        transcript
            .unanswered_permissions()
            .filter(|permission| !self.waiting.contains_key(&(session.clone(), *permission)))
            .collect()
    }

    /// Whether anything here still mentions `session`.
    #[cfg(test)]
    pub(super) fn holds(&self, session: &SessionId) -> bool {
        self.any_of(session)
            || self.asked.iter().any(|(asked, _, _)| asked == session)
            || self
                .resolving
                .keys()
                .any(|(resolving, _)| resolving == session)
            || self
                .checking
                .keys()
                .any(|(checking, _)| checking == session)
            || self.after.contains_key(session)
    }
}

/// What the last answered permission request of a session leaves: the status it takes,
/// whether its pending settings apply and whether its next deferred prompt goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AfterAnswer {
    /// The status the session takes.
    pub(super) status: Status,
    /// Whether its pending settings apply.
    pub(super) apply_pending: bool,
    /// Whether its next deferred prompt goes out.
    pub(super) deliver: bool,
}

/// The record of a request `permission` that lapsed: answered with no option.
pub(super) fn lapsed(permission: PermissionId) -> TranscriptRecord {
    TranscriptRecord::PermissionAnswered {
        id: permission,
        option: None,
    }
}

/// What the last answered request of a session leaves, given the status it returns to,
/// `restored`, and whether its latest turn `was_stopped`. With a status returned to, the
/// requests outlasted their turn or came outside one: the session takes that status, its
/// pending settings apply and its next deferred prompt goes out unless the turn was stopped.
/// With none, the requests belonged to a running turn: the session runs again, and nothing
/// applies or goes out.
pub(super) fn after_last_answer(restored: Option<Status>, was_stopped: bool) -> AfterAnswer {
    AfterAnswer {
        status: restored.unwrap_or(Status::Running),
        apply_pending: restored.is_some(),
        deliver: restored.is_some() && !was_stopped,
    }
}

/// What a closed connection to the agent leaves a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AfterClose {
    /// Outside a turn with no status to return to: the session stays as it is.
    Unchanged,
    /// Outside a turn with a status to return to: the session takes `status`, its pending
    /// settings apply, then its next deferred prompt goes out when `deliver`.
    Restored {
        /// The status the session takes.
        status: Status,
        /// Whether its next deferred prompt goes out.
        deliver: bool,
    },
    /// In an open turn: the session fails, and the turn settles as failed.
    TurnFails,
}

/// What a closed connection leaves a session whose turn was `turn_open` when it closed, given
/// the status it returned to then, `restored`, and whether its latest turn `was_stopped`. An
/// open turn fails whatever is remembered. Outside one, a session with a status to return to
/// takes it, its pending settings apply and its next deferred prompt goes out unless the turn
/// was stopped, as after the [last answer](after_last_answer); one without stays as it is,
/// where the last answer sets it running.
pub(super) fn after_close(
    turn_open: bool,
    restored: Option<Status>,
    was_stopped: bool,
) -> AfterClose {
    if turn_open {
        return AfterClose::TurnFails;
    }
    match restored {
        None => AfterClose::Unchanged,
        Some(status) => AfterClose::Restored {
            status,
            deliver: !was_stopped,
        },
    }
}

/// The check of the paths `call` names, when `session` asked it and its decision waits for
/// the files port to resolve them: only an orchestrator's request is checked, against its
/// working folder and its children's worktrees `child_worktrees`, and only one that
/// [needs facts](PathCheck::needs_facts). `None` when the request is decided at once.
pub(super) fn path_check(
    session: &Session,
    call: &PermissionCall,
    child_worktrees: &[&MachinePath],
) -> Option<PathCheck> {
    if !session.role.is_orchestrator() {
        return None;
    }
    let check = PathCheck::new(call.kind, &call.locations, &session.cwd, child_worktrees);
    check.needs_facts().then_some(check)
}

/// What happens to a permission request that is not a Partitur tool allowed at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Partitur allows it at once with the option.
    Allow(PermissionOptionId),
    /// Partitur denies it at once with the option, none when no option rejects, and tells
    /// the user why with the notice.
    Deny {
        /// The option that rejects the call.
        option: Option<PermissionOptionId>,
        /// The notice for the session's transcript.
        notice: String,
    },
    /// It waits for the user.
    Ask,
}

/// The option that allows `call` at once because it is a tool of Partitur's own tool server;
/// `None` when it is none or no option allows it.
pub(super) fn own_tool(
    call: &PermissionCall,
    options: &[PermissionOption],
) -> Option<PermissionOptionId> {
    if call.partitur_tool {
        allowing_option(options)
    } else {
        None
    }
}

/// What happens to the request for `call`, offering `options`, of a session that is an
/// `orchestrator` or not and grants without asking when `auto_allow`, once what the call may
/// do is known as `decision`. Checked in this order: an orchestrator's read inside its
/// children's worktrees is allowed; an orchestrator's restrained call that is no Partitur
/// tool and does not edit only in its free folders is denied, with the
/// [`denial_notice`] of the restrained word and the call's title; a session that grants
/// without asking allows; everything else is asked. Each allowing needs an allowing option
/// and falls through to the next check without one. `decision` matters only for an
/// orchestrator.
pub(super) fn verdict(
    call: &PermissionCall,
    options: &[PermissionOption],
    orchestrator: bool,
    decision: PathDecision,
    auto_allow: bool,
) -> Verdict {
    if orchestrator {
        if decision.reads_in_worktrees
            && let Some(option) = allowing_option(options)
        {
            return Verdict::Allow(option);
        }
        if !call.partitur_tool
            && !decision.writes_in_free_folders
            && let Some(word) = restrained(call.kind)
        {
            return Verdict::Deny {
                option: rejecting_option(options),
                notice: denial_notice(word, &call.title),
            };
        }
    }
    if auto_allow && let Some(option) = allowing_option(options) {
        return Verdict::Allow(option);
    }
    Verdict::Ask
}

/// Takes the options that allow always off `update` when it is an `orchestrator`'s execute
/// request that is no Partitur tool, so that neither the user, auto-allow nor a checker's
/// verdict can grant it for good: the agent would remember such a grant as a rule and run
/// later commands it matches, writing ones among them, without asking Partitur. Any other
/// update is left as it is.
pub(super) fn drop_lasting_grants(update: &mut AgentUpdate, orchestrator: bool) {
    if let AgentUpdate::PermissionRequested {
        kind: ToolKind::Execute,
        partitur_tool: false,
        options,
        ..
    } = update
        && orchestrator
    {
        options.retain(|option| option.kind != PermissionKind::AllowAlways);
    }
}

/// The option an auto-allowing session answers with: the first that allows once, else the
/// first that allows always.
pub(super) fn allowing_option(options: &[PermissionOption]) -> Option<PermissionOptionId> {
    first_option(
        options,
        [PermissionKind::AllowOnce, PermissionKind::AllowAlways],
    )
}

/// The option an orchestrator denies a restrained call with: the first that rejects once,
/// else the first that rejects always.
pub(super) fn rejecting_option(options: &[PermissionOption]) -> Option<PermissionOptionId> {
    first_option(
        options,
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways],
    )
}

/// The first option of the first of `kinds` that `options` offers.
fn first_option(
    options: &[PermissionOption],
    kinds: [PermissionKind; 2],
) -> Option<PermissionOptionId> {
    kinds
        .into_iter()
        .find_map(|kind| options.iter().find(|option| option.kind == kind))
        .map(|option| option.id.clone())
}

/// Whether `chosen` is one of the `options` that reject the call.
fn rejects(options: &[PermissionOption], chosen: &PermissionOptionId) -> bool {
    options.iter().any(|option| {
        option.id == *chosen
            && matches!(
                option.kind,
                PermissionKind::RejectOnce | PermissionKind::RejectAlways
            )
    })
}

#[cfg(test)]
mod tests;
