//! Short ways to name a [`MachinePath`] in a test: [`at`] on this computer and [`at_host`] on
//! another machine, whose name [`host`] makes, and [`on_disk`] to look at one. The fakes and helpers here take any
//! [`TestPath`], so a test that is about one computer may go on writing plain paths.

use std::path::{Path, PathBuf};

use crate::ids::HostId;
use crate::machine_path::{Machine, MachinePath};

/// `path` on this computer.
#[expect(
    clippy::disallowed_methods,
    reason = "a test says itself which machine it means"
)]
pub fn at(path: impl Into<PathBuf>) -> MachinePath {
    MachinePath::local(path)
}

/// `path` on the host called `host`.
#[expect(
    clippy::disallowed_methods,
    reason = "a test says itself which machine it means"
)]
pub fn at_host(host: &str, path: impl Into<PathBuf>) -> MachinePath {
    MachinePath::new(Machine::Host(self::host(host)), path)
}

/// The host called `name`.
///
/// # Panics
///
/// Panics when no host can be called that.
#[allow(clippy::unwrap_used)]
pub fn host(name: &str) -> HostId {
    HostId::try_from(name).unwrap()
}

/// `path` as the file system of this computer knows it, for a test that looks at the folder
/// itself.
///
/// # Panics
///
/// Panics when `path` is on another machine.
#[allow(clippy::unwrap_used)]
pub fn on_disk(path: &MachinePath) -> &Path {
    path.on(&Machine::Local).unwrap()
}

/// A path as a test writes it: a plain one is on this computer, a [`MachinePath`] on its own
/// machine. Only tests may leave the machine out, so `MachinePath` itself has no such
/// conversion.
pub trait TestPath {
    /// The path with its machine.
    fn on_its_machine(self) -> MachinePath;
}

impl TestPath for MachinePath {
    fn on_its_machine(self) -> MachinePath {
        self
    }
}

impl TestPath for &MachinePath {
    fn on_its_machine(self) -> MachinePath {
        self.clone()
    }
}

/// Plain paths, all on this computer.
macro_rules! on_this_computer {
    ($($plain:ty),*) => {$(
        impl TestPath for $plain {
            fn on_its_machine(self) -> MachinePath {
                at(self)
            }
        }
    )*};
}

on_this_computer!(&str, String, &Path, PathBuf, &PathBuf);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_on_this_computer_is_read_as_the_disk_knows_it() {
        assert_eq!(on_disk(&at("/w/a")), Path::new("/w/a"));
    }

    #[test]
    #[should_panic(expected = "WrongMachine")]
    fn a_path_on_another_machine_is_not_on_this_disk() {
        on_disk(&at_host("host", "/w/a"));
    }
}
