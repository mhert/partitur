//! The note each session's proposal tools carry: a sentence that names the backends and models
//! its project allows a proposal to suggest. The app writes the notes of every session whenever
//! the sessions or a project's settings change, and the tool server reads a session's note when
//! that session lists its tools, on the server's own thread; clones of a [`ToolNotes`] share the
//! one map, so the server sees what the app last wrote. A session without a note (its project's
//! settings unreadable or invalid) lists the proposal tools as they are. Whoever has to act on a
//! change, as the connection to a host does, listens with [`ToolNotes::on_change`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::ids::SessionId;
use crate::listeners::{Listeners, Listening};

/// The note of each session's proposal tools, shared between the app, which writes them, and
/// the tool server, which reads them. Clones share one map and its listeners.
#[derive(Debug, Clone, Default)]
pub struct ToolNotes(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    notes: Mutex<HashMap<SessionId, String>>,
    listeners: Listeners,
}

impl ToolNotes {
    /// Replaces every note with `notes`.
    pub fn replace(&self, notes: HashMap<SessionId, String>) {
        *self.locked() = notes;
        self.0.listeners.call();
    }

    /// Calls `listener` after every change until what this returns is dropped, on the thread that
    /// made the change and with no lock held, so it may read the value.
    ///
    /// ```
    /// use std::sync::mpsc::channel;
    ///
    /// use partitur_core::{SessionId, ToolNotes};
    ///
    /// let notes = ToolNotes::default();
    /// let session = SessionId::new();
    /// let (tell, told) = channel();
    /// let listening = notes.on_change({
    ///     let (notes, session) = (notes.clone(), session.clone());
    ///     move || {
    ///         let _ = tell.send(notes.note(&session));
    ///     }
    /// });
    ///
    /// notes.replace([(session, "Backends: claude.".to_owned())].into());
    ///
    /// assert_eq!(told.recv()?.as_deref(), Some("Backends: claude."));
    ///
    /// drop(listening);
    /// notes.replace([].into());
    /// assert!(told.try_recv().is_err());
    /// # Ok::<(), std::sync::mpsc::RecvError>(())
    /// ```
    pub fn on_change(&self, listener: impl Fn() + Send + Sync + 'static) -> Listening {
        self.0.listeners.add(listener)
    }

    /// The note of `session`'s proposal tools, `None` when it has none.
    #[must_use]
    pub fn note(&self, session: &SessionId) -> Option<String> {
        self.locked().get(session).cloned()
    }

    /// The map, also after a holder panicked: a note is replaced whole, so it is never half
    /// written.
    fn locked(&self) -> MutexGuard<'_, HashMap<SessionId, String>> {
        self.0.notes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_listener_may_read_what_changed() {
        let notes = ToolNotes::default();
        let session = SessionId::new();
        let read = Arc::new(Mutex::new(Vec::new()));
        let _listening = notes.on_change({
            let (notes, session, read) = (notes.clone(), session.clone(), Arc::clone(&read));
            move || read.lock().unwrap().push(notes.note(&session))
        });
        assert!(read.lock().unwrap().is_empty());

        notes
            .clone()
            .replace([(session, "Backends: a.".to_owned())].into());
        notes.replace(HashMap::new());

        assert_eq!(
            *read.lock().unwrap(),
            [Some("Backends: a.".to_owned()), None]
        );
    }
}
