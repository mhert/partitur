//! What the laptop knows of one host, and what follows from it: which sessions run there, which
//! tool calls wait for an answer, and which requests of git and of the files are open.
//!
//! Nothing here touches the connection. A host is trusted with the sessions it was asked to run
//! and with nothing else, so all it sends goes through [`HostState::take_in`] or
//! [`HostState::answered`]. An event or a call has to come on the stream of its own session and
//! belong to that session's current opening, and an answer has to be of a request that is open, which
//! [`HostState::expects`] says before it is read. A tool call is reported as done only when nothing
//! but the call decides its answer: any other needs the app, which a host does not speak for.
//! Everything else is dropped and logged, without its contents. A part of an answer that does not
//! fit its query becomes an error.
//!
//! All that is open ends once: with what the host reports, with an error when it could not be
//! sent, or with the connection, whose loss [`HostState::lose`] turns into one event for each.
//! The end of a request that only reads a picture is not for the app but for the
//! [`PictureReader`] kept with it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use partitur_core::{
    AgentUpdate, BackendEvent, FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId,
    GitAnswer, GitError, GitEvent, GitQuery, GitRequestId, HostId, PartiturTool, PictureBytes,
    RequestId, SessionFailure, SessionId,
};

use crate::answer::{files_failed, git_not_run, git_refused};
use crate::message::{
    Answer, AnswerTo, CallId, OpeningId, SessionCommand, SessionReport, ToHost, session_of,
};

/// What the app is told in place of an answer that does not fit its question.
const UNFIT: &str = "the host's answer does not fit the question";

/// What a host reported and the app is to be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Taken {
    /// An event of the backend.
    Event(BackendEvent),
    /// A tool call that waits for the app's answer.
    Call {
        /// Names the call on its session's stream.
        call: CallId,
        /// What it asks for.
        tool: PartiturTool,
    },
}

/// The last event of something that was open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ending {
    /// Of a session, of a request to open one, or of a prompt.
    Backend(BackendEvent),
    /// Of a request of git.
    Git(GitEvent),
    /// Of a request of the files.
    Files(FilesEvent),
}

/// What a request of git asks, which its answer has to fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GitAsk {
    /// These queries, each with a part of the answer.
    Query(Vec<GitQuery>),
    /// To run steps.
    Run,
}

impl GitAsk {
    /// The answer that the request failed because of `error`.
    fn failed(&self, request: GitRequestId, error: GitError) -> GitEvent {
        match self {
            Self::Query(queries) => git_refused(request, queries.len(), &error),
            Self::Run => git_not_run(request, error),
        }
    }

    /// `event`, with an error for each part of it that does not fit.
    fn fitted(&self, request: GitRequestId, event: GitEvent) -> GitEvent {
        match (self, event) {
            (Self::Query(queries), GitEvent::Answered { answers, .. })
                if answers.len() == queries.len() =>
            {
                let answers = queries.iter().zip(answers);
                let answers = answers.map(|(query, answer)| match answer {
                    Ok(answer) if !git_fits(query, &answer) => {
                        tracing::warn!(%request, "a host's answer is of another kind than its query");
                        Err(GitError::Unavailable(UNFIT.to_owned()))
                    }
                    answer => answer,
                });
                GitEvent::Answered {
                    request,
                    answers: answers.collect(),
                }
            }
            (Self::Run, ran @ GitEvent::Ran { .. }) => ran,
            _ => {
                tracing::warn!(%request, "a host's answer does not fit its request");
                self.failed(request, GitError::Unavailable(UNFIT.to_owned()))
            }
        }
    }
}

/// Whether `answer` is of the kind `query` asks for.
fn git_fits(query: &GitQuery, answer: &GitAnswer) -> bool {
    match query {
        GitQuery::Inspect(_) => matches!(answer, GitAnswer::Repo(_)),
        GitQuery::Changes(_) | GitQuery::TrackedChanges(_) => {
            matches!(answer, GitAnswer::Changes(_))
        }
        GitQuery::IsMerged { .. } => matches!(answer, GitAnswer::Merged(_)),
        GitQuery::Toplevel(_) => matches!(answer, GitAnswer::Folder(_)),
        GitQuery::Head(_) | GitQuery::MergeBase { .. } => matches!(answer, GitAnswer::Commit(_)),
        GitQuery::Log { .. } => matches!(answer, GitAnswer::Log(_)),
        GitQuery::Diff { .. } => matches!(answer, GitAnswer::Diff(_)),
    }
}

/// Whether `answer` is of the kind `query` asks for. None fits a query a host is never sent.
fn files_fits(query: &FilesQuery, answer: &FilesAnswer) -> bool {
    match query {
        FilesQuery::Scan(_) => matches!(answer, FilesAnswer::Scanned(_)),
        FilesQuery::Read(_) => matches!(answer, FilesAnswer::Read(_)),
        FilesQuery::Folders(_) => matches!(answer, FilesAnswer::Folders(_)),
        FilesQuery::Resolve(_) => matches!(answer, FilesAnswer::Resolved(_)),
        FilesQuery::ReadImage(_) => matches!(answer, FilesAnswer::ImageRead(_)),
        FilesQuery::Settings(_) | FilesQuery::KeepImage { .. } | FilesQuery::StoreImage { .. } => {
            false
        }
    }
}

fn files_unfit() -> FilesError {
    FilesError::Unavailable(UNFIT.to_owned())
}

/// `event`, with an error for each part of it that does not fit its query.
fn files_fitted(queries: &[FilesQuery], event: FilesEvent) -> FilesEvent {
    let FilesEvent::Answered { request, answers } = event;
    if answers.len() != queries.len() {
        tracing::warn!(%request, "a host's answer does not fit its request");
        return files_failed(request, queries.len(), &files_unfit());
    }
    let answers = queries.iter().zip(answers);
    let answers = answers.map(|(query, answer)| match answer {
        Ok(answer) if !files_fits(query, &answer) => {
            tracing::warn!(%request, "a host's answer is of another kind than its query");
            Err(files_unfit())
        }
        answer => answer,
    });
    FilesEvent::Answered {
        request,
        answers: answers.collect(),
    }
}

/// A request the host was sent.
#[derive(Debug)]
struct Sent<T> {
    /// What it asks.
    ask: T,
    /// Whether the host has begun to send the answer.
    answering: bool,
}

impl<T> Sent<T> {
    fn new(ask: T) -> Self {
        Self {
            ask,
            answering: false,
        }
    }

    /// The host begins to send the answer. Returns whether it does so for the first time.
    fn begin_answer(&mut self) -> bool {
        !std::mem::replace(&mut self.answering, true)
    }
}

/// What gets a picture that a host reads, or why there is none.
pub(super) struct PictureReader(Box<dyn FnOnce(Result<PictureBytes, FilesError>) + Send>);

impl PictureReader {
    pub(super) fn new(
        then: impl FnOnce(Result<PictureBytes, FilesError>) + Send + 'static,
    ) -> Self {
        Self(Box::new(then))
    }

    /// Hands on what `event`, the last of the picture's request, brings. Nobody may hold the
    /// state meanwhile.
    pub(super) fn read(self, event: FilesEvent) {
        let FilesEvent::Answered { mut answers, .. } = event;
        self.0(match answers.pop() {
            Some(Ok(FilesAnswer::ImageRead(picture))) => Ok(picture),
            Some(Err(error)) => Err(error),
            _ => Err(files_unfit()),
        });
    }
}

impl fmt::Debug for PictureReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PictureReader")
    }
}

/// The current opening of a session: its last `New` or `Load`, until the session ends.
#[derive(Debug)]
struct Opening {
    id: OpeningId,
    /// The request the opening answers.
    request: RequestId,
    /// Whether that request was answered, so the app may command the session.
    live: bool,
    /// Whether what the session's stream brings now belongs to this opening.
    begun: bool,
    /// The tool calls that wait for the app's answer.
    waiting: HashSet<CallId>,
}

/// What is known of one host.
#[derive(Debug)]
pub(super) struct HostState {
    /// Names the host in the log.
    host: HostId,
    connected: bool,
    /// The number of the last opening.
    openings: u64,
    /// The sessions that are open on the host or being opened there.
    sessions: HashMap<SessionId, Opening>,
    /// The open requests of git.
    git: BTreeMap<GitRequestId, Sent<GitAsk>>,
    /// The open requests of the files, and what each asks.
    files: BTreeMap<FilesRequestId, Sent<Vec<FilesQuery>>>,
    /// Those of them that read a picture for somebody else than the app.
    pictures: BTreeMap<FilesRequestId, PictureReader>,
}

impl HostState {
    /// The state of `host`, which is not connected yet.
    pub(super) fn new(host: HostId) -> Self {
        Self {
            host,
            connected: false,
            openings: 0,
            sessions: HashMap::new(),
            git: BTreeMap::new(),
            files: BTreeMap::new(),
            pictures: BTreeMap::new(),
        }
    }

    /// The host is connected.
    pub(super) fn connect(&mut self) {
        self.connected = true;
    }

    #[must_use]
    pub(super) fn is_connected(&self) -> bool {
        self.connected
    }

    /// Opens `session` with `request`, in place of the opening it had. Reports count only once
    /// the mark of this opening was read.
    pub(super) fn open(&mut self, session: &SessionId, request: RequestId) -> OpeningId {
        self.openings += 1;
        let id = OpeningId(self.openings);
        let opening = Opening {
            id,
            request,
            live: false,
            begun: false,
            waiting: HashSet::new(),
        };
        self.sessions.insert(session.clone(), opening);
        id
    }

    /// Ends the opening of `session`; its calls wait no more, and nothing it still reports
    /// counts. Returns whether it had one.
    pub(super) fn close(&mut self, session: &SessionId) -> bool {
        self.sessions.remove(session).is_some()
    }

    /// Whether the host answered that `session` is open, and it has not ended since.
    #[must_use]
    pub(super) fn is_live(&self, session: &SessionId) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|opening| opening.live)
    }

    /// The sessions that are open or being opened, in no particular order.
    #[must_use]
    pub(super) fn sessions(&self) -> Vec<SessionId> {
        self.sessions.keys().cloned().collect()
    }

    /// Takes in what came on the stream of the session `lane`. Returns what the app is to be
    /// told, `None` for what only changes the state or is dropped.
    pub(super) fn take_in(&mut self, lane: &SessionId, report: SessionReport) -> Option<Taken> {
        let host = &self.host;
        let Some(opening) = self.sessions.get_mut(lane) else {
            tracing::debug!(%host, session = %lane, "dropped a report of a session that is not open");
            return None;
        };
        match report {
            SessionReport::Opening(id) => {
                opening.begun = id == opening.id;
                None
            }
            // A stream never uses the number of a call twice, so this is right in any opening.
            SessionReport::Abandoned { call } => {
                opening.waiting.remove(&call);
                None
            }
            _ if !opening.begun => {
                tracing::debug!(%host, session = %lane, "dropped a report of an earlier opening");
                None
            }
            SessionReport::Call { call, tool } => {
                // One whose number waits already is dropped.
                let new = opening.waiting.insert(call);
                tracing::debug!(%host, session = %lane, new, "a call came");
                new.then_some(Taken::Call { call, tool })
            }
            SessionReport::Event(event) => {
                let fits = session_of(&event) == lane
                    && match &event {
                        BackendEvent::SessionCreated { request, .. }
                        | BackendEvent::SessionLoaded { request, .. }
                        | BackendEvent::RequestFailed { request, .. } => {
                            !opening.live && *request == opening.request
                        }
                        BackendEvent::SessionClosed { .. } => opening.live,
                        BackendEvent::Update { .. } => true,
                        BackendEvent::ToolReported { tool, .. } => {
                            matches!(tool.fixed_answer(), Some(Ok(_)))
                        }
                    };
                if !fits {
                    tracing::warn!(%host, session = %lane, "dropped an event nobody asked the host for");
                    return None;
                }
                match &event {
                    BackendEvent::SessionCreated { .. } | BackendEvent::SessionLoaded { .. } => {
                        opening.live = true;
                    }
                    BackendEvent::RequestFailed { .. } | BackendEvent::SessionClosed { .. } => {
                        self.sessions.remove(lane);
                    }
                    BackendEvent::Update { .. } | BackendEvent::ToolReported { .. } => {}
                }
                Some(Taken::Event(event))
            }
        }
    }

    /// Whether `call` of `session` still waits for its answer.
    #[must_use]
    pub(super) fn waits(&self, session: &SessionId, call: CallId) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|opening| opening.waiting.contains(&call))
    }

    /// Ends the wait of `call` of `session` with an answer. Returns whether it waited, so that
    /// the answer is to be sent.
    pub(super) fn answer_call(&mut self, session: &SessionId, call: CallId) -> bool {
        self.sessions
            .get_mut(session)
            .is_some_and(|opening| opening.waiting.remove(&call))
    }

    /// The host is asked `ask` of git.
    pub(super) fn asked_git(&mut self, request: GitRequestId, ask: GitAsk) {
        self.git.insert(request, Sent::new(ask));
    }

    /// The host is asked `queries` of the files.
    pub(super) fn asked_files(&mut self, request: FilesRequestId, queries: Vec<FilesQuery>) {
        self.files.insert(request, Sent::new(queries));
    }

    /// Whether the answer `to` a request is to be read, which is so once for each open request.
    pub(super) fn expects(&mut self, to: &AnswerTo) -> bool {
        let expected = match to {
            AnswerTo::Git(request) => self.git.get_mut(request).is_some_and(Sent::begin_answer),
            AnswerTo::Files(request) => self.files.get_mut(request).is_some_and(Sent::begin_answer),
        };
        if !expected {
            tracing::warn!(host = %self.host, "an answer nobody waits for is not read");
        }
        expected
    }

    /// The picture that `request` of the files reads is for `reader`.
    pub(super) fn reads_for(&mut self, request: FilesRequestId, reader: PictureReader) {
        self.pictures.insert(request, reader);
    }

    /// Who gets what `request` of the files, which has just ended, brought; `None` when that is
    /// the app.
    pub(super) fn reader_of(&mut self, request: FilesRequestId) -> Option<PictureReader> {
        self.pictures.remove(&request)
    }

    /// Closes the request `answer` is of. Returns what the app is told: `None` when no such
    /// request is open, and an error for each part that does not fit what was asked, or for all
    /// of them when their count does not fit.
    pub(super) fn answered(&mut self, answer: Answer) -> Option<Answer> {
        let host = &self.host;
        let fitted = match answer {
            Answer::Git(event) => {
                let request = event.request();
                let sent = self.git.remove(&request);
                sent.map(|sent| Answer::Git(sent.ask.fitted(request, event)))
            }
            Answer::Files(event) => {
                let FilesEvent::Answered { request, .. } = &event;
                let sent = self.files.remove(request);
                sent.map(|sent| Answer::Files(files_fitted(&sent.ask, event)))
            }
        };
        if fitted.is_none() {
            tracing::warn!(%host, "dropped an answer to a request that is not open");
        }
        fitted
    }

    /// Closes the request `message` makes, which could not be sent because of `why`.
    pub(super) fn unsent_request(&mut self, message: &ToHost, why: &str) -> Option<Ending> {
        match message {
            ToHost::GitQuery { request, .. } | ToHost::GitRun { request, .. } => {
                let ask = self.git.remove(request)?.ask;
                let error = GitError::Unavailable(why.to_owned());
                Some(Ending::Git(ask.failed(*request, error)))
            }
            ToHost::Files { request, .. } => {
                let queries = self.files.remove(request)?.ask;
                let error = FilesError::Unavailable(why.to_owned());
                Some(Ending::Files(files_failed(*request, queries.len(), &error)))
            }
            ToHost::Notes(_) | ToHost::HtmlOffered => None,
        }
    }

    /// What the app is told when `command` could not be sent to `session` because of `why`: an
    /// opening fails with its request, and a prompt ends its turn. Nothing waits for another
    /// command.
    pub(super) fn unsent_command(
        &mut self,
        session: &SessionId,
        command: &SessionCommand,
        why: &str,
    ) -> Option<Ending> {
        let event = match command {
            SessionCommand::New {
                opening, request, ..
            }
            | SessionCommand::Load {
                opening, request, ..
            } => {
                self.sessions
                    .get(session)
                    .filter(|current| current.id == *opening)?;
                self.sessions.remove(session);
                BackendEvent::RequestFailed {
                    request: *request,
                    session: session.clone(),
                    error: SessionFailure::Internal(why.to_owned()),
                }
            }
            SessionCommand::Prompt(_) if self.is_live(session) => BackendEvent::Update {
                session: session.clone(),
                update: AgentUpdate::Failed(why.to_owned()),
            },
            SessionCommand::Prompt(_)
            | SessionCommand::Cancel
            | SessionCommand::Close
            | SessionCommand::SetConfig { .. }
            | SessionCommand::RespondPermission { .. }
            | SessionCommand::Answer { .. } => return None,
        };
        Some(Ending::Backend(event))
    }

    /// The host is not connected any more. Everything that is open ends because of `reason`,
    /// each with one event, and every call stops waiting.
    pub(super) fn lose(&mut self, reason: &str) -> Vec<Ending> {
        self.connected = false;
        let sessions = self.sessions.drain().map(|(session, opening)| {
            let error = SessionFailure::RequestFailed(reason.to_owned());
            Ending::Backend(if opening.live {
                BackendEvent::SessionClosed { session, error }
            } else {
                BackendEvent::RequestFailed {
                    request: opening.request,
                    session,
                    error,
                }
            })
        });
        let git = std::mem::take(&mut self.git);
        let git = git.into_iter().map(|(request, sent)| {
            Ending::Git(
                sent.ask
                    .failed(request, GitError::Unavailable(reason.to_owned())),
            )
        });
        let files = std::mem::take(&mut self.files);
        let files = files.into_iter().map(|(request, sent)| {
            let error = FilesError::Unavailable(reason.to_owned());
            Ending::Files(files_failed(request, sent.ask.len(), &error))
        });
        sessions.chain(git).chain(files).collect()
    }
}

#[cfg(test)]
mod tests;
