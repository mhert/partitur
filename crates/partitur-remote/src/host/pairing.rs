//! The host's part of a pairing, as the module [`pairing`](crate::pairing) describes the exchange.
//!
//! What decides is [`Access::claim`](crate::access::Access::claim), which counts the guess, checks
//! the proof and spends the code in one step, so of several clients that know the code one alone is
//! paired. The rest is about what outlasts this host, the [`PairingRecords`]. That the code is
//! spent has to be kept before the host sends its own proof, and a client before it is let in and
//! told so. When either fails, the client is refused.
//!
//! A code whose end could not be kept stays spent for as long as this host runs. After a restart
//! it would be valid again, for the rest of its ten minutes and with all its guesses. That is
//! accepted: nobody was paired with it, and no proof of the host's was sent. After the fifth wrong
//! proof it means five more guesses at 130 random bits.
//!
//! The client has until the deadline of its arrival to say what it has to, and a limit of its own
//! to take the last answer. What was begun to be kept is waited for however long it takes, also
//! when the client or the host itself stops meanwhile.

#[cfg(test)]
mod tests;

use std::error::Error;
use std::sync::Arc;
use std::time::SystemTime;

use quinn::{Connection, ConnectionError, RecvStream, SendStream};
use thiserror::Error;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, timeout, timeout_at};

use super::Host;
use crate::access::{Claimed, ClientName, InvalidName, Refused};
use crate::code::{Binding, PairingCode, Proof};
use crate::endpoint::{CLOSING_LIMIT, peer_certificate};
use crate::frame::{FrameError, MAX_PAIRING, encode, read};
use crate::identity::Certificate;
use crate::message::{PairingRefusal, PairingToClient, PairingToHost};
use crate::pairing::binding;
use crate::reason::reason;

/// What a host keeps of its pairings between two runs. The methods are called on a thread where
/// they may take their time.
pub trait PairingRecords: Send + Sync {
    /// Sees to it that `code` cannot be used again, also after a restart. Another code that is
    /// offered by now stays.
    ///
    /// # Errors
    ///
    /// Fails when that cannot be kept. The code stays spent for as long as the host runs, and
    /// nobody is paired with it.
    fn code_spent(&self, code: &PairingCode) -> Result<(), RecordsError>;

    /// Keeps the client with `certificate` under `name`, or one like it that is free, and then lets
    /// [`Access`](crate::Access) [learn](crate::Access::learn) it.
    ///
    /// # Errors
    ///
    /// Fails when the client cannot be kept. `Access` must not have learned it then.
    fn remember(&self, name: &ClientName, certificate: &Certificate) -> Result<(), RecordsError>;
}

/// What is kept of the pairings cannot be read or changed.
#[derive(Debug, Error)]
#[error("the pairings cannot be read or kept")]
pub struct RecordsError(#[source] Box<dyn Error + Send + Sync>);

impl RecordsError {
    /// The failure that `error` caused. It is logged, so it must not hold a code.
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(error.into())
    }
}

/// Why a client was not paired.
#[derive(Debug, Error)]
enum Unpaired {
    /// It is told why.
    #[error("it was refused: {0:?}")]
    Refused(PairingRefusal),
    /// A proof could not be bound to it and its connection.
    #[error("TLS does not say who it is")]
    Unbound,
    /// It did not say what it had to, or take what it was told.
    #[error("it took too long")]
    Slow,
    /// It said something else than it should have.
    #[error("it does not follow the pairing")]
    Unexpected,
    /// It ended its stream too early.
    #[error("it ended the stream")]
    StreamFinished,
    /// It has no name that can be shown.
    #[error(transparent)]
    Name(#[from] InvalidName),
    /// A message could not be sent or read, or was not understood.
    #[error(transparent)]
    Frame(#[from] FrameError),
    /// The connection is gone.
    #[error(transparent)]
    Gone(#[from] ConnectionError),
}

/// Pairs the client at the other end of `connection` if it knows the code, and closes the
/// connection. The client has until `deadline` to do its part. Returns only once nothing is being
/// kept any more.
pub(super) async fn pair(connection: &Connection, deadline: Instant, host: &Host) {
    let client = peer_certificate(connection);
    let shown = client.as_ref().map(Certificate::fingerprint);
    let fingerprint = shown.map(tracing::field::display);
    match exchange(connection, deadline, host, client).await {
        Ok(()) => tracing::info!(fingerprint, "a client was paired"),
        // A code dies with the fifth of these, so they cannot fill the log.
        Err(Unpaired::Refused(PairingRefusal::WrongCode)) => {
            tracing::warn!(fingerprint, "a client tried a wrong pairing code");
        }
        // Anybody can cause this while a code is valid, so the usual log does not show it.
        Err(error) => {
            let reason = reason(&error);
            tracing::debug!(fingerprint, reason, "a client was not paired");
        }
    }
    // Without a word: the client may be anybody.
    connection.close(0u8.into(), b"");
}

/// Does the host's part with `client` on the stream that it opens.
async fn exchange(
    connection: &Connection,
    deadline: Instant,
    host: &Host,
    client: Option<Certificate>,
) -> Result<(), Unpaired> {
    let client = client.ok_or(Unpaired::Unbound)?;
    let binding = binding(connection, &client, &host.certificate).ok_or(Unpaired::Unbound)?;
    let (to_client, from_client) = in_time(deadline, connection.accept_bi()).await?;
    let mut talk = Talk {
        deadline,
        to_client,
        from_client,
    };
    let done = talk.pair(host, client, &binding).await;
    match &done {
        Ok(()) => talk.end(&PairingToClient::Remembered).await?,
        Err(Unpaired::Refused(refusal)) => talk.end(&PairingToClient::Refused(*refusal)).await?,
        Err(_) => {}
    }
    done
}

/// What `work` gives, if it is done by `deadline`.
async fn in_time<T, E>(
    deadline: Instant,
    work: impl Future<Output = Result<T, E>>,
) -> Result<T, Unpaired>
where
    Unpaired: From<E>,
{
    let done = timeout_at(deadline, work).await;
    Ok(done.map_err(|_| Unpaired::Slow)??)
}

/// The host's end of the stream of a pairing.
struct Talk {
    deadline: Instant,
    to_client: SendStream,
    from_client: RecvStream,
}

impl Talk {
    /// Lets `client` prove that it knows the code, proves the same to it and keeps it.
    async fn pair(
        &mut self,
        host: &Host,
        client: Certificate,
        binding: &Binding,
    ) -> Result<(), Unpaired> {
        let PairingToHost::ClientProves { proof } = self.next().await? else {
            return Err(Unpaired::Unexpected);
        };
        let proof = claim(host, binding, &proof).await?;
        let proven = encode(&PairingToClient::HostProves { proof }, MAX_PAIRING)?;
        in_time(self.deadline, write(&mut self.to_client, &proven)).await?;
        let PairingToHost::ClientIs { name } = self.next().await? else {
            return Err(Unpaired::Unexpected);
        };
        // Before anything is done with it, since it is whatever the client likes.
        let name: ClientName = name.parse()?;
        keep(host, move |records| records.remember(&name, &client)).await
    }

    async fn next(&mut self) -> Result<PairingToHost, Unpaired> {
        let message = in_time(self.deadline, read(&mut self.from_client, MAX_PAIRING)).await?;
        message.ok_or(Unpaired::StreamFinished)
    }

    /// Sends the last `message` and waits until the client has it, since what closing the
    /// connection overtakes is lost. The deadline may be over by now, because of the host itself.
    async fn end(&mut self, message: &PairingToClient) -> Result<(), Unpaired> {
        let frame = encode(message, MAX_PAIRING)?;
        // It fails when the client is gone, and one that does not take it is not waited for.
        let _ = timeout(CLOSING_LIMIT, async {
            write(&mut self.to_client, &frame).await?;
            let _ = self.to_client.finish();
            let _ = self.to_client.stopped().await;
            Ok::<_, FrameError>(())
        })
        .await;
        Ok(())
    }
}

async fn write(to: &mut SendStream, frame: &[u8]) -> Result<(), FrameError> {
    let written = to.write_all(frame).await;
    written.map_err(|error| FrameError::Io(error.into()))
}

/// The host's proof in return for the client's, once it is kept that the code is spent.
async fn claim(host: &Host, binding: &Binding, proof: &Proof) -> Result<Proof, Unpaired> {
    match host.access.claim(binding, proof, SystemTime::now()) {
        Ok(Claimed { code, proof }) => {
            keep(host, move |records| records.code_spent(&code)).await?;
            Ok(proof)
        }
        Err(Refused::NoCode) => Err(Unpaired::Refused(PairingRefusal::NoCode)),
        Err(Refused::WrongCode { spent }) => {
            if let Some(code) = spent {
                // The client is told the same when this fails: the proof was wrong either way.
                let _ = keep(host, move |records| records.code_spent(&code)).await;
            }
            Err(Unpaired::Refused(PairingRefusal::WrongCode))
        }
    }
}

/// Has the host's records do `work`, off the thread of the connections, and waits until that is
/// done. When it fails, the log says why.
async fn keep(
    host: &Host,
    work: impl FnOnce(&dyn PairingRecords) -> Result<(), RecordsError> + Send + 'static,
) -> Result<(), Unpaired> {
    let records = Arc::clone(&host.records);
    let failed = match spawn_blocking(move || work(records.as_ref())).await {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => reason(&error),
        Err(panicked) => reason(&panicked),
    };
    tracing::error!(
        reason = failed,
        "what a pairing leaves cannot be kept, so nobody is paired"
    );
    Err(Unpaired::Refused(PairingRefusal::NotRemembered))
}
