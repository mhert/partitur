#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use partitur_core::testing::at;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc::UnboundedReceiver;
use partitur_backend_acp::{AcpBackend, AcpConfig};
use partitur_core::{
    Backend as _, BackendEntry, BackendEvent, BackendId, ConfigEdit, ConfigEvent, ConfigFile as _,
    ConfigFileError, ConfigRequestId, ConfigSnapshot, Fingerprint, RequestId, SessionFailure,
    SessionId, Thinking, ToolEndpoint, ToolRole, WriteRefusal,
};
use partitur_process::ProcessEnv;
use tempfile::TempDir;

use super::*;
use partitur_store::toml_text::fingerprint;

use crate::apply_edit;

/// A valid file with one backend.
const VALID: &str = "# my backends\n[backends.main]\ncommand = \"agent\"\n";

/// A temporary config folder with a `bin` folder on the known `PATH`.
struct Folder {
    dir: TempDir,
}

impl Folder {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        Self { dir }
    }

    /// The config file, `config.toml` in the folder.
    fn path(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    /// The `bin` folder the known `PATH` names.
    fn bin(&self) -> PathBuf {
        self.dir.path().join("bin")
    }

    /// Puts a command named `name` into the `bin` folder. Windows finds a bare name only with
    /// an extension, so there it is a `.cmd` file.
    fn add_command(&self, name: &str) {
        let file = if cfg!(windows) {
            format!("{name}.cmd")
        } else {
            name.to_owned()
        };
        fs::write(self.bin().join(file), "").unwrap();
    }

    /// A port on the file at `path`, with the `bin` folder as its `PATH` and `reconfigurer`.
    fn port_at(
        &self,
        path: PathBuf,
        reconfigurer: Option<Reconfigurer>,
    ) -> (DiskConfigFile, UnboundedReceiver<ConfigEvent>) {
        let env = ProcessEnv::ready(vec![(
            "PATH".to_owned(),
            self.bin().to_string_lossy().into_owned(),
        )]);
        DiskConfigFile::start(ConfigSetup {
            path,
            env,
            bundle: None,
            launch: Launch::default(),
            reconfigurer,
        })
    }

    /// A port on `config.toml` without a reconfigurer.
    fn port(&self) -> (DiskConfigFile, UnboundedReceiver<ConfigEvent>) {
        self.port_at(self.path(), None)
    }

    /// Writes `text` as the config file.
    fn write(&self, text: &str) {
        fs::write(self.path(), text).unwrap();
    }

    /// The config file's text.
    fn text(&self) -> String {
        fs::read_to_string(self.path()).unwrap()
    }
}

fn id(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

/// A backend running `command`.
fn entry(command: &str) -> BackendEntry {
    BackendEntry {
        command: command.to_owned(),
        args: Vec::new(),
        env: BTreeMap::new(),
        thinking: Thinking::Summarized,
    }
}

/// The next event of `events`, failing the test once none came for ten seconds.
fn next<T>(events: &mut UnboundedReceiver<T>) -> T {
    for _ in 0..1000 {
        if let Ok(event) = events.try_recv() {
            return event;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no event came");
}

/// The snapshot a read through `port` answers.
fn read(
    port: &DiskConfigFile,
    events: &mut UnboundedReceiver<ConfigEvent>,
) -> Result<ConfigSnapshot, ConfigFileError> {
    port.read(ConfigRequestId(1));
    match next(events) {
        ConfigEvent::Read { request, outcome } => {
            assert_eq!(request, ConfigRequestId(1));
            outcome
        }
        other => panic!("not a read: {other:?}"),
    }
}

/// What a write of `edit` expecting `expected` through `port` answers: the new snapshot or
/// the refusal.
fn write(
    port: &DiskConfigFile,
    events: &mut UnboundedReceiver<ConfigEvent>,
    edit: ConfigEdit,
    expected: Fingerprint,
) -> Result<ConfigSnapshot, WriteRefusal> {
    port.write(ConfigRequestId(2), edit, expected);
    match next(events) {
        ConfigEvent::Written { request, snapshot } => {
            assert_eq!(request, ConfigRequestId(2));
            Ok(snapshot)
        }
        ConfigEvent::Refused { request, reason } => {
            assert_eq!(request, ConfigRequestId(2));
            Err(reason)
        }
        other => panic!("not a write: {other:?}"),
    }
}

/// Whether a check of `command` through `port` finds it.
fn check(
    port: &DiskConfigFile,
    events: &mut UnboundedReceiver<ConfigEvent>,
    command: &str,
) -> bool {
    port.check_command(ConfigRequestId(3), command.to_owned());
    match next(events) {
        ConfigEvent::CommandChecked {
            request,
            command: checked,
            found,
        } => {
            assert_eq!(request, ConfigRequestId(3));
            assert_eq!(checked, command);
            found
        }
        other => panic!("not a check: {other:?}"),
    }
}

#[test]
fn reads_a_missing_file_as_builtin() {
    let folder = Folder::new();
    let (port, mut events) = folder.port();

    let snapshot = read(&port, &mut events).unwrap();

    assert_eq!(snapshot.path, folder.path());
    assert_eq!(snapshot.fingerprint, Fingerprint::MISSING);
    assert!(snapshot.values.backends.is_empty());
    let applied = snapshot.applied.unwrap();
    assert_eq!(applied.default, id("claude"));
}

#[test]
fn reads_a_file_and_marks_its_unfound_commands() {
    let folder = Folder::new();
    folder.add_command("agent");
    folder.write(
        "default = \"main\"\n[backends.main]\ncommand = \"agent\"\n\
         [backends.gone]\ncommand = \"gone\"\n",
    );
    let (port, mut events) = folder.port();

    let snapshot = read(&port, &mut events).unwrap();

    assert_eq!(
        snapshot.fingerprint,
        fingerprint(Some(folder.text().as_bytes()))
    );
    assert_eq!(
        snapshot.values.unresolved.into_iter().collect::<Vec<_>>(),
        vec![id("gone")]
    );
    assert!(snapshot.applied.is_ok());
}

#[test]
fn reads_a_syntax_error_as_such() {
    let folder = Folder::new();
    folder.write("default = \n");
    let (port, mut events) = folder.port();

    let error = read(&port, &mut events).unwrap_err();

    assert!(
        matches!(error, ConfigFileError::Syntax { line: 1, .. }),
        "{error:?}"
    );
}

#[test]
fn a_file_that_cannot_be_read_is_an_io_error() {
    let folder = Folder::new();
    fs::create_dir(folder.path()).unwrap();
    let (port, mut events) = folder.port();

    assert!(matches!(
        read(&port, &mut events),
        Err(ConfigFileError::Io(_))
    ));
    assert!(matches!(
        write(
            &port,
            &mut events,
            ConfigEdit::UpdateCheck(false),
            Fingerprint::MISSING
        ),
        Err(WriteRefusal::Io(_))
    ));
}

#[test]
fn a_file_that_is_not_utf8_is_an_io_error() {
    let folder = Folder::new();
    fs::write(folder.path(), [0xff, 0xfe]).unwrap();
    let (port, mut events) = folder.port();

    assert!(matches!(
        read(&port, &mut events),
        Err(ConfigFileError::Io(_))
    ));
}

#[test]
fn writes_an_edit_and_answers_the_new_snapshot() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();
    let edit = ConfigEdit::LinkOpener(Some("firefox".to_owned()));
    let expected = apply_edit(VALID, &edit).unwrap();

    let snapshot = write(
        &port,
        &mut events,
        edit,
        fingerprint(Some(VALID.as_bytes())),
    )
    .unwrap();

    assert_eq!(folder.text(), expected);
    assert_eq!(snapshot.fingerprint, fingerprint(Some(expected.as_bytes())));
    assert_eq!(snapshot.values.link_opener.as_deref(), Some("firefox"));
    assert!(snapshot.applied.is_ok());
    assert!(!folder.path().with_added_extension("tmp").exists());
}

#[cfg(unix)]
#[test]
fn a_write_keeps_a_symlinked_file_and_its_mode() {
    use std::os::unix::fs::PermissionsExt;

    let folder = Folder::new();
    let real = folder.dir.path().join("dotfiles.toml");
    fs::write(&real, VALID).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, folder.path()).unwrap();
    let (port, mut events) = folder.port();
    let edit = ConfigEdit::LinkOpener(Some("firefox".to_owned()));

    write(
        &port,
        &mut events,
        edit.clone(),
        fingerprint(Some(VALID.as_bytes())),
    )
    .unwrap();

    let link = fs::symlink_metadata(folder.path()).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(
        fs::read_to_string(&real).unwrap(),
        apply_edit(VALID, &edit).unwrap()
    );
    let mode = fs::metadata(&real).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn refuses_a_write_when_the_file_changed() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let refusal = write(
        &port,
        &mut events,
        ConfigEdit::UpdateCheck(false),
        fingerprint(Some(b"what the dialog saw")),
    )
    .unwrap_err();

    assert_eq!(refusal, WriteRefusal::Conflict);
    assert_eq!(folder.text(), VALID);
}

#[test]
fn refuses_a_write_to_a_file_that_appeared() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let refusal = write(
        &port,
        &mut events,
        ConfigEdit::UpdateCheck(false),
        Fingerprint::MISSING,
    )
    .unwrap_err();

    assert_eq!(refusal, WriteRefusal::Conflict);
    assert_eq!(folder.text(), VALID);
}

#[test]
fn refuses_an_edit_that_breaks_a_valid_file() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let refusal = write(
        &port,
        &mut events,
        ConfigEdit::SetDefault(id("nope")),
        fingerprint(Some(VALID.as_bytes())),
    )
    .unwrap_err();

    assert_eq!(
        refusal,
        WriteRefusal::Invalid(
            "the config file names nope as the default backend, which it does not configure"
                .to_owned()
        )
    );
    assert_eq!(folder.text(), VALID);
}

#[test]
fn writes_a_fix_into_an_invalid_file() {
    let folder = Folder::new();
    let invalid = format!("notify = [\"nope\"]\n{VALID}");
    folder.write(&invalid);
    let (port, mut events) = folder.port();

    let snapshot = write(
        &port,
        &mut events,
        ConfigEdit::Notify(None),
        fingerprint(Some(invalid.as_bytes())),
    )
    .unwrap();

    assert!(snapshot.applied.is_ok());
    assert_eq!(folder.text(), VALID);
}

#[test]
fn writes_into_an_invalid_file_that_stays_invalid() {
    let folder = Folder::new();
    let invalid = format!("notify = [\"nope\"]\n{VALID}");
    folder.write(&invalid);
    let (port, mut events) = folder.port();

    let snapshot = write(
        &port,
        &mut events,
        ConfigEdit::UpdateCheck(false),
        fingerprint(Some(invalid.as_bytes())),
    )
    .unwrap();

    assert!(snapshot.applied.is_err());
    assert_eq!(
        folder.text(),
        apply_edit(&invalid, &ConfigEdit::UpdateCheck(false)).unwrap()
    );
    assert!(folder.text().contains("update_check = false"));
}

#[test]
fn refuses_an_edit_of_a_file_with_a_syntax_error() {
    let folder = Folder::new();
    let broken = "default = \n";
    folder.write(broken);
    let (port, mut events) = folder.port();

    let refusal = write(
        &port,
        &mut events,
        ConfigEdit::UpdateCheck(false),
        fingerprint(Some(broken.as_bytes())),
    )
    .unwrap_err();

    assert!(matches!(refusal, WriteRefusal::Invalid(_)), "{refusal:?}");
    assert_eq!(folder.text(), broken);
}

#[test]
fn a_second_backend_is_written_beside_one_without_a_default() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let snapshot = write(
        &port,
        &mut events,
        ConfigEdit::PutBackend {
            previous: None,
            id: id("other"),
            entry: entry("agent"),
        },
        fingerprint(Some(VALID.as_bytes())),
    )
    .unwrap();

    let applied = snapshot.applied.unwrap();
    assert_eq!(applied.default, id("main"));
    let ids: Vec<_> = applied
        .backends
        .iter()
        .map(|info| info.id.as_str())
        .collect();
    assert_eq!(ids, ["main", "other"]);
    assert!(folder.text().contains("default = \"main\""));
}

#[test]
fn writes_into_a_missing_config_folder() {
    let folder = Folder::new();
    let path = folder.dir.path().join("partitur").join("config.toml");
    let (port, mut events) = folder.port_at(path.clone(), None);

    let snapshot = write(
        &port,
        &mut events,
        ConfigEdit::PutBackend {
            previous: None,
            id: id("main"),
            entry: entry("agent"),
        },
        Fingerprint::MISSING,
    )
    .unwrap();

    // The built-in backend the missing file ran on stays, and stays the default.
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(
        text,
        "default = \"claude\"\n\n[backends.claude]\ncommand = \"claude-agent-acp\"\n\n[backends.main]\ncommand = \"agent\"\n"
    );
    assert_eq!(snapshot.path, path);
    let applied = snapshot.applied.unwrap();
    assert_eq!(applied.default, id("claude"));
    let ids: Vec<_> = applied
        .backends
        .iter()
        .map(|info| info.id.as_str())
        .collect();
    assert_eq!(ids, ["claude", "main"]);
}

#[cfg(unix)]
#[test]
fn a_failed_write_is_refused_as_io() {
    use std::os::unix::fs::PermissionsExt as _;

    let folder = Folder::new();
    let config = folder.dir.path().join("locked");
    fs::create_dir(&config).unwrap();
    let path = config.join("config.toml");
    fs::write(&path, VALID).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o555)).unwrap();
    let (port, mut events) = folder.port_at(path.clone(), None);

    let refusal = write(
        &port,
        &mut events,
        ConfigEdit::UpdateCheck(false),
        fingerprint(Some(VALID.as_bytes())),
    );

    fs::set_permissions(&config, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(refusal, Err(WriteRefusal::Io(_))), "{refusal:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), VALID);
}

#[test]
fn checks_a_command_on_the_known_path() {
    let folder = Folder::new();
    folder.add_command("agent");
    let (port, mut events) = folder.port();

    assert!(check(&port, &mut events, "agent"));
    assert!(!check(&port, &mut events, "missing-agent"));
}

#[test]
fn a_port_without_its_thread_answers_at_once() {
    let (events, mut received) = futures::channel::mpsc::unbounded();
    let (requests, _) = std::sync::mpsc::channel();
    let port = DiskConfigFile { requests, events };

    port.read(ConfigRequestId(1));
    port.write(
        ConfigRequestId(2),
        ConfigEdit::UpdateCheck(false),
        Fingerprint::MISSING,
    );
    port.check_command(ConfigRequestId(3), "agent".to_owned());

    let gone = "the config file's thread is not running".to_owned();
    assert_eq!(
        next(&mut received),
        ConfigEvent::Read {
            request: ConfigRequestId(1),
            outcome: Err(ConfigFileError::Io(gone.clone())),
        }
    );
    assert_eq!(
        next(&mut received),
        ConfigEvent::Refused {
            request: ConfigRequestId(2),
            reason: WriteRefusal::Io(gone),
        }
    );
    assert_eq!(
        next(&mut received),
        ConfigEvent::CommandChecked {
            request: ConfigRequestId(3),
            command: "agent".to_owned(),
            found: false,
        }
    );
}

/// A log writer that keeps what is written to it.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_thread_that_did_not_start_is_logged_and_one_that_did_is_not() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();

    tracing::subscriber::with_default(subscriber, || {
        log_unstarted(Err(std::io::Error::other("no threads left")));
        log_unstarted(Ok(()));
    });

    let log = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.contains("the config file's thread did not start"),
        "{log}"
    );
    assert!(log.contains("no threads left"), "{log}");
}

/// The failure of opening a session on `backend` of `acp`.
fn open_failure(
    acp: &AcpBackend,
    events: &mut UnboundedReceiver<BackendEvent>,
    backend: &BackendId,
    dir: &Path,
) -> SessionFailure {
    acp.new_session(
        RequestId(7),
        SessionId::new(),
        backend,
        &at(dir),
        partitur_core::SessionSetup::for_role(ToolRole::Plain),
    )
    .unwrap();
    loop {
        if let BackendEvent::RequestFailed { request, error, .. } = next(events) {
            assert_eq!(request, RequestId(7));
            return error;
        }
    }
}

/// The fake agent of `partitur-backend-acp` is a binary of that crate, which this crate's
/// tests cannot name, so the runtime's new backends are seen through the failure their
/// resolution carries: before the write the backend is not configured, after it its command
/// is looked up on the known `PATH`, which lacks it.
#[test]
fn a_valid_write_reconfigures_the_runtime() {
    let folder = Folder::new();
    let started = HashMap::from([(id("claude"), AcpConfig::default())]);
    let (acp, mut backend_events) = AcpBackend::start(
        started,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let (port, mut events) = folder.port_at(folder.path(), Some(acp.reconfigurer()));
    let other = id("other");
    assert_eq!(
        open_failure(&acp, &mut backend_events, &other, folder.dir.path()),
        SessionFailure::Unresolved("backend other is not configured".to_owned())
    );

    write(
        &port,
        &mut events,
        ConfigEdit::PutBackend {
            previous: None,
            id: other.clone(),
            entry: entry("missing-agent"),
        },
        Fingerprint::MISSING,
    )
    .unwrap();

    assert_eq!(
        open_failure(&acp, &mut backend_events, &other, folder.dir.path()),
        SessionFailure::Unresolved(
            "the adapter command missing-agent of backend other is not on PATH".to_owned()
        )
    );
    acp.shutdown();
}

#[test]
fn a_refused_write_leaves_the_runtime_alone() {
    let folder = Folder::new();
    folder.write(VALID);
    let started = HashMap::from([(id("claude"), AcpConfig::default())]);
    let (acp, mut backend_events) = AcpBackend::start(
        started,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let (port, mut events) = folder.port_at(folder.path(), Some(acp.reconfigurer()));

    write(
        &port,
        &mut events,
        ConfigEdit::SetDefault(id("nope")),
        fingerprint(Some(VALID.as_bytes())),
    )
    .unwrap_err();

    assert_eq!(
        open_failure(&acp, &mut backend_events, &id("main"), folder.dir.path()),
        SessionFailure::Unresolved("backend main is not configured".to_owned())
    );
    acp.shutdown();
}

#[test]
fn a_valid_read_reconfigures_the_runtime() {
    let folder = Folder::new();
    folder.write(VALID);
    let started = HashMap::from([(id("claude"), AcpConfig::default())]);
    let (acp, mut backend_events) = AcpBackend::start(
        started,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let (port, mut events) = folder.port_at(folder.path(), Some(acp.reconfigurer()));

    read(&port, &mut events).unwrap();

    assert_eq!(
        open_failure(&acp, &mut backend_events, &id("main"), folder.dir.path()),
        SessionFailure::Unresolved(
            "the adapter command agent of backend main is not on PATH".to_owned()
        )
    );
    acp.shutdown();
}

#[test]
fn a_missing_file_reconfigures_the_runtime_to_the_builtin_backend() {
    let folder = Folder::new();
    let started = HashMap::from([(id("other"), AcpConfig::default())]);
    let (acp, mut backend_events) = AcpBackend::start(
        started,
        |_: &SessionId, _: ToolRole| ToolEndpoint::default(),
        (),
    )
    .unwrap();
    let (port, mut events) = folder.port_at(folder.path(), Some(acp.reconfigurer()));

    read(&port, &mut events).unwrap();

    assert_eq!(
        open_failure(&acp, &mut backend_events, &id("other"), folder.dir.path()),
        SessionFailure::Unresolved("backend other is not configured".to_owned())
    );
    acp.shutdown();
}
