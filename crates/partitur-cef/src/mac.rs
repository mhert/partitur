//! Finds and loads CEF's framework on macOS, where CEF is not linked but loaded at run time.
//!
//! A macOS build links only CEF's wrapper, whose every call goes through a function table that
//! the framework fills in once it is loaded, so the framework must be loaded before the first
//! CEF call. The widget engine app holds it in its bundle's `Contents/Frameworks`, one folder up
//! from the executable's and then into `Frameworks`; each of CEF's helper apps sits in that same
//! `Frameworks` folder, so a helper finds the framework three folders up from its executable.
//! [`ensure_framework`] first checks that the framework's binary is there, since cef-rs's own
//! loader panics on a missing path, and fails with the path it looked at when the binary is
//! missing or does not load. Once loaded, the framework stays loaded until the process ends: its
//! loader, which would unload CEF when dropped, is kept in a static that is never dropped, since
//! threads such as the reader of standard input may still call into CEF after `serve` returns.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cef::library_loader::LibraryLoader;

use crate::CefError;

/// The folder of CEF's framework.
pub(crate) const FRAMEWORK: &str = "Chromium Embedded Framework.framework";

/// The framework's binary, inside [`FRAMEWORK`].
const BINARY: &str = "Chromium Embedded Framework";

/// The loader of the framework once it is loaded, kept for the rest of the process.
static LOADED: OnceLock<LibraryLoader> = OnceLock::new();

/// Where the framework's binary is for the executable `exe`: in the bundle's `Frameworks` folder
/// for the main process, three folders up for a `helper`, as cef-rs's [`LibraryLoader`] looks.
/// `None` when `exe` has no folder.
pub(crate) fn framework_binary(exe: &Path, helper: bool) -> Option<PathBuf> {
    let up = if helper { "../../.." } else { "../Frameworks" };
    Some(exe.parent()?.join(up).join(FRAMEWORK).join(BINARY))
}

/// Loads CEF's framework for the executable `exe`, a `helper` or the main process, unless it is
/// loaded already, and keeps it loaded until the process ends; see the module documentation.
///
/// # Errors
///
/// Fails, naming the path, when the framework's binary is not there or does not load.
pub(crate) fn ensure_framework(exe: &Path, helper: bool) -> Result<(), CefError> {
    if LOADED.get().is_some() {
        return Ok(());
    }
    let binary = framework_binary(exe, helper).ok_or_else(|| {
        CefError::Initialize(format!(
            "{} has no folder to find {FRAMEWORK} from",
            exe.display()
        ))
    })?;
    if !binary.is_file() {
        return Err(CefError::Initialize(format!(
            "CEF's framework is not at {}",
            binary.display()
        )));
    }
    // The path exists, so the loader's own lookup of it cannot fail.
    let loader = LibraryLoader::new(exe, helper);
    if loader.load() {
        // Should another thread have stored a loader first, this one is forgotten rather than
        // dropped, which would unload CEF.
        if let Err(loader) = LOADED.set(loader) {
            std::mem::forget(loader);
        }
        Ok(())
    } else {
        Err(CefError::Initialize(format!(
            "CEF's framework at {} did not load",
            binary.display()
        )))
    }
}

/// Loads CEF's framework into a test process, once, from the distribution `CEF_PATH` names, so
/// that tests can build CEF's values.
///
/// # Panics
///
/// When `CEF_PATH` is not set or the framework does not load.
#[cfg(test)]
#[allow(clippy::panic, clippy::expect_used)]
pub(crate) fn test_framework() {
    use std::ffi::{CString, c_char};
    use std::os::unix::ffi::OsStrExt as _;
    use std::sync::OnceLock;

    static LOADED: OnceLock<i32> = OnceLock::new();
    let loaded = *LOADED.get_or_init(|| {
        let dist = std::env::var_os("CEF_PATH").expect(
            "CEF_PATH must name CEF's distribution: the tests load CEF's framework from it",
        );
        let binary = Path::new(&dist).join(FRAMEWORK).join(BINARY);
        let name = CString::new(binary.as_os_str().as_bytes()).expect("a path without NUL");
        // The name as C characters, its closing NUL included.
        let chars: Vec<c_char> = name
            .as_bytes_with_nul()
            .iter()
            .map(|byte| c_char::from_ne_bytes([*byte]))
            .collect();
        // `chars` ends in NUL and outlives the call, which only reads the name.
        cef::load_library(chars.first())
    });
    assert_eq!(loaded, 1, "CEF's framework did not load from CEF_PATH");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn the_main_process_finds_the_framework_in_frameworks() {
        assert_eq!(
            framework_binary(Path::new("/a/E.app/Contents/MacOS/engine"), false),
            Some(PathBuf::from(
                "/a/E.app/Contents/MacOS/../Frameworks/Chromium Embedded Framework.framework/Chromium Embedded Framework"
            ))
        );
    }

    #[test]
    fn a_helper_finds_the_framework_three_folders_up() {
        assert_eq!(
            framework_binary(Path::new("/F/H.app/Contents/MacOS/H"), true),
            Some(PathBuf::from(
                "/F/H.app/Contents/MacOS/../../../Chromium Embedded Framework.framework/Chromium Embedded Framework"
            ))
        );
    }

    #[test]
    fn a_missing_framework_is_an_error() {
        let error =
            ensure_framework(Path::new("/nowhere/Contents/MacOS/engine"), false).unwrap_err();
        assert!(
            error.to_string().contains("Chromium Embedded Framework"),
            "{error}"
        );
    }
}
