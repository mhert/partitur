//! The secret of each session that calls the tool server.
//!
//! [`Tokens`] makes a session's token the first time it is asked for and keeps it for the
//! run, so an agent that is started a second time for the same session is handed the token
//! its first process still uses. The server admits a call only with the token of the session
//! it names. A token is never part of a tool's output. Once a session is forgotten, which its
//! backend asks for when it closes the session, its token is admitted no more, and the session
//! gets a new one should it be asked for again.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use partitur_core::SessionId;
use uuid::Uuid;

/// The tokens of the sessions, by session. Clones share the one map.
#[derive(Debug, Clone, Default)]
pub(crate) struct Tokens(Arc<Mutex<HashMap<SessionId, String>>>);

impl Tokens {
    /// The token of `session`, made on the first call and the same on every later one: 64
    /// hex digits from two random UUIDs.
    pub(crate) fn token_of(&self, session: &SessionId) -> String {
        // A thread that panicked while it held the lock left the map whole: it only ever
        // inserts one finished entry.
        let mut tokens = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tokens
            .entry(session.clone())
            .or_insert_with(|| format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()))
            .clone()
    }

    /// The token of `session`, `None` when none was made yet or it was forgotten.
    pub(crate) fn known_token(&self, session: &SessionId) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .cloned()
    }

    /// Forgets the token of `session`, if it has one.
    pub(crate) fn forget(&self, session: &SessionId) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }

    /// Whether `offered` is the token of `session`. A session without a token admits nothing.
    /// Every byte is compared whatever the earlier ones were, so the time the answer takes
    /// tells nothing about where a wrong token went wrong.
    pub(crate) fn admits(&self, session: &SessionId, offered: &str) -> bool {
        let tokens = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(token) = tokens.get(session) else {
            return false;
        };
        let differing = token
            .bytes()
            .zip(offered.bytes())
            .fold(0, |differing, (ours, theirs)| differing | (ours ^ theirs));
        token.len() == offered.len() && differing == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use super::*;

    #[test]
    fn a_session_keeps_its_token() {
        let tokens = Tokens::default();
        let session = SessionId::new();

        assert_eq!(tokens.token_of(&session), tokens.token_of(&session));
    }

    #[test]
    fn a_token_is_64_hex_digits_and_each_sessions_differs() {
        let tokens = Tokens::default();

        let (a, b) = (
            tokens.token_of(&SessionId::new()),
            tokens.token_of(&SessionId::new()),
        );

        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|byte| byte.is_ascii_hexdigit()), "{a}");
        assert_ne!(a, b);
    }

    #[test]
    fn the_two_halves_of_a_token_differ() {
        let token = Tokens::default().token_of(&SessionId::new());

        assert_ne!(token[..32], token[32..]);
    }

    #[test]
    fn only_a_sessions_own_token_is_admitted() {
        let tokens = Tokens::default();
        let (mine, other) = (SessionId::new(), SessionId::new());
        let token = tokens.token_of(&mine);
        let others = tokens.token_of(&other);

        assert!(tokens.admits(&mine, &token));
        assert!(!tokens.admits(&mine, &others));
        assert!(!tokens.admits(&mine, ""));
        assert!(!tokens.admits(&mine, &token[..63]));
        assert!(!tokens.admits(&mine, &format!("{token}0")));
    }

    #[test]
    fn a_token_that_differs_in_one_digit_is_not_admitted() {
        let tokens = Tokens::default();
        let session = SessionId::new();
        let token = tokens.token_of(&session);

        for at in [0, 31, 63] {
            let mut digits = token.clone().into_bytes();
            digits[at] = if digits[at] == b'0' { b'1' } else { b'0' };
            let changed = String::from_utf8(digits).unwrap();

            assert!(!tokens.admits(&session, &changed), "digit {at}");
        }
    }

    #[test]
    fn two_digits_changed_alike_are_not_admitted() {
        let tokens = Tokens::default();
        let session = SessionId::new();
        let mut digits = tokens.token_of(&session).into_bytes();
        // The same bit flipped in two digits: differences that would cancel each other out
        // were they not gathered one by one.
        digits[0] ^= 1;
        digits[1] ^= 1;
        let changed = String::from_utf8(digits).unwrap();

        assert!(!tokens.admits(&session, &changed));
    }

    #[test]
    fn a_forgotten_session_admits_nothing_and_gets_a_new_token() {
        let tokens = Tokens::default();
        let (session, other) = (SessionId::new(), SessionId::new());
        let old = tokens.token_of(&session);
        let others = tokens.token_of(&other);

        tokens.forget(&session);

        assert!(!tokens.admits(&session, &old));
        assert!(
            tokens.admits(&other, &others),
            "another session lost its token"
        );
        let new = tokens.token_of(&session);
        assert_ne!(new, old);
        assert!(tokens.admits(&session, &new));
    }

    #[test]
    fn forgetting_a_session_without_a_token_changes_nothing() {
        let tokens = Tokens::default();
        let other = SessionId::new();
        let others = tokens.token_of(&other);

        tokens.forget(&SessionId::new());

        assert!(tokens.admits(&other, &others));
    }

    #[test]
    fn a_session_without_a_token_admits_nothing() {
        let tokens = Tokens::default();

        assert!(!tokens.admits(&SessionId::new(), ""));
    }

    #[test]
    fn clones_share_the_tokens() {
        let tokens = Tokens::default();
        let session = SessionId::new();

        let token = tokens.clone().token_of(&session);

        assert!(tokens.admits(&session, &token));
    }
}
