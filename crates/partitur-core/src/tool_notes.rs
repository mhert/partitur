//! The note each session's proposal tools carry: a sentence that names the backends and models
//! its project allows a proposal to suggest. The app writes the notes of every session whenever
//! the sessions or a project's settings change, and the tool server reads a session's note when
//! that session lists its tools, on the server's own thread; clones of a [`ToolNotes`] share the
//! one map, so the server sees what the app last wrote. A session without a note (its project's
//! settings unreadable or invalid) lists the proposal tools as they are.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::ids::SessionId;

/// The note of each session's proposal tools, shared between the app, which writes them, and
/// the tool server, which reads them. Clones share one map.
#[derive(Debug, Clone, Default)]
pub struct ToolNotes(Arc<Mutex<HashMap<SessionId, String>>>);

impl ToolNotes {
    /// Replaces every note with `notes`.
    pub fn replace(&self, notes: HashMap<SessionId, String>) {
        *self.locked() = notes;
    }

    /// The note of `session`'s proposal tools, `None` when it has none.
    #[must_use]
    pub fn note(&self, session: &SessionId) -> Option<String> {
        self.locked().get(session).cloned()
    }

    /// The map, also after a holder panicked: a note is replaced whole, so it is never half
    /// written.
    fn locked(&self) -> MutexGuard<'_, HashMap<SessionId, String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
