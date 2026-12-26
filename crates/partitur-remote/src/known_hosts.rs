//! What a laptop knows of the hosts it was paired with, and who it is itself.

use std::sync::Arc;

use partitur_core::HostId;

use crate::access::LaptopName;
use crate::host::RecordsError;
use crate::identity::{Certificate, Identity};

/// What this computer knows of the hosts it was paired with. The program keeps it between two runs.
/// The methods are called on a thread where they may take their time.
pub trait KnownHosts: Send + Sync + 'static {
    /// Who this computer is. The hosts know it by the certificate, so it stays the same.
    ///
    /// # Errors
    ///
    /// Fails when that cannot be read, or not be made at the first use.
    fn identity(&self) -> Result<Arc<Identity>, RecordsError>;

    /// What this computer calls itself when it is paired.
    fn laptop(&self) -> LaptopName;

    /// The certificate `host` was paired with, `None` when it was not.
    ///
    /// # Errors
    ///
    /// Fails when that cannot be read.
    fn certificate(&self, host: &HostId) -> Result<Option<Certificate>, RecordsError>;

    /// Keeps `certificate` as that of `host`, in place of the one there was.
    ///
    /// # Errors
    ///
    /// Fails when it cannot be kept. The one there was stays then.
    fn remember(&self, host: &HostId, certificate: &Certificate) -> Result<(), RecordsError>;

    /// Forgets the certificate of `host`, if there is one.
    ///
    /// # Errors
    ///
    /// Fails when it is still kept.
    fn forget(&self, host: &HostId) -> Result<(), RecordsError>;
}
