//! The laptop's side of one session: the stream that carries it, and the reply to a tool call of
//! its agent.
//!
//! A session's stream is opened with the session's first command and lasts as long as the
//! connection, also over a close and a new opening, so that these keep their order. It is written
//! from a channel, and every report it brings is passed on whole.

use partitur_core::{SessionId, ToolAnswer, ToolReply};
use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc;

use super::connection::{Received, next, pass_on, write};
use super::ended::Ended;
use super::{Order, SharedState, locked};
use crate::frame::{MAX_MESSAGE, encode};
use crate::message::{CallId, Lane, SessionCommand};

/// Opens the stream of `session`, writes `frames` to it and passes on what comes back to `to`.
/// It only ends with an error, or when the connection ends its tasks.
pub(super) async fn run_lane(
    connection: Connection,
    session: SessionId,
    frames: mpsc::UnboundedReceiver<Vec<u8>>,
    to: mpsc::Sender<Received>,
) -> Result<(), Ended> {
    let (mut send, recv) = connection.open_bi().await?;
    let lane = Lane {
        session: session.clone(),
    };
    write(&mut send, &encode(&lane, MAX_MESSAGE)?).await?;
    // Neither half is dropped inside a message unless the other failed, which ends the
    // connection.
    tokio::try_join!(write_frames(send, frames), read_reports(recv, session, to))?;
    Ok(())
}

/// Writes `frames` in order until no more can come. The stream ends then, which only the end of
/// the connection may bring about: a host takes it for that.
pub(super) async fn write_frames(
    mut to: SendStream,
    mut frames: mpsc::UnboundedReceiver<Vec<u8>>,
) -> Result<(), Ended> {
    while let Some(frame) = frames.recv().await {
        write(&mut to, &frame).await?;
    }
    Ok(())
}

async fn read_reports(
    mut from: RecvStream,
    session: SessionId,
    to: mpsc::Sender<Received>,
) -> Result<(), Ended> {
    loop {
        let report = next(&mut from).await?;
        let session = session.clone();
        pass_on(&to, Received::Report { session, report }).await;
    }
}

/// Where the app answers a tool call of an agent on a host. Whether the call still waits is kept
/// in the host's state, which ends the wait with the session, the call or the connection.
#[derive(Debug)]
pub(super) struct LaneReply {
    pub(super) state: SharedState,
    /// Weak, since the app may keep the reply longer than the connection lasts.
    pub(super) orders: mpsc::WeakUnboundedSender<Order>,
    pub(super) session: SessionId,
    pub(super) call: CallId,
}

impl ToolReply for LaneReply {
    fn is_waiting(&self) -> bool {
        locked(&self.state).waits(&self.session, self.call)
    }

    fn send(&self, answer: ToolAnswer) {
        // The answer is ordered under the lock, so before anything that ends the session.
        let mut state = locked(&self.state);
        if state.answer_call(&self.session, self.call)
            && let Some(orders) = self.orders.upgrade()
        {
            let session = self.session.clone();
            let call = self.call;
            let command = SessionCommand::Answer { call, answer };
            // The thread is gone only once the host is lost, and then no call waits.
            let _ = orders.send(Order::Session { session, command });
        }
    }
}
