//! The host's side of one session: which command of the laptop goes to which method of the
//! backend, what is reported back, and the tool calls that wait for the laptop.
//!
//! Nothing here touches the connection. What is reported goes into a channel, from which the
//! session's stream is written, and stays in the order it was reported in.

use std::collections::HashMap;
use std::sync::Arc;

use partitur_core::{
    Backend, BackendError, BackendEvent, RequestId, SessionFailure, SessionId, ToolAnswer,
    ToolCall, ToolReply,
};
use tokio::sync::mpsc::UnboundedSender;

use crate::message::{CallId, SessionCommand, SessionReport};

/// The calls of one session that wait for the laptop.
#[derive(Debug, Default)]
struct Calls {
    /// The id the next call gets.
    next: u64,
    /// Where the answer to each call goes.
    waiting: HashMap<CallId, Arc<dyn ToolReply>>,
}

impl Calls {
    /// Keeps `reply` until its call is answered or abandoned, and names the call.
    fn add(&mut self, reply: Arc<dyn ToolReply>) -> CallId {
        let call = CallId(self.next);
        self.next += 1;
        self.waiting.insert(call, reply);
        call
    }

    /// Answers `call`. Returns `false` when it is unknown or was answered already.
    fn answer(&mut self, call: CallId, answer: ToolAnswer) -> bool {
        let Some(reply) = self.waiting.remove(&call) else {
            return false;
        };
        reply.send(answer);
        true
    }

    /// Takes out the calls whose agent waits no more, and names them in no particular order.
    fn abandoned(&mut self) -> Vec<CallId> {
        self.waiting
            .extract_if(|_, reply| !reply.is_waiting())
            .map(|(call, _)| call)
            .collect()
    }

    /// Whether any call waits for its answer.
    fn any(&self) -> bool {
        !self.waiting.is_empty()
    }
}

/// A session the laptop opened a stream for. It lasts as long as the connection, also over a
/// close and a new open of the session.
#[derive(Debug)]
pub(super) struct HostedSession {
    id: SessionId,
    reports: UnboundedSender<SessionReport>,
    calls: Calls,
}

impl HostedSession {
    /// The session `id`, whose stream is written from what `reports` takes.
    pub(super) fn new(id: SessionId, reports: UnboundedSender<SessionReport>) -> Self {
        Self {
            id,
            reports,
            calls: Calls::default(),
        }
    }

    /// Tells the laptop what the session's backend reported.
    pub(super) fn event(&self, event: BackendEvent) {
        self.report(SessionReport::Event(event));
    }

    /// Asks the laptop for the answer to `call`.
    pub(super) fn call(&mut self, call: ToolCall) {
        let id = self.calls.add(call.reply);
        self.report(SessionReport::Call {
            call: id,
            tool: call.tool,
        });
    }

    /// Whether a call waits for the laptop's answer.
    pub(super) fn waits(&self) -> bool {
        self.calls.any()
    }

    /// Tells the laptop which calls nobody waits for any more.
    pub(super) fn report_abandoned(&mut self) {
        for call in self.calls.abandoned() {
            self.report(SessionReport::Abandoned { call });
        }
    }

    /// Runs `command` on `backend`, or answers the call it names. A command the backend does not
    /// take ends nothing: an opening fails with its request, and any other is logged.
    pub(super) fn run(&mut self, command: SessionCommand, backend: &dyn Backend) {
        let id = self.id.clone();
        let queued = match command {
            SessionCommand::New {
                opening,
                request,
                backend: on,
                cwd,
                setup,
            } => {
                self.report(SessionReport::Opening(opening));
                let queued = backend.new_session(request, id, &on, &cwd, setup);
                return self.opened(request, queued);
            }
            SessionCommand::Load {
                opening,
                request,
                backend: on,
                backend_session,
                cwd,
                setup,
            } => {
                self.report(SessionReport::Opening(opening));
                let queued = backend.load_session(request, id, &on, &backend_session, &cwd, setup);
                return self.opened(request, queued);
            }
            SessionCommand::Prompt(content) => backend.prompt(id, content),
            SessionCommand::Cancel => backend.cancel(id),
            SessionCommand::Close => backend.close_session(id),
            SessionCommand::SetConfig { option, value } => backend.set_config(id, &option, &value),
            SessionCommand::RespondPermission { permission, option } => {
                backend.respond_permission(id, permission, option)
            }
            SessionCommand::Answer { call, answer } => {
                if !self.calls.answer(call, answer) {
                    tracing::debug!(session = %id, "an answer came for a call that does not wait");
                }
                return;
            }
        };
        if let Err(error) = queued {
            tracing::warn!(session = %self.id, %error, "the backend did not take a command");
        }
    }

    /// Reports the failure of an opening the backend did not take, which it reports itself for
    /// one it took.
    fn opened(&self, request: RequestId, queued: Result<(), BackendError>) {
        if let Err(error) = queued {
            self.event(BackendEvent::RequestFailed {
                request,
                session: self.id.clone(),
                error: SessionFailure::Internal(error.to_string()),
            });
        }
    }

    fn report(&self, report: SessionReport) {
        // Only the end of the connection stops the writing of the stream, and then nobody is left
        // to tell.
        let _ = self.reports.send(report);
    }
}

/// The session `event` is about.
pub(super) fn session_of(event: &BackendEvent) -> &SessionId {
    match event {
        BackendEvent::SessionCreated { session, .. }
        | BackendEvent::SessionLoaded { session, .. }
        | BackendEvent::Update { session, .. }
        | BackendEvent::SessionClosed { session, .. }
        | BackendEvent::RequestFailed { session, .. }
        | BackendEvent::ToolReported { session, .. } => session,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::testing::{Call, RecordingBackend, RecordingReply, at};
    use partitur_core::{
        AgentUpdate, BackendId, BackendSessionId, ConfigId, ConfigValueId, PartiturTool, PeerTool,
        PermissionId, PermissionOptionId, PromptContent, SessionSetup, ToolRole,
    };
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::message::OpeningId;

    #[test]
    fn a_call_is_answered_once() {
        let mut calls = Calls::default();
        let (first, second) = (RecordingReply::new(), RecordingReply::new());

        let one = calls.add(first.clone());
        let two = calls.add(second.clone());

        assert_ne!(one, two);
        assert!(calls.answer(two, Ok("b".into())));
        assert!(!calls.answer(two, Ok("again".into())));
        assert!(!calls.answer(CallId(9), Ok("nobody".into())));
        assert_eq!(second.answers(), [Ok("b".to_owned())]);
        assert!(first.answers().is_empty());
        assert!(calls.any());
        assert!(calls.answer(one, Err("no".into())));
        assert_eq!(first.answers(), [Err("no".to_owned())]);
        assert!(!calls.any());
    }

    #[test]
    fn an_abandoned_call_is_named_once() {
        let mut calls = Calls::default();
        let (waits, left) = (RecordingReply::new(), RecordingReply::new());
        let waiting = calls.add(waits);
        let abandoned = calls.add(left.clone());
        assert!(calls.abandoned().is_empty());

        left.give_up();

        assert_eq!(calls.abandoned(), [abandoned]);
        assert!(calls.abandoned().is_empty());
        assert!(!calls.answer(abandoned, Ok("late".into())));
        assert!(calls.answer(waiting, Ok("in time".into())));
    }

    fn hosted() -> (HostedSession, UnboundedReceiver<SessionReport>) {
        let (reports, reported) = unbounded_channel();
        (HostedSession::new(SessionId::new(), reports), reported)
    }

    fn claude() -> BackendId {
        BackendId::try_from("claude").unwrap()
    }

    fn new(opening: u64) -> SessionCommand {
        SessionCommand::New {
            opening: OpeningId(opening),
            request: RequestId(2),
            backend: claude(),
            cwd: at("/w"),
            setup: SessionSetup::for_role(ToolRole::Child),
        }
    }

    fn load(opening: u64) -> SessionCommand {
        SessionCommand::Load {
            opening: OpeningId(opening),
            request: RequestId(3),
            backend: claude(),
            backend_session: BackendSessionId::new("b-1"),
            cwd: at("/w"),
            setup: SessionSetup::for_role(ToolRole::Plain),
        }
    }

    #[test]
    fn every_command_reaches_its_method_of_the_backend() {
        let backend = RecordingBackend::new();
        let (mut hosted, _reported) = hosted();
        let session = hosted.id.clone();

        for command in [
            new(1),
            load(2),
            SessionCommand::Prompt(vec![PromptContent::Text("go".into())]),
            SessionCommand::Cancel,
            SessionCommand::SetConfig {
                option: ConfigId::new("model"),
                value: ConfigValueId::new("fast"),
            },
            SessionCommand::RespondPermission {
                permission: PermissionId(5),
                option: Some(PermissionOptionId::new("allow")),
            },
            SessionCommand::Close,
        ] {
            hosted.run(command, &backend);
        }

        assert_eq!(
            backend.calls(),
            [
                Call::NewSession {
                    request: RequestId(2),
                    session: session.clone(),
                    backend: claude(),
                    cwd: at("/w"),
                    role: ToolRole::Child,
                },
                Call::LoadSession {
                    request: RequestId(3),
                    session: session.clone(),
                    backend: claude(),
                    backend_session: BackendSessionId::new("b-1"),
                    cwd: at("/w"),
                    role: ToolRole::Plain,
                },
                Call::Prompt {
                    session: session.clone(),
                    content: vec![PromptContent::Text("go".into())],
                },
                Call::Cancel {
                    session: session.clone(),
                },
                Call::SetConfig {
                    session: session.clone(),
                    option: ConfigId::new("model"),
                    value: ConfigValueId::new("fast"),
                },
                Call::RespondPermission {
                    session: session.clone(),
                    permission: PermissionId(5),
                    option: Some(PermissionOptionId::new("allow")),
                },
                Call::CloseSession { session },
            ]
        );
    }

    #[test]
    fn an_opening_the_backend_does_not_take_fails_after_it_was_named() {
        let backend = RecordingBackend::new();
        let (mut hosted, mut reported) = hosted();

        for (command, opening, request) in [(new(1), 1, 2), (load(2), 2, 3)] {
            backend.fail_next_call_with(BackendError::Unavailable("stopped".into()));

            hosted.run(command, &backend);

            assert_eq!(
                reported.try_recv().unwrap(),
                SessionReport::Opening(OpeningId(opening))
            );
            assert_eq!(
                reported.try_recv().unwrap(),
                SessionReport::Event(BackendEvent::RequestFailed {
                    request: RequestId(request),
                    session: hosted.id.clone(),
                    error: SessionFailure::Internal("backend unavailable: stopped".into()),
                })
            );
            assert!(reported.try_recv().is_err());
        }
    }

    #[test]
    fn a_command_the_backend_does_not_take_reports_nothing() {
        let backend = RecordingBackend::new();
        let (mut hosted, mut reported) = hosted();
        backend.fail_next_call_with(BackendError::UnknownSession(hosted.id.clone()));

        hosted.run(SessionCommand::Cancel, &backend);

        assert_eq!(backend.calls().len(), 1);
        assert!(reported.try_recv().is_err());
    }

    #[test]
    fn calls_keep_their_numbers_apart_over_a_new_opening() {
        let backend = RecordingBackend::new();
        let (mut hosted, mut reported) = hosted();
        let ask = |reply: Arc<RecordingReply>| ToolCall {
            session: SessionId::new(),
            tool: PartiturTool::Peers(PeerTool::ListSessions),
            reply,
        };
        let (old, new_reply) = (RecordingReply::new(), RecordingReply::new());

        hosted.call(ask(old.clone()));
        old.give_up();
        hosted.report_abandoned();
        assert!(!hosted.waits());
        hosted.run(SessionCommand::Close, &backend);
        hosted.run(new(2), &backend);
        hosted.call(ask(new_reply.clone()));
        assert!(hosted.waits());
        for call in [CallId(0), CallId(1)] {
            let answer = Ok(format!("{call:?}"));
            hosted.run(SessionCommand::Answer { call, answer }, &backend);
        }

        assert!(old.answers().is_empty());
        assert_eq!(new_reply.answers(), [Ok("CallId(1)".to_owned())]);
        let tool = PartiturTool::Peers(PeerTool::ListSessions);
        for report in [
            SessionReport::Call {
                call: CallId(0),
                tool: tool.clone(),
            },
            SessionReport::Abandoned { call: CallId(0) },
            SessionReport::Opening(OpeningId(2)),
            SessionReport::Call {
                call: CallId(1),
                tool,
            },
        ] {
            assert_eq!(reported.try_recv().unwrap(), report);
        }
    }

    #[test]
    fn every_event_names_its_session() {
        let session = SessionId::new();
        let request = RequestId(1);
        let error = SessionFailure::AgentExited;

        for event in [
            BackendEvent::SessionCreated {
                request,
                session: session.clone(),
                backend_session: BackendSessionId::new("b-1"),
                config: Vec::new(),
            },
            BackendEvent::SessionLoaded {
                request,
                session: session.clone(),
                config: Vec::new(),
            },
            BackendEvent::Update {
                session: session.clone(),
                update: AgentUpdate::TurnStarted,
            },
            BackendEvent::SessionClosed {
                session: session.clone(),
                error: error.clone(),
            },
            BackendEvent::RequestFailed {
                request,
                session: session.clone(),
                error,
            },
            BackendEvent::ToolReported {
                session: session.clone(),
                tool: PartiturTool::Peers(PeerTool::ListSessions),
            },
        ] {
            assert_eq!(session_of(&event), &session);
        }
    }
}
