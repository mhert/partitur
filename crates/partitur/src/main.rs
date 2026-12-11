//! The Partitur desktop application; [`partitur::run`] is the whole program.

// No console window opens on Windows: the program is a GUI. `--version` and errors printed
// to stderr are therefore only seen when the output is redirected, and `report` also shows an
// error in a dialog there.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    partitur::run()
}
