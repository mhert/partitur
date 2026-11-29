//! The port through which Partitur learns of a newer release, and what it reports.
//!
//! An [`Updates`] adapter looks up the latest published release in the background. [`check`]
//! returns at once and the outcome arrives later as one [`UpdatesEvent`]: the latest
//! [`Release`], or the reason the lookup failed. [`NoUpdates`] never answers. An
//! [`UpdateNotice`] is what the UI shows when that release is newer than the one running.
//!
//! [`check`]: Updates::check

use semver::Version;

/// A published release of Partitur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The release's version.
    pub version: Version,
    /// The address of the release's page.
    pub url: String,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdatesEvent {
    /// The latest published release.
    Latest(Release),
    /// The check failed, with the reason.
    Failed(String),
}

/// A newer release the user can be told about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateNotice {
    /// The newer release's version.
    pub version: Version,
    /// The address of its page.
    pub url: String,
}

/// A command port that looks up the latest release. Its method returns at once.
pub trait Updates: Send {
    /// Starts one lookup. Its outcome arrives later as an [`UpdatesEvent`].
    fn check(&mut self);
}

/// An [`Updates`] that does nothing and never answers.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoUpdates;

impl Updates for NoUpdates {
    fn check(&mut self) {}
}
