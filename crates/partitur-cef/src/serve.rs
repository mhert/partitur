//! The helper's two pipes: Partitur's commands on standard input, the engine's events and frames
//! on standard output, each served by a thread of its own so that CEF's UI thread never waits on
//! either.
//!
//! The reader, `widget-engine-in`, decodes each [`ToEngine`] and queues it for the UI thread as a
//! [`Command`], which posts the task that carries it out there. When its input ends, or cannot be
//! read, it queues [`Command::Shutdown`] and gives CEF [`CLOSE_PATIENCE`] to shut down; a helper
//! still running then ends itself with the exit code [`HUNG`], which Partitur can tell from a
//! clean exit. So the helper never outlives Partitur, even when CEF hangs.
//!
//! The protocol does not stay on file descriptor 1. Every process CEF starts (the zygote, the
//! utility processes and the renderers forked from the zygote) inherits it, and a single stray
//! write there from Chromium or a library it loads would land between two messages and read as a
//! crash. So on Linux and macOS, before CEF starts, [`protocol_output`] moves the protocol onto a
//! duplicate of standard output that is closed on exec, which no child inherits, and points
//! descriptor 1 at standard error, whose lines Partitur hands on to its log. On Windows the writer
//! keeps the standard output handle: redirecting it there takes `SetStdHandle`, a foreign call the
//! crate's lints keep out, and Chromium starts its children with an explicit list of the handles
//! they inherit rather than with all inheritable ones. Redirecting it there is left for when the
//! Windows engine moves behind CEF's bootstrap executable.
//!
//! The writer, `widget-engine-out`, owns the protocol output and writes what it is handed ([`Out`]),
//! in order, each message flushed as it goes. Events go out as they are. A painted view only
//! wakes it, once per picture the writer has not taken yet: it then takes the view's damage and
//! writes the damaged regions of the picture as they are by then, copied under the slot's lock
//! (`protocol::frame_regions`, in as many frames as the size limit takes). So however fast a page
//! paints, at most one picture per view waits for the pipe, and a slow reader in Partitur
//! throttles the helper instead of queueing frames. The writer ends on [`Out::End`] or when
//! Partitur's end of the pipe is gone.

#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::io::BufWriter;
use std::io::{self, BufReader, Read, Write};
use std::sync::mpsc::Receiver;
use std::thread::{self, JoinHandle};

use partitur_widget_host::{LatestFrame, ViewId};
use partitur_widgets::protocol::{
    FromEngine, HUNG, ProtocolError, ToEngine, frame_regions, read_to_engine, write_from_engine,
};

use crate::engine::{CLOSE_PATIENCE, Commands};
use crate::view::Command;

/// What the writer is handed.
pub(crate) enum Out {
    /// An event, written as it is.
    Event(FromEngine),
    /// `view` painted into its slot, whose damage was empty before.
    Frame(ViewId, LatestFrame),
    /// Nothing more comes.
    End,
}

/// Where the protocol goes: on Linux and macOS a duplicate of standard output that is closed on
/// exec, with descriptor 1 then pointed at standard error, so that no process CEF starts can write
/// into the protocol. It must run once, before CEF starts.
///
/// # Errors
///
/// Fails when standard output cannot be duplicated or descriptor 1 not redirected.
#[cfg(unix)]
pub(crate) fn protocol_output() -> io::Result<BufWriter<File>> {
    let protocol = rustix::io::fcntl_dupfd_cloexec(io::stdout(), 3)?;
    io::stdout().flush()?;
    rustix::stdio::dup2_stdout(io::stderr())?;
    Ok(BufWriter::new(File::from(protocol)))
}

/// Where the protocol goes: standard output itself (see the module documentation).
///
/// # Errors
///
/// Never fails here.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the caller handles every platform's version alike, and the Unix one can fail"
)]
pub(crate) fn protocol_output() -> io::Result<io::Stdout> {
    Ok(io::stdout())
}

/// Starts the writer of the protocol output `output`, which writes what `outgoing` hands it.
pub(crate) fn writer(
    mut output: impl Write + Send + 'static,
    outgoing: Receiver<Out>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("widget-engine-out".into())
        .spawn(move || write_out(&mut output, &outgoing))
}

/// Starts the reader of standard input, which queues each command on `commands`. It is never
/// joined: it waits on the input until Partitur closes it.
pub(crate) fn reader(commands: Commands) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("widget-engine-in".into())
        .spawn(move || {
            read_in(io::stdin().lock(), &commands);
            thread::sleep(CLOSE_PATIENCE);
            tracing::warn!(
                "CEF did not shut down within {CLOSE_PATIENCE:?} of the end of the input; the \
                 widget engine ends itself"
            );
            std::process::exit(HUNG);
        })
}

/// Queues every command read from `input` on `commands`, then [`Command::Shutdown`] once the
/// input ends or cannot be read.
fn read_in(input: impl Read, commands: &Commands) {
    let mut input = BufReader::new(input);
    loop {
        match read_to_engine(&mut input) {
            Ok(Some(message)) => commands.send(command(message)),
            Ok(None) => break,
            Err(error) => {
                tracing::warn!("Partitur's commands could not be read: {error}");
                break;
            }
        }
    }
    commands.send(Command::Shutdown);
}

/// The command for the UI thread that `message` asks for.
fn command(message: ToEngine) -> Command {
    match message {
        ToEngine::Open { view, page } => Command::Open(view, page),
        ToEngine::Post { view, json } => Command::Post(view, json),
        ToEngine::Resize {
            view,
            width,
            height,
            scale,
        } => Command::Resize(view, width, height, scale),
        ToEngine::SetVisible { view, visible } => Command::SetVisible(view, visible),
        ToEngine::Input { view, input } => Command::Input(view, input),
        ToEngine::SetTheme { view, theme } => Command::SetTheme(view, theme),
        ToEngine::Close { view } => Command::Close(view),
        ToEngine::Shutdown => Command::Shutdown,
    }
}

/// Writes what `outgoing` hands over to `out` until [`Out::End`], the end of the queue, or an
/// output that fails. An event that cannot be written for what it is, such as a message over
/// the protocol's size limit, is no failure of the output: nothing of it was written, so it is
/// left out, its view is told with a [`FromEngine::Failed`] in its place, and the writer goes
/// on. Ending here would close the pipe, which Partitur reads as a crash of the whole engine.
fn write_out(out: &mut impl Write, outgoing: &Receiver<Out>) {
    for item in outgoing {
        let (view, written) = match item {
            Out::Event(event) => (event.view(), write_from_engine(out, &event)),
            Out::Frame(view, latest) => (Some(view), write_frame(out, view, &latest)),
            Out::End => break,
        };
        let written = match written {
            Err(error) if !error.is_io() => {
                tracing::warn!("an event of the widget engine was dropped: {error}");
                view.map_or(Ok(()), |view| {
                    let error = error.to_string();
                    write_from_engine(out, &FromEngine::Failed { view, error })
                })
            }
            written => written,
        }
        .and_then(|()| out.flush().map_err(ProtocolError::from));
        match written {
            Ok(()) => {}
            Err(error) if error.is_io() => {
                tracing::warn!("the widget engine's output could not be written: {error}");
                break;
            }
            Err(error) => tracing::warn!("a view's failure could not be reported: {error}"),
        }
    }
}

/// Takes the damage of `latest` and writes the regions it names, if there are any.
fn write_frame(
    out: &mut impl Write,
    view: ViewId,
    latest: &LatestFrame,
) -> Result<(), ProtocolError> {
    let Some(damage) = latest.take() else {
        return Ok(());
    };
    let frames = latest.read(|picture| frame_regions(view, picture, &damage));
    frames
        .into_iter()
        .try_for_each(|frame| write_from_engine(out, &FromEngine::Frame(frame)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::sync::mpsc;

    use partitur_widget_host::Region;
    use partitur_widgets::protocol::{FrameRegions, read_from_engine};

    use super::*;

    /// Every message in `bytes`.
    fn messages(bytes: &[u8]) -> Vec<FromEngine> {
        let mut input = bytes;
        std::iter::from_fn(|| read_from_engine(&mut input).unwrap()).collect()
    }

    // A wake writes what the view painted since the last one, and one whose damage another wake
    // took already writes nothing.
    #[test]
    fn a_painted_view_goes_out_as_its_damaged_regions() {
        let latest = LatestFrame::default();
        assert!(latest.paint(2, 1, &[1, 2, 3, 4, 5, 6, 7, 8], [Region::whole(2, 1)]));
        latest.take();
        assert!(latest.paint(
            2,
            1,
            &[9, 9, 9, 9, 10, 11, 12, 13],
            [Region {
                x: 1,
                y: 0,
                width: 1,
                height: 1,
            }]
        ));
        let (out, outgoing) = mpsc::channel();
        let view = ViewId(4);
        out.send(Out::Event(FromEngine::Hello {
            version: 1,
            sandboxed: true,
            package: partitur_widgets::protocol::PACKAGE.into(),
        }))
        .unwrap();
        out.send(Out::Frame(view, latest.clone())).unwrap();
        out.send(Out::Frame(view, latest.clone())).unwrap();
        out.send(Out::End).unwrap();
        out.send(Out::Event(FromEngine::Message {
            view,
            json: "after the end".into(),
        }))
        .unwrap();
        let mut written = Vec::new();
        write_out(&mut written, &outgoing);
        assert_eq!(
            messages(&written),
            [
                FromEngine::Hello {
                    version: 1,
                    sandboxed: true,
                    package: partitur_widgets::protocol::PACKAGE.into(),
                },
                FromEngine::Frame(FrameRegions {
                    view,
                    width: 2,
                    height: 1,
                    regions: vec![(
                        Region {
                            x: 1,
                            y: 0,
                            width: 1,
                            height: 1,
                        },
                        vec![10, 11, 12, 13],
                    )],
                }),
            ]
        );
        assert!(latest.take().is_none());
    }

    /// Set in the copy of the test binary that [`the_protocol_leaves_fd_1_to_stray_writes`] runs.
    #[cfg(unix)]
    const REDIRECT_CHILD: &str = "PARTITUR_CEF_TEST_REDIRECT_CHILD";

    // Once the protocol has moved, a stray write to fd 1, by the helper or by a process it starts
    // (which inherits fd 1 but not the protocol's descriptor), ends up on standard error, and the
    // protocol carries only its messages. The test runs itself again as a child process, so that
    // the redirect does not touch the test harness. Which descriptors the child holds is read from
    // `/proc`, so on Linux only.
    #[cfg(unix)]
    #[test]
    fn the_protocol_leaves_fd_1_to_stray_writes() {
        use std::process::{Command, Stdio};

        let hello = FromEngine::Hello {
            version: 1,
            sandboxed: true,
            package: partitur_widgets::protocol::PACKAGE.into(),
        };
        if std::env::var_os(REDIRECT_CHILD).is_some() {
            #[cfg(target_os = "linux")]
            {
                let protocol = std::fs::read_link("/proc/self/fd/1").unwrap();
                eprintln!("protocol on {}", protocol.display());
            }
            let mut output = protocol_output().unwrap();
            io::stdout().write_all(b"stray from the helper\n").unwrap();
            io::stdout().flush().unwrap();
            let script = if cfg!(target_os = "linux") {
                "echo stray from a child; ls -l /proc/self/fd >&2"
            } else {
                "echo stray from a child"
            };
            let child = Command::new("sh").args(["-c", script]).status().unwrap();
            assert!(child.success());
            write_from_engine(&mut output, &hello).unwrap();
            output.flush().unwrap();
            return;
        }
        let run = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "serve::tests::the_protocol_leaves_fd_1_to_stray_writes",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(REDIRECT_CHILD, "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{stderr}");
        let mut expected = Vec::new();
        write_from_engine(&mut expected, &hello).unwrap();
        assert!(
            run.stdout.ends_with(&expected),
            "the protocol carried more than its message: {:?}",
            String::from_utf8_lossy(&run.stdout)
        );
        assert!(
            !String::from_utf8_lossy(&run.stdout).contains("stray from"),
            "a stray write reached the protocol"
        );
        assert!(stderr.contains("stray from the helper"), "{stderr}");
        assert!(stderr.contains("stray from a child"), "{stderr}");
        #[cfg(target_os = "linux")]
        {
            // The child holds no descriptor of the protocol's pipe. Other pipes it may hold:
            // whatever the test binary inherited without close-on-exec (a CI runner's, say) passes
            // on to it.
            let protocol = stderr
                .lines()
                .find_map(|line| line.strip_prefix("protocol on "))
                .expect("the helper names its protocol's pipe");
            assert!(protocol.starts_with("pipe:["), "{stderr}");
            let held: Vec<&str> = stderr
                .lines()
                .filter(|line| line.contains(" -> ") && line.ends_with(protocol))
                .collect();
            assert!(held.is_empty(), "the child holds the protocol: {held:?}");
            let stdout_and_stderr =
                |line: &&str| line.contains(" 1 -> ") || line.contains(" 2 -> ");
            let stderr_pipe: Vec<&str> = stderr
                .lines()
                .filter(stdout_and_stderr)
                .filter_map(|line| line.split(" -> ").nth(1))
                .collect();
            assert!(
                matches!(stderr_pipe.as_slice(), [one, two] if one == two),
                "fd 1 and 2 of the child are not the same standard error: {stderr}"
            );
        }
    }

    // The writer stops at the first write that fails, as when Partitur is gone: it returns
    // while its queue is still open.
    #[test]
    fn a_broken_pipe_ends_the_writer() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (out, outgoing) = mpsc::channel();
        out.send(Out::Event(FromEngine::Hello {
            version: 1,
            sandboxed: false,
            package: partitur_widgets::protocol::PACKAGE.into(),
        }))
        .unwrap();
        write_out(&mut Broken, &outgoing);
        drop(out);
    }

    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("gone"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_event_too_long_to_write_fails_its_view_and_the_writer_goes_on() {
        let (out, outgoing) = mpsc::channel();
        let view = ViewId(4);
        out.send(Out::Event(FromEngine::Message {
            view,
            json: "a".repeat(partitur_widgets::protocol::MAX_MESSAGE as usize),
        }))
        .unwrap();
        out.send(Out::Event(FromEngine::Message {
            view: ViewId(5),
            json: "next".into(),
        }))
        .unwrap();
        out.send(Out::End).unwrap();
        let mut written = Vec::new();

        write_out(&mut written, &outgoing);

        let written = messages(&written);
        assert!(
            matches!(
                written.as_slice(),
                [
                    FromEngine::Failed { view: failed, error },
                    FromEngine::Message { view: ViewId(5), .. },
                ] if *failed == view && error.contains("over the limit")
            ),
            "{written:?}"
        );
    }

    #[test]
    fn an_output_that_fails_ends_the_writer() {
        let (out, outgoing) = mpsc::channel();
        let message = || {
            Out::Event(FromEngine::Message {
                view: ViewId(4),
                json: "{}".into(),
            })
        };
        out.send(message()).unwrap();
        out.send(message()).unwrap();

        // The queue is still open: only the failed write ends the writer.
        write_out(&mut Broken, &outgoing);

        assert_eq!(outgoing.try_iter().count(), 1);
    }
}
