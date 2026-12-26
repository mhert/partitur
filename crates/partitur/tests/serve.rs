//! The built program as a host: `partitur serve` on folders of its own, used over its connection
//! as another Partitur uses it. No test touches the user's folders or starts a real agent.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc::{TryRecvError, UnboundedReceiver, unbounded};
use partitur::{Composed, Setup, compose};
use partitur_core::testing::at_host;
use partitur_core::{
    App, Backend, BackendEvent, BackendId, HostEvent, HostId, HtmlOffer, MachinePath, RequestId,
    Scope, SessionId, SessionSetup, ToolNotes, ToolRole,
};
use partitur_process::ProcessEnv;
use partitur_process::testing::alive;
use partitur_remote::{Certificate, HostAddress, NotLoopback, RemoteHost, Sinks};
use partitur_store::{DataLock, StatePaths};
use tempfile::TempDir;

/// How long anything may take before its test fails.
const LIMIT: Duration = Duration::from_secs(15);

/// The name the host is given.
const PC: &str = "pc";

/// An agent that opens a session and then outlives the end of its input, so that nothing but an
/// orderly end of its host stops it. Its argument names the file it writes its pid to.
const AGENT: &str = r#"echo $$ > "$1"
answer() {
    read -r request
    id=$(printf '%s' "$request" | sed 's/.*"id":\([^,}]*\).*/\1/')
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$1"
}
answer '{"protocolVersion":2,"info":{"name":"scripted","version":"1"},"capabilities":{"session":{}}}'
answer '{"sessionId":"s-1"}'
exec sleep 600
"#;

/// The user's folders of the program a test starts: a home folder of its own.
struct Home(TempDir);

impl Home {
    /// A home whose one configured backend, `scripted`, is [`AGENT`].
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        let script = home.0.path().join("agent.sh");
        fs::write(&script, AGENT).unwrap();
        let config = home.config_file();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let text = format!(
            "[backends.scripted]\ncommand = \"/bin/sh\"\nargs = [\"{}\", \"{}\"]\n",
            script.display(),
            home.pid_file().display()
        );
        fs::write(config, text).unwrap();
        home
    }

    /// Where the agent writes its pid.
    fn pid_file(&self) -> PathBuf {
        self.0.path().join("agent.pid")
    }

    fn config_file(&self) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "Library/Application Support/mhert.partitur"
        } else {
            ".config/partitur"
        };
        self.0.path().join(folder).join("config.toml")
    }

    fn data_dir(&self) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "Library/Application Support/mhert.partitur"
        } else {
            ".local/share/partitur"
        };
        self.0.path().join(folder)
    }

    /// `partitur serve` on this home, listening on `listen`.
    fn serve(&self, listen: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_partitur"));
        command
            .args(["serve", "--listen", listen])
            .env("HOME", self.0.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            // Without a terminal the program asks the login shell, which must not be the user's.
            .env("SHELL", self.0.path().join("no-shell"))
            .env_remove("RUST_LOG")
            // A program that opened a window all the same would fail, not show one.
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::null());
        command
    }

    /// What `partitur serve` says on an address it refuses. One that runs all the same is ended,
    /// and the test fails.
    fn refused(&self, listen: &str) -> Output {
        let mut program = self
            .serve(listen)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if ended(&mut program).is_none() {
            program.kill().unwrap();
            program.wait().unwrap();
            panic!("the program runs on {listen}");
        }
        program.wait_with_output().unwrap()
    }

    /// Every file in this home.
    fn files(&self) -> BTreeSet<PathBuf> {
        fn collect(folder: &Path, files: &mut BTreeSet<PathBuf>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(&path, files);
                } else {
                    files.insert(path);
                }
            }
        }
        let mut files = BTreeSet::new();
        collect(self.0.path(), &mut files);
        files
    }
}

/// A running `partitur serve` and what it said it can be reached with. Dropping it ends it.
struct Serving {
    program: Child,
    address: String,
    certificate: PathBuf,
}

impl Serving {
    /// Starts the program on `home` and waits until it says that it listens.
    fn start(home: &Home) -> Self {
        let log = File::create(home.0.path().join("log")).unwrap();
        Self::logging_to(home, log)
    }

    /// Starts the program as [`start`](Self::start) does, with `log` as its standard error.
    fn logging_to(home: &Home, log: impl Into<Stdio>) -> Self {
        let mut program = home
            .serve("127.0.0.1:0")
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .unwrap();
        let stdout = program.stdout.take().unwrap();
        let mut serving = Self {
            program,
            address: String::new(),
            certificate: PathBuf::new(),
        };
        let mut lines = read_until(stdout, "certificate ").into_iter();
        let mut told = |what: &str| {
            let line = lines.next().unwrap();
            line.strip_prefix(what)
                .unwrap_or_else(|| panic!("not `{what}…`: {line}"))
                .to_owned()
        };
        serving.address = told("listening on ");
        serving.certificate = told("certificate ").into();
        serving
    }

    /// The host as a laptop is told of it, with the certificate of the named file.
    fn host(&self) -> HostAddress {
        let certificate = fs::read(&self.certificate).unwrap();
        HostAddress {
            host: HostId::new(PC),
            address: self.address.parse().unwrap(),
            certificate: Certificate::from_der(certificate).unwrap(),
        }
    }

    /// Sends the program `signal` and waits until it has ended.
    fn end(&mut self, signal: &str) -> ExitStatus {
        let pid = self.program.id().to_string();
        let sent = Command::new("kill").args([signal, &pid]).status();
        assert!(sent.unwrap().success());
        ended(&mut self.program).unwrap_or_else(|| panic!("the program does not end"))
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        if !matches!(self.program.try_wait(), Ok(None)) {
            return;
        }
        if thread::panicking() {
            // The test has failed already: the program only has to be gone.
            let _ = self.program.kill();
            let _ = self.program.wait();
        } else {
            self.end("-TERM");
        }
    }
}

/// Waits until `program` has ended by itself. `None` when it still runs after the limit.
fn ended(program: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + LIMIT;
    loop {
        let status = program.try_wait().unwrap();
        if status.is_some() || Instant::now() >= deadline {
            return status;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The lines of `from` up to the first that has `last` in it, that one included. `from` is closed
/// then: whoever still writes to it gets an error.
fn read_until(from: impl Read + Send + 'static, last: &'static str) -> Vec<String> {
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        let mut lines = BufReader::new(from).lines();
        let mut read = Vec::new();
        while let Some(line) = lines.next() {
            let line = line.unwrap();
            let done = line.contains(last);
            read.push(line);
            if done {
                drop(lines);
                let _ = tell.send(read);
                return;
            }
        }
    });
    told.recv_timeout(LIMIT).unwrap()
}

/// The next item of `channel`; the test fails when none comes in time.
fn next<T>(channel: &mut UnboundedReceiver<T>, what: &str) -> T {
    let deadline = Instant::now() + LIMIT;
    loop {
        match channel.try_recv() {
            Ok(item) => return item,
            Err(TryRecvError::Closed) => panic!("{what}: the channel is closed"),
            Err(TryRecvError::Empty) => {
                assert!(Instant::now() < deadline, "{what}: nothing came");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// A connection to a serving program, without an app.
struct Laptop {
    host: RemoteHost,
    events: UnboundedReceiver<BackendEvent>,
    /// The names of the backends the host offers.
    backends: Vec<String>,
}

impl Laptop {
    /// Connects to `to` and waits until it is connected.
    fn connect(to: HostAddress) -> Self {
        let (backend, events) = unbounded();
        let (hosts, mut heard) = unbounded();
        let sinks = Sinks {
            backend,
            git: unbounded().0,
            files: unbounded().0,
            calls: unbounded().0,
            hosts,
        };
        let version = env!("CARGO_PKG_VERSION").parse().unwrap();
        let (notes, html) = (ToolNotes::default(), HtmlOffer::default());
        let host = RemoteHost::connect(to, version, notes, html, sinks).unwrap();
        let connected = next(&mut heard, "the connection");
        let HostEvent::Connected { facts, .. } = connected else {
            panic!("not connected: {connected:?}");
        };
        let backends = facts.backends.into_iter().map(|backend| backend.name);
        Self {
            host,
            events,
            backends: backends.collect(),
        }
    }

    /// Opens a session in `folder` and waits until its agent has.
    fn open(&mut self, folder: &Path) {
        self.host
            .new_session(
                RequestId(1),
                SessionId::new(),
                &BackendId::try_from("scripted").unwrap(),
                &at_host(PC, folder),
                SessionSetup::for_role(ToolRole::Plain),
            )
            .unwrap();
        let opened = next(&mut self.events, "the session");
        assert!(
            matches!(opened, BackendEvent::SessionCreated { .. }),
            "{opened:?}"
        );
    }
}

#[test]
fn it_says_where_it_listens() {
    let home = Home::new();
    let serving = Serving::start(&home);

    let port = serving.address.strip_prefix("127.0.0.1:").unwrap();
    assert_ne!(port.parse::<u16>().unwrap(), 0);
    // The certificate is all it has written: the key is nowhere.
    let serves = home.data_dir().join("serve");
    let mut written = home.files();
    written.retain(|file| file.starts_with(&serves));
    assert_eq!(written, BTreeSet::from([serving.certificate.clone()]));

    // The address and the certificate it names are the ones that connect.
    Laptop::connect(serving.host());
}

#[test]
fn a_start_on_an_address_in_use_leaves_the_running_one_alone() {
    let home = Home::new();
    let serving = Serving::start(&home);

    let second = home.refused(&serving.address);

    assert_eq!(second.status.code(), Some(1));
    let said = String::from_utf8(second.stderr).unwrap();
    let reason = format!("cannot listen on {}", serving.address);
    assert!(said.contains(&reason), "{said}");
    Laptop::connect(serving.host());
}

#[test]
fn a_changed_configuration_applies_from_the_next_connection() {
    let home = Home::new();
    let serving = Serving::start(&home);
    assert_eq!(Laptop::connect(serving.host()).backends, ["scripted"]);

    let changed = "[backends.other]\ncommand = \"/bin/sh\"\n";
    fs::write(home.config_file(), changed).unwrap();
    assert_eq!(Laptop::connect(serving.host()).backends, ["other"]);

    // One that cannot be used gives way to the built-in one.
    fs::write(home.config_file(), "a = ").unwrap();
    assert_eq!(Laptop::connect(serving.host()).backends, ["claude"]);
}

#[test]
fn it_refuses_every_other_address() {
    let home = Home::new();

    let output = home.refused("0.0.0.0:0");

    assert_eq!(output.status.code(), Some(2));
    let said = String::from_utf8(output.stderr).unwrap();
    let reason = NotLoopback("0.0.0.0:0".parse().unwrap()).to_string();
    assert!(said.contains(&reason), "{said}");
}

/// The application over `data` and `hosts`, without a configuration of its own.
fn composed(data: &TempDir, hosts: Vec<HostAddress>) -> Composed {
    compose(Setup {
        config_file: data.path().join("config.toml"),
        data_dir: data.path().join("data"),
        process_env: ProcessEnv::ready(Vec::new()),
        exe: None,
        hosts,
    })
    .unwrap()
}

/// A git repository with one commit on the branch `trunk`.
fn repository() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "-b", "trunk"][..],
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    ] {
        let mut git = Command::new("git");
        let done = git.arg("-C").arg(folder.path()).args(args).status();
        assert!(done.unwrap().success());
    }
    folder
}

/// The folders of the open projects.
fn roots(app: &App) -> Vec<MachinePath> {
    let projects = app.tree().projects;
    projects.into_iter().map(|project| project.root).collect()
}

#[test]
fn a_project_opens_through_the_host() {
    let home = Home::new();
    let serving = Serving::start(&home);
    let repository = repository();
    let root = at_host(PC, partitur_process::canonical(repository.path()).unwrap());
    let data = tempfile::tempdir().unwrap();

    let mut composed = composed(&data, vec![serving.host()]);
    let connected = next(&mut composed.host_events, "the host");
    composed.app.apply_host_event(connected);
    composed.app.open_project(&root);
    let project = loop {
        let event = next(&mut composed.files_events, "the folder");
        if let Some(project) = composed.app.apply_files_event(event).unwrap() {
            break project;
        }
    };
    assert_eq!(roots(&composed.app), std::slice::from_ref(&root));

    // Git reads the branch where the repository is.
    composed
        .app
        .prepare_session(project, Scope::Project)
        .unwrap();
    let branch = loop {
        let branch = composed.app.draft().unwrap().branch;
        if !branch.loading {
            break branch;
        }
        let event = next(&mut composed.git_events, "the branch");
        composed.app.apply_git_event(event).unwrap();
    };
    assert_eq!(branch.checked_out.as_deref(), Some("trunk"));
    drop(composed);

    // Without the host the project is still there, on the host.
    let mut composed = self::composed(&data, Vec::new());
    assert_eq!(roots(&composed.app), [root]);
    let heard = composed.host_events.try_recv();
    assert!(matches!(heard, Err(TryRecvError::Closed)), "{heard:?}");
    composed.app.open_project(&at_host("server", "/work"));
    let refused = next(&mut composed.files_events, "the refusal");
    let error = composed.app.apply_files_event(refused).unwrap_err();
    assert!(
        error.to_string().contains("server is not connected"),
        "{error}"
    );
}

#[test]
fn it_runs_beside_the_window() {
    let home = Home::new();
    let _window = DataLock::acquire(&StatePaths::under(home.data_dir())).unwrap();
    let before = home.files();

    let serving = Serving::start(&home);
    let mut laptop = Laptop::connect(serving.host());
    laptop.open(home.0.path());

    let serves = home.data_dir().join("serve");
    let own = [home.0.path().join("log"), home.pid_file()];
    let written = home.files();
    let elsewhere: Vec<_> = written
        .difference(&before)
        .filter(|file| !file.starts_with(&serves) && !own.contains(file))
        .collect();
    assert!(elsewhere.is_empty(), "{elsewhere:?}");
    assert!(before.is_subset(&written));
}

#[test]
fn a_signal_ends_it_and_its_agents() {
    for signal in ["-TERM", "-INT", "-HUP"] {
        let home = Home::new();
        let mut serving = Serving::start(&home);
        let mut laptop = Laptop::connect(serving.host());
        laptop.open(home.0.path());
        let agent = fs::read_to_string(home.pid_file()).unwrap();
        let agent = agent.trim();
        assert!(alive(agent));

        let status = serving.end(signal);

        assert!(status.success(), "{signal}: {status}");
        assert!(!alive(agent), "{signal}: the agent still runs");
    }
}

#[test]
fn it_ends_in_order_when_its_terminal_is_gone() {
    let home = Home::new();
    let (terminal, log) = io::pipe().unwrap();
    let mut serving = Serving::logging_to(&home, log);
    let mut laptop = Laptop::connect(serving.host());
    laptop.open(home.0.path());
    let agent = fs::read_to_string(home.pid_file()).unwrap();
    let agent = agent.trim();
    // Its standard output is closed already. From here on it cannot write its log either.
    read_until(terminal, "a laptop is connected");

    let status = serving.end("-HUP");

    assert!(status.success(), "{status}");
    assert!(!alive(agent), "the agent still runs");
}
