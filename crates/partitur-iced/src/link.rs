//! Opening a link clicked in a transcript or a document: a web link with the session's
//! `link_opener`, a file or folder with its `file_opener`.
//!
//! The opener runs on its own thread (`link-opener`), so a slow start holds up nothing: the
//! update loop only waits, as a task, for the process to be spawned. Another thread
//! (`link-reaper`) then waits for the process to exit so it does not linger as a zombie; when
//! that thread cannot start, the `link-opener` thread waits for it itself. Its
//! input and output are closed. A program that cannot be started is reported as an error
//! message for the error bar. Without a configured command the link goes to the system's
//! default handler (`open` on macOS, `xdg-open` on Linux).
//!
//! A configured command runs with the process environment added to the inherited one. That
//! environment may still be read from the login shell; the `link-opener` thread waits for it,
//! never the update loop. The system's handler ignores it.
//!
//! A path is looked for in the folders its click offers, in order: the files port is asked
//! which of those places hold something, and the first that does is opened; when none does,
//! the last is, so the error names where the file was expected. A file is opened by its path,
//! never by its text, so any name works with the system's handler. The openers run on this
//! computer: a file on another machine is refused with a message, and this is the only place
//! in the window that asks for a path on this computer.

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use iced::Task;
use partitur_core::{
    AppError, FileOpener, FilesQuery, LinkOpener, LinkTarget, Machine, MachinePath, classify,
};
use partitur_process::{ProcessEnv, no_window};

use crate::app::{self, Message, State};
use crate::background::off_loop;
use crate::lookups::{self, Lookup};

/// Opens `link` with `opener` in the background, a configured command running in `env`; a
/// failure ends as a [`Message::Error`].
pub fn open(opener: LinkOpener, link: String, env: ProcessEnv) -> Task<Message> {
    Task::future(spawn(opener, link, env)).then(|result| match result {
        Ok(()) => Task::none(),
        Err(error) => Task::done(Message::Error(error)),
    })
}

/// Starts `opener` on `link` on a thread of its own, a configured command once `env` is known
/// and with it, and resolves once the process is spawned, with why it could not be when it
/// was not.
async fn spawn(opener: LinkOpener, link: String, env: ProcessEnv) -> Result<(), String> {
    let shown = opener.to_string();
    run(link.clone(), &shown, move || {
        let started = match &opener {
            LinkOpener::System => open::that_detached(&link),
            LinkOpener::Command { program, args } => start_command(
                program,
                args.iter().map(String::as_str).chain([&*link]),
                &env,
            ),
        };
        (link, started)
    })
    .await
}

/// A clicked file or folder waiting to be opened: the files port is asked which of the
/// places it may be at holds it.
#[derive(Debug)]
pub(crate) struct Opening {
    opener: FileOpener,
    /// The places to look for it, in order.
    candidates: Vec<MachinePath>,
    line: Option<u32>,
    env: ProcessEnv,
}

/// Opens what `opening` waits for now that the files port found something at the places
/// `found`: the first candidate among them, else the last candidate. Nothing opens when there
/// is no candidate.
pub(crate) fn resolved(opening: Opening, found: &[MachinePath]) -> Task<Message> {
    let Opening {
        opener,
        candidates,
        line,
        env,
    } = opening;
    let path = candidates
        .iter()
        .find(|path| lookups::holds(found, path))
        .or(candidates.last())
        .cloned();
    path.map_or_else(Task::none, |path| open_file(opener, path, line, env))
}

/// Opens the file or folder at `path` with `opener` in the background, a configured command
/// running in `env` with `line` where it asks for one; a failure ends as a
/// [`Message::Error`].
pub fn open_file(
    opener: FileOpener,
    path: MachinePath,
    line: Option<u32>,
    env: ProcessEnv,
) -> Task<Message> {
    Task::future(spawn_file(opener, path, line, env)).then(|result| match result {
        Ok(()) => Task::none(),
        Err(error) => Task::done(Message::Error(error)),
    })
}

/// Starts `opener` on the file at `path` on a thread of its own, and resolves once the
/// process is spawned, with why it could not be when it was not. The openers run on this
/// computer, so a file on another machine is refused.
#[expect(
    clippy::disallowed_methods,
    reason = "the openers run here, so this is where a path must be on this computer"
)]
async fn spawn_file(
    opener: FileOpener,
    path: MachinePath,
    line: Option<u32>,
    env: ProcessEnv,
) -> Result<(), String> {
    let what = path.display().to_string();
    let shown = opener.to_string();
    let launch = match path.on(&Machine::Local) {
        Ok(path) => launch(&opener, path, line),
        Err(error) => return Err(not_opened(&what, &shown, &error)),
    };
    run(what.clone(), &shown, move || {
        let started = match launch {
            Launch::System(path) => open::that_detached(path),
            Launch::Command { program, args } => {
                start_command(&program, args.iter().map(String::as_str), &env)
            }
        };
        (what, started)
    })
    .await
}

/// What opening a file starts.
#[derive(Debug, PartialEq, Eq)]
enum Launch {
    /// The system's default handler, given the path as the file system knows it, so a name
    /// that is not text opens too.
    System(PathBuf),
    /// The configured command with its arguments, which are text.
    Command {
        /// The program to run.
        program: String,
        /// Its arguments, the path among them.
        args: Vec<String>,
    },
}

/// What `opener` starts to open the file at `path`, at `line` where it asks for one.
fn launch(opener: &FileOpener, path: &Path, line: Option<u32>) -> Launch {
    match opener {
        FileOpener::System => Launch::System(path.to_path_buf()),
        FileOpener::Command { program, .. } => Launch::Command {
            program: program.clone(),
            args: opener.args_for(path, line),
        },
    }
}

/// The error bar's message that `opener` did not open `what`, and why.
fn not_opened(what: &str, opener: &str, error: &dyn Error) -> String {
    format!("cannot open {what} with {opener}: {error}")
}

/// Runs `work` on the `link-opener` thread, which resolves with what was opened and whether it
/// started, and turns a failure into the message for the error bar. `fallback` names what was
/// to be opened when the thread did not answer, and `opener` says what was to open it.
async fn run(
    fallback: String,
    opener: &str,
    work: impl FnOnce() -> (String, io::Result<()>) + Send + 'static,
) -> Result<(), String> {
    match off_loop("link-opener", work).await {
        Some((_, Ok(()))) => Ok(()),
        Some((what, Err(error))) => Err(not_opened(&what, opener, &error)),
        // The thread could not start or did not end with an answer.
        None => Err(format!("cannot open {fallback} with {opener}")),
    }
}

/// Spawns `program` with `args` in `env`, its input and output closed, and hands it to a
/// thread that waits for it.
fn start_command<'a>(
    program: &str,
    args: impl Iterator<Item = &'a str>,
    env: &ProcessEnv,
) -> io::Result<()> {
    no_window(&mut Command::new(program))
        .args(args)
        .envs(env.wait().iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(reap)
}

/// Opens `uri`, clicked in an answer or a document, as the current session's openers say: a
/// web link with its `link_opener`, a file or folder with its `file_opener`. A relative path
/// is looked for in each of `bases` in turn: the files port is asked which of them holds it,
/// and [`resolved`] opens it when the port answers. A target that opens nothing, such as an
/// anchor, does nothing. Without a current session or opener the error bar says why.
pub fn open_clicked(state: &mut State, uri: &str, bases: &[MachinePath]) -> Task<Message> {
    let session = state
        .app
        .current_session()
        .ok_or(AppError::NoCurrentSession);
    match classify(uri, state.home.as_ref()) {
        LinkTarget::Anchor => Task::none(),
        #[expect(clippy::disallowed_methods, reason = "opens a web link")]
        LinkTarget::Web(link) => {
            let opener = session.and_then(|session| state.app.link_opener(&session));
            app::report(&mut state.error, opener).map_or_else(Task::none, |opener| {
                open(opener, link, state.process_env.clone())
            })
        }
        LinkTarget::File(target) => {
            let opener = session.and_then(|session| state.app.file_opener(&session));
            if let Some(opener) = app::report(&mut state.error, opener) {
                let bases: Vec<&MachinePath> = bases.iter().collect();
                let candidates = target.candidates(&bases);
                let opening = Opening {
                    opener,
                    candidates: candidates.clone(),
                    line: target.line,
                    env: state.process_env.clone(),
                };
                lookups::ask(
                    state,
                    vec![FilesQuery::Resolve(candidates)],
                    Lookup::Open(opening),
                );
            }
            Task::none()
        }
    }
}

/// Starts a thread that runs the work it is given, or says why it could not.
type StartThread = fn(Box<dyn FnOnce() + Send>) -> io::Result<()>;

/// Waits for `child` to exit on a thread of its own (`link-reaper`), so it does not linger as
/// a zombie.
fn reap(child: Child) {
    let _ = reap_with(child, start_reaper);
}

/// Starts `wait` on the `link-reaper` thread.
fn start_reaper(wait: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    thread::Builder::new()
        .name("link-reaper".into())
        .spawn(wait)
        .map(drop)
}

/// Waits for `child` to exit on the thread `start` starts or, when that thread cannot start,
/// here on the calling thread, which is the `link-opener` thread and never the update loop.
/// Resolves with the exit status when it waited here, and with none when the thread waits.
fn reap_with(child: Child, start: StartThread) -> Option<io::Result<ExitStatus>> {
    let slot = Arc::new(Mutex::new(Some(child)));
    let started = start(Box::new({
        let slot = Arc::clone(&slot);
        move || {
            if let Some(mut child) = take(&slot) {
                let _ = child.wait();
            }
        }
    }));
    match started {
        Ok(()) => None,
        // A thread that could not start never ran its work, so the child is still here.
        Err(_) => take(&slot).map(|mut child| child.wait()),
    }
}

/// The child in `slot`, taken out of it.
fn take(slot: &Mutex<Option<Child>>) -> Option<Child> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::testing::{at, at_host};
    use std::time::{Duration, Instant};

    use futures::executor::block_on;

    use super::*;

    fn no_env() -> ProcessEnv {
        ProcessEnv::ready(Vec::new())
    }

    /// A command that starts and exits at once, whatever arguments follow it.
    const STARTS: &str = if cfg!(windows) {
        "cmd /c exit 0"
    } else {
        "true"
    };

    /// A program and arguments that write `$PARTITUR_LINK_TEST` into the file named by the
    /// argument appended after them, which is where the link goes.
    fn write_variable_into_link() -> (String, Vec<String>) {
        if cfg!(windows) {
            // PowerShell joins the words after `-Command` into one script, the link last.
            let script = "Set-Content -NoNewline -Value $env:PARTITUR_LINK_TEST -LiteralPath";
            let args = ["-NoProfile", "-NonInteractive", "-Command", script];
            ("powershell".into(), args.map(String::from).to_vec())
        } else {
            // The link is the script's `$0`.
            let script = "printf %s \"$PARTITUR_LINK_TEST\" > \"$0\"";
            ("sh".into(), vec!["-c".into(), script.into()])
        }
    }

    #[test]
    fn a_command_runs_with_the_process_environment() {
        let dir = tempfile::TempDir::new().unwrap();
        let written = dir.path().join("x");
        // The link is the file the variable is written to.
        let (program, args) = write_variable_into_link();
        let opener = LinkOpener::Command { program, args };
        let (env, setter) = ProcessEnv::pending();
        let spawned = thread::spawn({
            let link = written.display().to_string();
            move || block_on(spawn(opener, link, env))
        });
        setter.set(vec![("PARTITUR_LINK_TEST".into(), "from the shell".into())]);
        assert_eq!(spawned.join().unwrap(), Ok(()));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut content = String::new();
        while content.is_empty() && Instant::now() < deadline {
            content = std::fs::read_to_string(&written).unwrap_or_default();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(content, "from the shell");
    }

    /// A program that exits at once, started.
    fn started() -> Child {
        let mut words = STARTS.split(' ');
        Command::new(words.next().unwrap())
            .args(words)
            .spawn()
            .unwrap()
    }

    #[test]
    fn a_reaper_that_cannot_start_leaves_the_wait_to_the_caller() {
        let waited = reap_with(started(), |_| Err(io::Error::other("no thread")));
        assert!(waited.unwrap().unwrap().success());
    }

    #[test]
    fn a_reaper_that_starts_waits_for_the_program() {
        let waited = reap_with(started(), |wait| {
            wait();
            Ok(())
        });
        assert!(waited.is_none());
    }

    #[test]
    fn a_program_that_starts_opens_the_link() {
        let opener = LinkOpener::parse(&format!("{STARTS} --ignored")).unwrap();
        assert_eq!(
            block_on(spawn(opener, "https://example.com".into(), no_env())),
            Ok(())
        );
    }

    #[test]
    fn a_missing_program_is_reported_with_the_link_and_the_command() {
        let opener = LinkOpener::parse("partitur-no-such-opener -x").unwrap();
        let error = block_on(spawn(opener, "https://example.com".into(), no_env())).unwrap_err();
        assert!(
            error.starts_with("cannot open https://example.com with partitur-no-such-opener -x: "),
            "{error}"
        );
    }

    /// A file opener that writes its `{path}` and `{line}` into `out`, so a test can read what
    /// the placeholders became.
    ///
    /// The placeholders sit inside the script argument, which is filled like any other: the
    /// words powershell finds after `-Command` are joined into its script and never reach
    /// `$args`, so they cannot be passed as arguments of their own.
    fn write_placeholders(out: &Path) -> FileOpener {
        let out = out.display();
        let (program, args) = if cfg!(windows) {
            let script =
                format!("Set-Content -NoNewline -LiteralPath '{out}' -Value '{{path}} {{line}}'");
            (
                "powershell",
                vec![
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    script,
                ],
            )
        } else {
            let script = format!("printf '%s' '{{path}} {{line}}' > '{out}'");
            ("sh", vec!["-c".into(), script])
        };
        FileOpener::Command {
            program: program.into(),
            args,
        }
    }

    #[test]
    fn a_file_opener_gets_its_placeholders() {
        let dir = tempfile::TempDir::new().unwrap();
        let existing = dir.path().join("a.rs");
        std::fs::write(&existing, "").unwrap();
        let written = dir.path().join("out");
        let opener = write_placeholders(&written);

        let result = block_on(spawn_file(opener, at(&existing), Some(7), no_env()));
        assert_eq!(result, Ok(()));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut content = String::new();
        while content.is_empty() && Instant::now() < deadline {
            content = std::fs::read_to_string(&written).unwrap_or_default();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(content, format!("{} 7", existing.display()));
    }

    #[test]
    fn a_file_on_another_machine_is_not_opened() {
        let dir = tempfile::TempDir::new().unwrap();
        let written = dir.path().join("out");
        let command = write_placeholders(&written);
        let elsewhere = at_host("pc", "/w/a.rs");

        for opener in [command, FileOpener::System] {
            let error = block_on(spawn_file(opener, elsewhere.clone(), None, no_env()));
            let error = error.unwrap_err();
            assert!(
                error.ends_with(": /w/a.rs is on pc, not on this computer"),
                "{error}"
            );
        }
        assert!(!written.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_reaches_the_opener_unchanged() {
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(std::ffi::OsStr::from_bytes(b"/w/a\xff"));

        assert_eq!(
            launch(&FileOpener::System, path, Some(3)),
            Launch::System(path.to_path_buf())
        );
    }

    #[test]
    fn a_configured_opener_is_launched_with_its_filled_arguments() {
        let opener = FileOpener::parse("zed --line {line} {path}").unwrap();

        assert_eq!(
            launch(&opener, Path::new("/w/a.rs"), Some(3)),
            Launch::Command {
                program: "zed".into(),
                args: vec!["--line".into(), "3".into(), "/w/a.rs".into()],
            }
        );
    }

    #[test]
    fn a_clicked_file_without_candidates_opens_nothing() {
        let opening = Opening {
            opener: FileOpener::System,
            candidates: Vec::new(),
            line: None,
            env: no_env(),
        };

        assert_eq!(resolved(opening, &[at("/x/a.rs")]).units(), 0);
    }

    #[test]
    fn a_missing_file_program_is_reported_with_the_path_and_the_command() {
        let opener = FileOpener::parse("partitur-no-such-opener -x").unwrap();
        let error = block_on(spawn_file(opener, at("/x/a.rs"), None, no_env())).unwrap_err();
        assert!(
            error.starts_with("cannot open /x/a.rs with partitur-no-such-opener -x: "),
            "{error}"
        );
    }

    /// The error of opening `candidates` with a program that does not exist, when the files
    /// port found something at the places `found`: it names the path that was to be opened.
    fn opened(candidates: &[&str], found: &[&str]) -> String {
        let opening = Opening {
            opener: FileOpener::parse("partitur-no-such-opener").unwrap(),
            candidates: candidates.iter().map(at).collect(),
            line: None,
            env: no_env(),
        };
        let found: Vec<MachinePath> = found.iter().map(at).collect();
        // Anything but the opener's failure reads as no error at all.
        match crate::test_support::first_output(resolved(opening, &found)) {
            Message::Error(error) => error,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn the_first_candidate_the_files_port_found_is_opened() {
        let candidates = ["/x/first.rs", "/x/second.rs", "/x/last.rs"];

        let error = opened(&candidates, &["/x/last.rs", "/x/second.rs"]);

        assert!(
            error.starts_with("cannot open /x/second.rs with "),
            "{error}"
        );
    }

    #[test]
    fn the_last_candidate_is_opened_when_none_exists() {
        let error = opened(&["/x/first.rs", "/x/last.rs"], &[]);
        assert!(error.starts_with("cannot open /x/last.rs with "), "{error}");
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "opens a web link")]
    fn opening_is_a_task() {
        let opener = LinkOpener::parse(STARTS).unwrap();
        assert!(open(opener, "https://example.com".into(), no_env()).units() > 0);
    }
}
