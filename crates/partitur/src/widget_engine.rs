//! The start of the widget engine, on a thread of its own.
//!
//! The widget engine is the helper process `partitur-widget-engine`, which [`locate`] looks for
//! beside the running executable and then in `../lib/partitur/`, where the packages install it.
//! On macOS the helper is the app bundle `partitur-widget-engine.app`, which [`locate`] looks
//! for in `../Helpers/` of the executable's directory (inside `Partitur.app`) and then beside
//! the executable. [`start`] launches it through `partitur-widgets`. On Windows it does not
//! probe a sandbox, so its first start gets the ordinary hello patience only ([`patience`]); on
//! macOS even a start without the sandbox probes, so every first start gets the long patience.
//!
//! Starting the widget engine can take a while, so the binary starts it with [`Starting::spawn`]
//! while the configuration is read and the backends start, and [`Starting::join`]s it just
//! before the window opens. A failed start is an [`EngineError`]. A thread that could not be
//! spawned, or that panicked, counts as a failed start. When a [`Starting`] is dropped without
//! being joined, because the start failed before, it waits for the thread and drops what it
//! started, so the process never exits with the engine half started.

use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::widget_host::WidgetHostEvent;
use partitur_widgets::host::{self, EngineError, EngineHost, Launch, Patience};

/// The platforms whose rules for finding and waiting for the helper differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Linux, and every platform that is neither macOS nor Windows.
    Linux,
    /// macOS, where the helper is an app bundle.
    MacOs,
    /// Windows, where the helper is an `.exe`.
    Windows,
}

impl Platform {
    /// The platform this build runs on.
    pub fn current() -> Self {
        Self::from_os(std::env::consts::OS)
    }

    /// The platform of the operating system named `os`, as `std::env::consts::OS` names it.
    fn from_os(os: &str) -> Self {
        match os {
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            _ => Self::Linux,
        }
    }
}

/// The helper's executable inside its app bundle on macOS.
const MACOS_APP: &str = "partitur-widget-engine.app/Contents/MacOS/partitur-widget-engine";

/// The helper's file name on Linux and Windows.
const fn engine(platform: Platform) -> &'static str {
    match platform {
        Platform::Windows => "partitur-widget-engine.exe",
        Platform::Linux | Platform::MacOs => "partitur-widget-engine",
    }
}

/// The helper where `exists` says it is. On Linux and Windows that is beside `exe`, else in
/// `lib/partitur` next to the directory of `exe`. On macOS the helper is an app bundle, found
/// in `../Helpers` of the directory of `exe` (inside `Partitur.app`), else beside `exe`.
pub fn locate(exe: &Path, platform: Platform, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let places = match platform {
        Platform::MacOs => [
            dir.join("..").join("Helpers").join(MACOS_APP),
            dir.join(MACOS_APP),
        ],
        Platform::Linux | Platform::Windows => [
            dir.join(engine(platform)),
            dir.join("..")
                .join("lib")
                .join("partitur")
                .join(engine(platform)),
        ],
    };
    places.into_iter().find(|place| exists(place))
}

/// How long the host waits for the helper. On Linux the helper probes its sandbox first, so
/// the first start may take the default patience. On macOS the start without the sandbox
/// probes too, so both first starts have that patience. On Windows there is no probe, and the
/// first start has the ten seconds of an ordinary hello.
pub fn patience(platform: Platform) -> Patience {
    let default = Patience::default();
    match platform {
        Platform::Linux => default,
        Platform::MacOs => Patience {
            hello: default.sandboxed_hello,
            ..default
        },
        Platform::Windows => Patience {
            sandboxed_hello: default.hello,
            ..default
        },
    }
}

/// How to start the helper found for `exe`.
fn launch(
    exe: &Path,
    exists: impl Fn(&Path) -> bool,
    platform: Platform,
) -> Result<Launch, EngineError> {
    let program = locate(exe, platform, exists).ok_or_else(|| {
        let places = match platform {
            Platform::MacOs => format!("in ../Helpers or beside it: {MACOS_APP}"),
            Platform::Linux | Platform::Windows => {
                format!(
                    "{} is neither beside it nor in ../lib/partitur",
                    engine(platform)
                )
            }
        };
        EngineError::Spawn(format!(
            "the helper for {} is not found, {places}",
            exe.display()
        ))
    })?;
    Ok(Launch {
        program,
        args: Vec::new(),
        patience: patience(platform),
    })
}

/// The receiver of the widget engine's events.
pub type Events = UnboundedReceiver<WidgetHostEvent>;

/// Starts the helper found for the running executable `exe`.
///
/// # Errors
///
/// Fails when no helper is found or it does not start; see [`host::start`].
pub fn start(exe: &Path) -> Result<(EngineHost, Events), EngineError> {
    host::start(launch(exe, Path::exists, Platform::current())?)
}

/// A start of the widget engine that may still run.
pub struct Starting<T>(Option<io::Result<JoinHandle<Result<T, EngineError>>>>);

impl<T: Send + 'static> Starting<T> {
    /// Runs `start` on the thread `widget-engine-start`.
    pub fn spawn(start: impl FnOnce() -> Result<T, EngineError> + Send + 'static) -> Self {
        Self::new(
            thread::Builder::new()
                .name("widget-engine-start".into())
                .spawn(start),
        )
    }
}

impl<T> Starting<T> {
    /// The start on `thread`, or the reason it could not be spawned.
    fn new(thread: io::Result<JoinHandle<Result<T, EngineError>>>) -> Self {
        Self(Some(thread))
    }

    /// Waits for the start and returns what it ended with.
    ///
    /// # Errors
    ///
    /// Returns what the start failed with, and why its thread failed when it could not be
    /// spawned or panicked.
    pub fn join(mut self) -> Result<T, EngineError> {
        // Only `join` and `drop` take the thread, and `join` consumes the start.
        let thread = self.0.take();
        wait(thread.unwrap_or_else(|| Err(io::Error::other("joined already"))))
    }
}

impl<T> Drop for Starting<T> {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            drop(wait(thread));
        }
    }
}

/// Waits for `thread`, or returns why it could not be spawned.
fn wait<T>(thread: io::Result<JoinHandle<Result<T, EngineError>>>) -> Result<T, EngineError> {
    match thread {
        Ok(thread) => thread
            .join()
            .unwrap_or_else(|_| Err(thread_failed("it panicked"))),
        Err(error) => Err(thread_failed(&error.to_string())),
    }
}

/// The failed start when its thread failed for `reason`.
fn thread_failed(reason: &str) -> EngineError {
    EngineError::Spawn(format!("its thread failed: {reason}"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_start_is_joined_with_its_outcome() {
        assert_eq!(Starting::spawn(|| Ok(7)).join(), Ok(7));
    }

    #[test]
    fn a_failed_engine_start_is_reported_as_such() {
        assert_eq!(
            Starting::<()>::spawn(|| Err(EngineError::Spawn("x".into()))).join(),
            Err(EngineError::Spawn("x".into()))
        );
    }

    #[test]
    fn a_panicking_start_fails() {
        let panicked = Starting::<()>::spawn(|| {
            std::panic::resume_unwind(Box::new("boom"));
        });
        assert_eq!(
            panicked.join(),
            Err(EngineError::Spawn("its thread failed: it panicked".into()))
        );
    }

    fn only(found: &'static str) -> impl Fn(&Path) -> bool {
        move |path| path == Path::new(found)
    }

    const APP: &str = "partitur-widget-engine.app/Contents/MacOS/partitur-widget-engine";

    #[test]
    fn the_engine_beside_the_executable_is_found_first() {
        let beside = Path::new("/opt/p").join("partitur-widget-engine");
        assert_eq!(
            locate(Path::new("/opt/p/partitur"), Platform::Linux, |_| true),
            Some(beside)
        );
    }

    #[test]
    fn the_engine_in_lib_partitur_is_found_next() {
        let packaged = Path::new("/usr/bin/../lib/partitur").join("partitur-widget-engine");
        let found = packaged.clone();
        assert_eq!(
            locate(
                Path::new("/usr/bin/partitur"),
                Platform::Linux,
                move |path| path == found
            ),
            Some(packaged)
        );
    }

    #[test]
    fn no_engine_is_none() {
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            assert_eq!(
                locate(Path::new("/usr/bin/partitur"), platform, |_| false),
                None
            );
            assert_eq!(
                locate(Path::new("partitur"), platform, only("/nowhere")),
                None
            );
            assert_eq!(locate(Path::new("/"), platform, |_| true), None);
        }
    }

    #[test]
    fn macos_finds_the_engine_app_in_helpers_first() {
        let exe = Path::new("/Applications/My Apps/Partitur.app/Contents/MacOS/partitur");
        assert_eq!(
            locate(exe, Platform::MacOs, |_| true),
            Some(exe.parent().unwrap().join("../Helpers").join(APP))
        );
    }

    #[test]
    fn macos_finds_the_engine_app_beside_the_executable_next() {
        let beside = Path::new("/t/debug").join(APP);
        let found = beside.clone();
        assert_eq!(
            locate(
                Path::new("/t/debug/partitur"),
                Platform::MacOs,
                move |path| path == found
            ),
            Some(beside)
        );
    }

    #[test]
    fn macos_ignores_a_bare_engine() {
        let bare = Path::new("/t/debug/partitur-widget-engine");
        assert_eq!(
            locate(Path::new("/t/debug/partitur"), Platform::MacOs, |path| path
                == bare),
            None
        );
        let lib = Path::new("/t/debug/../lib/partitur/partitur-widget-engine");
        assert_eq!(
            locate(Path::new("/t/debug/partitur"), Platform::MacOs, |path| path
                == lib),
            None
        );
    }

    #[test]
    fn windows_looks_for_the_exe() {
        assert_eq!(
            locate(Path::new("/p/partitur.exe"), Platform::Windows, |_| true),
            Some(PathBuf::from("/p/partitur-widget-engine.exe"))
        );
        let packaged = PathBuf::from("/p/../lib/partitur/partitur-widget-engine.exe");
        let found = packaged.clone();
        assert_eq!(
            locate(
                Path::new("/p/partitur.exe"),
                Platform::Windows,
                move |path| path == found
            ),
            Some(packaged)
        );
    }

    #[test]
    fn linux_probes_and_waits_longer_for_its_first_hello() {
        assert_eq!(patience(Platform::Linux), Patience::default());
    }

    #[test]
    fn windows_has_the_ordinary_patience_for_its_first_hello() {
        let patience = patience(Platform::Windows);
        assert_eq!(patience.sandboxed_hello, Patience::default().hello);
        assert_eq!(patience.hello, Patience::default().hello);
        assert_eq!(patience.close, Patience::default().close);
    }

    #[test]
    fn macos_waits_for_a_probe_on_every_first_start() {
        let patience = patience(Platform::MacOs);
        assert_eq!(
            patience.sandboxed_hello,
            Patience::default().sandboxed_hello
        );
        assert_eq!(patience.hello, Patience::default().sandboxed_hello);
        assert_eq!(patience.close, Patience::default().close);
    }

    // Every platform's answer is checked on every platform, and the running one is named the same
    // way.
    #[test]
    fn the_platform_follows_the_os_name() {
        assert_eq!(Platform::from_os("macos"), Platform::MacOs);
        assert_eq!(Platform::from_os("windows"), Platform::Windows);
        assert_eq!(Platform::from_os("linux"), Platform::Linux);
        assert_eq!(Platform::from_os("freebsd"), Platform::Linux);
        assert_eq!(Platform::current(), Platform::from_os(std::env::consts::OS));
    }

    #[test]
    fn a_launch_names_the_found_engine_and_its_patience() {
        let found = launch(Path::new("/opt/p/partitur"), |_| true, Platform::Windows).unwrap();
        assert_eq!(
            found.program,
            Path::new("/opt/p").join("partitur-widget-engine.exe")
        );
        assert!(found.args.is_empty());
        assert_eq!(found.patience, patience(Platform::Windows));
        let linux = launch(Path::new("/opt/p/partitur"), |_| true, Platform::Linux).unwrap();
        assert_eq!(linux.patience, patience(Platform::Linux));
    }

    #[test]
    fn a_missing_engine_fails_the_launch_and_says_where_it_looked() {
        let reason = launch(Path::new("/opt/p/partitur"), |_| false, Platform::Linux)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(reason.starts_with("the widget engine could not be started"));
        assert!(reason.contains("/opt/p/partitur"));
        assert!(reason.contains("../lib/partitur"));
        assert!(start(Path::new("/nonexistent/partitur")).is_err());
    }

    #[test]
    fn a_missing_engine_on_macos_names_both_places() {
        let error = launch(Path::new("/a/partitur"), |_| false, Platform::MacOs).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("../Helpers"), "{text}");
        assert!(text.contains("partitur-widget-engine.app"), "{text}");
        assert!(!text.contains("lib/partitur"), "{text}");
    }

    #[test]
    fn a_thread_that_could_not_be_spawned_fails_the_start() {
        let unspawned = Starting::<()>::new(Err(io::Error::other("no threads left")));
        assert_eq!(
            unspawned.join(),
            Err(EngineError::Spawn(
                "its thread failed: no threads left".into()
            ))
        );
    }

    #[test]
    fn dropping_a_start_waits_for_it_and_drops_what_it_started() {
        struct Engine(Arc<AtomicBool>);
        impl Drop for Engine {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let engine = Engine(dropped.clone());
        let starting = Starting::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            Ok(engine)
        });
        drop(starting);
        assert!(dropped.load(Ordering::SeqCst));
    }
}
