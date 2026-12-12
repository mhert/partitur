//! A read-only request to git: the id it goes out under, with its queries.
//!
//! A component returns it, having drawn the id under its own owner, and the router queues it at
//! the port as it is. It is a value with no variants, so it cannot grow into a shared effect
//! type (rule 5 in the module docs of the app).

use crate::git::GitQuery;
use crate::ids::GitRequestId;

/// A read-only request to git: the queries to run under the id their answers come back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GitAsk {
    /// The id the answers come back under.
    pub(super) request: GitRequestId,
    /// The queries to run, answered in this order.
    pub(super) queries: Vec<GitQuery>,
}
