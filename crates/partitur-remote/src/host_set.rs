//! The hosts there are now, and the thread that changes them.
//!
//! The ports of the [router](crate::router) use the hosts through [`Hosts::with`], under the lock
//! of the set. That is held for no longer than it takes to queue a command, since everything that
//! may wait is done by one thread, the worker, which carries out the commands of [`HostLinks`] in
//! their order. Nobody but the worker ever has a [`RemoteHost`] of its own: it takes one out of the
//! set first and drops it afterwards, without the lock, as that waits for the end of the
//! connection.
//!
//! A pairing may take half a minute, so each has a thread of its own, which tells the worker what
//! came of it. The worker keeps the certificate, and then the app is told.
//!
//! Dropping the port ends all connections and waits for that. It does not wait for a pairing: what
//! still comes of one is thrown away.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};

use partitur_core::{
    HostEvent, HostId, HostLinkId, HostLinks, HostTarget, HtmlOffer, NotConnected, ToolNotes,
    TypedCode, Version,
};

use crate::code::PairingCode;
use crate::endpoint::ConnectError;
use crate::identity::Certificate;
use crate::known_hosts::KnownHosts;
use crate::laptop::{HostAddress, RemoteHost, Sinks};
use crate::pairing::{PairError, pair};
use crate::reason::reason;

/// What the connections to the hosts are made with.
#[derive(Clone)]
pub struct Linking {
    /// The certificates of the hosts, and who this computer is.
    pub known: Arc<dyn KnownHosts>,
    /// This Partitur's version. A host with another one is refused.
    pub version: Version,
    /// The notes of the sessions' tools. Each host is told those of its own sessions.
    pub notes: ToolNotes,
    /// Whether pages are rendered here.
    pub html: HtmlOffer,
}

/// The hosts there are now, whether they are connected or not. Clones share them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Hosts(Arc<Mutex<HashMap<HostId, RemoteHost>>>);

impl Hosts {
    /// What `run` makes of the host named `name`. It must not wait, and must not keep the host.
    pub(crate) fn with<T>(
        &self,
        name: &HostId,
        run: impl FnOnce(&RemoteHost) -> T,
    ) -> Result<T, NotConnected> {
        let hosts = self.locked();
        let host = hosts.get(name).ok_or_else(|| NotConnected(name.clone()))?;
        Ok(run(host))
    }

    /// The hosts, also after a holder panicked: none leaves them half changed.
    fn locked(&self) -> MutexGuard<'_, HashMap<HostId, RemoteHost>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the worker is told to do.
enum Order {
    Connect(HostLinkId, HostTarget),
    Pair(HostTarget, TypedCode),
    /// What came of a pairing with the host.
    Paired(HostId, Result<Certificate, PairError>),
    Disconnect(HostId),
    Forget(HostId),
    /// End all connections, and the worker.
    Stop,
}

/// The port that changes `hosts`.
pub(crate) struct Links {
    orders: mpsc::Sender<Order>,
    worker: Option<JoinHandle<()>>,
}

impl Links {
    /// Starts the worker, which has the hosts feed `sinks`.
    ///
    /// # Errors
    ///
    /// Returns [`ConnectError::Spawn`] when its thread cannot be started.
    pub(crate) fn start(hosts: Hosts, with: Linking, sinks: Sinks) -> Result<Self, ConnectError> {
        let (orders, given) = mpsc::channel();
        let worker = Worker {
            hosts,
            with,
            sinks,
            orders: orders.clone(),
        };
        let thread = thread::Builder::new().name("hosts".to_owned());
        let worker = thread.spawn(move || worker.run(&given));
        Ok(Self {
            orders,
            worker: Some(worker.map_err(ConnectError::Spawn)?),
        })
    }

    fn order(&self, order: Order) {
        // The worker ends only with this port.
        let _ = self.orders.send(order);
    }
}

impl HostLinks for Links {
    fn connect(&self, link: HostLinkId, to: HostTarget) {
        self.order(Order::Connect(link, to));
    }

    fn pair(&self, to: HostTarget, code: TypedCode) {
        self.order(Order::Pair(to, code));
    }

    fn disconnect(&self, host: &HostId) {
        self.order(Order::Disconnect(host.clone()));
    }

    fn forget(&self, host: &HostId) {
        self.order(Order::Forget(host.clone()));
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        self.order(Order::Stop);
        if let Some(worker) = self.worker.take() {
            // Nothing is left to do after a panic either.
            let _ = worker.join();
        }
    }
}

/// What the thread that changes the hosts works with.
struct Worker {
    hosts: Hosts,
    with: Linking,
    sinks: Sinks,
    /// For the threads of the pairings.
    orders: mpsc::Sender<Order>,
}

impl Worker {
    /// Carries out the orders `given` until one of them is to stop, and ends all connections.
    fn run(self, given: &mpsc::Receiver<Order>) {
        for order in given {
            match order {
                Order::Connect(link, to) => self.connect(link, to),
                Order::Pair(to, code) => self.pair(to, &code),
                Order::Paired(host, paired) => self.paired(host, paired),
                Order::Disconnect(host) => self.disconnect(&host),
                Order::Forget(host) => self.forget(&host),
                Order::Stop => break,
            }
        }
        let hosts = std::mem::take(&mut *self.hosts.locked());
        drop(hosts);
    }

    fn connect(&self, link: HostLinkId, to: HostTarget) {
        self.disconnect(&to.host);
        let host = to.host.clone();
        if let Err(reason) = self.try_connect(link, to) {
            tracing::info!(%host, reason, "not connected");
            self.tell(HostEvent::Lost { host, link, reason });
        }
    }

    /// Adds the host `to`, which connects in the background, or says why it cannot.
    fn try_connect(&self, link: HostLinkId, to: HostTarget) -> Result<(), String> {
        let HostTarget { host, address } = to;
        let known = &self.with.known;
        let certificate = known
            .certificate(&host)
            .map_err(|error| reason(&error))?
            .ok_or_else(|| {
                format!(
                    "{host} is not paired with this computer; run \"partitur pair\" there and \
                     enter the code in the settings"
                )
            })?;
        let identity = known.identity().map_err(|error| reason(&error))?;
        let to = HostAddress {
            host: host.clone(),
            link,
            address,
            certificate,
            identity,
        };
        let Linking {
            version,
            notes,
            html,
            ..
        } = self.with.clone();
        // Under the lock, since the app may use the host as soon as it hears that it is connected.
        // Nothing here waits: the connection is made on the host's own thread.
        let mut hosts = self.hosts.locked();
        let remote = RemoteHost::connect(to, version, notes, html, self.sinks.clone())
            .map_err(|error| reason(&error))?;
        hosts.insert(host, remote);
        Ok(())
    }

    /// Starts to pair with `to`.
    fn pair(&self, to: HostTarget, code: &TypedCode) {
        let host = to.host.clone();
        if let Err(reason) = self.try_pair(to, code) {
            self.failed(host, reason);
        }
    }

    /// Pairs with `to` on a thread of its own, or says why that cannot be tried.
    fn try_pair(&self, to: HostTarget, code: &TypedCode) -> Result<(), String> {
        let HostTarget { host, address } = to;
        let code: PairingCode = code.as_str().parse().map_err(|error| reason(&error))?;
        let identity = self.with.known.identity();
        let identity = identity.map_err(|error| reason(&error))?;
        let name = self.with.known.laptop();
        let orders = self.orders.clone();
        let work = move || {
            let paired = pair(&address, &identity, &code, &name);
            // Without the worker the app is gone, and what came of it with it.
            let _ = orders.send(Order::Paired(host, paired));
        };
        let thread = thread::Builder::new().name("pairing".to_owned());
        let started = thread.spawn(work).map_err(ConnectError::Spawn);
        // Not waited for, also at the end.
        started.map(drop).map_err(|error| reason(&error))
    }

    /// Keeps the certificate that a pairing with `host` gave, and tells the app what came of it.
    fn paired(&self, host: HostId, paired: Result<Certificate, PairError>) {
        let kept = match paired {
            Ok(certificate) => {
                let kept = self.with.known.remember(&host, &certificate);
                kept.map_err(|error| reason(&error))
            }
            Err(error) => Err(reason(&error)),
        };
        match kept {
            Ok(()) => {
                tracing::info!(%host, "paired");
                self.tell(HostEvent::Paired { host });
            }
            Err(reason) => self.failed(host, reason),
        }
    }

    fn failed(&self, host: HostId, reason: String) {
        tracing::info!(%host, reason, "not paired");
        self.tell(HostEvent::PairingFailed { host, reason });
    }

    fn disconnect(&self, host: &HostId) {
        let gone = self.hosts.locked().remove(host);
        // Without the lock, since it waits until the connection has ended.
        drop(gone);
    }

    fn forget(&self, host: &HostId) {
        self.disconnect(host);
        if let Err(error) = self.with.known.forget(host) {
            // The app does not use the host any more, whatever is still kept of it.
            let error: &dyn Error = &error;
            tracing::error!(%host, error = reason(error), "the host cannot be forgotten");
        }
    }

    fn tell(&self, event: HostEvent) {
        // Without a receiver the app is gone.
        let _ = self.sinks.hosts.unbounded_send(event);
    }
}
