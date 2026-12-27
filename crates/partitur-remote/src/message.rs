//! What the two machines tell each other.
//!
//! Both first send [`Hello`] on the control stream, which every version can read. The host then
//! sends its [`Facts`], and the client sends [`ToHost`] messages on that stream. Each session has
//! a stream of its own, which starts with its [`Lane`] and carries [`SessionCommand`]s one way
//! and [`SessionReport`]s the other. The [`Answer`] to a request of git or of the files comes on a
//! stream of its own, after an [`AnswerTo`] that says which request it is of. The client reads no
//! further when it did not make that request.
//!
//! Two sides that pair, on a connection of its own, send each other [`PairingToHost`] and
//! [`PairingToClient`] and nothing else. They may run different versions, so what these look like
//! as JSON changes only with the number in the name of that connection's protocol.
//!
//! A path travels as its bare text and is read as the reading machine's own. A variant the reader
//! does not know makes its message unreadable; it is never skipped.

use std::collections::HashMap;

use partitur_core::{
    BackendEvent, BackendId, BackendSessionId, ConfigId, ConfigValueId, FilesEvent, FilesQuery,
    FilesRequestId, GitEvent, GitQuery, GitRequestId, GitStep, HostFacts, MachinePath,
    PartiturTool, PermissionId, PermissionOptionId, PromptContent, RequestId, SessionId,
    SessionSetup, ToolAnswer,
};
use serde::{Deserialize, Serialize};

use crate::code::Proof;

/// The first message of either side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hello {
    /// The version of Partitur the sender runs, as text so that any version can be read.
    pub(crate) version: String,
}

/// Names one `New` or `Load` of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct OpeningId(pub(crate) u64);

/// Names one tool call on a session's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct CallId(pub(crate) u64);

/// What the client sends on the control stream after the hello.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ToHost {
    /// The note each session's tool results end with.
    Notes(HashMap<SessionId, String>),
    /// The client renders pages, so agents may be offered the tool that shows one.
    HtmlOffered,
    /// Git queries to run.
    GitQuery {
        /// Names the answer.
        request: GitRequestId,
        /// The queries.
        queries: Vec<GitQuery>,
    },
    /// Git steps to run.
    GitRun {
        /// Names the answer.
        request: GitRequestId,
        /// The steps.
        steps: Vec<GitStep>,
    },
    /// Queries of the file system to run.
    Files {
        /// Names the answer.
        request: FilesRequestId,
        /// The queries.
        queries: Vec<FilesQuery>,
    },
}

/// What the host sends on the control stream after its hello, once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Facts(pub(crate) HostFacts);

/// The first message on a session's stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Lane {
    /// The session whose stream this is.
    pub(crate) session: SessionId,
}

/// What the client sends on a session's stream: the commands of the session's backend and the
/// answers to its tool calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SessionCommand {
    /// Starts a session.
    New {
        /// Names this opening.
        opening: OpeningId,
        /// The request the backend answers.
        request: RequestId,
        /// The backend configured on the host to run it.
        backend: BackendId,
        /// The folder on the host it works in.
        #[serde(with = "partitur_core::stored_path")]
        cwd: MachinePath,
        /// Its tools and instructions.
        setup: SessionSetup,
    },
    /// Resumes a session.
    Load {
        /// Names this opening.
        opening: OpeningId,
        /// The request the backend answers.
        request: RequestId,
        /// The backend configured on the host to run it.
        backend: BackendId,
        /// The id that backend gave the session.
        backend_session: BackendSessionId,
        /// The folder on the host it works in.
        #[serde(with = "partitur_core::stored_path")]
        cwd: MachinePath,
        /// Its tools and instructions.
        setup: SessionSetup,
    },
    /// Sends a prompt.
    Prompt(Vec<PromptContent>),
    /// Cancels the running turn.
    Cancel,
    /// Closes the session.
    Close,
    /// Changes a config option.
    SetConfig {
        /// The option.
        option: ConfigId,
        /// Its new value.
        value: ConfigValueId,
    },
    /// Answers a permission request.
    RespondPermission {
        /// The request.
        permission: PermissionId,
        /// The choice, `None` when the request was cancelled.
        option: Option<PermissionOptionId>,
    },
    /// Answers a tool call.
    Answer {
        /// The call.
        call: CallId,
        /// What the agent is told.
        answer: ToolAnswer,
    },
}

/// What the host sends on a session's stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SessionReport {
    /// What follows belongs to this opening.
    Opening(OpeningId),
    /// What the session's backend reported.
    Event(BackendEvent),
    /// The session's agent called a tool that waits for the app's answer.
    Call {
        /// Names the call.
        call: CallId,
        /// What it asks for.
        tool: PartiturTool,
    },
    /// The agent no longer waits for the answer to a call.
    Abandoned {
        /// The call.
        call: CallId,
    },
}

/// The request that an answer is of, which goes ahead of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AnswerTo {
    /// A request of git.
    Git(GitRequestId),
    /// A request of the files.
    Files(FilesRequestId),
}

/// The outcome of one request of git or of the files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Answer {
    /// Git's event.
    Git(GitEvent),
    /// The files' event.
    Files(FilesEvent),
}

impl Answer {
    /// The request this is the answer to.
    pub(crate) fn to(&self) -> AnswerTo {
        match self {
            Self::Git(event) => AnswerTo::Git(event.request()),
            Self::Files(FilesEvent::Answered { request, .. }) => AnswerTo::Files(*request),
        }
    }
}

/// What a client sends to pair, in this order.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum PairingToHost {
    /// The client knows the code.
    ClientProves {
        /// What shows it.
        proof: Proof,
    },
    /// What the client is called. It is text from another computer, which the host has to read as a
    /// [`ClientName`](crate::ClientName).
    ClientIs {
        /// The name.
        name: String,
    },
}

/// What a host answers a client that pairs.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum PairingToClient {
    /// The code was right, and the host knows it too.
    HostProves {
        /// What shows it.
        proof: Proof,
    },
    /// The client is paired.
    Remembered,
    /// The client is not paired. Nothing comes after this.
    Refused(PairingRefusal),
}

/// Why a host does not pair a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PairingRefusal {
    /// The proof is not one for the code that is valid.
    WrongCode,
    /// No code is valid.
    NoCode,
    /// The host cannot keep the pairing.
    NotRemembered,
}

/// The session `event` is about.
pub(crate) fn session_of(event: &BackendEvent) -> &SessionId {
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

    use std::fmt::Debug;

    use partitur_core::testing::at;
    use partitur_core::{AgentUpdate, PeerTool, SessionFailure, ToolRole};
    use serde::de::DeserializeOwned;

    use super::*;
    use crate::frame::{MAX_MESSAGE, encode, read};

    async fn assert_survives<T>(message: T)
    where
        T: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        let frame = encode(&message, MAX_MESSAGE).unwrap();
        let back = read::<T>(&mut frame.as_slice(), MAX_MESSAGE).await.unwrap();
        assert_eq!(back, Some(message));
    }

    /// One message to the host of each kind. Each kind names the next in an exhaustive `match`,
    /// so a new one does not compile until it is listed.
    fn every_to_host() -> Vec<ToHost> {
        let first = ToHost::Notes([(SessionId::new(), "a note".to_owned())].into());
        std::iter::successors(Some(first), |message| match message {
            ToHost::Notes(_) => Some(ToHost::HtmlOffered),
            ToHost::HtmlOffered => Some(ToHost::GitQuery {
                request: GitRequestId(1),
                queries: vec![GitQuery::Head(at("/w"))],
            }),
            ToHost::GitQuery { .. } => Some(ToHost::GitRun {
                request: GitRequestId(2),
                steps: vec![GitStep::Fetch {
                    repository: at("/w"),
                    remote: "origin".into(),
                }],
            }),
            ToHost::GitRun { .. } => Some(ToHost::Files {
                request: FilesRequestId(3),
                queries: vec![FilesQuery::Read(at("/w/a"))],
            }),
            ToHost::Files { .. } => None,
        })
        .collect()
    }

    /// One session command of each kind, listed as [`every_to_host`] does.
    fn every_command() -> Vec<SessionCommand> {
        let claude = BackendId::try_from("claude").unwrap();
        let setup = SessionSetup::for_role(ToolRole::Plain);
        let first = SessionCommand::New {
            opening: OpeningId(1),
            request: RequestId(2),
            backend: claude.clone(),
            cwd: at("/w"),
            setup: setup.clone(),
        };
        std::iter::successors(Some(first), |command| match command {
            SessionCommand::New { .. } => Some(SessionCommand::Load {
                opening: OpeningId(3),
                request: RequestId(4),
                backend: claude.clone(),
                backend_session: BackendSessionId::new("b-1"),
                cwd: at("/w"),
                setup: setup.clone(),
            }),
            SessionCommand::Load { .. } => Some(SessionCommand::Prompt(vec![PromptContent::Text(
                "go".into(),
            )])),
            SessionCommand::Prompt(_) => Some(SessionCommand::Cancel),
            SessionCommand::Cancel => Some(SessionCommand::Close),
            SessionCommand::Close => Some(SessionCommand::SetConfig {
                option: ConfigId::new("model"),
                value: ConfigValueId::new("fast"),
            }),
            SessionCommand::SetConfig { .. } => Some(SessionCommand::RespondPermission {
                permission: PermissionId(5),
                option: Some(PermissionOptionId::new("allow")),
            }),
            SessionCommand::RespondPermission { .. } => Some(SessionCommand::Answer {
                call: CallId(6),
                answer: Err("refused".into()),
            }),
            SessionCommand::Answer { .. } => None,
        })
        .collect()
    }

    /// One session report of each kind, listed as [`every_to_host`] does.
    fn every_report() -> Vec<SessionReport> {
        let first = SessionReport::Opening(OpeningId(1));
        std::iter::successors(Some(first), |report| match report {
            SessionReport::Opening(_) => Some(SessionReport::Event(BackendEvent::Update {
                session: SessionId::new(),
                update: AgentUpdate::AgentText("hello".into()),
            })),
            SessionReport::Event(_) => Some(SessionReport::Call {
                call: CallId(2),
                tool: PartiturTool::RequestReview {
                    summary: "done".into(),
                },
            }),
            SessionReport::Call { .. } => Some(SessionReport::Abandoned { call: CallId(2) }),
            SessionReport::Abandoned { .. } => None,
        })
        .collect()
    }

    /// One answer of each kind, listed as [`every_to_host`] does.
    fn every_answer() -> Vec<Answer> {
        let first = Answer::Git(GitEvent::Ran {
            request: GitRequestId(1),
            done: 1,
            result: Ok(()),
        });
        std::iter::successors(Some(first), |answer| match answer {
            Answer::Git(_) => Some(Answer::Files(FilesEvent::Answered {
                request: FilesRequestId(2),
                answers: Vec::new(),
            })),
            Answer::Files(_) => None,
        })
        .collect()
    }

    #[tokio::test]
    async fn every_message_survives_a_round_trip() {
        assert_survives(Hello {
            version: "0.9.0".into(),
        })
        .await;
        assert_survives(Facts(HostFacts {
            config_error: None,
            home: Some(at("/home/host")),
            temp_dirs: vec![at("/tmp")],
            backends: Vec::new(),
            default: BackendId::try_from("claude").unwrap(),
        }))
        .await;
        assert_survives(Lane {
            session: SessionId::new(),
        })
        .await;
        for message in every_to_host() {
            assert_survives(message).await;
        }
        for command in every_command() {
            assert_survives(command).await;
        }
        for report in every_report() {
            assert_survives(report).await;
        }
        for answer in every_answer() {
            assert_survives(answer.to()).await;
            assert_survives(answer).await;
        }
    }

    /// Other versions of Partitur read these too.
    #[test]
    fn the_messages_of_a_pairing_stay_as_they_are() {
        fn json(message: &impl Serialize) -> String {
            serde_json::to_string(message).unwrap()
        }
        let bytes = format!("[{}]", ["7"; 32].join(","));
        let proof: Proof = serde_json::from_str(&bytes).unwrap();

        let client_proves = PairingToHost::ClientProves {
            proof: proof.clone(),
        };
        let client_is = PairingToHost::ClientIs {
            name: "client".into(),
        };
        for (message, expected) in [
            (
                json(&client_proves),
                format!(r#"{{"ClientProves":{{"proof":{bytes}}}}}"#),
            ),
            (json(&client_is), r#"{"ClientIs":{"name":"client"}}"#.into()),
            (
                json(&PairingToClient::HostProves { proof }),
                format!(r#"{{"HostProves":{{"proof":{bytes}}}}}"#),
            ),
            (json(&PairingToClient::Remembered), r#""Remembered""#.into()),
            (
                json(&PairingToClient::Refused(PairingRefusal::WrongCode)),
                r#"{"Refused":"WrongCode"}"#.into(),
            ),
            (
                json(&PairingToClient::Refused(PairingRefusal::NoCode)),
                r#"{"Refused":"NoCode"}"#.into(),
            ),
            (
                json(&PairingToClient::Refused(PairingRefusal::NotRemembered)),
                r#"{"Refused":"NotRemembered"}"#.into(),
            ),
        ] {
            assert_eq!(message, expected);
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
