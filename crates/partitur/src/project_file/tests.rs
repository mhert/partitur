#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use futures::channel::mpsc::UnboundedReceiver;
use partitur_core::{
    ConfigFileError, ConfigRequestId, Fingerprint, ProjectEdit, ProjectId, ProjectSettingsEvent,
    ProjectSettingsFile as _, ProjectSnapshot, Scope, SettingField, WriteRefusal,
};
use partitur_store::{SETTINGS_TEMPLATE, StatePaths};
use tempfile::TempDir;

use super::*;

/// A valid file.
const VALID: &str = "# mine\n[project]\nlink_opener = \"a\"\n";

/// A temporary data folder with one project.
struct Folder {
    dir: TempDir,
    project: ProjectId,
}

impl Folder {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            project: ProjectId::new(),
        }
    }

    fn paths(&self) -> StatePaths {
        StatePaths::under(self.dir.path())
    }

    /// The project's settings file.
    fn path(&self) -> PathBuf {
        self.paths().settings_file(&self.project)
    }

    fn port(
        &self,
    ) -> (
        DiskProjectSettingsFile,
        UnboundedReceiver<ProjectSettingsEvent>,
    ) {
        DiskProjectSettingsFile::start(self.paths())
    }

    /// Writes `text` as the settings file.
    fn write(&self, text: &str) {
        fs::create_dir_all(self.path().parent().unwrap()).unwrap();
        fs::write(self.path(), text).unwrap();
    }

    fn text(&self) -> String {
        fs::read_to_string(self.path()).unwrap()
    }

    /// What a read through `port` answers; it names the file's path, also when the file
    /// cannot be read.
    fn read(
        &self,
        port: &DiskProjectSettingsFile,
        events: &mut UnboundedReceiver<ProjectSettingsEvent>,
    ) -> Result<ProjectSnapshot, ConfigFileError> {
        port.read(ConfigRequestId(1), self.project.clone());
        match next(events) {
            ProjectSettingsEvent::Read {
                request,
                project,
                path,
                outcome,
            } => {
                assert_eq!(request, ConfigRequestId(1));
                assert_eq!(project, self.project);
                assert_eq!(path, self.path());
                outcome
            }
            other => panic!("not a read: {other:?}"),
        }
    }

    /// What a write of `edit` expecting `expected` through `port` answers.
    fn edit(
        &self,
        port: &DiskProjectSettingsFile,
        events: &mut UnboundedReceiver<ProjectSettingsEvent>,
        edit: ProjectEdit,
        expected: Fingerprint,
    ) -> Result<ProjectSnapshot, WriteRefusal> {
        port.write(ConfigRequestId(2), self.project.clone(), edit, expected);
        match next(events) {
            ProjectSettingsEvent::Written { request, snapshot } => {
                assert_eq!(request, ConfigRequestId(2));
                Ok(snapshot)
            }
            ProjectSettingsEvent::Refused {
                request,
                project,
                reason,
            } => {
                assert_eq!(request, ConfigRequestId(2));
                assert_eq!(project, self.project);
                Err(reason)
            }
            other @ ProjectSettingsEvent::Read { .. } => panic!("not a write: {other:?}"),
        }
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

fn link_opener(value: &str) -> ProjectEdit {
    ProjectEdit::Text {
        scope: Scope::Project,
        field: SettingField::LinkOpener,
        value: Some(value.to_owned()),
    }
}

fn of(text: &str) -> Fingerprint {
    fingerprint(Some(text.as_bytes()))
}

#[test]
fn reads_without_creating_the_file() {
    let folder = Folder::new();
    let (port, mut events) = folder.port();

    let snapshot = folder.read(&port, &mut events).unwrap();

    assert_eq!(snapshot.fingerprint, Fingerprint::MISSING);
    assert_eq!(snapshot.path, folder.path());
    assert!(snapshot.applied.is_ok());
    assert!(!folder.path().exists());
}

#[test]
fn reads_the_file_that_is_there() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let snapshot = folder.read(&port, &mut events).unwrap();

    assert_eq!(snapshot.fingerprint, of(VALID));
    assert_eq!(snapshot.values.project.link_opener.as_deref(), Some("a"));
}

#[test]
fn reads_a_syntax_error_as_such() {
    let folder = Folder::new();
    folder.write("[project\n");
    let (port, mut events) = folder.port();

    let error = folder.read(&port, &mut events).unwrap_err();

    assert!(
        matches!(error, ConfigFileError::Syntax { line: 1, .. }),
        "{error:?}"
    );
}

#[test]
fn a_file_that_cannot_be_read_is_an_io_error() {
    let folder = Folder::new();
    fs::create_dir_all(folder.path()).unwrap();
    let (port, mut events) = folder.port();

    assert!(matches!(
        folder.read(&port, &mut events),
        Err(ConfigFileError::Io(_))
    ));
    assert!(matches!(
        folder.edit(&port, &mut events, link_opener("b"), Fingerprint::MISSING),
        Err(WriteRefusal::Io(_))
    ));
}

#[test]
fn writes_an_edit_and_answers_the_new_snapshot() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();
    let edit = link_opener("b");

    let snapshot = folder
        .edit(&port, &mut events, edit.clone(), of(VALID))
        .unwrap();

    let expected = apply_project_edit(VALID, &edit).unwrap();
    assert_eq!(folder.text(), expected);
    assert_eq!(snapshot.fingerprint, of(&expected));
    assert_eq!(snapshot.values.project.link_opener.as_deref(), Some("b"));
    assert!(snapshot.applied.is_ok());
}

#[test]
fn refuses_a_write_when_the_file_changed() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let refusal = folder
        .edit(
            &port,
            &mut events,
            link_opener("b"),
            of("what the dialog saw"),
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
    let edit = ProjectEdit::Text {
        scope: Scope::Project,
        field: SettingField::WorktreePath,
        value: Some("{nope}".to_owned()),
    };

    let refusal = folder
        .edit(&port, &mut events, edit, of(VALID))
        .unwrap_err();

    assert!(matches!(refusal, WriteRefusal::Invalid(_)), "{refusal:?}");
    assert_eq!(folder.text(), VALID);
}

#[test]
fn refuses_text_that_is_not_toml() {
    let folder = Folder::new();
    let broken = "[project\n";
    folder.write(broken);
    let (port, mut events) = folder.port();

    let refusal = folder
        .edit(&port, &mut events, link_opener("b"), of(broken))
        .unwrap_err();

    assert!(matches!(refusal, WriteRefusal::Invalid(_)), "{refusal:?}");
    assert_eq!(folder.text(), broken);
}

#[test]
fn writes_a_fix_into_an_invalid_file() {
    let folder = Folder::new();
    let invalid = "[project]\nlink_opener = \"a\"\nnotify = [\"nope\"]\n";
    folder.write(invalid);
    let (port, mut events) = folder.port();
    let edit = ProjectEdit::Notify {
        scope: Scope::Project,
        events: Some(vec!["done".to_owned()]),
    };

    let snapshot = folder.edit(&port, &mut events, edit, of(invalid)).unwrap();

    assert!(snapshot.applied.is_ok());
    assert!(folder.text().contains("done"));
}

#[test]
fn writing_into_a_deleted_file_starts_from_the_template() {
    let folder = Folder::new();
    let (port, mut events) = folder.port();
    let edit = link_opener("b");

    let snapshot = folder
        .edit(&port, &mut events, edit.clone(), Fingerprint::MISSING)
        .unwrap();

    let expected = apply_project_edit(SETTINGS_TEMPLATE, &edit).unwrap();
    assert_eq!(folder.text(), expected);
    assert!(expected.starts_with(SETTINGS_TEMPLATE.trim_end()));
    assert_eq!(snapshot.fingerprint, of(&expected));
}

#[test]
fn refuses_a_write_to_a_file_that_appeared() {
    let folder = Folder::new();
    folder.write(VALID);
    let (port, mut events) = folder.port();

    let refusal = folder
        .edit(&port, &mut events, link_opener("b"), Fingerprint::MISSING)
        .unwrap_err();

    assert_eq!(refusal, WriteRefusal::Conflict);
    assert_eq!(folder.text(), VALID);
}

#[cfg(unix)]
#[test]
fn a_write_keeps_a_symlink_and_its_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let folder = Folder::new();
    folder.write("");
    fs::remove_file(folder.path()).unwrap();
    let real = folder.dir.path().join("dotfiles.toml");
    fs::write(&real, VALID).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, folder.path()).unwrap();
    let (port, mut events) = folder.port();
    let edit = link_opener("b");

    folder
        .edit(&port, &mut events, edit.clone(), of(VALID))
        .unwrap();

    assert!(
        fs::symlink_metadata(folder.path())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(&real).unwrap(),
        apply_project_edit(VALID, &edit).unwrap()
    );
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_port_whose_thread_is_gone_answers_at_once() {
    let (requests, queued) = mpsc::channel();
    drop(queued);
    let (events, mut received) = unbounded();
    let folder = Folder::new();
    let port = DiskProjectSettingsFile {
        paths: folder.paths(),
        requests,
        events,
    };
    let project = folder.project.clone();

    port.read(ConfigRequestId(1), project.clone());
    port.write(
        ConfigRequestId(2),
        project.clone(),
        link_opener("b"),
        Fingerprint::MISSING,
    );

    let gone = "the project settings' thread is not running".to_owned();
    assert_eq!(
        next(&mut received),
        ProjectSettingsEvent::Read {
            request: ConfigRequestId(1),
            project: project.clone(),
            path: folder.path(),
            outcome: Err(ConfigFileError::Io(gone.clone())),
        }
    );
    assert_eq!(
        next(&mut received),
        ProjectSettingsEvent::Refused {
            request: ConfigRequestId(2),
            project,
            reason: WriteRefusal::Io(gone),
        }
    );
}

/// A log writer that keeps what is written to it.
#[derive(Clone, Default)]
struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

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
        log.contains("the project settings' thread did not start"),
        "{log}"
    );
    assert!(log.contains("no threads left"), "{log}");
}
