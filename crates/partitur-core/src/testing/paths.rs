//! Short ways to name a [`MachinePath`] in a test: [`at`] on this computer and [`at_host`] on
//! another machine.

use std::path::PathBuf;

use crate::ids::HostId;
use crate::machine_path::{Machine, MachinePath};

/// `path` on this computer.
pub fn at(path: impl Into<PathBuf>) -> MachinePath {
    MachinePath::local(path)
}

/// `path` on the host called `host`.
pub fn at_host(host: &str, path: impl Into<PathBuf>) -> MachinePath {
    MachinePath::new(Machine::Host(HostId::new(host)), path)
}
