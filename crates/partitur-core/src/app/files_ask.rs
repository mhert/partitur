//! A request to the files port: the id it goes out under, with its queries.
//!
//! Several components return it, each drawing the id under its own owner, and the router sends
//! it to the port as it is. It is a value with no variants, so it cannot grow into a shared
//! effect type (rule 5 in the module docs of the app).

use crate::files::{FilesQuery, FilesRequestId};

/// A request to the files port: the queries to run under the id their answers come back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FilesAsk {
    /// The id the answers come back under.
    pub(super) request: FilesRequestId,
    /// The queries to run, answered in this order.
    pub(super) queries: Vec<FilesQuery>,
}
