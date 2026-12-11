//! The widget engine helper: the process in which CEF renders Partitur's MCP App widgets.
//!
//! Partitur starts it and drives it over its standard input and output in the
//! `partitur_widgets::protocol`; its standard error carries its log, which Partitur hands on to
//! its own. It first hands over to CEF when it was started as one of CEF's own helper processes,
//! which run this same executable again with a `--type=` argument. Otherwise it writes its log to
//! standard error, without colours or times (Partitur's log adds its own), at the info level, and
//! runs the engine (`partitur_cef::serve`) on its main thread until Partitur shuts it down or
//! its input ends. CEF runs in the OS process sandbox unless it was given
//! [`NO_SANDBOX`], and probes first unless it was given [`NO_PROBE`]: on Linux only a sandboxed
//! start probes, on macOS every one does. Any other switch is refused: the helper logs it and
//! ends with `partitur_widgets::protocol::BAD_USAGE`. The exit code is otherwise the engine's:
//! `0`, `1` when CEF did not start or a probe without the sandbox failed,
//! `partitur_widgets::protocol::PROBE_FAILED` when the sandbox probe failed, or
//! `partitur_widgets::protocol::HUNG` when CEF did not shut down. A code that does not fit a
//! byte is logged and becomes `1`.
//!
//! On Windows it is a GUI program, so it never opens a console window; its piped standard
//! streams work all the same. On macOS it runs only inside `partitur-widget-engine.app`, whose
//! helper apps are copies of this same executable.

#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::process::ExitCode;

use partitur_cef::ServeOptions;
use partitur_widgets::protocol::{BAD_USAGE, NO_PROBE, NO_SANDBOX};

fn main() -> ExitCode {
    if let Some(code) = partitur_cef::subprocess() {
        return narrowed(code).map_or_else(
            |code| {
                // A helper process's log is not set up; Partitur's log takes its standard error.
                eprintln!(
                    "the widget engine's helper process ends with exit code {code}, sent on as 1"
                );
                ExitCode::from(1)
            },
            ExitCode::from,
        );
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .without_time()
        .with_ansi(false)
        .init();
    let options = match options(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(unknown) => {
            tracing::error!(
                "the widget engine does not know the switch {}; it knows {NO_SANDBOX} and {NO_PROBE}",
                unknown.to_string_lossy()
            );
            return exit_code(BAD_USAGE);
        }
    };
    let code = partitur_cef::serve(options);
    if code != 0 {
        tracing::info!("the widget engine ends with exit code {code}");
    }
    exit_code(code)
}

/// How the helper's `switches` ask CEF to run: with the sandbox unless [`NO_SANDBOX`] is among
/// them, and with the probe unless [`NO_PROBE`] is.
///
/// # Errors
///
/// Returns the first switch that is neither of the two.
fn options(switches: impl IntoIterator<Item = OsString>) -> Result<ServeOptions, OsString> {
    let mut options = ServeOptions::default();
    for switch in switches {
        if switch == NO_SANDBOX {
            options.sandbox = false;
        } else if switch == NO_PROBE {
            options.probe = false;
        } else {
            return Err(switch);
        }
    }
    Ok(options)
}

/// `code` as the byte a process exits with on every platform.
///
/// # Errors
///
/// Returns `code` itself when it does not fit one.
fn narrowed(code: i32) -> Result<u8, i32> {
    u8::try_from(code).map_err(|_| code)
}

/// `code` as the process's exit code; one that does not fit a byte becomes 1, and the log says
/// which code that was.
fn exit_code(code: i32) -> ExitCode {
    narrowed(code).map_or_else(
        |code| {
            tracing::warn!("the widget engine's exit code {code} does not fit; it ends with 1");
            ExitCode::from(1)
        },
        ExitCode::from,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switches(switches: &[&str]) -> Vec<OsString> {
        switches.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_switches_turn_the_sandbox_and_the_probe_off() {
        let run = |sandbox, probe| Ok(ServeOptions { sandbox, probe });

        assert_eq!(options(switches(&[])), run(true, true));
        assert_eq!(options(switches(&[NO_SANDBOX])), run(false, true));
        assert_eq!(options(switches(&[NO_PROBE])), run(true, false));
        assert_eq!(
            options(switches(&[NO_PROBE, NO_SANDBOX])),
            run(false, false)
        );
    }

    #[test]
    fn an_unknown_switch_is_refused_by_name() {
        assert_eq!(
            options(switches(&[NO_SANDBOX, "--verbose", "--other"])),
            Err(OsString::from("--verbose"))
        );
        assert_eq!(options(switches(&[""])), Err(OsString::new()));
    }

    #[test]
    fn only_a_code_that_fits_a_byte_is_passed_on() {
        assert_eq!(narrowed(0), Ok(0));
        assert_eq!(narrowed(255), Ok(255));
        assert_eq!(narrowed(256), Err(256));
        assert_eq!(narrowed(-1), Err(-1));
    }
}
