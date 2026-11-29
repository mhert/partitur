//! Reads GitHub's answer for the latest release.
//!
//! [`parse`] takes the JSON body of `releases/latest`, reads its `tag_name` and `html_url`,
//! strips one leading `v` from the tag and parses the rest as a semantic version. The address
//! is accepted only when it lies under Partitur's own release pages, so a changed or forged
//! answer can never make the notice point anywhere else.

use partitur_core::{Release, Version};
use serde::Deserialize;

/// The prefix every accepted release address starts with.
const RELEASE_PAGES: &str = "https://github.com/mhert/partitur/releases/";

/// Why GitHub's answer is no release.
#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    /// The body is not the JSON object with a tag and an address.
    #[error("the answer is not a release: {0}")]
    Json(#[source] serde_json::Error),
    /// The tag is no semantic version.
    #[error("the tag `{tag}` is no version: {source}")]
    Version {
        /// The tag as GitHub gave it.
        tag: String,
        /// Why it does not parse.
        #[source]
        source: semver::Error,
    },
    /// The address lies outside Partitur's release pages.
    #[error("the release address `{0}` is not on Partitur's release pages")]
    Url(String),
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    html_url: String,
}

/// Reads the body of `releases/latest`.
///
/// # Errors
///
/// [`AnswerError`] when the body is not a release object, the tag is no version or the address
/// is not one of Partitur's release pages.
pub fn parse(body: &str) -> Result<Release, AnswerError> {
    let latest: Latest = serde_json::from_str(body).map_err(AnswerError::Json)?;
    let tag = latest.tag_name;
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(&tag))
        .map_err(|source| AnswerError::Version { tag, source })?;
    if !latest.html_url.starts_with(RELEASE_PAGES) {
        return Err(AnswerError::Url(latest.html_url));
    }
    Ok(Release {
        version,
        url: latest.html_url,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic)]

    use super::*;

    const URL: &str = "https://github.com/mhert/partitur/releases/tag/v0.7.0";

    fn body(tag: &str, url: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","html_url":"{url}","draft":false}}"#)
    }

    #[test]
    fn a_release_is_read() {
        let release = parse(&body("v0.7.0", URL)).expect("release");
        assert_eq!(
            release,
            Release {
                version: Version::new(0, 7, 0),
                url: URL.to_owned()
            }
        );
    }

    #[test]
    fn a_tag_without_v_is_read() {
        let release = parse(&body("0.7.0", URL)).expect("release");
        assert_eq!(release.version, Version::new(0, 7, 0));
    }

    #[test]
    fn a_tag_that_is_no_version_is_an_error() {
        let error = parse(&body("nightly", URL)).expect_err("error");
        assert!(matches!(error, AnswerError::Version { ref tag, .. } if tag == "nightly"));
    }

    #[test]
    fn a_url_outside_the_release_pages_is_an_error() {
        for url in [
            "https://example.com/x",
            "http://github.com/mhert/partitur/releases/tag/v0.7.0",
            "https://github.com/other/partitur/releases/tag/v0.7.0",
        ] {
            let error = parse(&body("v0.7.0", url)).expect_err("error");
            assert!(
                matches!(error, AnswerError::Url(ref found) if found == url),
                "{url}"
            );
        }
    }

    #[test]
    fn a_malformed_body_is_an_error() {
        for text in ["not json", "{}"] {
            assert!(matches!(parse(text), Err(AnswerError::Json(_))), "{text}");
        }
    }

    #[test]
    fn errors_name_their_cause() {
        let version = parse(&body("nightly", URL)).expect_err("error").to_string();
        assert!(version.contains("nightly"), "{version}");
        let url = parse(&body("v1.0.0", "https://example.com/x"))
            .expect_err("error")
            .to_string();
        assert!(url.contains("https://example.com/x"), "{url}");
    }
}
