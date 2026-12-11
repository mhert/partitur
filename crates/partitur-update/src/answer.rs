//! Reads GitHub's answer for the latest release.
//!
//! [`parse`] takes the JSON body of `releases/latest`, reads its `tag_name`, strips one
//! leading `v` from the tag and parses the rest as a semantic version. The release's address
//! is not taken from the answer: it is made here, from Partitur's own release pages and the
//! tag, so a changed or forged answer can never make the notice point anywhere else. A tag
//! that parsed holds nothing but what a version may, so it stands in the address as it is.

use partitur_core::{Release, Version};
use serde::Deserialize;

use crate::REPOSITORY;

/// Why GitHub's answer is no release.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AnswerError {
    /// The body is not the JSON object with a tag.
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
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
}

/// The page of the release tagged `tag` on Partitur's release pages.
fn release_page(tag: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/tag/{tag}")
}

/// Reads the body of `releases/latest`.
///
/// # Errors
///
/// [`AnswerError`] when the body is not a release object or the tag is no version.
pub(crate) fn parse(body: &str) -> Result<Release, AnswerError> {
    let latest: Latest = serde_json::from_str(body).map_err(AnswerError::Json)?;
    let tag = latest.tag_name;
    let version = match Version::parse(tag.strip_prefix('v').unwrap_or(&tag)) {
        Ok(version) => version,
        Err(source) => return Err(AnswerError::Version { tag, source }),
    };
    Ok(Release {
        version,
        url: release_page(&tag),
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
    fn the_address_is_made_from_the_tag_whatever_the_answer_names() {
        for url in [
            "https://example.com/x",
            "http://github.com/mhert/partitur/releases/tag/v0.7.0",
            "https://github.com/other/partitur/releases/tag/v0.7.0",
            "https://github.com/mhert/partitur/releases/../../../evil",
        ] {
            let release = parse(&body("v0.7.0", url)).expect("release");
            assert_eq!(release.url, URL, "{url}");
        }
        let release = parse(r#"{"tag_name":"0.8.0-rc.1+build.5"}"#).expect("release");
        assert_eq!(
            release.url,
            "https://github.com/mhert/partitur/releases/tag/0.8.0-rc.1+build.5"
        );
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
        let json = parse("not json").expect_err("error").to_string();
        assert!(json.contains("not a release"), "{json}");
    }
}
