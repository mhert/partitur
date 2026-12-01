//! The port Partitur searches the content of its sessions through, and the vocabulary it speaks.
//!
//! [`Search`] is a command port like [`Files`](crate::Files): [`Search::search`] queues a query
//! over some sessions and returns at once, and the outcome arrives later as one
//! [`SearchEvent::Found`] naming the same request, so the core never waits on the disk.
//!
//! A hit is ranked by a [`HitRank`]: how closely the words of the query sit together
//! ([`MatchTier`]), whether it needed a typo to match, and whether the match is in a prompt of
//! the user rather than in what the agent wrote. Smaller ranks are better.

use std::cmp::Ordering;
use std::fmt;

use crate::ids::{ProjectId, SessionId};

/// A command port to the search index: [`search`](Self::search) queues a query and returns at
/// once; the outcome arrives later as one [`SearchEvent`] naming the same `request`.
pub trait Search: Send {
    /// Queues `query` over the content of `sessions`. A query that cannot run is answered all
    /// the same, with no hits.
    fn search(&self, request: SearchRequestId, query: String, sessions: Vec<SearchScope>);
}

/// Correlates a query queued through the [`Search`] port with the event that answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SearchRequestId(pub u64);

impl fmt::Display for SearchRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "search-{}", self.0)
    }
}

/// One session a query looks through, with the project that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchScope {
    /// The project of the session.
    pub project: ProjectId,
    /// The session.
    pub session: SessionId,
}

/// How closely the words of a query sit together in a hit. The best tier comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchTier {
    /// The words stand together as a phrase.
    Phrase,
    /// The words all occur in one message.
    OneMessage,
    /// The words occur in different messages of the session.
    Spread,
}

/// How good a hit is. The smaller rank is the better one: by [`tier`](Self::tier), then a match
/// without typos before one with, then a match in a prompt before one in the agent's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitRank {
    /// How closely the words sit together.
    pub tier: MatchTier,
    /// Whether the match needed a typo to be tolerated.
    pub typos: bool,
    /// Whether the match is in a prompt of the user.
    pub in_prompt: bool,
}

impl Ord for HitRank {
    fn cmp(&self, other: &Self) -> Ordering {
        self.tier
            .cmp(&other.tier)
            .then(self.typos.cmp(&other.typos))
            .then(other.in_prompt.cmp(&self.in_prompt))
    }
}

impl PartialOrd for HitRank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A session a query found, with the rank of its best match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The session that matched.
    pub session: SessionId,
    /// How good its best match is.
    pub rank: HitRank,
    /// A short piece of text around the match.
    pub snippet: String,
}

/// The outcome of one query queued through [`Search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchEvent {
    /// A query was carried out.
    Found {
        /// The request that was answered.
        request: SearchRequestId,
        /// The sessions that matched, best first.
        hits: Vec<SearchHit>,
    },
}

/// A [`Search`] that finds nothing and answers nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSearch;

impl Search for NoSearch {
    fn search(&self, _request: SearchRequestId, _query: String, _sessions: Vec<SearchScope>) {}
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn rank(tier: MatchTier, typos: bool, in_prompt: bool) -> HitRank {
        HitRank {
            tier,
            typos,
            in_prompt,
        }
    }

    #[test]
    fn a_rank_orders_by_tier_then_typos_then_prompt() {
        use MatchTier::{OneMessage, Phrase, Spread};
        assert!(rank(Phrase, true, false) < rank(OneMessage, false, true));
        assert!(rank(OneMessage, false, false) < rank(OneMessage, true, true));
        assert!(rank(Spread, false, true) < rank(Spread, false, false));
        assert!(rank(Spread, false, false) > rank(Spread, false, true));
        assert!(rank(Spread, true, true) > rank(OneMessage, false, false));
        assert_eq!(
            rank(Phrase, false, true).cmp(&rank(Phrase, false, true)),
            Ordering::Equal
        );
        assert_eq!(
            rank(Phrase, false, true).partial_cmp(&rank(Phrase, true, true)),
            Some(Ordering::Less)
        );
    }

    #[test]
    fn a_request_id_shows_as_search_n() {
        assert_eq!(SearchRequestId(7).to_string(), "search-7");
    }

    #[test]
    fn no_search_does_nothing() {
        NoSearch.search(SearchRequestId(1), "q".into(), Vec::new());
    }
}
