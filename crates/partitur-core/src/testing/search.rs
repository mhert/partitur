//! A recording stand-in for the [`Search`] port.
//!
//! [`MemorySearch`] is a cheap handle to a shared list of the queries it was asked, so a test
//! keeps one clone and hands the other to the code under test. It answers none by itself.

use std::sync::{Arc, Mutex};

use super::locked;
use crate::search::{Search, SearchRequestId, SearchScope};

/// A query as it was queued: its request, its text and the sessions it looks through.
type Request = (SearchRequestId, String, Vec<SearchScope>);

/// A [`Search`] that records its queries and answers none.
#[derive(Debug, Clone, Default)]
pub struct MemorySearch {
    requests: Arc<Mutex<Vec<Request>>>,
}

impl MemorySearch {
    /// A port that was asked nothing yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The queries asked so far, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<(SearchRequestId, String, Vec<SearchScope>)> {
        locked(&self.requests).clone()
    }
}

impl Search for MemorySearch {
    fn search(&self, request: SearchRequestId, query: String, sessions: Vec<SearchScope>) {
        locked(&self.requests).push((request, query, sessions));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{ProjectId, SessionId};

    #[test]
    fn memory_search_records_requests() {
        let search = MemorySearch::new();
        assert!(search.requests().is_empty());
        let scope = SearchScope {
            project: ProjectId::new(),
            session: SessionId::new(),
        };
        search
            .clone()
            .search(SearchRequestId(3), "q".into(), vec![scope.clone()]);
        assert_eq!(
            search.requests(),
            vec![(SearchRequestId(3), "q".to_string(), vec![scope])]
        );
    }
}
