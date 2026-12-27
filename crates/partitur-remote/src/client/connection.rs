//! The thread of one host: it connects, runs the orders of the ports and takes in what the host
//! sends, until the connection ends for whatever reason, a panic on the thread included.
//!
//! A name may lead to several addresses, which are tried until the host is connected at one. An
//! address where the connection fails does not keep the others from being tried. When none is left,
//! the user is told the first answer that came, such as that another computer is there, and only
//! without any that the host does not answer.
//!
//! The control stream is written from a channel, and so is each session's stream; every stream
//! is read by a task of its own, which passes on whole messages. One loop does the rest, and
//! never waits for the host. When it ends, the connection is closed and its tasks are ended,
//! everything that is still open is answered, and the app is told last that the host is lost.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::error::Error as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use futures::FutureExt as _;
use partitur_core::{
    FilesEvent, HostEvent, HostFacts, HostId, HostLinkId, HtmlOffer, Machine, NetAddress,
    SessionId, ToolCall, ToolNotes, Version,
};
use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};

use super::ended::{Ended, lost};
use super::session::{LaneReply, run_lane, write_frames};
use super::state::{Ending, Taken};
use super::{Order, SharedState, Sinks, locked};
use crate::address::{Dialer, Failed};
use crate::endpoint::CLOSING_LIMIT;
use crate::frame::{FrameError, MAX_ANSWER_TO, MAX_FACTS, MAX_MESSAGE, encode, read};
use crate::hello::greet;
use crate::message::{Answer, Facts, SessionCommand, SessionReport, ToHost};
use crate::reason::reason;

/// How many messages of the host may wait to be taken in before its streams are read no further.
const UNREAD_MESSAGES: usize = 64;

/// What the thread of a host works with.
pub(super) struct Connector {
    pub(super) host: HostId,
    /// The number of the connection.
    pub(super) link: HostLinkId,
    /// The host as the machine its paths are on.
    pub(super) machine: Machine,
    pub(super) address: NetAddress,
    pub(super) version: Version,
    /// When the host has to be connected.
    pub(super) deadline: Instant,
    pub(super) notes: ToolNotes,
    pub(super) html: HtmlOffer,
    pub(super) sinks: Sinks,
    pub(super) state: SharedState,
    /// For the replies to tool calls.
    pub(super) orders: mpsc::WeakUnboundedSender<Order>,
}

/// A connection to a host that was greeted.
struct Greeted {
    connection: Connection,
    to_host: SendStream,
    from_host: RecvStream,
    facts: HostFacts,
}

impl Connector {
    /// Connects with `dialer` and runs `orders` until the connection ends or one of them is to
    /// stop.
    pub(super) async fn run(self, mut dialer: Dialer, mut orders: mpsc::UnboundedReceiver<Order>) {
        // A panic leaves nothing half done that is used below: each change of the state is whole.
        // It drops the connection, which closes it, and ends its tasks.
        let used = AssertUnwindSafe(self.use_host(&mut dialer, &mut orders));
        let why = used
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Ended::Failed.disconnected(&self.host));
        self.lose(why);
        // Lets the host hear of it. One that does not answer is not waited for any longer.
        let _ = timeout(CLOSING_LIMIT, dialer.wait_idle()).await;
    }

    /// Connects with `dialer` and serves the ports until the connection ends. Returns why it ended
    /// or was not made, in the words the user is told.
    async fn use_host(
        &self,
        dialer: &mut Dialer,
        orders: &mut mpsc::UnboundedReceiver<Order>,
    ) -> String {
        let greeted = tokio::select! {
            () = stopped(orders) => Err(Ended::Stopped),
            greeted = self.reach(dialer) => greeted,
        };
        match greeted {
            Ok(greeted) => self.talk(greeted, orders).await,
            Err(ended) => ended.not_connected(&self.host),
        }
    }

    /// Tries the addresses of `dialer` until the host was greeted at one, and says what the user
    /// should know when there is none.
    async fn reach(&self, dialer: &mut Dialer) -> Result<Greeted, Ended> {
        dialer.look_up().await?;
        let no_answer = || Ended::NoAnswer(self.address.clone());
        let (mut answer, mut failed) = (None, None);
        while let Some(connected) = dialer.next().await {
            let greeted = match connected {
                Ok(connection) => timeout_at(self.deadline, self.greet(connection))
                    .await
                    .unwrap_or_else(|_| Err(no_answer())),
                Err(Failed::Refused(error)) => Err(self.gone(error)),
                Err(Failed::Silent) => Err(no_answer()),
                Err(Failed::Unreachable(error)) => Err(error.into()),
            };
            match greeted {
                Ok(greeted) => return Ok(greeted),
                Err(silent @ Ended::NoAnswer(_)) => failed = Some(silent),
                // Says less than that another address was silent.
                Err(ended @ Ended::Unreachable(_)) => {
                    failed.get_or_insert(ended);
                }
                Err(ended) => {
                    answer.get_or_insert(ended);
                }
            }
        }
        Err(answer.or(failed).unwrap_or_else(no_answer))
    }

    /// Greets the host over `connection` on the control stream and reads what the host offers.
    async fn greet(&self, connection: Connection) -> Result<Greeted, Ended> {
        match self.welcomed(&connection).await {
            Ok((to_host, from_host, facts)) => Ok(Greeted {
                connection,
                to_host,
                from_host,
                facts,
            }),
            // A host refuses this computer only after this side of the handshake is done, so it is
            // heard of in whatever is done next.
            Err(ended) => match connection.close_reason().map(|error| self.gone(error)) {
                Some(Ended::NotPaired) => Err(Ended::NotPaired),
                _ => Err(ended),
            },
        }
    }

    /// The control stream, once the host was greeted on it, and what the host offers.
    async fn welcomed(
        &self,
        connection: &Connection,
    ) -> Result<(SendStream, RecvStream, HostFacts), Ended> {
        let (mut to_host, mut from_host) = connection.open_bi().await?;
        greet(&mut to_host, &mut from_host, &self.version).await?;
        let Facts(facts) = next_within(&mut from_host, MAX_FACTS).await?;
        if !facts.backends.iter().any(|agent| agent.id == facts.default) {
            return Err(Ended::NoDefaultAgent);
        }
        Ok((to_host, from_host, facts))
    }

    /// Why a connection ended with `error`.
    fn gone(&self, error: ConnectionError) -> Ended {
        Ended::gone(error, &self.address)
    }

    /// Serves the ports over a connection until it ends, and closes it. Returns why it ended, in
    /// the words the user is told.
    async fn talk(&self, greeted: Greeted, orders: &mut mpsc::UnboundedReceiver<Order>) -> String {
        let Greeted {
            connection,
            to_host,
            from_host,
            facts,
        } = greeted;
        // Before the event, since the app may answer that with a command at once.
        locked(&self.state).connect();
        tracing::info!(host = %self.host, "connected");
        let facts = facts.placed_on(&self.machine);
        let (host, link) = (self.host.clone(), self.link);
        self.tell(HostEvent::Connected { host, link, facts });
        let mut link = Link::new(self, connection, to_host, from_host);
        let ended = link.run(orders).await;
        link.close(ended).await.disconnected(&self.host)
    }

    /// Ends all that is open and says last that the host is lost because of `why`.
    fn lose(&self, why: String) {
        tracing::info!(host = %self.host, why, "not connected");
        let endings = locked(&self.state).lose(&lost(&self.host));
        for ending in endings {
            // Who reads a picture may panic over it, and the others are told all the same.
            let _ = catch_unwind(AssertUnwindSafe(|| self.give(ending)));
        }
        let (host, link) = (self.host.clone(), self.link);
        let reason = why;
        self.tell(HostEvent::Lost { host, link, reason });
    }

    fn tell(&self, event: HostEvent) {
        // Without a receiver the app is gone, here and below.
        let _ = self.sinks.hosts.unbounded_send(event);
    }

    /// Gives the app `ending`, or the one a picture was read for.
    fn give(&self, ending: Ending) {
        match ending {
            Ending::Backend(event) => {
                let _ = self.sinks.backend.unbounded_send(event);
            }
            Ending::Git(event) => {
                let _ = self.sinks.git.unbounded_send(event);
            }
            Ending::Files(event) => {
                let FilesEvent::Answered { request, .. } = &event;
                let reader = locked(&self.state).reader_of(*request);
                if let Some(reader) = reader {
                    reader.read(event);
                } else {
                    let _ = self.sinks.files.unbounded_send(event);
                }
            }
        }
    }

    /// Takes in what came on the stream of `session`.
    fn report(&self, session: SessionId, report: SessionReport) {
        let taken = locked(&self.state).take_in(&session, report);
        match taken {
            Some(Taken::Event(event)) => self.give(Ending::Backend(event)),
            Some(Taken::Call { call, tool }) => {
                let reply = Arc::new(LaneReply {
                    state: Arc::clone(&self.state),
                    orders: self.orders.clone(),
                    session: session.clone(),
                    call,
                });
                let _ = self.sinks.calls.unbounded_send(ToolCall {
                    session,
                    tool,
                    reply,
                });
            }
            None => {}
        }
    }

    /// Takes in the answer to a request, whose paths are the host's.
    fn answer(&self, answer: Answer) {
        let answered = locked(&self.state).answered(answer);
        match answered {
            Some(Answer::Git(event)) => self.give(Ending::Git(event.placed_on(&self.machine))),
            Some(Answer::Files(event)) => {
                self.give(Ending::Files(event.placed_on(&self.machine)));
            }
            None => {}
        }
    }

    /// Why a message was not sent, in the words the app is told. A path that is not text is one
    /// such reason.
    fn unsent(&self, error: &FrameError) -> String {
        let host = &self.host;
        tracing::warn!(%host, %error, "a message cannot be sent");
        let cause = error
            .source()
            .map_or_else(|| error.to_string(), ToString::to_string);
        format!("the request cannot be sent to {host}: {cause}")
    }
}

/// Waits for the order to stop. Until the host is connected no other counts: what may have
/// changed meanwhile is read then, and nothing else is ordered before.
async fn stopped(orders: &mut mpsc::UnboundedReceiver<Order>) {
    while !matches!(orders.recv().await, Some(Order::Stop) | None) {}
}

/// What the streams' readers pass on.
pub(super) enum Received {
    /// A report on the stream of `session`.
    Report {
        session: SessionId,
        report: SessionReport,
    },
    /// The answer to a request.
    Answer(Answer),
}

/// The connection to a host while it lasts.
struct Link<'a> {
    connector: &'a Connector,
    connection: Connection,
    /// The frames the control stream is written from.
    control: mpsc::UnboundedSender<Vec<u8>>,
    /// The frames each session's stream is written from. None is removed, since a stream that
    /// ends ends the connection.
    lanes: HashMap<SessionId, mpsc::UnboundedSender<Vec<u8>>>,
    /// The notes the host has.
    noted: HashMap<SessionId, String>,
    /// Whether the host knows that pages are rendered.
    offered: bool,
    /// The tasks that read and write the streams. One that fails ends the connection.
    tasks: JoinSet<Result<(), Ended>>,
    received: mpsc::Receiver<Received>,
    /// Given to each reader.
    pass_on: mpsc::Sender<Received>,
}

impl<'a> Link<'a> {
    fn new(
        connector: &'a Connector,
        connection: Connection,
        to_host: SendStream,
        from_host: RecvStream,
    ) -> Self {
        let (control, frames) = mpsc::unbounded_channel();
        let (pass_on, received) = mpsc::channel(UNREAD_MESSAGES);
        let mut tasks = JoinSet::new();
        tasks.spawn(write_frames(to_host, frames));
        tasks.spawn(watch_control(from_host));
        Self {
            connector,
            connection,
            control,
            lanes: HashMap::new(),
            noted: HashMap::new(),
            offered: false,
            tasks,
            received,
            pass_on,
        }
    }

    /// Runs `orders` and takes in what the host sends until the connection ends, and says why it
    /// did.
    async fn run(&mut self, orders: &mut mpsc::UnboundedReceiver<Order>) -> Ended {
        self.offer_html();
        loop {
            let done = tokio::select! {
                // The ports send the order to stop before they let go of the channel.
                Some(order) = orders.recv() => self.carry_out(order),
                Some(received) = self.received.recv() => {
                    self.take_in(received);
                    Ok(())
                }
                stream = self.connection.accept_uni() => stream.map_err(Ended::Gone).map(|from| {
                    let state = Arc::clone(&self.connector.state);
                    self.tasks.spawn(read_answer(from, state, self.pass_on.clone()));
                }),
                Some(done) = self.tasks.join_next() => {
                    done.unwrap_or_else(|error| Err(error.into()))
                }
            };
            if let Err(ended) = done {
                return ended;
            }
        }
    }

    /// Does what `order` says, which is to end the connection when it is to stop.
    fn carry_out(&mut self, order: Order) -> Result<(), Ended> {
        match order {
            Order::Request(message) => self.request(&message),
            Order::Session { session, command } => self.command(session, &command),
            Order::NotesChanged => self.send_notes(),
            Order::HtmlOffered => self.offer_html(),
            Order::Stop => return Err(Ended::Stopped),
        }
        Ok(())
    }

    fn take_in(&self, received: Received) {
        match received {
            Received::Report { session, report } => self.connector.report(session, report),
            Received::Answer(answer) => self.connector.answer(answer),
        }
    }

    /// Sends `message` on the control stream. A request that cannot be sent is answered here.
    fn request(&self, message: &ToHost) {
        match encode(message, MAX_MESSAGE) {
            // The stream is written until the connection ends, here and below.
            Ok(frame) => drop(self.control.send(frame)),
            Err(error) => {
                let why = self.connector.unsent(&error);
                let ending = locked(&self.connector.state).unsent_request(message, &why);
                if let Some(ending) = ending {
                    self.connector.give(ending);
                }
            }
        }
    }

    /// Sends `command` on the stream of `session`, which is opened for the first one.
    fn command(&mut self, session: SessionId, command: &SessionCommand) {
        if matches!(
            command,
            SessionCommand::New { .. } | SessionCommand::Load { .. }
        ) {
            // The session's note may be older than the session on this host.
            self.send_notes();
        }
        match encode(command, MAX_MESSAGE) {
            Ok(frame) => drop(self.lane(session).send(frame)),
            Err(error) => {
                let why = self.connector.unsent(&error);
                let ending = locked(&self.connector.state).unsent_command(&session, command, &why);
                if let Some(ending) = ending {
                    self.connector.give(ending);
                }
            }
        }
    }

    /// The frames the stream of `session` is written from.
    fn lane(&mut self, session: SessionId) -> &mpsc::UnboundedSender<Vec<u8>> {
        match self.lanes.entry(session) {
            Entry::Occupied(open) => open.into_mut(),
            Entry::Vacant(free) => {
                let (sender, frames) = mpsc::unbounded_channel();
                let (connection, session) = (self.connection.clone(), free.key().clone());
                self.tasks
                    .spawn(run_lane(connection, session, frames, self.pass_on.clone()));
                free.insert(sender)
            }
        }
    }

    /// Sends the notes of the sessions that are open on the host, unless it has them.
    fn send_notes(&mut self) {
        let sessions = locked(&self.connector.state).sessions();
        let notes: HashMap<_, _> = sessions
            .into_iter()
            .filter_map(|session| {
                let note = self.connector.notes.note(&session)?;
                Some((session, note))
            })
            .collect();
        if notes != self.noted {
            self.request(&ToHost::Notes(notes.clone()));
            self.noted = notes;
        }
    }

    /// Tells the host once that pages are rendered, as soon as they are.
    fn offer_html(&mut self) {
        if self.connector.html.enabled() && !self.offered {
            self.offered = true;
            self.request(&ToHost::HtmlOffered);
        }
    }

    /// Closes the connection, unless it is gone already, and ends every task. Returns why it
    /// ended.
    async fn close(mut self, ended: Ended) -> Ended {
        let gone = self.connection.close_reason();
        let ended = gone.map_or(ended, |error| self.connector.gone(error));
        // Before a stream is dropped, which would end that stream first.
        self.connection.close(0u8.into(), reason(&ended).as_bytes());
        self.tasks.shutdown().await;
        ended
    }
}

/// The next message of `from`.
pub(super) async fn next<T: DeserializeOwned>(from: &mut RecvStream) -> Result<T, Ended> {
    next_within(from, MAX_MESSAGE).await
}

/// The next message of `from`, which has at most `limit` bytes.
async fn next_within<T: DeserializeOwned>(from: &mut RecvStream, limit: u32) -> Result<T, Ended> {
    read(from, limit).await?.ok_or(Ended::StreamFinished)
}

pub(super) async fn write(to: &mut SendStream, frame: &[u8]) -> Result<(), Ended> {
    let written = to.write_all(frame).await;
    written.map_err(|error| FrameError::Io(error.into()).into())
}

pub(super) async fn pass_on(to: &mpsc::Sender<Received>, received: Received) {
    // The connection keeps the receiver until this task has ended.
    let _ = to.send(received).await;
}

/// Waits for the end of the control stream. The host says nothing on it after its facts.
async fn watch_control(mut from: RecvStream) -> Result<(), Ended> {
    let Facts(_) = next_within(&mut from, MAX_FACTS).await?;
    Err(Ended::FactsAgain)
}

/// Passes on the answer that the stream `from` brings. One that nothing in `state` waits for is
/// not read, so that a host cannot fill the memory with what it was not asked.
async fn read_answer(
    mut from: RecvStream,
    state: SharedState,
    to: mpsc::Sender<Received>,
) -> Result<(), Ended> {
    let request = next_within(&mut from, MAX_ANSWER_TO).await?;
    if !locked(&state).expects(&request) {
        // Fails only when the stream is over already.
        let _ = from.stop(0u8.into());
        return Ok(());
    }
    let answer: Answer = next(&mut from).await?;
    if answer.to() != request {
        return Err(Ended::OtherAnswer);
    }
    pass_on(&to, Received::Answer(answer)).await;
    Ok(())
}
