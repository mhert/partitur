//! The files behind the pairing of two computers: the keys, the paired laptops and the offered
//! code.
//!
//! All of them are below the data folder:
//!
//! ```text
//! serve/identity.json                  this computer as a host: certificate and key
//! serve/serve.lock                     locked while `partitur serve` runs
//! serve/code.json                      the offered code and when it ends
//! serve/laptops/<fingerprint>.json     one paired laptop: its name and certificate
//! serve/pairings.lock                  locked while one of the files in `serve` is changed
//! remote/identity.json                 this computer as a laptop
//! remote/hosts.json                    the certificates of the hosts it was paired with
//! remote/pairings.lock                 locked while one of these two is changed
//! ```
//!
//! The `.json` files hold bytes in base64 and times in seconds since 1970. On Unix only the user
//! can read any of the files; elsewhere the user's profile folder has to see to that, as for all
//! that [`write_privately`] writes. A key or a code is in no error and in no `Debug` output: what
//! `serde_json` says about a file is dropped, since it may quote it.
//!
//! **Damage.** A file that is not what Partitur writes there is an error that names it, and it
//! stays as it is. A new identity in place of a damaged one would lock out every paired computer
//! without a word, and a list without the damaged laptop would look whole. In `laptops`, every
//! file that ends in `.json` has to be a laptop under the fingerprint of its certificate. The
//! others there are none and no error, such as the `.tmp` file that an interrupted write left. A
//! file that disappears between listing the folder and reading it was unpaired just then, so that
//! laptop is gone.
//!
//! **Two processes.** `partitur pair` and `partitur unpair` change files beside a running
//! `partitur serve`. Each laptop has a file of its own, so that neither side writes a list that is
//! older than the other's change. Whoever changes a file holds the lock on `pairings.lock`, from
//! the look at what is there until the change is done, and the others wait. After three seconds
//! they give up with [`PairingsError::Busy`] and have changed nothing. So the code that `serve`
//! removes once it is spent is the one it has compared, never a newer one that was offered
//! in between, and two who need an identity at once get the same. Reading takes no lock, since a
//! file is replaced as a whole. The system frees a lock when its process ends, however it ends.
//! The files that are locked are empty and stay.

mod known_hosts;

use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io;
use std::iter;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use partitur_core::StoreError;
use partitur_remote::{
    Certificate, CertificateError, Identity, LaptopName, PairedLaptop, PairingCode, PairingOffer,
};
use partitur_store::write_privately;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use known_hosts::KnownHostsFile;

/// The folder of the data folder that holds what this computer is as a host.
const HOST: &str = "serve";

/// The folder of the data folder that holds what this computer is as a laptop.
const LAPTOP: &str = "remote";

const IDENTITY: &str = "identity.json";
const CODE: &str = "code.json";
const LAPTOPS: &str = "laptops";
const SERVE_LOCK: &str = "serve.lock";
const CHANGE_LOCK: &str = "pairings.lock";

/// What the name of a laptop's file ends in.
const LAPTOP_SUFFIX: &str = ".json";

/// How long a start of `serve` waits for those who only ask whether one runs.
const PATIENCE: Duration = Duration::from_secs(1);

/// How long a change waits for another one. A change takes milliseconds, on a slow disk perhaps a
/// second. A process that was stopped in the middle of one holds the lock until it goes on, and
/// `serve` must not wait for that: until it has read the files again, a laptop that was unpaired
/// stays connected.
const CHANGE_PATIENCE: Duration = Duration::from_secs(3);

/// How long either waits before it tries again.
const PAUSE: Duration = Duration::from_millis(20);

/// Why the files of the pairings cannot be read or written.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PairingsError {
    /// A file or folder cannot be read, locked, made or removed.
    #[error("cannot use {}", path.display())]
    Io {
        /// The file or folder.
        path: PathBuf,
        /// What the system reported.
        #[source]
        error: io::Error,
    },
    /// A file is there, but is not what belongs there. It was left as it is.
    #[error("{} is damaged", path.display())]
    Damaged {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        #[source]
        error: Damage,
    },
    /// Another Partitur did not finish its own change in time. Nothing was changed.
    #[error(
        "{} is locked: another Partitur is changing the pairings; try again, or end the one that hangs",
        path.display()
    )]
    Busy {
        /// The file that is locked.
        path: PathBuf,
    },
    /// Another `partitur serve` runs on the same data folder.
    #[error("partitur serve runs here already")]
    Served,
    /// No identity can be made.
    #[error(transparent)]
    Certificate(#[from] CertificateError),
    /// A file cannot be written.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What is wrong with a file. None of it quotes the file, which may hold a key or a code.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Damage {
    /// It is cut off, or something else than Partitur wrote it.
    #[error("it is not what Partitur writes there")]
    Unreadable,
    /// It holds bytes that are no certificate, or a key that is none or not the certificate's.
    #[error("its certificate cannot be used")]
    Certificate(#[source] CertificateError),
    /// It is not named after the certificate it holds.
    #[error("it is the file of another certificate")]
    OtherCertificate,
}

/// The identity of this computer as a laptop, which hosts know it by. It is made at the first use
/// and kept in `remote/identity.json` below `data_dir`.
///
/// # Errors
///
/// Returns [`PairingsError::Damaged`] when the file is there and holds no identity, and another
/// [`PairingsError`] when it cannot be read, or the identity cannot be made or written, among them
/// [`PairingsError::Busy`] when another process does not finish making it.
pub fn own_identity(data_dir: &Path) -> Result<Identity, PairingsError> {
    Folder::new(data_dir.join(LAPTOP)).identity()
}

/// The files of this computer as a host, below the folder `serve` of the data folder.
#[derive(Debug)]
pub(crate) struct HostFiles {
    folder: Folder,
}

/// What [`HostFiles::forget`] did.
#[derive(Debug)]
pub(crate) struct Forgotten {
    /// Whether there was a laptop of that name.
    pub(crate) found: bool,
    /// The first file that could not be read. It may be another laptop, or the one that was asked for
    /// when that was not found.
    pub(crate) unread: Option<PairingsError>,
}

/// The lock on `serve.lock`, held until it is dropped.
#[derive(Debug)]
pub(crate) struct ServeLock {
    _file: File,
}

impl HostFiles {
    /// The files below `data_dir`. Nothing is read or made yet.
    pub(crate) fn under(data_dir: &Path) -> Self {
        let folder = Folder::new(data_dir.join(HOST));
        Self { folder }
    }

    /// The folder that holds them.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder.path
    }

    /// The lock that `serve` holds while it runs. Waits up to a second for it, since
    /// [`is_served`](Self::is_served) holds it for a moment.
    ///
    /// # Errors
    ///
    /// Returns [`PairingsError::Served`] when another `serve` holds it, and [`PairingsError::Io`]
    /// when the file cannot be made or locked.
    pub(crate) fn lock(&self) -> Result<ServeLock, PairingsError> {
        let path = self.folder.file(SERVE_LOCK);
        let file = self.folder.open_lock(&path)?;
        if !lock_within(PATIENCE, &file, &path)? {
            return Err(PairingsError::Served);
        }
        Ok(ServeLock { _file: file })
    }

    /// Whether `serve` runs. Makes no file. It tries the lock shared, so that two who ask do not
    /// take each other for a `serve`.
    ///
    /// # Errors
    ///
    /// Returns [`PairingsError::Io`] when the lock cannot be opened or tried.
    pub(crate) fn is_served(&self) -> Result<bool, PairingsError> {
        let path = self.folder.file(SERVE_LOCK);
        let Some(file) = if_there(File::open(&path), &path)? else {
            return Ok(false);
        };
        held_elsewhere(file.try_lock_shared(), &path)
    }

    /// The identity of this computer as a host, made at the first use.
    ///
    /// # Errors
    ///
    /// As for [`own_identity`].
    pub(crate) fn identity(&self) -> Result<Identity, PairingsError> {
        self.folder.identity()
    }

    /// The paired laptops, by name.
    ///
    /// # Errors
    ///
    /// Returns [`PairingsError::Damaged`] when one of the files is no laptop, and
    /// [`PairingsError::Io`] when one or the folder cannot be read. The others are not told then.
    pub(crate) fn laptops(&self) -> Result<Vec<PairedLaptop>, PairingsError> {
        let (laptops, unread) = self.readable_laptops()?;
        unread.map_or(Ok(laptops), Err)
    }

    /// The paired laptops whose files can be read, by name, and why the first of the others cannot.
    ///
    /// # Errors
    ///
    /// Returns [`PairingsError::Io`] when the folder cannot be read.
    fn readable_laptops(
        &self,
    ) -> Result<(Vec<PairedLaptop>, Option<PairingsError>), PairingsError> {
        let folder = self.folder.file(LAPTOPS);
        let Some(entries) = if_there(fs::read_dir(&folder), &folder)? else {
            return Ok((Vec::new(), None));
        };
        let (mut laptops, mut unread) = (Vec::new(), None);
        for entry in entries {
            let path = entry.map_err(io_error(&folder))?.path();
            // Not `extension`, which finds none in a file that is called `.json`.
            let name = path.as_os_str().as_encoded_bytes();
            if name.ends_with(LAPTOP_SUFFIX.as_bytes()) {
                match load(&path, |file: LaptopFile| file.laptop(&path)) {
                    Ok(laptop) => laptops.extend(laptop),
                    Err(error) => {
                        unread.get_or_insert(error);
                    }
                }
            }
        }
        laptops.sort_by_cached_key(|laptop| laptop.name.to_string());
        Ok((laptops, unread))
    }

    /// Whether the laptop with `certificate` has no file, and so is not paired. A file that is
    /// damaged is there, and one that cannot be looked for may be.
    pub(crate) fn is_gone(&self, certificate: &Certificate) -> bool {
        matches!(self.laptop_file(certificate).try_exists(), Ok(false))
    }

    /// Keeps the laptop with `certificate` under `name`, or under the name with the next free
    /// number (`laptop 2`), and returns what it is called now. One that was paired before is
    /// replaced.
    ///
    /// # Errors
    ///
    /// Fails as [`laptops`](Self::laptops) does, when the file cannot be written, and with
    /// [`PairingsError::Busy`] when another change does not end.
    pub(crate) fn remember(
        &self,
        name: &LaptopName,
        certificate: &Certificate,
    ) -> Result<PairedLaptop, PairingsError> {
        let _turn = self.folder.turn()?;
        let mut others = self.laptops()?;
        others.retain(|other| other.certificate != *certificate);
        // No two numbers give the same name, so one number more than there are other laptops is
        // enough. The name itself does not count: where it is cut, its own number gives it again.
        let numbers = (2..).take(others.len() + 1);
        let mut names = iter::once(name.clone()).chain(numbers.map(|number| name.numbered(number)));
        let free = names.find(|name| others.iter().all(|other| other.name != *name));
        let path = self.laptop_file(certificate);
        // Not reached, but a name that is taken must never be given.
        let free = free.ok_or_else(|| io_error(&path)(io::Error::other("no name is free")))?;
        let file = LaptopFile {
            name: free.to_string(),
            certificate: BASE64.encode(certificate.as_der()),
        };
        save(&path, &file)?;
        Ok(PairedLaptop {
            name: free,
            certificate: certificate.clone(),
        })
    }

    /// Removes the laptop called `name`. The damaged file of another one does not keep it: whoever
    /// removes a laptop wants it out now.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be read, when the file cannot be removed, and with
    /// [`PairingsError::Busy`] when another change does not end.
    pub(crate) fn forget(&self, name: &LaptopName) -> Result<Forgotten, PairingsError> {
        let _turn = self.folder.turn()?;
        let (mut laptops, unread) = self.readable_laptops()?;
        laptops.retain(|laptop| laptop.name == *name);
        for laptop in &laptops {
            remove(&self.laptop_file(&laptop.certificate))?;
        }
        let found = !laptops.is_empty();
        Ok(Forgotten { found, unread })
    }

    /// The offered code, also when it is over.
    ///
    /// # Errors
    ///
    /// Returns [`PairingsError::Damaged`] when the file holds no offer, and [`PairingsError::Io`]
    /// when it cannot be read.
    pub(crate) fn offer(&self) -> Result<Option<PairingOffer>, PairingsError> {
        load(&self.folder.file(CODE), CodeFile::offer)
    }

    /// Offers a code in place of the one before. The end is kept to the second, so that the code
    /// ends up to a second early, never late.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be written, and with [`PairingsError::Busy`] when another change
    /// does not end.
    pub(crate) fn set_offer(&self, offer: &PairingOffer) -> Result<(), PairingsError> {
        let _turn = self.folder.turn()?;
        // A time before 1970 becomes 1970, which is over too.
        let until = offer.until.duration_since(SystemTime::UNIX_EPOCH);
        let file = CodeFile {
            code: offer.code.to_string(),
            until: until.unwrap_or_default().as_secs(),
        };
        save(&self.folder.file(CODE), &file)
    }

    /// Removes the offer of `code`, and leaves that of a newer one.
    ///
    /// # Errors
    ///
    /// Fails as [`offer`](Self::offer) does, when the file cannot be removed, and with
    /// [`PairingsError::Busy`] when another change does not end.
    pub(crate) fn withdraw(&self, code: &PairingCode) -> Result<(), PairingsError> {
        let _turn = self.folder.turn()?;
        let offer = self.offer()?;
        if offer.is_some_and(|offer| offer.code.is_same(code)) {
            remove(&self.folder.file(CODE))?;
        }
        Ok(())
    }

    /// Where the laptop with `certificate` is kept.
    fn laptop_file(&self, certificate: &Certificate) -> PathBuf {
        self.folder
            .file(LAPTOPS)
            .join(laptop_file_name(certificate))
    }
}

/// A folder with an identity, whose files are changed by one process at a time.
#[derive(Debug)]
struct Folder {
    path: PathBuf,
    /// How long a change waits for another one.
    patience: Duration,
}

impl Folder {
    fn new(path: PathBuf) -> Self {
        let patience = CHANGE_PATIENCE;
        Self { path, patience }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// The identity that is kept here, made now when there is none.
    fn identity(&self) -> Result<Identity, PairingsError> {
        let _turn = self.turn()?;
        let path = self.file(IDENTITY);
        if let Some(identity) = load(&path, IdentityFile::identity)? {
            return Ok(identity);
        }
        let identity = Identity::generate()?;
        let file = IdentityFile {
            certificate: BASE64.encode(identity.certificate().as_der()),
            key: BASE64.encode(identity.key_der()),
        };
        save(&path, &file)?;
        Ok(identity)
    }

    /// Waits until nobody else changes a file here, or fails with [`PairingsError::Busy`] when that
    /// takes too long. Nobody else does until the returned file is dropped. It is held for no
    /// longer than it takes to read and write a few small files.
    fn turn(&self) -> Result<File, PairingsError> {
        let path = self.file(CHANGE_LOCK);
        let file = self.open_lock(&path)?;
        if !lock_within(self.patience, &file, &path)? {
            return Err(PairingsError::Busy { path });
        }
        Ok(file)
    }

    /// Opens the file at `path`, which is locked and never written, and makes it and the folder
    /// for the user alone where they are missing.
    fn open_lock(&self, path: &Path) -> Result<File, PairingsError> {
        let mut folder = DirBuilder::new();
        folder.recursive(true);
        let mut file = File::options();
        file.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
            std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        }
        folder.create(&self.path).map_err(io_error(&self.path))?;
        file.open(path).map_err(io_error(path))
    }
}

// What the files hold. None of these has a `Debug`, since they hold the key and the code.

#[derive(Serialize, Deserialize)]
struct IdentityFile {
    certificate: String,
    key: String,
}

impl IdentityFile {
    fn identity(self) -> Result<Identity, Damage> {
        let certificate = certificate(&self.certificate)?;
        Identity::from_parts(certificate, bytes(&self.key)?).map_err(Damage::Certificate)
    }
}

#[derive(Serialize, Deserialize)]
struct LaptopFile {
    name: String,
    certificate: String,
}

impl LaptopFile {
    /// The laptop that was read from `path`.
    fn laptop(self, path: &Path) -> Result<PairedLaptop, Damage> {
        let certificate = certificate(&self.certificate)?;
        if path.file_name() != Some(OsStr::new(&laptop_file_name(&certificate))) {
            return Err(Damage::OtherCertificate);
        }
        let name = self.name.parse().map_err(|_| Damage::Unreadable)?;
        Ok(PairedLaptop { name, certificate })
    }
}

#[derive(Serialize, Deserialize)]
struct CodeFile {
    code: String,
    until: u64,
}

impl CodeFile {
    fn offer(self) -> Result<PairingOffer, Damage> {
        let code = self.code.parse().map_err(|_| Damage::Unreadable)?;
        let until = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(self.until));
        let until = until.ok_or(Damage::Unreadable)?;
        Ok(PairingOffer { code, until })
    }
}

/// The name of the file that a laptop with `certificate` is kept in.
fn laptop_file_name(certificate: &Certificate) -> String {
    format!("{}{LAPTOP_SUFFIX}", certificate.fingerprint())
}

fn bytes(base64: &str) -> Result<Vec<u8>, Damage> {
    BASE64.decode(base64).map_err(|_| Damage::Unreadable)
}

fn certificate(base64: &str) -> Result<Certificate, Damage> {
    Certificate::from_der(bytes(base64)?).map_err(Damage::Certificate)
}

/// What `meaning` makes of the JSON file at `path`, or `None` where there is no file.
fn load<F: DeserializeOwned, T>(
    path: &Path,
    meaning: impl FnOnce(F) -> Result<T, Damage>,
) -> Result<Option<T>, PairingsError> {
    let Some(bytes) = if_there(fs::read(path), path)? else {
        return Ok(None);
    };
    let file = serde_json::from_slice(&bytes).map_err(|_| Damage::Unreadable);
    match file.and_then(meaning) {
        Ok(meant) => Ok(Some(meant)),
        Err(error) => Err(PairingsError::Damaged {
            path: path.to_path_buf(),
            error,
        }),
    }
}

/// Replaces the file at `path` with `file` as JSON.
fn save(path: &Path, file: &impl Serialize) -> Result<(), PairingsError> {
    // Texts and a number always become JSON, so this error tells nothing of them.
    let bytes = serde_json::to_vec(file).map_err(|error| io_error(path)(error.into()))?;
    Ok(write_privately(path, &bytes)?)
}

/// Removes the file at `path`, if it is there. On Unix the folder is flushed, so that a power cut
/// does not bring back an unpaired laptop or a spent code.
fn remove(path: &Path) -> Result<(), PairingsError> {
    if_there(fs::remove_file(path), path)?;
    #[cfg(unix)]
    {
        let folder = path.parent().unwrap_or(path);
        let flushed = File::open(folder).and_then(|folder| folder.sync_all());
        flushed.map_err(io_error(folder))?;
    }
    Ok(())
}

/// What was done with the file or folder at `path`, or `None` where there is none.
fn if_there<T>(result: io::Result<T>, path: &Path) -> Result<Option<T>, PairingsError> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path)(error)),
    }
}

/// Locks `file`, which is the one at `path`. Returns whether that was possible within `limit`.
fn lock_within(limit: Duration, file: &File, path: &Path) -> Result<bool, PairingsError> {
    let start = Instant::now();
    while held_elsewhere(file.try_lock(), path)? {
        if start.elapsed() >= limit {
            return Ok(false);
        }
        thread::sleep(PAUSE);
    }
    Ok(true)
}

/// Whether `tried`, a try to lock the file at `path`, found that somebody else holds it.
fn held_elsewhere(tried: Result<(), TryLockError>, path: &Path) -> Result<bool, PairingsError> {
    match tried {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(io_error(path)(error)),
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> PairingsError {
    let path = path.to_path_buf();
    |error| PairingsError::Io { path, error }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::error::Error;
    use std::sync::{Barrier, mpsc};

    use partitur_remote::Fingerprint;

    use super::*;
    use crate::test_support::processes;

    const MOMENT: Duration = Duration::from_millis(200);

    fn host_files(data_dir: &tempfile::TempDir) -> HostFiles {
        HostFiles::under(data_dir.path())
    }

    fn certificate() -> Certificate {
        Identity::generate().unwrap().certificate().clone()
    }

    fn name(text: &str) -> LaptopName {
        text.parse().unwrap()
    }

    /// The names of the paired laptops.
    fn names(files: &HostFiles) -> Vec<String> {
        let laptops = files.laptops().unwrap();
        laptops.iter().map(|one| one.name.to_string()).collect()
    }

    /// Where the laptop with `fingerprint` is kept.
    fn laptop_file(data_dir: &tempfile::TempDir, fingerprint: Fingerprint) -> PathBuf {
        let laptops = data_dir.path().join("serve").join("laptops");
        laptops.join(format!("{fingerprint}.json"))
    }

    fn code() -> PairingCode {
        PairingCode::generate().unwrap()
    }

    /// An offer that ends at a full second, as the file keeps it.
    fn offer(code: &PairingCode) -> PairingOffer {
        PairingOffer {
            code: code.clone(),
            until: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_600),
        }
    }

    fn offers(files: &HostFiles, code: &PairingCode) -> bool {
        let offer = files.offer().unwrap();
        offer.is_some_and(|offer| offer.code.is_same(code))
    }

    /// Every file below `folder` with what it holds, by path.
    fn contents(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(contents(&path));
            } else {
                let bytes = fs::read(&path).unwrap();
                found.push((path, bytes));
            }
        }
        found.sort();
        found
    }

    /// Leaves the first half of the file at `path`.
    fn damage(path: &Path) {
        let bytes = fs::read(path).unwrap();
        let (half, _) = bytes.split_at(bytes.len() / 2);
        fs::write(path, half).unwrap();
    }

    /// All that is told of `error`, its causes and its `Debug` included.
    fn all_of(error: &PairingsError) -> String {
        let mut told = format!("{error:?} {error}");
        let mut cause = error.source();
        while let Some(error) = cause {
            told = format!("{told} {error:?} {error}");
            cause = error.source();
        }
        told
    }

    /// Asserts that `result` says what is wrong with the file at `path`.
    #[track_caller]
    fn assert_damaged<T: std::fmt::Debug>(
        result: Result<T, PairingsError>,
        path: &Path,
        damage: &str,
    ) {
        let error = result.unwrap_err();
        assert!(matches!(error, PairingsError::Damaged { .. }), "{error:?}");
        assert_eq!(error.source().unwrap().to_string(), damage);
        assert_eq!(error.to_string(), format!("{} is damaged", path.display()));
    }

    #[test]
    fn only_a_laptop_without_a_file_is_gone() {
        let data_dir = tempfile::tempdir().unwrap();
        let files = host_files(&data_dir);
        let laptop = certificate();
        assert!(files.is_gone(&laptop));

        files.remember(&name("laptop"), &laptop).unwrap();
        assert!(!files.is_gone(&laptop));
        assert!(files.is_gone(&certificate()));

        damage(&laptop_file(&data_dir, laptop.fingerprint()));
        assert!(!files.is_gone(&laptop));
    }

    #[cfg(unix)]
    #[test]
    fn a_laptop_that_cannot_be_looked_for_is_not_gone() {
        let data_dir = tempfile::tempdir().unwrap();
        let files = host_files(&data_dir);
        fs::create_dir(files.folder()).unwrap();
        // A link to itself leads nowhere, for the owner of the folder and for root.
        let laptops = files.folder().join("laptops");
        std::os::unix::fs::symlink(&laptops, &laptops).unwrap();

        assert!(!files.is_gone(&certificate()));
    }

    #[test]
    fn an_identity_is_made_once() {
        let dir = tempfile::tempdir().unwrap();

        let host = host_files(&dir).identity().unwrap();
        let laptop = own_identity(dir.path()).unwrap();

        let again = host_files(&dir).identity().unwrap();
        assert_eq!(again.certificate(), host.certificate());
        assert_eq!(again.key_der(), host.key_der());
        let again = own_identity(dir.path()).unwrap();
        assert_eq!(again.certificate(), laptop.certificate());
        assert_eq!(again.key_der(), laptop.key_der());
        // A computer that is both is not known by the same key.
        assert_ne!(host.certificate(), laptop.certificate());
        assert!(dir.path().join("serve/identity.json").is_file());
        assert!(dir.path().join("remote/identity.json").is_file());
    }

    #[test]
    fn many_at_once_get_the_same_identity() {
        const MANY: usize = 8;
        let dir = tempfile::tempdir().unwrap();
        let start = Barrier::new(MANY);

        let mut made: Vec<Certificate> = thread::scope(|scope| {
            let threads: Vec<_> = (0..MANY)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        own_identity(dir.path()).unwrap().certificate().clone()
                    })
                })
                .collect();
            let made = threads.into_iter().map(|thread| thread.join().unwrap());
            made.collect()
        });

        made.dedup();
        assert_eq!(made.len(), 1);
    }

    #[test]
    fn a_damaged_identity_is_an_error_and_stays() {
        let dir = tempfile::tempdir().unwrap();
        let key = own_identity(dir.path()).unwrap().key_der().to_vec();
        let path = dir.path().join("remote/identity.json");
        damage(&path);
        let left = fs::read(&path).unwrap();

        let error = own_identity(dir.path()).unwrap_err();

        let told = all_of(&error);
        let key = BASE64.encode(key);
        assert!(!told.contains(key.get(..12).unwrap()), "{told}");
        assert_damaged(
            own_identity(dir.path()),
            &path,
            "it is not what Partitur writes there",
        );
        assert_eq!(fs::read(&path).unwrap(), left);
    }

    #[test]
    fn an_identity_whose_parts_do_not_fit_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let (one, other) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let path = dir.path().join("serve/identity.json");
        fs::create_dir(dir.path().join("serve")).unwrap();
        let certificate = BASE64.encode(one.certificate().as_der());
        let unreadable = "it is not what Partitur writes there";
        let unusable = "its certificate cannot be used";
        for (certificate, key, damage) in [
            (
                certificate.as_str(),
                BASE64.encode(other.key_der()),
                unusable,
            ),
            (certificate.as_str(), "no base64".to_owned(), unreadable),
            ("AQID", BASE64.encode(one.key_der()), unusable),
            ("no base64", BASE64.encode(one.key_der()), unreadable),
        ] {
            let file = serde_json::json!({ "certificate": certificate, "key": key });
            fs::write(&path, file.to_string()).unwrap();

            assert_damaged(host_files(&dir).identity(), &path, damage);
        }
    }

    #[test]
    fn laptops_are_remembered_by_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let (first, second, third) = (certificate(), certificate(), certificate());
        assert_eq!(files.laptops().unwrap(), []);

        for (certificate, kept_as) in [
            (&first, "laptop"),
            (&second, "laptop 2"),
            (&third, "laptop 3"),
            // Paired again it keeps the name that is free without it.
            (&second, "laptop 2"),
        ] {
            let laptop = files.remember(&name("laptop"), certificate).unwrap();

            assert_eq!(laptop.name, name(kept_as));
            assert_eq!(laptop.certificate, *certificate);
        }
        assert_eq!(names(&files), ["laptop", "laptop 2", "laptop 3"]);

        let work = files.remember(&name("work"), &first).unwrap();

        assert_eq!(names(&files), ["laptop 2", "laptop 3", "work"]);
        assert!(files.laptops().unwrap().contains(&work));
        assert!(laptop_file(&dir, first.fingerprint()).is_file());

        assert!(files.forget(&name("laptop 2")).unwrap().found);

        assert_eq!(names(&files), ["laptop 3", "work"]);
        assert!(!files.forget(&name("laptop 2")).unwrap().found);
        assert!(!files.forget(&name("laptop")).unwrap().found);
        assert_eq!(names(&files), ["laptop 3", "work"]);
    }

    #[test]
    fn a_name_with_its_number_stays_short() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let longest = name(&"x".repeat(64));
        files.remember(&longest, &certificate()).unwrap();

        let second = files.remember(&longest, &certificate()).unwrap();

        assert_eq!(second.name, name(&format!("{} 2", "x".repeat(62))));
    }

    #[test]
    fn a_name_that_ends_in_its_number_is_given_once() {
        // Cut and numbered again, each of these is itself at its own number.
        for (letters, number, laptops) in [(62, 2, 2), (61, 2, 2), (61, 10, 12), (60, 10, 12)] {
            let dir = tempfile::tempdir().unwrap();
            let files = host_files(&dir);
            let numbered = name(&format!("{} {number}", "x".repeat(letters)));
            assert_eq!(numbered.numbered(number), numbered);

            for _ in 0..laptops {
                files.remember(&numbered, &certificate()).unwrap();
            }

            let mut given = names(&files);
            given.dedup();
            assert_eq!(given.len(), laptops, "{given:?}");
            assert!(files.forget(&numbered).unwrap().found);
            assert_eq!(names(&files).len(), laptops - 1);
        }
    }

    #[test]
    fn a_damaged_file_lets_nobody_in() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        files.remember(&name("good"), &certificate()).unwrap();
        let bad = certificate();
        let path = laptop_file(&dir, bad.fingerprint());
        files.remember(&name("bad"), &bad).unwrap();
        let whole = fs::read_to_string(&path).unwrap();
        let unreadable = "it is not what Partitur writes there";

        damage(&path);
        assert_damaged(files.laptops(), &path, unreadable);
        assert_damaged(
            files.remember(&name("new"), &certificate()),
            &path,
            unreadable,
        );

        for (part, instead, damage) in [
            // A name that would look like two in the list.
            ("\"bad\"", "\"one\\ntwo\"", unreadable),
            ("\"certificate\":\"", "\"certificate\":\"!", unreadable),
            (
                &*BASE64.encode(bad.as_der()),
                "AQID",
                "its certificate cannot be used",
            ),
        ] {
            assert!(whole.contains(part), "{whole}");
            fs::write(&path, whole.replace(part, instead)).unwrap();

            assert_damaged(files.laptops(), &path, damage);
        }

        // Under the fingerprint of another certificate, or under none.
        fs::remove_file(&path).unwrap();
        for other in [
            laptop_file(&dir, certificate().fingerprint()),
            path.with_file_name("laptop.json"),
            path.with_file_name(".json"),
        ] {
            fs::write(&other, &whole).unwrap();

            assert_damaged(
                files.laptops(),
                &other,
                "it is the file of another certificate",
            );
            fs::remove_file(&other).unwrap();
        }
        assert_eq!(names(&files), ["good"]);
    }

    #[test]
    fn a_laptop_is_removed_beside_a_damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let (stolen, bad) = (certificate(), certificate());
        files.remember(&name("stolen"), &stolen).unwrap();
        files.remember(&name("bad"), &bad).unwrap();
        let path = laptop_file(&dir, bad.fingerprint());
        damage(&path);
        let unreadable = "it is not what Partitur writes there";

        let forgotten = files.forget(&name("stolen")).unwrap();

        assert!(forgotten.found);
        assert_damaged(forgotten.unread.map_or(Ok(()), Err), &path, unreadable);
        assert!(!laptop_file(&dir, stolen.fingerprint()).exists());

        // The damaged one may be the one that is asked for, so it is named and stays.
        let forgotten = files.forget(&name("bad")).unwrap();

        assert!(!forgotten.found);
        assert_damaged(forgotten.unread.map_or(Ok(()), Err), &path, unreadable);
        assert!(path.exists());
    }

    #[test]
    fn what_an_interrupted_write_left_is_no_laptop() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        files.remember(&name("laptop"), &certificate()).unwrap();
        let path = laptop_file(&dir, certificate().fingerprint());
        fs::write(path.with_added_extension("tmp"), "{ half").unwrap();
        fs::write(path.with_file_name("notes.txt"), "mine").unwrap();

        assert_eq!(names(&files), ["laptop"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_laptop_that_goes_while_the_list_is_read_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        files.remember(&name("laptop"), &certificate()).unwrap();
        // The folder lists it, and there is nothing to read.
        let path = laptop_file(&dir, certificate().fingerprint());
        std::os::unix::fs::symlink(dir.path().join("nowhere"), path).unwrap();

        assert_eq!(names(&files), ["laptop"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_lets_nobody_in() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("serve"), "a file").unwrap();
        let files = host_files(&dir);

        for error in [
            files.laptops().unwrap_err(),
            files.offer().unwrap_err(),
            files.is_served().unwrap_err(),
            files.identity().unwrap_err(),
        ] {
            assert!(matches!(error, PairingsError::Io { .. }), "{error:?}");
            let serve = dir.path().join("serve");
            let told = format!("cannot use {}", serve.display());
            assert!(error.to_string().starts_with(&told), "{error}");
        }
    }

    #[test]
    fn no_file_is_no_offer() {
        let dir = tempfile::tempdir().unwrap();

        assert!(host_files(&dir).offer().unwrap().is_none());
    }

    #[test]
    fn an_offer_survives_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let (first, second) = (code(), code());
        let full = offer(&first);

        // What is less than a second is cut off, so that a code never lasts longer.
        files
            .set_offer(&PairingOffer {
                until: full.until + Duration::from_millis(999),
                ..full.clone()
            })
            .unwrap();

        let read = files.offer().unwrap().unwrap();
        assert!(read.code.is_same(&first));
        assert_eq!(read.until, full.until);

        files.set_offer(&offer(&second)).unwrap();
        assert!(offers(&files, &second));
    }

    #[test]
    fn a_damaged_offer_is_not_told() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let path = dir.path().join("serve/code.json");
        files.set_offer(&offer(&code())).unwrap();
        let mistyped = "7K3QF-9M2XA-BCDEF-GHJKM-NPQRS";
        let whole = "7K3QF-9M2XA-BCDEF-GHJKM-NPQRS-0";
        for text in [
            format!(r#"{{"code":"{mistyped}","until":1800000600}}"#),
            format!(r#"{{"code":"{whole}","unt"#),
            format!(r#"{{"code":"{whole}","until":"{whole}"}}"#),
            format!(r#"{{"code":"{whole}","until":{}}}"#, u64::MAX),
            format!(r#""{whole}""#),
        ] {
            fs::write(&path, text).unwrap();

            let told = all_of(&files.offer().unwrap_err());

            assert!(!told.contains("7K3QF") && !told.contains("NPQRS"), "{told}");
            let unreadable = "it is not what Partitur writes there";
            assert_damaged(files.offer(), &path, unreadable);
            assert_damaged(files.withdraw(&code()), &path, unreadable);
        }
    }

    #[test]
    fn withdrawing_leaves_a_newer_code() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let (old, new) = (code(), code());
        files.withdraw(&old).unwrap();
        files.set_offer(&offer(&old)).unwrap();
        files.withdraw(&old).unwrap();
        assert!(files.offer().unwrap().is_none());
        assert!(!dir.path().join("serve/code.json").exists());

        files.set_offer(&offer(&new)).unwrap();
        files.withdraw(&old).unwrap();

        assert!(offers(&files, &new));
    }

    #[test]
    fn a_code_offered_while_another_is_withdrawn_stays() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        for _ in 0..100 {
            let (old, new) = (code(), code());
            files.set_offer(&offer(&old)).unwrap();
            let start = Barrier::new(2);

            thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    files.withdraw(&old).unwrap();
                });
                start.wait();
                files.set_offer(&offer(&new)).unwrap();
            });

            assert!(offers(&files, &new));
        }
    }

    type Change<'a> = Box<dyn Fn() + Send + Sync + 'a>;

    #[test]
    fn changes_wait_for_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let old = code();
        files.set_offer(&offer(&old)).unwrap();
        files.remember(&name("laptop"), &certificate()).unwrap();
        let changes: [Change<'_>; 4] = [
            Box::new(|| files.set_offer(&offer(&old)).unwrap()),
            Box::new(|| files.withdraw(&old).unwrap()),
            Box::new(|| assert!(files.forget(&name("laptop")).unwrap().found)),
            Box::new(|| {
                files.remember(&name("laptop"), &certificate()).unwrap();
            }),
        ];

        for change in &changes {
            let turn = files.folder.turn().unwrap();
            let (done, is_done) = mpsc::channel();
            thread::scope(|scope| {
                scope.spawn(move || {
                    change();
                    done.send(()).unwrap();
                });
                let early = is_done.recv_timeout(MOMENT);
                drop(turn);
                assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
                is_done.recv().unwrap();
            });
        }
    }

    #[test]
    fn a_change_that_hangs_elsewhere_stops_no_other_for_long() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = host_files(&dir);
        files.folder.patience = MOMENT;
        let old = code();
        files.set_offer(&offer(&old)).unwrap();
        files.remember(&name("laptop"), &certificate()).unwrap();
        let before = contents(&dir.path().join("serve"));
        let path = dir.path().join("serve/pairings.lock");
        let hanging = File::options().write(true).open(&path).unwrap();
        hanging.lock().unwrap();
        let start = Instant::now();

        for error in [
            files.set_offer(&offer(&code())).unwrap_err(),
            files.withdraw(&old).unwrap_err(),
            files.remember(&name("new"), &certificate()).unwrap_err(),
            files.forget(&name("laptop")).unwrap_err(),
            files.identity().unwrap_err(),
        ] {
            assert!(matches!(error, PairingsError::Busy { .. }), "{error:?}");
            assert_eq!(
                error.to_string(),
                format!(
                    "{} is locked: another Partitur is changing the pairings; try again, or end \
                     the one that hangs",
                    path.display()
                )
            );
        }

        // Each of the five waited for its own limit, and not for the usual one.
        let waited = start.elapsed();
        assert!(waited >= 5 * MOMENT, "{waited:?}");
        assert!(waited < 5 * CHANGE_PATIENCE, "{waited:?}");
        // Windows lets nobody read a file that is locked.
        drop(hanging);
        assert_eq!(contents(&dir.path().join("serve")), before);
        assert!(files.forget(&name("laptop")).unwrap().found);
    }

    #[test]
    fn serve_is_found_by_its_lock() {
        // A process that is being started holds the lock for a moment longer.
        let _processes = processes();
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        assert!(!files.is_served().unwrap());
        assert!(!dir.path().join("serve").exists());

        let lock = files.lock().unwrap();

        assert!(files.is_served().unwrap());
        let second = files.lock().unwrap_err();
        assert!(matches!(second, PairingsError::Served), "{second:?}");
        assert_eq!(second.to_string(), "partitur serve runs here already");

        drop(lock);
        assert!(!files.is_served().unwrap());
        files.lock().unwrap();
    }

    #[test]
    fn asking_does_not_stop_a_start() {
        let _processes = processes();
        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        drop(files.lock().unwrap());
        let asking = File::open(dir.path().join("serve/serve.lock")).unwrap();
        asking.try_lock_shared().unwrap();
        // Others who ask meanwhile do not take it for a `serve`.
        assert!(!files.is_served().unwrap());

        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(MOMENT);
                drop(asking);
            });
            files.lock().unwrap();
        });
    }

    #[test]
    fn a_lock_that_fails_is_an_error() {
        let path = Path::new("/data/serve/serve.lock");

        assert!(!held_elsewhere(Ok(()), path).unwrap());
        assert!(held_elsewhere(Err(TryLockError::WouldBlock), path).unwrap());
        let failed = TryLockError::Error(io::Error::other("no locks here"));
        let error = held_elsewhere(Err(failed), path).unwrap_err();
        assert_eq!(error.to_string(), "cannot use /data/serve/serve.lock");
        assert_eq!(error.source().unwrap().to_string(), "no locks here");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_files() {
        use std::os::unix::fs::PermissionsExt;

        fn assert_private(folder: &Path) -> usize {
            let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap());
            let seen = entries.map(|entry| {
                let is_dir = entry.file_type().unwrap().is_dir();
                let mode = entry.metadata().unwrap().permissions().mode() & 0o777;
                let expected = if is_dir { 0o700 } else { 0o600 };
                assert_eq!(mode, expected, "{}", entry.path().display());
                if is_dir {
                    1 + assert_private(&entry.path())
                } else {
                    1
                }
            });
            seen.sum()
        }

        let dir = tempfile::tempdir().unwrap();
        let files = host_files(&dir);
        let _lock = files.lock().unwrap();
        files.identity().unwrap();
        files.set_offer(&offer(&code())).unwrap();
        files.remember(&name("laptop"), &certificate()).unwrap();
        own_identity(dir.path()).unwrap();

        // `serve` with its identity, two locks, the code and a laptop in a folder, and `remote`
        // with an identity and a lock.
        assert_eq!(assert_private(dir.path()), 10);
    }
}
