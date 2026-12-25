//! Folder paths as the interface writes them: with the user's home directory shortened to
//! `~`, the way a shell prompt shows them. The `~` is followed by the platform's separator,
//! so a Windows path reads `~\AppData\Local` rather than mixing `/` and `\`.

use std::path::{Display, MAIN_SEPARATOR, Path};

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
/// `home` or on another machine than it, or any path while the home directory is unknown, is
/// written in full.
pub fn abbreviated(path: &MachinePath, home: Option<&MachinePath>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home));
    shortened(rest.as_ref().map(MachinePath::display), &path.display())
}

/// `path` as [`abbreviated`] writes it, for a file that is always this computer's, such as
/// Partitur's configuration.
pub(crate) fn abbreviated_file(path: &Path, home: Option<&Path>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home).ok());
    shortened(rest.map(Path::display), &path.display())
}

/// `~` and the `rest` that follows the home directory, or the `whole` path without one.
fn shortened(rest: Option<Display<'_>>, whole: &Display<'_>) -> String {
    match rest.map(|rest| rest.to_string()) {
        Some(rest) if rest.is_empty() => "~".to_owned(),
        Some(rest) => format!("~{MAIN_SEPARATOR}{rest}"),
        None => whole.to_string(),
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
    fn a_file_of_this_computer_is_shortened_alike() {
        let home = Path::new("/home/me");
        let config = home.join("config.toml");

        assert_eq!(
            abbreviated_file(&config, Some(home)),
            format!("~{MAIN_SEPARATOR}config.toml")
        );
        assert_eq!(abbreviated_file(&config, None), "/home/me/config.toml");
        assert_eq!(
            abbreviated_file(Path::new("/etc/config.toml"), Some(home)),
            "/etc/config.toml"
        );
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
