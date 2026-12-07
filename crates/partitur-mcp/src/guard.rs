//! What every request must pass before the tool server looks at it.
//!
//! [`check`] lets a request through only when all of this holds, checked in this order:
//!
//! 1. Its `Host` header is the server's own `127.0.0.1:<port>`. A page of another site whose
//!    name was pointed at the loopback address (DNS rebinding) sends its own name.
//! 2. It has no `Origin` header. No caller of the server is a browser.
//! 3. It carries the token of the session its path names: in an `Authorization: Bearer`
//!    header, or else as the path's last segment. When the header is there it decides, so a
//!    wrong header is refused even beside the right token in the path.
//!
//! The path is read here, before any route: its first segment names the session, and its last
//! one, unless it is that first one, is what the request offers as the token. So a path that
//! ends with a role offers the role's name, which is no session's token.

use partitur_core::SessionId;

use crate::tokens::Tokens;

/// The scheme of the `Authorization` header that carries a token.
const BEARER: &str = "bearer";

/// Why a request is not let through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Its `Host` header is not the server's own address.
    ForeignHost,
    /// It has an `Origin` header, as only a browser's request does.
    FromBrowser,
    /// It does not carry the token of the session its path names.
    NoToken,
}

/// Checks one request to the server that serves as `host` (`127.0.0.1:<port>`): its
/// `host_header`, then its `origin`, then the token it offers for the session `path` names,
/// in its `authorization` header or else in the path.
///
/// # Errors
///
/// Returns the first [`Refusal`] that applies.
pub(crate) fn check(
    host: &str,
    tokens: &Tokens,
    path: &str,
    host_header: Option<&str>,
    origin: Option<&str>,
    authorization: Option<&str>,
) -> Result<(), Refusal> {
    if host_header != Some(host) {
        return Err(Refusal::ForeignHost);
    }
    if origin.is_some() {
        return Err(Refusal::FromBrowser);
    }
    let mut segments = path.strip_prefix('/').unwrap_or(path).split('/');
    let session = segments
        .next()
        .and_then(|segment| segment.parse::<SessionId>().ok())
        .ok_or(Refusal::NoToken)?;
    let offered = match authorization {
        Some(header) => bearer_token(header),
        None => segments.next_back(),
    };
    match offered {
        Some(offered) if tokens.admits(&session, offered) => Ok(()),
        _ => Err(Refusal::NoToken),
    }
}

/// The token of an `Authorization` header's value: what follows `Bearer` and one space, the
/// scheme in any case. Any other value carries none.
fn bearer_token(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    scheme.eq_ignore_ascii_case(BEARER).then_some(token)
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

    const HOST: &str = "127.0.0.1:4000";

    /// The tokens that hold a session's token, the session and its token.
    fn known() -> (Tokens, SessionId, String) {
        let tokens = Tokens::default();
        let session = SessionId::new();
        let token = tokens.token_of(&session);
        (tokens, session, token)
    }

    #[test]
    fn the_header_token_lets_a_request_through() {
        let (tokens, session, token) = known();
        let bearer = format!("Bearer {token}");

        for path in [
            format!("/{session}"),
            format!("/{session}/orchestrator"),
            format!("/{session}/child"),
        ] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), None, Some(&bearer)),
                Ok(())
            );
        }
    }

    #[test]
    fn the_url_token_lets_a_request_through() {
        let (tokens, session, token) = known();

        for path in [
            format!("/{session}/{token}"),
            format!("/{session}/orchestrator/{token}"),
            format!("/{session}/child/{token}"),
        ] {
            assert_eq!(check(HOST, &tokens, &path, Some(HOST), None, None), Ok(()));
        }
    }

    #[test]
    fn a_request_without_a_token_is_refused() {
        let (tokens, session, _) = known();

        for path in [
            format!("/{session}"),
            format!("/{session}/orchestrator"),
            format!("/{session}/child"),
        ] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), None, None),
                Err(Refusal::NoToken)
            );
        }
    }

    #[test]
    fn another_sessions_token_is_refused() {
        let (tokens, session, _) = known();
        let other = tokens.token_of(&SessionId::new());

        assert_eq!(
            check(
                HOST,
                &tokens,
                &format!("/{session}"),
                Some(HOST),
                None,
                Some(&format!("Bearer {other}"))
            ),
            Err(Refusal::NoToken)
        );
        assert_eq!(
            check(
                HOST,
                &tokens,
                &format!("/{session}/{other}"),
                Some(HOST),
                None,
                None
            ),
            Err(Refusal::NoToken)
        );
    }

    #[test]
    fn the_bearer_scheme_is_read_whatever_its_case() {
        let (tokens, session, token) = known();
        let path = format!("/{session}");

        for good in [format!("bearer {token}"), format!("BEARER {token}")] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), None, Some(&good)),
                Ok(()),
                "{good}"
            );
        }
        for bad in [
            token.clone(),
            format!("Basic {token}"),
            format!("Bearer{token}"),
            format!("Bearer  {token}"),
            "Bearer ".to_owned(),
            "Bearer".to_owned(),
            String::new(),
        ] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), None, Some(&bad)),
                Err(Refusal::NoToken),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_wrong_header_is_refused_even_with_the_right_url_token() {
        let (tokens, session, token) = known();

        assert_eq!(
            check(
                HOST,
                &tokens,
                &format!("/{session}/{token}"),
                Some(HOST),
                None,
                Some("Bearer nope")
            ),
            Err(Refusal::NoToken)
        );
    }

    #[test]
    fn a_foreign_host_is_refused() {
        let (tokens, session, token) = known();
        let path = format!("/{session}/{token}");

        for host in [
            None,
            Some(""),
            Some("127.0.0.1:4001"),
            Some("127.0.0.1"),
            Some("localhost:4000"),
            Some("127.0.0.1.evil.example:4000"),
            Some("evil.example"),
        ] {
            assert_eq!(
                check(HOST, &tokens, &path, host, None, None),
                Err(Refusal::ForeignHost),
                "{host:?}"
            );
        }
    }

    #[test]
    fn a_request_with_an_origin_is_refused() {
        let (tokens, session, token) = known();
        let path = format!("/{session}/{token}");

        for origin in ["http://127.0.0.1:4000", "https://evil.example", "null", ""] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), Some(origin), None),
                Err(Refusal::FromBrowser),
                "{origin}"
            );
        }
    }

    #[test]
    fn the_host_is_checked_before_the_origin_and_the_origin_before_the_token() {
        let (tokens, session, _) = known();
        let path = format!("/{session}");

        assert_eq!(
            check(
                HOST,
                &tokens,
                &path,
                Some("evil.example"),
                Some("null"),
                None
            ),
            Err(Refusal::ForeignHost)
        );
        assert_eq!(
            check(HOST, &tokens, &path, Some(HOST), Some("null"), None),
            Err(Refusal::FromBrowser)
        );
    }

    #[test]
    fn a_path_that_names_no_session_is_refused() {
        let (tokens, _, token) = known();

        for path in [
            String::new(),
            "/".to_owned(),
            "/not-a-session".to_owned(),
            format!("/not-a-session/{token}"),
        ] {
            assert_eq!(
                check(HOST, &tokens, &path, Some(HOST), None, None),
                Err(Refusal::NoToken),
                "{path}"
            );
        }
    }

    #[test]
    fn a_trailing_slash_does_not_hide_the_token() {
        let (tokens, session, token) = known();

        assert_eq!(
            check(
                HOST,
                &tokens,
                &format!("/{session}/{token}/"),
                Some(HOST),
                None,
                None
            ),
            Err(Refusal::NoToken)
        );
    }
}
