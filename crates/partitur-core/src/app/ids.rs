//! The ids of the requests the app sends to its ports, drawn from one place.
//!
//! Each kind of request has its own sequence, so an id is unique among the requests of its kind.
//! The value is plain data: whoever needs an id is handed `&mut Ids`.

use crate::config_file::ConfigRequestId;
use crate::files::FilesRequestId;
use crate::ids::{GitRequestId, ProjectId, RequestId, SessionId};
use crate::store::LoadId;

/// The last id drawn of each kind of request.
#[derive(Debug, Default)]
pub(super) struct Ids {
    /// The last [`RequestId`] drawn.
    request: u64,
    /// The last [`LoadId`] drawn.
    load: u64,
    /// The last [`FilesRequestId`] drawn.
    files: u64,
    /// The last [`ConfigRequestId`] drawn.
    config: u64,
    /// The last [`GitRequestId`] drawn.
    git: u64,
}

impl Ids {
    /// Ids none of which has been drawn yet: each kind starts at 1.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// The next id of a request to a session's backend.
    pub(super) fn request(&mut self) -> RequestId {
        self.request = self.request.saturating_add(1);
        RequestId(self.request)
    }

    /// The id of a new session. Session ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "session ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn session(&mut self) -> SessionId {
        SessionId::new()
    }

    /// The id of a new project. Project ids are random, so this draws from no sequence.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the component that opens projects takes its ids from here in a later step"
        )
    )]
    #[expect(
        clippy::unused_self,
        reason = "project ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn project(&mut self) -> ProjectId {
        ProjectId::new()
    }

    /// The next id of a load of a session's records.
    pub(super) fn load(&mut self) -> LoadId {
        self.load = self.load.saturating_add(1);
        LoadId(self.load)
    }

    /// The next id of a request to the files port.
    pub(super) fn files(&mut self) -> FilesRequestId {
        self.files += 1;
        FilesRequestId(self.files)
    }

    /// The next id of a request to the config file.
    pub(super) fn config(&mut self) -> ConfigRequestId {
        self.config = self.config.saturating_add(1);
        ConfigRequestId(self.config)
    }

    /// The next id of a request to git.
    pub(super) fn git(&mut self) -> GitRequestId {
        self.git += 1;
        GitRequestId(self.git)
    }
}

#[cfg(test)]
mod tests;
