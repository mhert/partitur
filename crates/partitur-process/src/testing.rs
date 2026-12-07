//! Helpers for tests that start processes, in this and other crates. Available with the
//! `testing` cargo feature.
//!
//! [`alive`] tells a test on Unix whether a process still runs, so it can check that a process
//! tree was ended.

/// Whether the process `pid` still exists, asked with `kill -0`: for tests that check a
/// process tree was ended.
#[cfg(unix)]
#[must_use]
pub fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
