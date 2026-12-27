//! `partitur serve`: this computer's agents, git and files for another Partitur.
//!
//! [`serve`] listens until the process is asked to stop, by SIGINT, SIGTERM or SIGHUP and on
//! Windows by Ctrl-C. SIGHUP, which a closed terminal sends, ends it also when it was started
//! with `nohup`. It opens no window and has no app: the Partitur that connects has both, and keeps the
//! projects and the conversations. Each connection gets adapters of its own, started by
//! [`machine`], which end with it. `config.toml` is read anew for each, so a changed one applies
//! from the next connection on. One that cannot be used is logged, the built-in configuration takes
//! its place, and the laptop is told why.
//!
//! It listens in the network: where the command line says, else on what `listen` in the table
//! `serve` of `config.toml` names, else on every IPv4 address of this computer. The file is read for
//! that once, at the start, and only when the command line names no address. One that cannot be used
//! stops the start then, so that nobody is served on an address the user did not mean. Anybody in the
//! network can knock. It lets in the laptops that were paired with it and nobody else. Which
//! these are, and the identity the laptops know this computer by, is in the files of [`HostFiles`].
//! One that cannot be read stops the start.
//!
//! A laptop that proves to know the offered code is paired while the program runs: the code is
//! withdrawn, the laptop gets a file, and from then on it is let in. When the code cannot be
//! withdrawn, nobody is paired, and the code stays spent for as long as the program runs. After a
//! restart it would be valid again, until it is too old.
//!
//! While it runs, a thread of its own, the [`Follower`], looks at the paired laptops and the offered
//! code every second, since other programs change them. A laptop that was added is let in from then
//! on, and one that was removed loses its connection. A laptop's file that cannot be read lets
//! nobody new in: those that were known stay so for as long as they have a file, since a damaged
//! file does not say that the user removed anybody. An offer that cannot be read is no offer. The
//! log names such a file once.
//!
//! Everything it writes goes below the folder `serve` of the data folder. It therefore runs beside
//! a window on the same data folder, but not beside another `serve`, which a lock in that folder
//! sees to. Standard output says where the program listens, once it does.

use std::future::Future;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Context;
use futures::channel::mpsc::unbounded;
use partitur_config::ConfigError;
use partitur_core::{HostFacts, Version};
use partitur_process::ProcessEnv;
use partitur_remote::{
    Access, Certificate, DEFAULT_PORT, HostPorts, Hosting, LaptopName, PairingCode, PairingRecords,
    RecordsError, Server, Sinks,
};
use partitur_store::StatePaths;

use crate::compose::{chain, load_config, usable_config};
use crate::machine::{self, MachineError, MachineSetup};
use crate::pairings::{HostFiles, PairingsError};

/// Where the program listens unless it is told another address: on every IPv4 address of this
/// computer.
const DEFAULT_LISTEN: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT);

/// How long the [`Follower`] waits between two looks at the files.
const LOOK_EVERY: Duration = Duration::from_secs(1);

/// Serves this computer's agents until the process is asked to stop, and returns once they have
/// ended. It listens on `listen`, or else where [`where_to_listen`] says. The agents are those
/// `config_file` names and run in `process_env`, which may still be pending; `exe` is the running
/// executable, as [`MachineSetup`] has it.
///
/// # Errors
///
/// Fails when no address is given and `config_file` cannot be used, when another `serve` runs on
/// `data_dir`, when the identity or a paired laptop cannot be read from there, when the signals
/// cannot be listened for, when the address cannot be listened on, when a thread cannot be started,
/// and when standard output is closed.
pub(crate) fn serve(
    listen: Option<SocketAddr>,
    config_file: PathBuf,
    data_dir: &Path,
    process_env: ProcessEnv,
    exe: Option<PathBuf>,
) -> anyhow::Result<()> {
    let listen = where_to_listen(listen, &config_file)?;
    let files = HostFiles::under(data_dir);
    // Before anything else is written there, since this makes the folder for the user alone. Held
    // until the last agent has ended.
    let _lock = files.lock()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to start the runtime")?;
    // From here on a signal ends the program in order, so before anybody is told of it.
    let stopped = {
        let _runtime = runtime.enter();
        asked_to_stop().context("failed to listen for the signals that end the program")?
    };
    let access = Access::new(files.laptops()?);
    let identity = files.identity()?;
    let paths = StatePaths::under(files.folder());
    let pairings = Arc::new(Pairings::new(files, access.clone()));
    let hosting = Hosting {
        listen,
        identity,
        access,
        records: Arc::<Pairings>::clone(&pairings),
        version: Version::parse(env!("CARGO_PKG_VERSION"))?,
    };
    let ports = move || ports(&config_file, &paths, &process_env, exe.as_deref());
    let server = Server::start(hosting, ports)?;
    // Declared after the server, so that it ends first also when the rest fails.
    let follower = Follower::start(LOOK_EVERY, move || pairings.look())
        .context("failed to start the thread that follows the pairings")?;
    announce(&mut io::stdout().lock(), server.address())
        .context("failed to say where the program listens")?;
    runtime.block_on(stopped);
    tracing::info!("asked to stop");
    // Whoever started it may be gone, which must not keep it from ending in order.
    let _ = writeln!(io::stdout(), "Ending the agents…");
    drop(follower);
    // Waits until every agent has ended.
    drop(server);
    Ok(())
}

/// `asked`, or else the address `config_file` names for this program, or else [`DEFAULT_LISTEN`].
///
/// # Errors
///
/// Fails when nothing was asked for and `config_file` cannot be used.
fn where_to_listen(
    asked: Option<SocketAddr>,
    config_file: &Path,
) -> Result<SocketAddr, ConfigError> {
    if let Some(asked) = asked {
        return Ok(asked);
    }
    let (config, _) = usable_config(config_file)?;
    Ok(config.serve.listen.unwrap_or(DEFAULT_LISTEN))
}

/// The files of the pairings and what the server knows of them.
#[derive(Debug)]
struct Pairings {
    files: HostFiles,
    access: Access,
    /// Held from reading the files until `access` was told what they say, and from writing a laptop
    /// until `access` has learned it. Otherwise a list that was read just before would remove the
    /// laptop again.
    turn: Mutex<Troubles>,
}

/// What the log says of the files that cannot be read.
#[derive(Debug, Default)]
struct Troubles {
    laptops: Told,
    code: Told,
}

impl Pairings {
    fn new(files: HostFiles, access: Access) -> Self {
        let turn = Mutex::default();
        Self {
            files,
            access,
            turn,
        }
    }

    /// Waits until nobody else reads the files for `access` or pairs a laptop.
    fn turn(&self) -> MutexGuard<'_, Troubles> {
        // What a panic left there is only what the log says.
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the files and tells `access` what they say, as the module doc has it.
    fn look(&self) {
        let mut troubles = self.turn();
        let (laptops, unread) = match self.files.laptops() {
            Ok(laptops) => (laptops, None),
            Err(error) => {
                let mut known = self.access.laptops();
                known.retain(|laptop| !self.files.is_gone(&laptop.certificate));
                (known, Some(error))
            }
        };
        self.access.set_laptops(laptops);
        if let Some(error) = troubles.laptops.news(unread.as_ref()) {
            tracing::error!(%error, "a paired laptop cannot be read, so no new one is let in");
        }
        let (offer, unread) = match self.files.offer() {
            Ok(offer) => (offer, None),
            Err(error) => (None, Some(error)),
        };
        self.access.set_offer(offer);
        if let Some(error) = troubles.code.news(unread.as_ref()) {
            tracing::error!(%error, "the offered code cannot be read, so none is valid");
        }
    }
}

/// What the server has kept when a laptop pairs.
impl PairingRecords for Pairings {
    /// Needs no turn: a look that has read the offer just before tells `access` of a code that it
    /// knows to be spent.
    fn code_spent(&self, code: &PairingCode) -> Result<(), RecordsError> {
        self.files.withdraw(code).map_err(RecordsError::new)
    }

    fn remember(&self, name: &LaptopName, certificate: &Certificate) -> Result<(), RecordsError> {
        let _turn = self.turn();
        let laptop = self.files.remember(name, certificate);
        self.access.learn(laptop.map_err(RecordsError::new)?);
        Ok(())
    }
}

/// The error that was told last, for as long as it lasts.
#[derive(Debug, Default)]
struct Told(Option<String>);

impl Told {
    /// `error` with its causes, unless it was there the last time too.
    fn news(&mut self, error: Option<&PairingsError>) -> Option<String> {
        let error = error.map(|error| chain(error));
        if error == self.0 {
            return None;
        }
        self.0.clone_from(&error);
        error
    }
}

/// A thread that looks at something again and again until this is dropped. Dropping it waits for the
/// look that is under way.
#[derive(Debug)]
struct Follower {
    /// Nothing is ever sent: the thread ends when this is gone.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Follower {
    /// Calls `look` at once and then each time `pause` has passed, also after it panicked.
    fn start(pause: Duration, look: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (stop, stopped) = mpsc::channel();
        let follow = move || {
            loop {
                // Without another look an unpaired laptop would stay connected. The panic itself has
                // been printed.
                let _ = catch_unwind(AssertUnwindSafe(&look));
                let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(pause) else {
                    return;
                };
            }
        };
        let thread = thread::Builder::new().name("partitur-pairings".into());
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread.spawn(follow)?),
        })
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            // It fails only after a panic, and there is nothing left to do then.
            let _ = thread.join();
        }
    }
}

/// The adapters that serve one connection, on the configuration as it is now.
fn ports(
    config_file: &Path,
    paths: &StatePaths,
    process_env: &ProcessEnv,
    exe: Option<&Path>,
) -> Result<HostPorts, MachineError> {
    // The settings a configuration sets for all projects are the laptop's own.
    let (config, _, unusable) = load_config(config_file);
    let (backend, backend_events) = unbounded();
    let (git, git_events) = unbounded();
    let (files, files_events) = unbounded();
    let (calls, tool_calls) = unbounded();
    // This computer uses no host itself.
    let (hosts, _) = unbounded();
    let sinks = Sinks {
        backend,
        git,
        files,
        calls,
        hosts,
    };
    let setup = MachineSetup {
        config: &config,
        paths,
        process_env,
        exe,
    };
    let machine = machine::start(&setup, &sinks)?;
    Ok(HostPorts {
        backend: machine.local.backend,
        git: machine.local.git,
        files: machine.local.files,
        notes: machine.notes,
        html: machine.html,
        facts: HostFacts {
            config_error: unusable.map(|error| chain(&error)),
            ..machine.facts
        },
        backend_events,
        git_events,
        files_events,
        tool_calls,
        keep: Box::new(()),
    })
}

/// Writes to `out` where the program listens.
fn announce(out: &mut impl Write, address: SocketAddr) -> io::Result<()> {
    writeln!(out, "listening on {address}")?;
    out.flush()
}

/// Listens for SIGINT, SIGTERM and SIGHUP from the call on, which has to be made inside a runtime. What
/// it returns resolves at the first of them.
#[cfg(unix)]
fn asked_to_stop() -> io::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
            _ = hangup.recv() => {}
        }
    })
}

/// Listens for Ctrl-C from the call on. What it returns resolves at the first.
#[cfg(windows)]
fn asked_to_stop() -> io::Result<impl Future<Output = ()>> {
    let mut ctrl_c = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        let _ = ctrl_c.recv().await;
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::fs;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::SystemTime;

    use partitur_remote::{Identity, PairedLaptop, PairingOffer};
    use tempfile::TempDir;

    use super::*;
    use crate::pairings::Damage;

    const LIMIT: Duration = Duration::from_secs(10);

    /// Pairings below `data_dir` that nothing was read of yet.
    fn pairings(data_dir: &TempDir) -> Pairings {
        Pairings::new(HostFiles::under(data_dir.path()), Access::new(Vec::new()))
    }

    /// Writes down a new laptop called `name`.
    fn remember(pairings: &Pairings, name: &str) -> PairedLaptop {
        let laptop = Identity::generate().unwrap();
        let name = name.parse().unwrap();
        pairings
            .files
            .remember(&name, laptop.certificate())
            .unwrap()
    }

    fn file_of(pairings: &Pairings, laptop: &PairedLaptop) -> PathBuf {
        let name = format!("{}.json", laptop.certificate.fingerprint());
        pairings.files.folder().join("laptops").join(name)
    }

    /// The names of the laptops that are let in.
    fn known(pairings: &Pairings) -> Vec<String> {
        let laptops = pairings.access.laptops();
        let mut names: Vec<_> = laptops.iter().map(|one| one.name.to_string()).collect();
        names.sort();
        names
    }

    #[test]
    fn it_listens_where_it_is_told_first() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("config.toml");
        let asked: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let everywhere = "0.0.0.0:7411".parse().unwrap();
        assert_eq!(where_to_listen(Some(asked), &file).unwrap(), asked);
        assert_eq!(where_to_listen(None, &file).unwrap(), everywhere);

        fs::write(&file, "[serve]\nlisten = \"127.0.0.1:2\"\n").unwrap();
        assert_eq!(where_to_listen(Some(asked), &file).unwrap(), asked);
        let configured = "127.0.0.1:2".parse().unwrap();
        assert_eq!(where_to_listen(None, &file).unwrap(), configured);

        fs::write(&file, "[backends.a]\ncommand = \"a\"\n").unwrap();
        assert_eq!(where_to_listen(None, &file).unwrap(), everywhere);

        for broken in ["a = ", "notify = [\"x\"]\n"] {
            fs::write(&file, broken).unwrap();
            assert_eq!(where_to_listen(Some(asked), &file).unwrap(), asked);
            assert!(where_to_listen(None, &file).is_err(), "{broken}");
        }
    }

    #[test]
    fn a_look_lets_in_the_laptops_that_have_a_file() {
        let data_dir = tempfile::tempdir().unwrap();
        let pairings = pairings(&data_dir);
        let first = remember(&pairings, "first");
        remember(&pairings, "second");
        assert_eq!(known(&pairings), [""; 0]);

        pairings.look();
        assert_eq!(known(&pairings), ["first", "second"]);

        fs::remove_file(file_of(&pairings, &first)).unwrap();
        pairings.look();
        assert_eq!(known(&pairings), ["second"]);
    }

    #[test]
    fn a_file_that_cannot_be_read_lets_nobody_new_in() {
        let data_dir = tempfile::tempdir().unwrap();
        let pairings = pairings(&data_dir);
        let damaged = remember(&pairings, "damaged");
        let removed = remember(&pairings, "removed");
        remember(&pairings, "whole");
        pairings.look();

        remember(&pairings, "new");
        let file = file_of(&pairings, &damaged);
        let content = fs::read(&file).unwrap();
        fs::write(&file, "{").unwrap();
        fs::remove_file(file_of(&pairings, &removed)).unwrap();
        pairings.look();
        // The one that was removed loses its access all the same.
        assert_eq!(known(&pairings), ["damaged", "whole"]);

        fs::write(&file, content).unwrap();
        pairings.look();
        assert_eq!(known(&pairings), ["damaged", "new", "whole"]);
    }

    /// A list that was read just before the laptop was written must not remove it again.
    #[test]
    fn a_laptop_stays_paired_while_the_files_are_read() {
        let data_dir = tempfile::tempdir().unwrap();
        let pairings = Arc::new(pairings(&data_dir));
        let looks = Arc::new(AtomicUsize::new(0));
        let look = {
            let (pairings, looks) = (Arc::clone(&pairings), Arc::clone(&looks));
            move || {
                pairings.look();
                looks.fetch_add(1, Ordering::SeqCst);
            }
        };
        // A pause it needs: a thread that takes the turn again at once may leave the others none.
        let _follower = Follower::start(Duration::from_micros(200), look).unwrap();

        for round in 0..200 {
            let laptop = Identity::generate().unwrap();
            let is_known = || {
                let known = pairings.access.laptops();
                known
                    .iter()
                    .any(|one| one.certificate == *laptop.certificate())
            };

            let name = "laptop".parse().unwrap();
            PairingRecords::remember(&*pairings, &name, laptop.certificate()).unwrap();

            // Until the look that was under way has told what it read.
            let looked = looks.load(Ordering::SeqCst);
            while looks.load(Ordering::SeqCst) == looked {
                assert!(is_known(), "round {round}");
            }
            assert!(is_known(), "round {round}");
        }
        assert_eq!(pairings.files.laptops().unwrap().len(), 200);
    }

    #[test]
    fn a_laptop_that_cannot_be_written_is_not_let_in() {
        let data_dir = tempfile::tempdir().unwrap();
        let pairings = pairings(&data_dir);
        let damaged = remember(&pairings, "damaged");
        let file = file_of(&pairings, &damaged);
        fs::write(&file, "{").unwrap();
        let laptop = Identity::generate().unwrap();
        let name = "laptop".parse().unwrap();

        let error = PairingRecords::remember(&pairings, &name, laptop.certificate()).unwrap_err();

        assert_eq!(
            chain(&error),
            format!(
                "the pairings cannot be read or kept: {} is damaged: it is not what Partitur writes there",
                file.display()
            )
        );
        assert_eq!(known(&pairings), [""; 0]);
    }

    #[test]
    fn a_spent_code_is_withdrawn_and_no_other() {
        let data_dir = tempfile::tempdir().unwrap();
        let pairings = pairings(&data_dir);
        let (spent, newer) = (
            PairingCode::generate().unwrap(),
            PairingCode::generate().unwrap(),
        );
        let offer = |code: &PairingCode| {
            let offer = PairingOffer::starting(code.clone(), SystemTime::now());
            pairings.files.set_offer(&offer).unwrap();
        };

        offer(&spent);
        pairings.code_spent(&spent).unwrap();
        assert!(pairings.files.offer().unwrap().is_none());

        offer(&newer);
        pairings.code_spent(&spent).unwrap();
        let left = pairings.files.offer().unwrap().unwrap();
        assert!(left.code.is_same(&newer));

        fs::write(pairings.files.folder().join("code.json"), "{").unwrap();
        let error = pairings.code_spent(&newer).unwrap_err();
        assert!(chain(&error).starts_with("the pairings cannot be read or kept: "));
    }

    #[test]
    fn an_error_is_news_until_it_was_told() {
        let damaged = |name: &str| PairingsError::Damaged {
            path: name.into(),
            error: Damage::Unreadable,
        };
        let mut told = Told::default();

        assert_eq!(told.news(None), None);
        let news = told.news(Some(&damaged("one")));
        assert_eq!(
            news.as_deref(),
            Some("one is damaged: it is not what Partitur writes there")
        );
        assert_eq!(told.news(Some(&damaged("one"))), None);
        assert!(told.news(Some(&damaged("two"))).is_some());
        assert!(told.news(Some(&damaged("one"))).is_some());
        // Once it was gone, it is news again.
        assert_eq!(told.news(None), None);
        assert!(told.news(Some(&damaged("one"))).is_some());
    }

    #[test]
    fn the_follower_looks_again_and_again() {
        let (look, looked) = mpsc::channel();
        let look = move || look.send(()).unwrap();
        let _follower = Follower::start(Duration::from_millis(1), look).unwrap();

        for _ in 0..3 {
            looked.recv_timeout(LIMIT).unwrap();
        }
    }

    #[test]
    fn a_look_that_panics_is_not_the_last() {
        let (look, looked) = mpsc::channel();
        let look = move || {
            look.send(()).unwrap();
            panic!("a look that fails");
        };
        let _follower = Follower::start(Duration::from_millis(1), look).unwrap();

        for _ in 0..2 {
            looked.recv_timeout(LIMIT).unwrap();
        }
    }

    #[test]
    fn the_end_of_the_follower_waits_for_its_look() {
        let (begin, looks) = mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let look = {
            let done = Arc::clone(&done);
            move || {
                begin.send(()).unwrap();
                // Long enough that whoever does not wait is noticed.
                thread::sleep(Duration::from_millis(100));
                done.store(true, Ordering::SeqCst);
            }
        };
        // It would look only once in this time.
        let follower = Follower::start(LIMIT, look).unwrap();
        looks.recv_timeout(LIMIT).unwrap();

        drop(follower);

        assert!(done.load(Ordering::SeqCst));
        // And it looks no more.
        assert!(looks.recv_timeout(LIMIT).is_err());
    }
}
