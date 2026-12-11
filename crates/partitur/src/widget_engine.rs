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
//! On macOS the engine needs the system its app's `Contents/Info.plist` names under
//! `LSMinimumSystemVersion`, which is CEF's. Before the helper is started, [`start`] reads that
//! and the running system's `ProductVersion` from
//! `/System/Library/CoreServices/SystemVersion.plist`, on the start's own thread. On an older
//! system the launch fails before anything is spawned, with the reason `widgets need macOS
//! <minimum> or newer; this is macOS <system>`, and that counts as a failed start like a missing
//! helper: no second start is tried. When either version cannot be read or understood, the
//! helper is started as on any system. Linux and Windows read neither.
//!
//! Starting the widget engine can take a while, so the binary starts it with [`Starting::spawn`]
//! while the configuration is read and the backends start, and [`Starting::join`]s it just
//! before the window opens. A failed start is an [`EngineError`]. A thread that could not be
//! spawned, or that panicked, counts as a failed start. When a [`Starting`] is dropped without
//! being joined, because the start failed before, it waits for the thread and drops what it
//! started, so the process never exits with the engine half started.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};

use futures::channel::mpsc::UnboundedReceiver;
use partitur_widget_host::WidgetHostEvent;
use partitur_widgets::host::{self, EngineError, EngineHost, Launch, Patience, RestartBudget};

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

/// Where macOS names the running system's version, under `ProductVersion`.
const SYSTEM_VERSION: &str = "/System/Library/CoreServices/SystemVersion.plist";

/// The string an XML property list holds for `key`: the text of the `<string>` element that
/// follows `<key>key</key>`, with only whitespace between them. `None` when the key is missing or
/// its value is not a string.
fn plist_string<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let (_, after) = plist.split_once(&format!("<key>{key}</key>"))?;
    let (value, _) = after
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?;
    Some(value)
}

/// The major and minor number of a macOS version such as `13.0`, `12.7.6` or `26`, compared as
/// numbers; a missing minor number is 0 and a patch number is left out. `None` when either
/// number is not one.
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = match parts.next() {
        Some(minor) => minor.parse().ok()?,
        None => 0,
    };
    Some((major, minor))
}

/// The text of the file at `path`, or `None` when it cannot be read as text.
fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

/// Why the helper at `program` cannot run on this system, if it cannot: on macOS, when the
/// system's version that `read` finds is older than the minimum the engine app's plist names.
/// Linux and Windows read nothing, and an unknown version refuses nothing.
fn refusal(
    program: &Path,
    platform: Platform,
    read: impl Fn(&Path) -> Option<String>,
) -> Option<String> {
    if platform != Platform::MacOs {
        return None;
    }
    let info = read(&program.parent()?.parent()?.join("Info.plist"))?;
    let minimum = plist_string(&info, "LSMinimumSystemVersion")?;
    let system_plist = read(Path::new(SYSTEM_VERSION))?;
    let system = plist_string(&system_plist, "ProductVersion")?;
    (version(system)? < version(minimum)?)
        .then(|| format!("widgets need macOS {minimum} or newer; this is macOS {system}"))
}

/// How to start the helper found for `exe`, or why it cannot start on this system.
fn launch(
    exe: &Path,
    exists: impl Fn(&Path) -> bool,
    read: impl Fn(&Path) -> Option<String>,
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
    if let Some(reason) = refusal(&program, platform, read) {
        return Err(EngineError::Spawn(reason));
    }
    Ok(Launch {
        program,
        args: Vec::new(),
        patience: patience(platform),
        restarts: RestartBudget::default(),
    })
}

/// The receiver of the widget engine's events.
pub type Events = UnboundedReceiver<WidgetHostEvent>;

/// Starts the helper found for the running executable `exe`.
///
/// # Errors
///
/// Fails when no helper is found, when the system is older than the helper needs, or when it
/// does not start; see [`host::start`].
pub fn start(exe: &Path) -> Result<(EngineHost, Events), EngineError> {
    host::start(launch(exe, Path::exists, read, Platform::current())?)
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

    use std::cell::Cell;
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
        let reads = Cell::new(0);
        let found = launch(
            Path::new("/opt/p/partitur"),
            |_| true,
            counting(&reads),
            Platform::Windows,
        )
        .unwrap();
        assert_eq!(
            found.program,
            Path::new("/opt/p").join("partitur-widget-engine.exe")
        );
        assert!(found.args.is_empty());
        assert_eq!(found.patience, patience(Platform::Windows));
        let linux = launch(
            Path::new("/opt/p/partitur"),
            |_| true,
            counting(&reads),
            Platform::Linux,
        )
        .unwrap();
        assert_eq!(linux.patience, patience(Platform::Linux));
        assert_eq!(reads.get(), 0);
    }

    #[test]
    fn a_missing_engine_fails_the_launch_and_says_where_it_looked() {
        let reads = Cell::new(0);
        let reason = launch(
            Path::new("/opt/p/partitur"),
            |_| false,
            counting(&reads),
            Platform::Linux,
        )
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
        assert!(reason.starts_with("the widget engine could not be started"));
        assert!(reason.contains("/opt/p/partitur"));
        assert!(reason.contains("../lib/partitur"));
        assert_eq!(reads.get(), 0);
        assert!(start(Path::new("/nonexistent/partitur")).is_err());
    }

    #[test]
    fn a_missing_engine_on_macos_names_both_places() {
        let reads = Cell::new(0);
        let error = launch(
            Path::new("/a/partitur"),
            |_| false,
            counting(&reads),
            Platform::MacOs,
        )
        .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("../Helpers"), "{text}");
        assert!(text.contains("partitur-widget-engine.app"), "{text}");
        assert!(!text.contains("lib/partitur"), "{text}");
        assert_eq!(reads.get(), 0);
    }

    /// A reader that finds no file and counts in `reads` how often it was asked.
    fn counting(reads: &Cell<u32>) -> impl Fn(&Path) -> Option<String> + '_ {
        |_| {
            reads.set(reads.get() + 1);
            None
        }
    }

    /// The engine app's plist as `packaging/macos/widget-engine/Info.plist` lays it out.
    fn engine_plist(minimum: &str) -> String {
        format!(
            "<dict>\n    <key>NSHighResolutionCapable</key> <true/>\n    \
             <key>LSMinimumSystemVersion</key>  <string>{minimum}</string>\n    \
             <key>LSUIElement</key>             <true/>\n</dict>\n"
        )
    }

    /// The system's plist as macOS writes `SystemVersion.plist`.
    fn system_plist(version: &str) -> String {
        format!(
            "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\
             \t<key>ProductUserVisibleVersion</key>\n\t<string>{version}</string>\n\
             \t<key>ProductVersion</key>\n\t<string>{version}</string>\n\
             \t<key>ProductVersionExtra</key>\n\t<string>(a)</string>\n</dict>\n"
        )
    }

    const ENGINE: &str = "/A/Partitur.app/Contents/MacOS/../Helpers/partitur-widget-engine.app";

    /// A reader that finds the engine app's plist and the system's plist with what is given.
    fn plists(minimum: Option<String>, system: Option<String>) -> impl Fn(&Path) -> Option<String> {
        move |path| {
            let engine = path == Path::new(ENGINE).join("Contents/Info.plist");
            let system_version = path == Path::new(SYSTEM_VERSION);
            (engine.then(|| minimum.clone()))
                .or_else(|| system_version.then(|| system.clone()))
                .flatten()
        }
    }

    /// How a launch of the engine app on macOS `system` ends where it needs `minimum`.
    fn launch_on(minimum: Option<String>, system: Option<String>) -> Result<Launch, EngineError> {
        launch(
            Path::new("/A/Partitur.app/Contents/MacOS/partitur"),
            |_| true,
            plists(minimum, system),
            Platform::MacOs,
        )
    }

    fn versions(minimum: &str, system: &str) -> Result<Launch, EngineError> {
        launch_on(Some(engine_plist(minimum)), Some(system_plist(system)))
    }

    #[test]
    fn an_older_macos_fails_the_launch_before_the_engine_starts() {
        assert_eq!(
            versions("13.0", "12.7.6").err(),
            Some(EngineError::Spawn(
                "widgets need macOS 13.0 or newer; this is macOS 12.7.6".into()
            ))
        );
        assert_eq!(
            versions("13.0", "11.0").err(),
            Some(EngineError::Spawn(
                "widgets need macOS 13.0 or newer; this is macOS 11.0".into()
            ))
        );
        assert!(versions("13.2", "13.1").is_err());
    }

    #[test]
    fn the_minimum_macos_and_newer_launch_the_engine() {
        let launched = versions("13.0", "13.0").unwrap();
        assert_eq!(
            launched.program,
            Path::new(ENGINE).join("Contents/MacOS/partitur-widget-engine")
        );
        assert_eq!(launched.patience, patience(Platform::MacOs));
        assert!(versions("13.0", "13.0.1").is_ok());
        assert!(versions("13.0", "13.1").is_ok());
        assert!(versions("13.0", "14.0").is_ok());
        assert!(versions("13.0", "26.1").is_ok());
        assert!(versions("13", "13.0").is_ok());
    }

    #[test]
    fn an_unknown_version_launches_the_engine() {
        assert!(launch_on(Some(engine_plist("13.0")), None).is_ok());
        assert!(launch_on(None, Some(system_plist("12.0"))).is_ok());
        assert!(launch_on(Some("<dict></dict>".into()), Some(system_plist("12.0"))).is_ok());
        assert!(launch_on(Some(engine_plist("13.0")), Some("<dict></dict>".into())).is_ok());
        assert!(versions("thirteen", "12.0").is_ok());
        assert!(versions("13.0", "twelve").is_ok());
    }

    #[test]
    fn linux_and_windows_read_no_version() {
        let reads = Cell::new(0);
        for platform in [Platform::Linux, Platform::Windows] {
            let launched = launch(
                Path::new("/opt/p/partitur"),
                |_| true,
                counting(&reads),
                platform,
            );
            assert!(launched.is_ok());
            assert_eq!(refusal(Path::new(ENGINE), platform, counting(&reads)), None);
        }
        assert_eq!(reads.get(), 0);
    }

    #[test]
    fn an_unreadable_minimum_reads_no_system_version() {
        let reads = Cell::new(0);
        assert_eq!(
            refusal(
                Path::new(ENGINE).join("Contents/MacOS/e").as_path(),
                Platform::MacOs,
                counting(&reads)
            ),
            None
        );
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn a_plist_string_follows_its_key() {
        let engine = include_str!("../../../packaging/macos/widget-engine/Info.plist");
        assert_eq!(plist_string(engine, "LSMinimumSystemVersion"), Some("13.0"));
        assert_eq!(
            plist_string(&engine_plist("13.0"), "LSMinimumSystemVersion"),
            Some("13.0")
        );
        let system = system_plist("12.7.6");
        assert_eq!(plist_string(&system, "ProductVersion"), Some("12.7.6"));
        assert_eq!(plist_string(&system, "ProductVersionExtra"), Some("(a)"));
        assert_eq!(plist_string(&system, "BuildID"), None);
        assert_eq!(plist_string(engine, "LSUIElement"), None);
        assert_eq!(plist_string("<key>A</key> x <string>1</string>", "A"), None);
        assert_eq!(plist_string("<key>A</key><string>1", "A"), None);
    }

    #[test]
    fn a_file_is_read_as_its_text() {
        let plist = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/macos/widget-engine/Info.plist");
        assert_eq!(
            read(&plist).as_deref(),
            Some(include_str!(
                "../../../packaging/macos/widget-engine/Info.plist"
            ))
        );
        assert_eq!(read(&plist.with_file_name("missing.plist")), None);
    }

    #[test]
    fn a_version_is_its_major_and_minor_number() {
        assert_eq!(version("13.0"), Some((13, 0)));
        assert_eq!(version("12.7.6"), Some((12, 7)));
        assert_eq!(version("26.1"), Some((26, 1)));
        assert_eq!(version(" 13 "), Some((13, 0)));
        assert!(version("26.1") > version("13.0"));
        assert!(version("12.7.6") < version("13.0"));
        assert!(version("13.0.1") >= version("13.0"));
        assert_eq!(version(""), None);
        assert_eq!(version("13.x"), None);
        assert_eq!(version("x.0"), None);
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
