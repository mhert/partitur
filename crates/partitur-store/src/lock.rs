//! The lock that keeps one process at a time working in the data folder.
//!
//! [`DataLock::acquire`] creates the data folder and its `partitur.lock` file when they are
//! missing and takes an exclusive advisory lock on that file. The lock belongs to the open file,
//! so the operating system releases it when the [`DataLock`] is dropped or the process dies,
//! and no stale lock is ever left behind. A lock held by another process is refused with
//! [`LockError::Held`] instead of waited for.

use std::fs::{File, TryLockError};
use std::io;
use std::path::PathBuf;

use crate::paths::StatePaths;

/// Why the data folder could not be locked.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another process holds the lock.
    #[error("the data folder is in use by another Partitur or an import")]
    Held,
    /// The folder or the lock file could not be created, opened or locked.
    #[error("cannot lock {path}: {source}")]
    Io {
        /// The folder or lock file the failing step used.
        path: PathBuf,
        /// What the operating system reported.
        source: io::Error,
    },
}

/// The exclusive lock on a data folder, held until it is dropped.
#[derive(Debug)]
pub struct DataLock {
    _file: File,
}

impl DataLock {
    /// Locks the data folder of `paths`, creating the folder and the lock file when missing.
    ///
    /// # Errors
    ///
    /// [`LockError::Held`] when another process holds the lock, and [`LockError::Io`] when the
    /// folder or the file cannot be created or opened, or the lock fails for another reason.
    pub fn acquire(paths: &StatePaths) -> Result<Self, LockError> {
        let dir = paths.data_dir();
        std::fs::create_dir_all(dir).map_err(|source| LockError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = paths.lock_file();
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|source| LockError::Io {
                path: path.clone(),
                source,
            })?;
        file.try_lock().map_err(|error| refused(error, path))?;
        Ok(Self { _file: file })
    }
}

/// What a lock on the file `path` that failed with `error` means: held by another process when
/// it would have to wait, else a failure of the file.
fn refused(error: TryLockError, path: PathBuf) -> LockError {
    match error {
        TryLockError::WouldBlock => LockError::Held,
        TryLockError::Error(source) => LockError::Io { path, source },
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn second_lock_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());

        let _first = DataLock::acquire(&paths).unwrap();

        assert!(matches!(DataLock::acquire(&paths), Err(LockError::Held)));
    }

    #[test]
    fn lock_is_freed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StatePaths::under(dir.path());

        drop(DataLock::acquire(&paths).unwrap());

        assert!(DataLock::acquire(&paths).is_ok());
    }

    #[test]
    fn lock_creates_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("a/b");

        let _lock = DataLock::acquire(&StatePaths::under(&data)).unwrap();

        assert!(data.join("partitur.lock").is_file());
    }

    #[test]
    fn unusable_folder_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, "x").unwrap();

        let error = DataLock::acquire(&StatePaths::under(blocker.join("data"))).unwrap_err();

        assert!(matches!(&error, LockError::Io { path, .. } if *path == blocker.join("data")));
        assert!(error.to_string().starts_with("cannot lock "));
    }

    #[test]
    fn unopenable_lock_file_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("partitur.lock");
        std::fs::create_dir(&lock).unwrap();

        let error = DataLock::acquire(&StatePaths::under(dir.path())).unwrap_err();

        assert!(matches!(&error, LockError::Io { path, .. } if *path == lock));
    }

    #[test]
    fn a_failed_lock_is_held_or_an_io_error() {
        let path = PathBuf::from("/data/partitur.lock");
        assert!(matches!(
            refused(TryLockError::WouldBlock, path.clone()),
            LockError::Held
        ));
        let error = refused(
            TryLockError::Error(io::Error::other("no locks here")),
            path.clone(),
        );
        assert!(matches!(&error, LockError::Io { path: p, .. } if *p == path));
        assert_eq!(
            error.to_string(),
            "cannot lock /data/partitur.lock: no locks here"
        );
    }

    #[test]
    fn held_error_says_the_folder_is_in_use() {
        assert_eq!(
            LockError::Held.to_string(),
            "the data folder is in use by another Partitur or an import"
        );
    }
}
