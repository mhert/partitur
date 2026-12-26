//! The command line of the `partitur` binary: no argument starts the application, `--version`
//! prints the version and `--smoke` opens the window on throwaway state and exits after the
//! first frame. `import --claude` imports the sessions of the configured Claude Code accounts
//! (see [`crate::import`]) and `import --claude --dry-run` only prints what it would do; the two
//! flags after `import` may come in either order, and `--claude`, the source, is required.
//! `serve` serves this computer's agents to another Partitur (see [`crate::serve`]), on
//! `0.0.0.0:7411` or the IP address and port after `--listen`. `pair` offers a code that lets
//! another computer pair with this one, `paired` lists the computers that are paired and `unpair
//! <name>` removes one (see [`crate::pairing_commands`]). Linux and the development builds of every
//! platform offer `serve`, `pair`, `paired` and `unpair` ([`offers_serve`]): to any other build they
//! are unknown arguments, and the usage text does not name them. Besides the two internal modes
//! below, anything else is a usage error.
//!
//! Only the smoke check waits for the process environment after its window has closed, so the
//! outcome of the login shell lookup is logged before it exits; a normal start exits at once.
//!
//! `--print-env` is internal and left out of the usage text: it prints this process's
//! environment for the login shell lookup in `shell_env`, which runs this binary through the
//! user's shell.
//!
//! `--job-run -- <program> [args…]` is internal too: it runs one agent adapter in
//! [`crate::job_run`]'s launcher, which on Windows ends the adapter's whole process tree when
//! the session stops. Everything after the `--` belongs to the program.

use std::ffi::OsString;
use std::net::{AddrParseError, IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use partitur_iced::Run;
use partitur_remote::{DEFAULT_PORT, InvalidName, LaptopName};

/// Where `serve` listens unless `--listen` names another address: on every IPv4 address of this
/// computer.
const DEFAULT_LISTEN: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT);

/// What the command line asks the binary to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Start the application and run it until its window is closed.
    Run,
    /// Print the version and exit.
    Version,
    /// Open the window on throwaway state and exit after its first frame.
    Smoke,
    /// Import the sessions of the configured Claude Code accounts and exit, or with `dry_run`
    /// only print what the import would do.
    Import {
        /// Whether the import only prints its plan and writes nothing.
        dry_run: bool,
    },
    /// Serve this computer's agents to another Partitur until the process is told to stop.
    Serve {
        /// Where it listens.
        listen: SocketAddr,
    },
    /// Offer a code that lets another computer pair with this one, print it and exit.
    Pair,
    /// Print the computers that are paired with this one and exit.
    Paired,
    /// Remove a paired computer and exit.
    Unpair {
        /// What it is called.
        name: LaptopName,
    },
    /// Print the environment as NUL-terminated `NAME=value` pairs and exit; internal.
    PrintEnv,
    /// Run `program` with `args` in the launcher of [`crate::job_run`] and exit with its exit
    /// code; internal.
    JobRun {
        /// The program to run.
        program: OsString,
        /// Its arguments.
        args: Vec<OsString>,
    },
}

/// The command line holds an argument that fits no command, or one that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{problem}; usage: partitur [--version | --smoke | import --claude [--dry-run]{}]",
    if *.serves { " | serve [--listen <address>] | pair | paired | unpair <name>" } else { "" }
)]
pub struct UsageError {
    problem: Problem,
    /// Whether this build offers `serve` and the pairing.
    serves: bool,
}

/// What is wrong with a command line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum Problem {
    /// The first argument that does not fit.
    #[error("unknown argument `{}`", .0.to_string_lossy())]
    Unknown(OsString),
    /// `serve` cannot listen on what `--listen` names.
    #[error("cannot listen on `{address}`: not an IP address with a port")]
    Address {
        /// The argument after `--listen`.
        address: String,
        /// What is wrong with it.
        #[source]
        error: AddrParseError,
    },
    /// `unpair` names what no computer can be called.
    #[error("no computer is called `{name}`: {error}")]
    Name {
        /// The argument after `unpair`.
        name: String,
        /// What is wrong with it.
        #[source]
        error: InvalidName,
    },
}

/// Whether a build for `os`, named as in [`std::env::consts::OS`], offers `serve` and the commands
/// of its pairing. A release does so on Linux alone: on the other platforms nobody has tried it
/// yet. A development build, `debug`, always does.
pub fn offers_serve(os: &str, debug: bool) -> bool {
    debug || os == "linux"
}

/// The command `args` ask for; `args` leaves out the program's name. `serve`, `pair`, `paired` and
/// `unpair` are known only when this build offers them (`serves`).
///
/// # Errors
///
/// Returns a [`UsageError`] naming the first argument that is not the only one of `--version`,
/// `--smoke` or `--print-env`, which includes a second argument after any of them. After
/// `--job-run` it names the argument in place of `--`, or `--job-run` itself when the `--` or
/// the program after it is missing. After `import` it names the first argument that is not
/// `--claude` or `--dry-run` or repeats one of them, or `import` itself when `--claude` is
/// missing. After `serve` it names the first argument that is not a single `--listen` with its
/// address, `--listen` itself when the address is missing, or why the address cannot be used. After
/// `unpair` it names `unpair` itself when the name is missing, an argument after the name, or why
/// the name can be none.
pub fn parse(
    args: impl IntoIterator<Item = OsString>,
    serves: bool,
) -> Result<Command, UsageError> {
    command(args.into_iter(), serves).map_err(|problem| UsageError { problem, serves })
}

/// The command of [`parse`], or what is wrong with `args`.
fn command(mut args: impl Iterator<Item = OsString>, serves: bool) -> Result<Command, Problem> {
    let Some(first) = args.next() else {
        return Ok(Command::Run);
    };
    let command = if first == "--version" {
        Command::Version
    } else if first == "--smoke" {
        Command::Smoke
    } else if first == "--print-env" {
        Command::PrintEnv
    } else if first == "--job-run" {
        return job_run(args, first);
    } else if first == "import" {
        return import(args, first);
    } else if serves && first == "serve" {
        return serve(args);
    } else if serves && first == "pair" {
        Command::Pair
    } else if serves && first == "paired" {
        Command::Paired
    } else if serves && first == "unpair" {
        return unpair(args, first);
    } else {
        return Err(Problem::Unknown(first));
    };
    match args.next() {
        Some(extra) => Err(Problem::Unknown(extra)),
        None => Ok(command),
    }
}

/// The `--job-run` command of the arguments after the flag itself, `flag`.
fn job_run(mut args: impl Iterator<Item = OsString>, flag: OsString) -> Result<Command, Problem> {
    match args.next() {
        Some(separator) if separator == "--" => {}
        Some(other) => return Err(Problem::Unknown(other)),
        None => return Err(Problem::Unknown(flag)),
    }
    let program = args.next().ok_or(Problem::Unknown(flag))?;
    Ok(Command::JobRun {
        program,
        args: args.collect(),
    })
}

/// The `import` command of the arguments after the word itself, `word`.
fn import(args: impl Iterator<Item = OsString>, word: OsString) -> Result<Command, Problem> {
    let (mut claude, mut dry_run) = (false, false);
    for arg in args {
        let flag = if arg == "--claude" {
            &mut claude
        } else if arg == "--dry-run" {
            &mut dry_run
        } else {
            return Err(Problem::Unknown(arg));
        };
        if *flag {
            return Err(Problem::Unknown(arg));
        }
        *flag = true;
    }
    if claude {
        Ok(Command::Import { dry_run })
    } else {
        Err(Problem::Unknown(word))
    }
}

/// The `serve` command of the arguments after the word itself.
fn serve(mut args: impl Iterator<Item = OsString>) -> Result<Command, Problem> {
    let address = match args.next() {
        None => {
            return Ok(Command::Serve {
                listen: DEFAULT_LISTEN,
            });
        }
        Some(flag) if flag == "--listen" => {
            let address = args.next().ok_or(Problem::Unknown(flag))?;
            address.to_string_lossy().into_owned()
        }
        Some(other) => return Err(Problem::Unknown(other)),
    };
    if let Some(extra) = args.next() {
        return Err(Problem::Unknown(extra));
    }
    match address.parse() {
        Ok(listen) => Ok(Command::Serve { listen }),
        Err(error) => Err(Problem::Address { address, error }),
    }
}

/// The `unpair` command of the arguments after the word itself, `word`.
fn unpair(mut args: impl Iterator<Item = OsString>, word: OsString) -> Result<Command, Problem> {
    let name = args.next().ok_or(Problem::Unknown(word))?;
    if let Some(extra) = args.next() {
        return Err(Problem::Unknown(extra));
    }
    // One that is not UTF-8 is no computer's name, so it is not made into one.
    let name = name.into_string().map_err(Problem::Unknown)?;
    match name.parse() {
        Ok(name) => Ok(Command::Unpair { name }),
        Err(error) => Err(Problem::Name { name, error }),
    }
}

/// The line `--version` prints: the program's name and its version.
#[must_use]
pub fn version_line() -> String {
    format!("partitur {}", env!("CARGO_PKG_VERSION"))
}

/// The folder to open as a project at the start: `PARTITUR_OPEN`'s value, except for the smoke
/// check, which opens none.
#[must_use]
pub fn project_to_open(command: &Command, partitur_open: Option<OsString>) -> Option<PathBuf> {
    match command {
        Command::Smoke => None,
        Command::Run
        | Command::Version
        | Command::Import { .. }
        | Command::Serve { .. }
        | Command::Pair
        | Command::Paired
        | Command::Unpair { .. }
        | Command::PrintEnv
        | Command::JobRun { .. } => partitur_open.map(PathBuf::from),
    }
}

/// How long the window stays open for `command`: the smoke check ends it at the first frame.
#[must_use]
pub fn run_mode(command: &Command) -> Run {
    match command {
        Command::Smoke => Run::FirstFrame,
        Command::Run
        | Command::Version
        | Command::Import { .. }
        | Command::Serve { .. }
        | Command::Pair
        | Command::Paired
        | Command::Unpair { .. }
        | Command::PrintEnv
        | Command::JobRun { .. } => Run::UntilClosed,
    }
}

/// Whether `command` waits, once the window has closed, for the process environment to be
/// known: only the smoke check does, so the outcome of the shell lookup is in its log. Any
/// other start exits at once, however long the lookup still takes.
#[must_use]
pub fn waits_for_process_env(command: &Command) -> bool {
    match command {
        Command::Smoke => true,
        Command::Run
        | Command::Version
        | Command::Import { .. }
        | Command::Serve { .. }
        | Command::Pair
        | Command::Paired
        | Command::Unpair { .. }
        | Command::PrintEnv
        | Command::JobRun { .. } => false,
    }
}

/// Whether `command` starts the checker for a newer release: never in the smoke check, which
/// must not contact GitHub. Whether the checker asks is the configuration's `update_check`.
#[must_use]
pub fn checks_for_updates(command: &Command) -> bool {
    !matches!(command, Command::Smoke)
}

/// Whether an error that stops the start of `command` is also shown in a message dialog where
/// the platform has one for it: always but in the smoke check, which must never wait for a
/// click.
#[must_use]
pub fn shows_a_failed_start(command: &Command) -> bool {
    match command {
        Command::Smoke => false,
        Command::Run
        | Command::Version
        | Command::Import { .. }
        | Command::Serve { .. }
        | Command::Pair
        | Command::Paired
        | Command::Unpair { .. }
        | Command::PrintEnv
        | Command::JobRun { .. } => true,
    }
}

/// Whether a widget engine that does not start stops the start of `command`: only in the smoke
/// check, which proves that the engine's runtime loads.
#[must_use]
pub fn needs_widgets(command: &Command) -> bool {
    match command {
        Command::Smoke => true,
        Command::Run
        | Command::Version
        | Command::Import { .. }
        | Command::Serve { .. }
        | Command::Pair
        | Command::Paired
        | Command::Unpair { .. }
        | Command::PrintEnv
        | Command::JobRun { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// The command `args` ask for of a build that does not offer `serve`.
    fn parsed(words: &[&str]) -> Result<Command, UsageError> {
        parse(args(words), false)
    }

    /// The error of a build that does not offer `serve` about `argument`.
    fn unknown(argument: &str) -> UsageError {
        UsageError {
            problem: Problem::Unknown(OsString::from(argument)),
            serves: false,
        }
    }

    #[test]
    fn no_argument_runs_the_application() {
        assert_eq!(parsed(&[]), Ok(Command::Run));
    }

    #[test]
    fn the_two_flags_select_their_commands() {
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["--smoke"]), Ok(Command::Smoke));
    }

    #[test]
    fn the_internal_flag_prints_the_environment() {
        assert_eq!(parsed(&["--print-env"]), Ok(Command::PrintEnv));
        assert_eq!(parsed(&["--print-env", "x"]), Err(unknown("x")));
    }

    #[test]
    fn the_job_run_flag_takes_the_program_after_the_separator() {
        assert_eq!(
            parsed(&["--job-run", "--", "npx.cmd", "--yes", "pkg"]),
            Ok(Command::JobRun {
                program: OsString::from("npx.cmd"),
                args: args(&["--yes", "pkg"]),
            })
        );
        assert_eq!(
            parsed(&["--job-run", "--", "agent"]),
            Ok(Command::JobRun {
                program: OsString::from("agent"),
                args: Vec::new(),
            })
        );
    }

    #[test]
    fn the_job_run_flag_needs_a_separator_and_a_program() {
        assert_eq!(parsed(&["--job-run"]), Err(unknown("--job-run")));
        assert_eq!(parsed(&["--job-run", "x"]), Err(unknown("x")));
        assert_eq!(parsed(&["--job-run", "--"]), Err(unknown("--job-run")));
    }

    #[test]
    fn anything_else_is_a_usage_error() {
        for bad in [
            &["--smoke", "--version"][..],
            &["--version", "--smoke"],
            &["-v"],
            &["--help"],
            &["some/path"],
            &["--version", "x"],
            &["--smoke", "x"],
        ] {
            assert!(parsed(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_utf8_is_a_usage_error() {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse([OsString::from_vec(vec![0xff])], false).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn an_argument_that_is_not_unicode_is_a_usage_error() {
        use std::os::windows::ffi::OsStringExt;
        // A lone surrogate is valid UTF-16 storage but no Unicode text.
        assert!(parse([OsString::from_wide(&[0xD800])], false).is_err());
    }

    #[test]
    fn the_error_names_the_first_argument_that_does_not_fit() {
        assert_eq!(
            unknown("--help").to_string(),
            "unknown argument `--help`; usage: partitur [--version | --smoke | import --claude [--dry-run]]"
        );
        assert_eq!(
            parsed(&["--smoke", "--version"]).unwrap_err().to_string(),
            "unknown argument `--version`; usage: partitur [--version | --smoke | import --claude [--dry-run]]"
        );
        assert_eq!(
            parsed(&["--help"]).unwrap_err().to_string(),
            "unknown argument `--help`; usage: partitur [--version | --smoke | import --claude [--dry-run]]"
        );
    }

    #[test]
    fn parses_import() {
        assert_eq!(
            parsed(&["import", "--claude"]),
            Ok(Command::Import { dry_run: false })
        );
    }

    #[test]
    fn parses_import_dry_run_either_order() {
        assert_eq!(
            parsed(&["import", "--claude", "--dry-run"]),
            Ok(Command::Import { dry_run: true })
        );
        assert_eq!(
            parsed(&["import", "--dry-run", "--claude"]),
            Ok(Command::Import { dry_run: true })
        );
    }

    #[test]
    fn import_without_source_is_a_usage_error() {
        assert_eq!(parsed(&["import"]), Err(unknown("import")));
        assert_eq!(parsed(&["import", "--dry-run"]), Err(unknown("import")));
    }

    #[test]
    fn import_with_unknown_flag_is_a_usage_error() {
        assert_eq!(
            parsed(&["import", "--claude", "--copilot"]),
            Err(unknown("--copilot"))
        );
        assert_eq!(
            parsed(&["import", "--claude", "--claude"]),
            Err(unknown("--claude"))
        );
        assert_eq!(
            parsed(&["import", "--dry-run", "--dry-run", "--claude"]),
            Err(unknown("--dry-run"))
        );
        assert_eq!(parsed(&["--version", "import"]), Err(unknown("import")));
    }

    #[test]
    fn an_import_is_no_smoke_check() {
        let import = Command::Import { dry_run: false };
        assert_eq!(
            project_to_open(&import, Some("/p".into())),
            Some("/p".into())
        );
        assert_eq!(run_mode(&import), Run::UntilClosed);
        assert!(!waits_for_process_env(&import));
        assert!(!needs_widgets(&import));
        assert!(shows_a_failed_start(&import));
    }

    #[test]
    fn the_version_line_names_the_program_and_its_version() {
        assert_eq!(
            version_line(),
            format!("partitur {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn only_a_run_opens_the_project_named_in_the_environment() {
        assert_eq!(
            project_to_open(&Command::Run, Some("/p".into())),
            Some(PathBuf::from("/p"))
        );
        assert_eq!(project_to_open(&Command::Run, None), None);
        assert_eq!(project_to_open(&Command::Smoke, Some("/p".into())), None);
    }

    #[test]
    fn only_the_smoke_check_ends_at_the_first_frame() {
        assert_eq!(run_mode(&Command::Smoke), Run::FirstFrame);
        assert_eq!(run_mode(&Command::Run), Run::UntilClosed);
    }

    #[test]
    fn only_the_smoke_check_waits_for_the_process_environment() {
        assert!(waits_for_process_env(&Command::Smoke));
        assert!(!waits_for_process_env(&Command::Run));
    }

    #[test]
    fn the_update_checker_starts_outside_the_smoke_check() {
        assert!(checks_for_updates(&Command::Run));
        assert!(!checks_for_updates(&Command::Smoke));
    }

    #[test]
    fn only_the_smoke_check_needs_widgets() {
        assert!(needs_widgets(&Command::Smoke));
        assert!(!needs_widgets(&Command::Run));
        assert!(!needs_widgets(&Command::Version));
    }

    #[test]
    fn only_the_smoke_check_never_shows_a_failed_start() {
        assert!(!shows_a_failed_start(&Command::Smoke));
        assert!(shows_a_failed_start(&Command::Run));
    }

    /// What `serve` with `args` after it asks for where it is offered.
    fn serve(words: &[&str]) -> Result<Command, UsageError> {
        parse(args(&[&["serve"], words].concat()), true)
    }

    #[test]
    fn serve_listens_on_every_address_by_default() {
        assert_eq!(
            serve(&[]),
            Ok(Command::Serve {
                listen: "0.0.0.0:7411".parse().unwrap()
            })
        );
    }

    #[test]
    fn serve_takes_an_address() {
        for address in [
            "127.0.0.1:0",
            "[::1]:7500",
            "0.0.0.0:7411",
            "[::]:7411",
            "192.0.2.1:7000",
        ] {
            assert_eq!(
                serve(&["--listen", address]),
                Ok(Command::Serve {
                    listen: address.parse().unwrap()
                })
            );
        }
    }

    #[test]
    fn serve_takes_nothing_else() {
        for (words, named) in [
            (&["--listen"][..], "--listen"),
            (&["127.0.0.1:0"], "127.0.0.1:0"),
            (&["--address", "127.0.0.1:0"], "--address"),
            (&["--listen", "127.0.0.1:0", "--listen"], "--listen"),
        ] {
            let error = serve(words).unwrap_err().to_string();
            assert_eq!(
                error,
                format!(
                    "unknown argument `{named}`; usage: partitur [--version | --smoke | import --claude [--dry-run] | serve [--listen <address>] | pair | paired | unpair <name>]"
                )
            );
        }
    }

    #[test]
    fn an_address_that_is_none_is_a_usage_error() {
        for address in ["localhost", "pc:7411", "192.0.2.1"] {
            let error = serve(&["--listen", address]).unwrap_err();

            assert_eq!(
                error.to_string(),
                format!(
                    "cannot listen on `{address}`: not an IP address with a port; usage: partitur [--version | --smoke | import --claude [--dry-run] | serve [--listen <address>] | pair | paired | unpair <name>]"
                )
            );
        }
    }

    #[test]
    fn a_release_build_does_not_know_serve_or_the_pairing() {
        for words in [
            &["serve"][..],
            &["serve", "--listen", "127.0.0.1:0"],
            &["pair"],
            &["paired"],
            &["unpair", "laptop"],
        ] {
            assert_eq!(parsed(words), Err(unknown(words.first().unwrap())));
        }
        let usage = unknown("serve").to_string();
        for named in ["serve [", "pair |", "paired", "unpair"] {
            assert!(!usage.contains(named), "{usage}");
        }
    }

    /// What `words` ask for where `serve` is offered.
    fn offered(words: &[&str]) -> Result<Command, UsageError> {
        parse(args(words), true)
    }

    #[test]
    fn the_three_words_of_the_pairing_select_their_commands() {
        assert_eq!(offered(&["pair"]), Ok(Command::Pair));
        assert_eq!(offered(&["paired"]), Ok(Command::Paired));
        assert_eq!(
            offered(&["unpair", " laptop 2 "]),
            Ok(Command::Unpair {
                name: "laptop 2".parse().unwrap()
            })
        );
    }

    #[test]
    fn the_words_of_the_pairing_take_nothing_else() {
        for (words, named) in [
            (&["pair", "x"][..], "x"),
            (&["paired", "x"], "x"),
            (&["unpair"], "unpair"),
            (&["unpair", "laptop", "2"], "2"),
        ] {
            let error = offered(words).unwrap_err().to_string();
            assert_eq!(
                error,
                format!(
                    "unknown argument `{named}`; usage: partitur [--version | --smoke | import --claude [--dry-run] | serve [--listen <address>] | pair | paired | unpair <name>]"
                )
            );
        }
    }

    #[test]
    fn a_name_that_is_none_is_a_usage_error() {
        let error = offered(&["unpair", " "]).unwrap_err().to_string();

        assert_eq!(
            error,
            "no computer is called ` `: a computer's name has 1 to 64 characters and no line break; usage: partitur [--version | --smoke | import --claude [--dry-run] | serve [--listen <address>] | pair | paired | unpair <name>]"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_is_a_usage_error() {
        use std::os::unix::ffi::OsStringExt;
        let words = [OsString::from("unpair"), OsString::from_vec(vec![0xff])];

        assert!(parse(words, true).is_err());
    }

    #[test]
    fn a_pairing_command_is_no_smoke_check() {
        for words in [&["pair"][..], &["paired"], &["unpair", "laptop"]] {
            let command = offered(words).unwrap();
            assert_eq!(run_mode(&command), Run::UntilClosed);
            assert!(!waits_for_process_env(&command));
            assert!(!needs_widgets(&command));
            assert!(shows_a_failed_start(&command));
        }
    }

    #[test]
    fn serve_is_no_smoke_check() {
        let serve = serve(&[]).unwrap();
        assert_eq!(
            project_to_open(&serve, Some("/p".into())),
            Some("/p".into())
        );
        assert_eq!(run_mode(&serve), Run::UntilClosed);
        assert!(!waits_for_process_env(&serve));
        assert!(!needs_widgets(&serve));
        assert!(shows_a_failed_start(&serve));
    }

    #[test]
    fn serve_is_offered_on_linux_and_in_development_builds() {
        for (os, debug, offered) in [
            ("linux", false, true),
            ("linux", true, true),
            ("macos", true, true),
            ("windows", true, true),
            ("macos", false, false),
            ("windows", false, false),
        ] {
            assert_eq!(offers_serve(os, debug), offered, "{os}, {debug}");
        }
    }
}
