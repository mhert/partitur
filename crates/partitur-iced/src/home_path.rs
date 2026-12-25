//! Folder paths as the interface writes them: with the user's home directory shortened to
//! `~`, the way a shell prompt shows them. The `~` is followed by the platform's separator,
//! so a Windows path reads `~\AppData\Local` rather than mixing `/` and `\`.

use std::path::MAIN_SEPARATOR;

use partitur_core::MachinePath;

/// The user's home folder on this computer; `None` when it is not known.
#[expect(
    clippy::disallowed_methods,
    reason = "the environment names this computer's home folder"
)]
pub(crate) fn home() -> Option<MachinePath> {
    std::env::home_dir().map(MachinePath::local)
}

/// `path` as text, with the leading `home` directory replaced by `~`; a path outside
/// `home` or on another machine than it, or any path while the home directory is unknown, is written in full.
pub fn abbreviated(path: &MachinePath, home: Option<&MachinePath>) -> String {
    match home.and_then(|home| path.strip_prefix(home)) {
        Some(rest) if rest.is_empty() => "~".to_owned(),
        Some(rest) => format!("~{MAIN_SEPARATOR}{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use partitur_core::testing::{at, at_host};

    use super::*;

    #[test]
    fn a_path_under_the_home_directory_starts_with_a_tilde() {
        let home = &at("/home/me");
        let shop = home.join("Development").join("shop");

        assert_eq!(
            abbreviated(&shop, Some(home)),
            format!("~{MAIN_SEPARATOR}Development{MAIN_SEPARATOR}shop")
        );
        assert_eq!(abbreviated(home, Some(home)), "~");
    }

    #[test]
    fn a_path_elsewhere_is_written_in_full() {
        let home = &at("/home/me");

        assert_eq!(abbreviated(&at("/srv/shop"), Some(home)), "/srv/shop");
        assert_eq!(
            abbreviated(&at("/home/merle/shop"), Some(home)),
            "/home/merle/shop"
        );
        assert_eq!(abbreviated(&at("/home/me/shop"), None), "/home/me/shop");
    }

    #[test]
    fn the_home_of_another_machine_is_not_shortened() {
        let home = &at("/home/me");

        assert_eq!(
            abbreviated(&at_host("pc", "/home/me/a"), Some(home)),
            "/home/me/a"
        );
    }
}
