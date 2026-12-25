//! Telling apart what a clicked link or path in an agent's answer points at.
//!
//! A target is a web link (handed to the link opener), a file or folder with an optional line
//! (handed to the file opener), or a fragment inside the same document (which opens nothing).
//! [`classify`] is a pure function of the text, so it never touches the file system; whether a
//! relative path exists is decided later, from the [`FileTarget::candidates`] it yields.

use std::path::PathBuf;

use crate::machine_path::MachinePath;

/// What a clicked target points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web link, with `https://` prepended to one that starts with `www.`.
    Web(String),
    /// A file or folder.
    File(FileTarget),
    /// A fragment inside the same document, or a `file:` link that names no local file (a
    /// remote host, a bad percent escape); a click opens nothing.
    Anchor,
}

/// A file or folder named by a clicked target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTarget {
    /// The path as written: a relative path stays relative, and a leading `~` is the home
    /// folder when one is known.
    pub path: PathBuf,
    /// The line to open it at, when the target names one.
    pub line: Option<u32>,
}

impl FileTarget {
    /// Reads `text` as `path[:line[:col]]`, without looking for a scheme.
    ///
    /// The last one or two `:`-separated all-digit parts are split off while something
    /// non-empty remains; the first of them is the line and the column is dropped. A leading
    /// `~`, `~/` or `~\` becomes `home` when it is given. Empty text names nothing.
    #[must_use]
    pub fn parse(text: &str, home: Option<&MachinePath>) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let (path, line) = split_line(text);
        Some(Self {
            path: expand_home(path, home),
            line,
        })
    }

    /// The places the file may be, in the order to try them: an absolute path alone, on the
    /// machine of the first of `bases`, otherwise the path joined to each of them. Without a
    /// base there is none, since nothing says which machine the target is on.
    #[must_use]
    pub fn candidates(&self, bases: &[&MachinePath]) -> Vec<MachinePath> {
        let tried = if self.path.is_absolute() {
            1
        } else {
            bases.len()
        };
        bases
            .iter()
            .take(tried)
            .map(|base| {
                if self.path.is_absolute() {
                    base.beside(&self.path)
                } else {
                    base.join(&self.path)
                }
            })
            .collect()
    }
}

/// Classifies `target`, the text of a link or of a path in an answer.
///
/// `home` replaces a leading `~` in a path. Text with a scheme other than `file:` is a web
/// link unless the "scheme" is a Windows drive letter or is followed only by a line
/// (`a.rs:12`). A `file:` link, in any letter case, is never a web link: one that names no
/// local file is an [`LinkTarget::Anchor`]. An empty target is an [`LinkTarget::Anchor`], which opens nothing.
#[must_use]
pub fn classify(target: &str, home: Option<&MachinePath>) -> LinkTarget {
    let target = target.trim();
    if target.is_empty() || target.starts_with('#') {
        return LinkTarget::Anchor;
    }
    if target.starts_with("www.") {
        return LinkTarget::Web(format!("https://{target}"));
    }
    if let Some(rest) = file_scheme_rest(target) {
        return file_link(rest, home);
    }
    if let Some(rest) = scheme_remainder(target)
        && !is_line_suffix(rest)
    {
        return LinkTarget::Web(target.to_owned());
    }
    FileTarget::parse(target, home).map_or(LinkTarget::Anchor, LinkTarget::File)
}

/// What follows `file:` in `target`, when its scheme is `file` in any letter case.
fn file_scheme_rest(target: &str) -> Option<&str> {
    let (scheme, rest) = target.split_at_checked(5)?;
    scheme.eq_ignore_ascii_case("file:").then_some(rest)
}

/// The file a `file:` link names, with a `#L<n>` fragment as its line. After `//` it is a URL
/// that must name a local file; otherwise the rest is a path as written. A link that names no
/// local file is an anchor, never a web link.
fn file_link(rest: &str, home: Option<&MachinePath>) -> LinkTarget {
    let (body, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let fragment_line = fragment_line(fragment);
    let found = if body.starts_with("//") {
        file_uri_path(&format!("file:{body}")).map(|path| FileTarget { path, line: None })
    } else {
        FileTarget::parse(body, home)
    };
    found.map_or(LinkTarget::Anchor, |target| {
        LinkTarget::File(FileTarget {
            line: fragment_line.or(target.line),
            ..target
        })
    })
}

/// The line of a `L<n>` fragment (`L12`, `L12-L15`, `L12C3`).
fn fragment_line(fragment: &str) -> Option<u32> {
    let digits = fragment.strip_prefix('L')?;
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits.get(..end)?.parse().ok()
}

/// What follows the scheme of `target`, when it starts with one: a letter, then letters,
/// digits, `+`, `.` or `-`, at least two characters in all, and a colon. A single letter is a
/// Windows drive, not a scheme.
fn scheme_remainder(target: &str) -> Option<&str> {
    let (scheme, rest) = target.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.len() >= 2
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    valid.then_some(rest)
}

/// Whether `text` is `<digits>` or `<digits>:<digits>`, what follows a file name in
/// `a.rs:12:7`.
fn is_line_suffix(text: &str) -> bool {
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    match text.split_once(':') {
        Some((line, column)) => all_digits(line) && all_digits(column),
        None => all_digits(text),
    }
}

/// `text` without its trailing `:line[:col]`, and the line.
fn split_line(text: &str) -> (&str, Option<u32>) {
    let Some((rest, last)) = split_number(text) else {
        return (text, None);
    };
    match split_number(rest) {
        Some((path, line)) => (path, Some(line)),
        None => (rest, Some(last)),
    }
}

/// `text` split at its last colon when what follows is a number and something remains before.
fn split_number(text: &str) -> Option<(&str, u32)> {
    let (rest, number) = text.rsplit_once(':')?;
    if rest.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((rest, number.parse().ok()?))
}

/// `path` with a leading `~`, `~/` or `~\` replaced by `home`; as written without one.
fn expand_home(path: &str, home: Option<&MachinePath>) -> PathBuf {
    let Some(home) = home else {
        return PathBuf::from(path);
    };
    match path.strip_prefix('~') {
        Some("") => home.as_path().to_path_buf(),
        Some(rest) => match rest.strip_prefix(['/', '\\']) {
            Some(below) => home.as_path().join(below),
            None => PathBuf::from(path),
        },
        None => PathBuf::from(path),
    }
}

/// The path of one `file://` URL.
///
/// The URL names no host or `localhost`, its percent escapes are decoded as UTF-8, and the
/// slash before a Windows drive letter is dropped on Windows. Anything else names no path.
#[must_use]
pub fn file_uri_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !(host.is_empty() || host == "localhost") {
        return None;
    }
    let path = percent_decode(path)?;
    #[cfg(windows)]
    let path = drive_path(&path).to_owned();
    Some(PathBuf::from(path))
}

/// `path` without the slash before a Windows drive letter (`/C:/work` is `C:/work`).
#[cfg(windows)]
fn drive_path(path: &str) -> &str {
    let bytes = path.as_bytes();
    match (bytes.get(1), bytes.get(2)) {
        (Some(letter), Some(b':')) if letter.is_ascii_alphabetic() => path.get(1..).unwrap_or(path),
        _ => path,
    }
}

/// `text` with its `%XX` escapes decoded, when they are all well formed and spell UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = tail.get(..2)?;
            let hex = std::str::from_utf8(hex).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = tail.get(2..)?;
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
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
    use crate::testing::{at, at_host};

    fn file(path: &str, line: Option<u32>) -> LinkTarget {
        LinkTarget::File(FileTarget {
            path: path.into(),
            line,
        })
    }

    #[test]
    fn schemes_other_than_file_are_web_links() {
        assert_eq!(
            classify("https://x.com/a", None),
            LinkTarget::Web("https://x.com/a".into())
        );
        assert_eq!(
            classify("mailto:a@b.c", None),
            LinkTarget::Web("mailto:a@b.c".into())
        );
        assert_eq!(
            classify("www.x.com", None),
            LinkTarget::Web("https://www.x.com".into())
        );
    }

    #[test]
    fn fragments_are_anchors() {
        assert_eq!(classify("#design", None), LinkTarget::Anchor);
        assert_eq!(classify("  ", None), LinkTarget::Anchor);
    }

    #[test]
    fn paths_carry_their_line() {
        assert_eq!(classify("src/a.rs:42", None), file("src/a.rs", Some(42)));
        assert_eq!(classify("src/a.rs:42:7", None), file("src/a.rs", Some(42)));
        assert_eq!(classify(" a.rs ", None), file("a.rs", None));
        assert_eq!(classify("a.rs", None), file("a.rs", None));
        assert_eq!(classify("/abs/dir", None), file("/abs/dir", None));
        assert_eq!(classify("v1.2:3", None), file("v1.2", Some(3)));
        assert_eq!(classify("a:1:2:3", None), file("a:1", Some(2)));
        assert_eq!(classify("a.rs:x", None), LinkTarget::Web("a.rs:x".into()));
        assert_eq!(classify("a.rs:1:", None), LinkTarget::Web("a.rs:1:".into()));
        assert_eq!(
            classify("a.rs:1:b", None),
            LinkTarget::Web("a.rs:1:b".into())
        );
    }

    #[test]
    fn a_line_needs_a_path_before_it() {
        assert_eq!(
            FileTarget::parse(":42", None).unwrap().path,
            PathBuf::from(":42")
        );
        assert_eq!(
            FileTarget::parse("a::5", None).unwrap().path,
            PathBuf::from("a:")
        );
        assert_eq!(FileTarget::parse("", None), None);
        assert_eq!(
            FileTarget::parse("a.rs:99999999999", None).unwrap().line,
            None
        );
    }

    #[test]
    fn file_uris_are_decoded_with_an_l_fragment_as_line() {
        assert_eq!(
            classify("file:///w/My%20a.rs#L12", None),
            file("/w/My a.rs", Some(12))
        );
        assert_eq!(
            classify("file:///w/a.rs#L12-L15", None),
            file("/w/a.rs", Some(12))
        );
        assert_eq!(classify("file:///w/a.rs#top", None), file("/w/a.rs", None));
        assert_eq!(classify("file:///w/a.rs#L", None), file("/w/a.rs", None));
        assert_eq!(classify("file:///w/a.rs", None), file("/w/a.rs", None));
        assert_eq!(classify("file://host/a", None), LinkTarget::Anchor);
        assert_eq!(classify("file:///a%zz", None), LinkTarget::Anchor);
    }

    #[test]
    fn file_links_never_become_web_links() {
        assert_eq!(classify("file:/abs/a.rs", None), file("/abs/a.rs", None));
        assert_eq!(classify("file:rel.rs", None), file("rel.rs", None));
        assert_eq!(classify("file:rel.rs#L3", None), file("rel.rs", Some(3)));
        assert_eq!(classify("file:rel.rs:4", None), file("rel.rs", Some(4)));
        assert_eq!(classify("FILE:///w/a.rs", None), file("/w/a.rs", None));
        assert_eq!(
            classify("File:///w/a.rs#L2", None),
            file("/w/a.rs", Some(2))
        );
        assert_eq!(classify("file:", None), LinkTarget::Anchor);
    }

    #[test]
    fn windows_drive_paths_are_files() {
        assert_eq!(
            classify(r"C:\work\a.rs:12", None),
            file(r"C:\work\a.rs", Some(12))
        );
        assert_eq!(classify("C:/work/a.rs", None), file("C:/work/a.rs", None));
    }

    #[test]
    fn a_leading_tilde_is_the_home_folder() {
        let home = at("/home/u");
        let home = Some(&home);
        assert_eq!(classify("~/x/a.rs", home), file("/home/u/x/a.rs", None));
        assert_eq!(classify("~", home), file("/home/u", None));
        assert_eq!(classify(r"~\x", home), file("/home/u/x", None));
        assert_eq!(classify("~user/x", home), file("~user/x", None));
        assert_eq!(classify("~/x", None), file("~/x", None));
    }

    #[test]
    fn candidates_join_relative_paths_to_each_base_in_order() {
        let t = FileTarget {
            path: "a.rs".into(),
            line: None,
        };
        assert_eq!(
            t.candidates(&[&at("/doc"), &at("/w")]),
            [at("/doc/a.rs"), at("/w/a.rs")]
        );
        // Windows calls a path absolute only with its drive.
        let absolute = if cfg!(windows) {
            r"C:\abs\a.rs"
        } else {
            "/abs/a.rs"
        };
        let t = FileTarget {
            path: absolute.into(),
            line: None,
        };
        assert_eq!(t.candidates(&[&at("/doc"), &at("/w")]), [at(absolute)]);
    }

    #[test]
    fn an_absolute_link_is_on_the_machine_of_its_session() {
        // Windows calls a path absolute only with its drive.
        let absolute = if cfg!(windows) {
            r"C:\abs\a.rs"
        } else {
            "/abs/a.rs"
        };
        let target = FileTarget::parse(absolute, None).unwrap();

        assert_eq!(
            target.candidates(&[&at_host("pc", "/w/docs"), &at_host("pc", "/w")]),
            [at_host("pc", absolute)]
        );
    }

    #[test]
    fn a_link_without_a_base_has_no_candidates() {
        let absolute = if cfg!(windows) { r"C:\a.rs" } else { "/a.rs" };
        for text in ["a.rs", absolute] {
            let target = FileTarget::parse(text, None).unwrap();

            assert!(target.candidates(&[]).is_empty(), "{text}");
        }
    }

    #[test]
    fn file_uri_path_decodes_the_path_of_a_local_url() {
        assert_eq!(
            file_uri_path("file:///a/b%20c"),
            Some(PathBuf::from("/a/b c"))
        );
        assert_eq!(
            file_uri_path("file://localhost/a"),
            Some(PathBuf::from("/a"))
        );
        assert_eq!(file_uri_path("file://elsewhere/a"), None);
        assert_eq!(file_uri_path("file://nohostpath"), None);
        assert_eq!(file_uri_path("https://x/a"), None);
        assert_eq!(file_uri_path("file:///a%zz"), None);
        assert_eq!(file_uri_path("file:///a%f"), None);
        assert_eq!(file_uri_path("file:///a%ff"), None);
    }

    #[cfg(windows)]
    #[test]
    fn file_uri_path_drops_the_slash_before_a_drive() {
        assert_eq!(
            file_uri_path("file:///C:/work/a.png"),
            Some(PathBuf::from("C:/work/a.png"))
        );
    }
}
