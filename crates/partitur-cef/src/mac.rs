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
//!
//! CEF takes the outermost app bundle around the executable as the application's main bundle,
//! looks for its framework and helper apps in that bundle's `Contents/Frameworks` and crashes in
//! `cef_initialize` when they are not there, as when the engine app sits inside `Partitur.app`.
//! So [`bundle`] names the engine app itself, the folder three up from the engine's executable,
//! and the framework in its `Contents/Frameworks`, which the engine tells CEF; CEF hands both on
//! to its helper processes. Where the engine app, the framework and the sandbox library are is
//! worked out from the executable's path alone, without resolving links.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cef::library_loader::LibraryLoader;
use objc2::runtime::NSObjectProtocol as _;
use objc2::{ClassType as _, MainThreadMarker};

use crate::CefError;
use crate::engine::Bundle;

/// The folder of CEF's framework.
pub(crate) const FRAMEWORK: &str = "Chromium Embedded Framework.framework";

/// The framework's binary, inside [`FRAMEWORK`].
const BINARY: &str = "Chromium Embedded Framework";

/// CEF's sandbox library, inside [`FRAMEWORK`].
const SANDBOX_LIBRARY: &str = "Libraries/libcef_sandbox.dylib";

/// The loader of the framework once it is loaded, kept for the rest of the process.
static LOADED: OnceLock<LibraryLoader> = OnceLock::new();

/// Where the framework's binary is for the executable `exe`: in the bundle's `Frameworks` folder
/// for the main process, three folders up for a `helper`, as cef-rs's [`LibraryLoader`] looks.
/// `None` when `exe` has no folder.
pub(crate) fn framework_binary(exe: &Path, helper: bool) -> Option<PathBuf> {
    let up = if helper { "../../.." } else { "../Frameworks" };
    Some(exe.parent()?.join(up).join(FRAMEWORK).join(BINARY))
}

/// The app bundle the engine's executable `exe` runs in: the folder that holds its
/// `Contents/MacOS`, three folders up, named without `..` so that it stays an absolute path when
/// `exe` is one. `None` when `exe` sits fewer than three folders deep.
fn engine_app(exe: &Path) -> Option<&Path> {
    exe.ancestors().nth(3)
}

/// The main bundle and framework CEF is told for the engine's executable `exe` (see the module
/// documentation): the engine app, and [`FRAMEWORK`] in its `Contents/Frameworks`.
///
/// # Errors
///
/// Fails, naming `exe`, when it sits fewer than three folders deep, so in no app bundle.
pub(crate) fn bundle(exe: &Path) -> Result<Bundle, CefError> {
    let main = engine_app(exe).ok_or_else(|| {
        CefError::Initialize(format!(
            "{} is not inside an app bundle's Contents/MacOS",
            exe.display()
        ))
    })?;
    Ok(Bundle {
        main: main.to_path_buf(),
        framework: main.join("Contents/Frameworks").join(FRAMEWORK),
    })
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
    // The path exists, so the loader's own lookup of it should find it; should it fail all the
    // same (the file went away since, or cannot be read), `load` says so below.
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

/// Where CEF's sandbox library is for the helper executable `exe`: in the framework three folders
/// up, as cef-rs's [`Sandbox`](cef::sandbox::Sandbox) looks. `None` when `exe` has no folder.
fn sandbox_library(exe: &Path) -> Option<PathBuf> {
    Some(
        exe.parent()?
            .join("../../..")
            .join(FRAMEWORK)
            .join(SANDBOX_LIBRARY),
    )
}

/// Enters CEF's sandbox in the helper process whose executable is `exe` and whose arguments are
/// `args`, and returns its context, which the caller keeps until the helper ends.
///
/// # Errors
///
/// Fails, naming the path, when the sandbox library is not there, does not load or does not start
/// the sandbox.
pub(crate) fn enter_sandbox(
    exe: &Path,
    args: &cef::MainArgs,
) -> Result<cef::sandbox::Sandbox, CefError> {
    let library = sandbox_library(exe).ok_or_else(|| {
        CefError::Initialize(format!(
            "{} has no folder to find {FRAMEWORK} from",
            exe.display()
        ))
    })?;
    if !library.is_file() {
        return Err(CefError::Initialize(format!(
            "CEF's sandbox library is not at {}",
            library.display()
        )));
    }
    // cef-rs panics when the library does not load or the sandbox does not start; that panic is
    // caught here and becomes the error.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut sandbox = cef::sandbox::Sandbox::new();
        sandbox.initialize(args);
        sandbox
    }))
    .map_err(|_| {
        CefError::Initialize(format!(
            "CEF's sandbox did not start from {}",
            library.display()
        ))
    })
}

/// Makes the shared `NSApplication` a [`PartiturWidgetApplication`], which speaks CEF's
/// application protocol, as CEF's browser process needs before `cef_initialize`.
///
/// # Errors
///
/// Fails when this is not the main thread, or when the shared application was made earlier, of
/// another class.
pub(crate) fn application() -> Result<(), CefError> {
    let main = MainThreadMarker::new().ok_or_else(|| {
        CefError::Initialize("the application must be set up on the main thread".into())
    })?;
    let app = application::shared(main);
    if app.isKindOfClass(PartiturWidgetApplication::class()) {
        Ok(())
    } else {
        Err(CefError::Initialize(format!(
            "the shared application is a {}, not a {}, since it was made before",
            app.class().name().to_string_lossy(),
            PartiturWidgetApplication::NAME
        )))
    }
}

/// The application class CEF's browser process needs on macOS: an `NSApplication` that says
/// whether it is in the middle of sending an event, as Chromium's `CrAppProtocol` and
/// `CrAppControlProtocol` ask, and so conforms to `CefAppProtocol`.
#[expect(
    unsafe_code,
    reason = "defining an Objective-C class and messaging it are unsafe in objc2"
)]
mod application {
    use std::cell::Cell;

    use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
    use objc2::rc::Retained;
    use objc2::runtime::Bool;
    use objc2::{ClassType as _, DefinedClass as _, MainThreadMarker, define_class, msg_send};
    use objc2_app_kit::{NSApplication, NSEvent};

    /// The instance variables of [`PartiturWidgetApplication`].
    #[derive(Debug, Default)]
    pub(crate) struct Ivars {
        /// Whether the application is inside `sendEvent:`. Zero, so `false`, also when the
        /// Objective-C runtime made the instance, as `sharedApplication` does.
        handling_send_event: Cell<bool>,
    }

    define_class!(
        // SAFETY: `NSApplication` may be subclassed, and the subclass overrides only
        // `-sendEvent:`, which it hands on to its superclass.
        #[unsafe(super(NSApplication))]
        #[name = "PartiturWidgetApplication"]
        #[ivars = Ivars]
        pub(crate) struct PartiturWidgetApplication;

        impl PartiturWidgetApplication {
            // SAFETY: The signature is `NSApplication`'s `-sendEvent:`.
            #[unsafe(method(sendEvent:))]
            fn send_event(&self, event: &NSEvent) {
                let handling = self.ivars().handling_send_event.replace(true);
                // SAFETY: The superclass's `-sendEvent:` takes the same event and returns nothing.
                let () = unsafe { msg_send![super(self), sendEvent: event] };
                self.ivars().handling_send_event.set(handling);
            }
        }

        // SAFETY: The method has the protocol's signature.
        unsafe impl CrAppProtocol for PartiturWidgetApplication {
            // SAFETY: `-isHandlingSendEvent` takes nothing and returns a `BOOL`.
            #[unsafe(method(isHandlingSendEvent))]
            fn handling_send_event(&self) -> Bool {
                Bool::new(self.ivars().handling_send_event.get())
            }
        }

        // SAFETY: The method has the protocol's signature.
        unsafe impl CrAppControlProtocol for PartiturWidgetApplication {
            // SAFETY: `-setHandlingSendEvent:` takes a `BOOL` and returns nothing.
            #[unsafe(method(setHandlingSendEvent:))]
            fn set_handling_send_event(&self, handling: Bool) {
                self.ivars().handling_send_event.set(handling.as_bool());
            }
        }

        // SAFETY: The protocol adds nothing to the two above.
        unsafe impl CefAppProtocol for PartiturWidgetApplication {}
    );

    /// The shared application, made a [`PartiturWidgetApplication`] when there is none yet.
    pub(crate) fn shared(_main: MainThreadMarker) -> Retained<NSApplication> {
        // SAFETY: `+sharedApplication` takes nothing and returns the shared application, an
        // `NSApplication` or a subclass of it, made of the receiving class when there is none
        // yet; the marker proves this is the main thread, where AppKit wants it called.
        unsafe { msg_send![PartiturWidgetApplication::class(), sharedApplication] }
    }
}

use application::PartiturWidgetApplication;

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

    // Inside Partitur.app, CEF's own default would be Partitur.app; the engine app is meant.
    #[test]
    fn the_bundle_is_the_engine_app_even_inside_another_app() {
        let exe = Path::new(
            "/A/Partitur.app/Contents/Helpers/partitur-widget-engine.app/Contents/MacOS/partitur-widget-engine",
        );
        assert_eq!(
            bundle(exe).unwrap(),
            Bundle {
                main: PathBuf::from("/A/Partitur.app/Contents/Helpers/partitur-widget-engine.app"),
                framework: PathBuf::from(
                    "/A/Partitur.app/Contents/Helpers/partitur-widget-engine.app/Contents/Frameworks/Chromium Embedded Framework.framework"
                ),
            }
        );
    }

    #[test]
    fn an_executable_in_no_bundle_has_none() {
        let error = bundle(Path::new("/MacOS/engine")).unwrap_err();
        assert!(error.to_string().contains("/MacOS/engine"), "{error}");
        assert_eq!(
            engine_app(Path::new("/E.app/Contents/MacOS/engine")),
            Some(Path::new("/E.app"))
        );
    }

    #[test]
    fn a_helper_finds_the_sandbox_library_in_the_framework() {
        assert_eq!(
            sandbox_library(Path::new("/F/H.app/Contents/MacOS/H")),
            Some(PathBuf::from(
                "/F/H.app/Contents/MacOS/../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib"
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
