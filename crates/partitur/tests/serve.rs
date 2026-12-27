//! The built program as a host: `partitur serve` on folders of its own, used over its connection
//! as another Partitur uses it. No test touches the user's folders or starts a real agent.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures::channel::mpsc::{TryRecvError, UnboundedReceiver, unbounded};
use partitur::{Composed, Setup, compose};
use partitur_core::testing::at_host;
use partitur_core::{
    App, Backend, BackendEvent, BackendId, HostEvent, HostId, HostLinkId, HostState, HtmlOffer,
    MachinePath, ProjectId, RequestId, Scope, SessionId, SessionSetup, ToolNotes, ToolRole,
};
use partitur_process::ProcessEnv;
use partitur_process::testing::alive;
use partitur_remote::{
    Certificate, ClientName, HostAddress, Identity, KnownHosts, PairError, PairingCode,
    RecordsError, RemoteHost, Sinks,
};
use partitur_store::{DataLock, StatePaths};
use tempfile::TempDir;

/// How long anything may take before its test fails.
const LIMIT: Duration = Duration::from_secs(15);

/// The name the host is given.
const HOST: &str = "host";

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
struct Home {
    folder: TempDir,
    /// Who the client of the test is.
    client: Arc<Identity>,
}

impl Home {
    /// A home whose one configured backend, `scripted`, is [`AGENT`], and which is paired with the
    /// client of the test.
    fn new() -> Self {
        let home = Self::without_a_client();
        home.pair();
        home
    }

    /// A home as [`new`](Self::new) makes it that is paired with nobody.
    fn without_a_client() -> Self {
        let home = Self {
            folder: tempfile::tempdir().unwrap(),
            client: Arc::new(Identity::generate().unwrap()),
        };
        let script = home.path().join("agent.sh");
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

    fn path(&self) -> &Path {
        self.folder.path()
    }

    /// Where the agent writes its pid.
    fn pid_file(&self) -> PathBuf {
        self.path().join("agent.pid")
    }

    /// The folder the program keeps its own files in.
    fn serves(&self) -> PathBuf {
        self.data_dir().join("serve")
    }

    /// The file that makes the client a paired one.
    fn client_file(&self) -> PathBuf {
        let fingerprint = self.client.certificate().fingerprint();
        let clients = self.serves().join("clients");
        clients.join(format!("{fingerprint}.json"))
    }

    /// Writes down the client as a paired one.
    fn pair(&self) {
        let path = self.client_file();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let certificate = BASE64.encode(self.client.certificate().as_der());
        let file = serde_json::json!({ "name": "client", "certificate": certificate });
        replace(&path, &file.to_string());
    }

    /// What the program has logged, if it logs to the file `log`.
    fn log(&self) -> String {
        fs::read_to_string(self.path().join("log")).unwrap()
    }

    fn config_file(&self) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "Library/Application Support/mhert.partitur"
        } else {
            ".config/partitur"
        };
        self.path().join(folder).join("config.toml")
    }

    fn data_dir(&self) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "Library/Application Support/mhert.partitur"
        } else {
            ".local/share/partitur"
        };
        self.path().join(folder)
    }

    /// `partitur serve` on this home, listening on `listen`.
    fn serve(&self, listen: &str) -> Command {
        self.partitur(&["serve", "--listen", listen])
    }

    /// `partitur serve` on this home, listening where the configuration says.
    fn serve_as_configured(&self) -> Command {
        self.partitur(&["serve"])
    }

    /// Writes `text` before what the configuration says.
    fn configure(&self, text: &str) {
        let config = fs::read_to_string(self.config_file()).unwrap();
        fs::write(self.config_file(), format!("{text}\n{config}")).unwrap();
    }

    /// The program with `args` on this home.
    fn partitur(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_partitur"));
        command
            .args(args)
            .env("HOME", self.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            // Without a terminal the program asks the login shell, which must not be the user's.
            .env("SHELL", self.path().join("no-shell"))
            .env_remove("RUST_LOG")
            // A program that opened a window all the same would fail, not show one.
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            // Never the system's logind, which would keep the computer of the test awake.
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={}", self.path().join("no-bus").display()),
            )
            .stdin(Stdio::null());
        command
    }

    /// What the program with `args` says and how it ends.
    fn run(&self, args: &[&str]) -> Output {
        self.partitur(args).output().unwrap()
    }

    /// What the program with `args` says on standard output. It has to succeed without a word
    /// anywhere else.
    fn says(&self, args: &[&str]) -> String {
        let done = self.run(args);
        let complaints = String::from_utf8(done.stderr).unwrap();
        assert_eq!((done.status.code(), complaints.as_str()), (Some(0), ""));
        String::from_utf8(done.stdout).unwrap()
    }

    /// Why the program with `args` fails, which it has to with status 1 and nothing on standard
    /// output.
    fn fails(&self, args: &[&str]) -> String {
        let done = self.run(args);
        assert_eq!(done.status.code(), Some(1));
        assert_eq!(String::from_utf8(done.stdout).unwrap(), "");
        String::from_utf8(done.stderr).unwrap()
    }

    /// Offers a code with `partitur pair` and returns it as it was printed.
    fn offered_code(&self) -> String {
        let said = self.says(&["pair"]);
        let (first, rest) = said.split_once('\n').unwrap();
        assert_eq!(
            rest,
            "It works once and for 10 minutes. Enter it in Partitur on the other computer.\n"
        );
        first.strip_prefix("Pairing code: ").unwrap().to_owned()
    }

    /// What `partitur serve` says on an address it refuses.
    fn refused(&self, listen: &str) -> Output {
        refused(self.serve(listen))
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
        collect(self.path(), &mut files);
        files
    }
}

/// What `program` says that refuses to start. One that runs all the same is ended, and the test
/// fails.
fn refused(mut program: Command) -> Output {
    let mut program = program
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if ended(&mut program).is_none() {
        program.kill().unwrap();
        program.wait().unwrap();
        panic!("the program runs");
    }
    program.wait_with_output().unwrap()
}

/// Writes `text` to `path`. A program that runs finds the whole file or the one before.
fn replace(path: &Path, text: &str) {
    let unfinished = path.with_extension("new");
    fs::write(&unfinished, text).unwrap();
    fs::rename(unfinished, path).unwrap();
}

/// A running `partitur serve` and what it said it can be reached with. Dropping it ends it.
struct Serving {
    program: Child,
    address: String,
    /// The file with its certificate and key.
    identity: PathBuf,
    client: Arc<Identity>,
}

impl Serving {
    /// Starts the program on `home` and waits until it says that it listens.
    fn start(home: &Home) -> Self {
        let log = File::create(home.path().join("log")).unwrap();
        Self::logging_to(home, log)
    }

    /// Starts the program as [`start`](Self::start) does, with logind on the bus at `bus`.
    #[cfg(target_os = "linux")]
    fn with_system_bus(home: &Home, bus: &str) -> Self {
        let log = File::create(home.path().join("log")).unwrap();
        let mut command = home.serve("127.0.0.1:0");
        command.env("DBUS_SYSTEM_BUS_ADDRESS", bus).stderr(log);
        Self::run(home, command)
    }

    /// Starts the program as [`start`](Self::start) does, with `log` as its standard error.
    fn logging_to(home: &Home, log: impl Into<Stdio>) -> Self {
        let mut command = home.serve("127.0.0.1:0");
        command.stderr(log);
        Self::run(home, command)
    }

    /// Runs `command`, which is one of [`Home::serve`], and waits until it says that it listens.
    fn run(home: &Home, mut command: Command) -> Self {
        let mut program = command.stdout(Stdio::piped()).spawn().unwrap();
        let stdout = program.stdout.take().unwrap();
        // Made before anything can fail, since dropping it ends the program.
        let mut serving = Self {
            program,
            address: String::new(),
            identity: home.serves().join("identity.json"),
            client: Arc::clone(&home.client),
        };
        let said = read_until(stdout, "listening on ");
        let [line] = said.as_slice() else {
            panic!("not one line: {said:?}");
        };
        line.strip_prefix("listening on ")
            .unwrap()
            .clone_into(&mut serving.address);
        serving
    }

    /// The host as the client is told of it.
    fn host(&self) -> HostAddress {
        let file = fs::read(&self.identity).unwrap();
        let file: serde_json::Value = serde_json::from_slice(&file).unwrap();
        let certificate = BASE64.decode(file["certificate"].as_str().unwrap());
        HostAddress {
            host: partitur_core::testing::host(HOST),
            link: HostLinkId(1),
            address: self.address.parse().unwrap(),
            certificate: Certificate::from_der(certificate.unwrap()).unwrap(),
            identity: Arc::clone(&self.client),
        }
    }

    /// Waits until the program lets the client in, which it did not before.
    fn let_in(&self) {
        until("the client to be let in", || {
            Client::try_connect(self.host()).is_ok()
        });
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

/// Waits until `done` holds; the test fails when it does not in time.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}: not in time");
        thread::sleep(Duration::from_millis(10));
    }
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
struct Client {
    host: RemoteHost,
    events: UnboundedReceiver<BackendEvent>,
    /// What is told of the connection after it was made.
    heard: UnboundedReceiver<HostEvent>,
    /// The names of the backends the host offers.
    backends: Vec<String>,
    /// Why the configuration of the host cannot be used.
    config_error: Option<String>,
}

impl Client {
    /// Connects to `to` and waits until it is connected.
    fn connect(to: HostAddress) -> Self {
        Self::try_connect(to).unwrap_or_else(|reason| panic!("not connected: {reason}"))
    }

    /// Connects to `to`, or says why that is not possible.
    fn try_connect(to: HostAddress) -> Result<Self, String> {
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
        let facts = match next(&mut heard, "the connection") {
            HostEvent::Connected { facts, .. } => facts,
            HostEvent::Lost { reason, .. } => return Err(reason),
            other => panic!("nothing was paired: {other:?}"),
        };
        let backends = facts.backends.into_iter().map(|backend| backend.name);
        Ok(Self {
            host,
            events,
            heard,
            backends: backends.collect(),
            config_error: facts.config_error,
        })
    }

    /// Opens a session in `folder` and waits until its agent has.
    fn open(&mut self, folder: &Path) {
        self.host
            .new_session(
                RequestId(1),
                SessionId::new(),
                &BackendId::try_from("scripted").unwrap(),
                &at_host(HOST, folder),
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
    // The address it names is the one that connects.
    Client::connect(serving.host());
}

#[test]
fn only_the_user_can_read_what_it_keeps() {
    let home = Home::without_a_client();
    let _serving = Serving::start(&home);

    let serves = home.serves();
    let mut written = home.files();
    written.retain(|file| file.starts_with(&serves));
    let expected = ["identity.json", "pairings.lock", "serve.lock"];
    assert_eq!(written, expected.map(|name| serves.join(name)).into());
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&serves), 0o700);
    for file in written {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
}

const UNKNOWN: &str = "host does not know this computer; pair it again";

#[test]
fn it_lets_in_paired_clients_only() {
    let home = Home::new();
    let serving = Serving::start(&home);
    let stranger = HostAddress {
        identity: Arc::new(Identity::generate().unwrap()),
        ..serving.host()
    };

    let refused = Client::try_connect(stranger).err();

    assert_eq!(refused.as_deref(), Some(UNKNOWN));
    Client::connect(serving.host());
}

#[test]
fn a_client_that_is_paired_while_it_runs_is_let_in() {
    let home = Home::without_a_client();
    let serving = Serving::start(&home);
    let refused = Client::try_connect(serving.host()).err();
    assert_eq!(refused.as_deref(), Some(UNKNOWN));

    home.pair();

    serving.let_in();
}

#[test]
fn a_removed_file_ends_the_connection_and_its_agents() {
    let home = Home::new();
    let serving = Serving::start(&home);
    let mut client = Client::connect(serving.host());
    client.open(home.path());
    let agent = fs::read_to_string(home.pid_file()).unwrap();
    let agent = agent.trim();
    assert!(alive(agent));

    fs::remove_file(home.client_file()).unwrap();

    let lost = next(&mut client.heard, "the end of the connection");
    assert!(
        matches!(&lost, HostEvent::Lost { reason, .. } if reason == UNKNOWN),
        "{lost:?}"
    );
    until("the end of the agent", || !alive(agent));
    let refused = Client::try_connect(serving.host()).err();
    assert_eq!(refused.as_deref(), Some(UNKNOWN));
}

#[test]
fn it_says_once_which_file_it_cannot_read() {
    let home = Home::without_a_client();
    let serving = Serving::start(&home);
    let (client, code) = (home.client_file(), home.serves().join("code.json"));
    let lines = |file: &Path| {
        let log = home.log();
        assert!(!log.contains("secret"), "{log}");
        let reason = format!("{} is damaged", file.display());
        log.lines().filter(|line| line.contains(&reason)).count()
    };

    fs::create_dir(client.parent().unwrap()).unwrap();
    fs::write(&client, "{ \"secret").unwrap();
    until("the line of the client", || lines(&client) > 0);
    // Each of the next two is seen by another look at the files.
    fs::write(&code, "{ \"secret").unwrap();
    until("the line of the code", || lines(&code) > 0);
    home.pair();
    serving.let_in();

    assert_eq!((lines(&client), lines(&code)), (1, 1));
}

/// What the file of an offered `code` holds, which is valid for five minutes more.
fn offer(code: &PairingCode) -> String {
    let until_then = SystemTime::now() + Duration::from_mins(5);
    let until_then = until_then.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    serde_json::json!({ "code": code.to_string(), "until": until_then.as_secs() }).to_string()
}

#[test]
fn a_code_pairs_a_client_for_good() {
    let home = Home::without_a_client();
    let mut serving = Serving::start(&home);
    let code = PairingCode::generate().unwrap();
    let file = home.serves().join("code.json");
    replace(&file, &offer(&code));
    let pairs = || {
        let host = serving.host();
        let name = "my client".parse().unwrap();
        partitur_remote::pair(&host.address, &home.client, &code, &name)
    };

    let mut paired = None;
    until("the offer", || match pairs() {
        // The program has not seen the file yet.
        Err(PairError::NoCode) => false,
        done => {
            paired = Some(done.unwrap());
            true
        }
    });

    assert!(paired.unwrap() == serving.host().certificate);
    assert!(!file.exists());
    let client = fs::read_to_string(home.client_file()).unwrap();
    let client: serde_json::Value = serde_json::from_str(&client).unwrap();
    assert_eq!(client["name"], "my client");
    // At once, without a look at the files.
    Client::connect(serving.host());
    let again = pairs().unwrap_err();
    assert!(matches!(again, PairError::NoCode), "{again:?}");
    serving.end("-TERM");
    let serving = Serving::start(&home);
    Client::connect(serving.host());
    let log = home.log();
    for text in [code.to_string(), code.to_string().replace('-', "")] {
        assert!(!log.contains(&text), "{log}");
    }
}

/// Whether a stranger gets through the handshake is up to the code. The stranger is told the same
/// either way, so the log has to tell.
#[test]
fn a_stranger_gets_through_the_handshake_only_while_a_code_is_offered() {
    let home = Home::without_a_client();
    let mut command = home.serve("127.0.0.1:0");
    command
        .env("RUST_LOG", "partitur_remote=debug")
        .stderr(File::create(home.path().join("log")).unwrap());
    let serving = Serving::run(&home, command);
    let gets_through = || {
        let stranger = Identity::generate().unwrap();
        let fingerprint = stranger.certificate().fingerprint().to_string();
        let host = HostAddress {
            identity: Arc::new(stranger),
            ..serving.host()
        };
        assert_eq!(Client::try_connect(host).err().as_deref(), Some(UNKNOWN));
        let line = || {
            let log = home.log();
            let mut lines = log.lines();
            lines
                .find(|line| line.contains(&fingerprint))
                .map(str::to_owned)
        };
        until("the line of the stranger", || line().is_some());
        let line = line().unwrap();
        let through = line.contains("was sent away");
        assert_ne!(through, line.contains("was refused"), "{line}");
        through
    };
    assert!(!gets_through());

    let file = home.serves().join("code.json");
    let offer = offer(&PairingCode::generate().unwrap());
    replace(&file, &offer);
    until("the offer", gets_through);

    replace(&file, "{");
    until("the end of a damaged offer", || !gets_through());

    replace(&file, &offer);
    until("the offer again", gets_through);

    fs::remove_file(&file).unwrap();
    until("the end of the offer", || !gets_through());
}

/// The clients know this computer by its certificate, so it has to stay the same.
#[test]
fn it_stays_the_same_host_after_a_restart() {
    let home = Home::new();
    let mut serving = Serving::start(&home);
    let before = serving.host().certificate;
    serving.end("-TERM");

    let serving = Serving::start(&home);

    assert!(serving.host().certificate == before);
    Client::connect(serving.host());
}

#[test]
fn a_second_serve_on_the_same_folder_is_refused() {
    let home = Home::new();
    let serving = Serving::start(&home);

    for listen in ["127.0.0.1:0", &serving.address] {
        let second = home.refused(listen);

        assert_eq!(second.status.code(), Some(1));
        let said = String::from_utf8(second.stderr).unwrap();
        assert!(said.contains("partitur serve runs here already"), "{said}");
    }
    Client::connect(serving.host());
}

#[test]
fn a_file_it_cannot_read_stops_the_start() {
    let home = Home::new();
    drop(Serving::start(&home));

    for file in [home.serves().join("identity.json"), home.client_file()] {
        let whole = fs::read(&file).unwrap();
        fs::write(&file, "{ \"secret").unwrap();

        let refused = home.refused("127.0.0.1:0");

        assert_eq!(refused.status.code(), Some(1));
        let said = String::from_utf8(refused.stderr).unwrap();
        let reason = format!("{} is damaged", file.display());
        assert!(said.contains(&reason), "{said}");
        assert!(!said.contains("secret"), "{said}");
        fs::write(&file, whole).unwrap();
    }
    Client::connect(Serving::start(&home).host());
}

#[test]
fn a_start_on_an_address_in_use_leaves_the_running_one_alone() {
    let home = Home::new();
    let serving = Serving::start(&home);

    let second = Home::new().refused(&serving.address);

    assert_eq!(second.status.code(), Some(1));
    let said = String::from_utf8(second.stderr).unwrap();
    let reason = format!("cannot listen on {}", serving.address);
    assert!(said.contains(&reason), "{said}");
    Client::connect(serving.host());
}

#[test]
fn a_changed_configuration_applies_from_the_next_connection() {
    let home = Home::new();
    let serving = Serving::start(&home);
    assert_eq!(Client::connect(serving.host()).backends, ["scripted"]);

    let changed = "[backends.other]\ncommand = \"/bin/sh\"\n";
    fs::write(home.config_file(), changed).unwrap();
    assert_eq!(Client::connect(serving.host()).backends, ["other"]);

    // One that cannot be used gives way to the built-in one.
    fs::write(home.config_file(), "a = ").unwrap();
    let client = Client::connect(serving.host());
    assert_eq!(client.backends, ["claude"]);
    // The client is told why.
    let error = client.config_error.unwrap();
    let file = home.config_file();
    assert!(error.contains(&file.display().to_string()), "{error}");

    fs::write(&file, changed).unwrap();
    assert_eq!(Client::connect(serving.host()).config_error, None);
}

#[test]
fn it_listens_where_the_configuration_says() {
    let home = Home::new();
    home.configure("serve = { listen = \"127.0.0.1:0\" }");
    let mut command = home.serve_as_configured();
    command.stderr(File::create(home.path().join("log")).unwrap());

    let serving = Serving::run(&home, command);

    assert!(
        serving.address.starts_with("127.0.0.1:"),
        "{}",
        serving.address
    );
    Client::connect(serving.host());
}

#[test]
fn a_broken_configuration_stops_it_unless_an_address_is_given() {
    let home = Home::new();
    home.configure("serve = { listen = \"127.0.0.1:0\" }\nnotify = [\"x\"]");

    let refused = refused(home.serve_as_configured());

    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    let said = String::from_utf8(refused.stderr).unwrap();
    let file = home.config_file();
    assert!(said.contains(&file.display().to_string()), "{said}");
    // It has not touched its own folder either.
    assert!(!home.serves().join("serve.lock").exists());
    Client::connect(Serving::start(&home).host());
}

#[test]
fn it_serves_on_every_address() {
    let home = Home::new();
    let mut command = home.serve("0.0.0.0:0");
    command.stderr(File::create(home.path().join("log")).unwrap());
    let serving = Serving::run(&home, command);
    let port = serving.address.strip_prefix("0.0.0.0:").unwrap();
    let address = format!("127.0.0.1:{port}").parse().unwrap();
    let host = HostAddress {
        address,
        ..serving.host()
    };
    let stranger = HostAddress {
        identity: Arc::new(Identity::generate().unwrap()),
        ..host.clone()
    };

    let refused = Client::try_connect(stranger).err();

    assert_eq!(refused.as_deref(), Some(UNKNOWN));
    Client::connect(host);
}

/// What a client knows that was paired with one host.
struct Paired(HostAddress);

impl KnownHosts for Paired {
    fn identity(&self) -> Result<Arc<Identity>, RecordsError> {
        Ok(Arc::clone(&self.0.identity))
    }

    fn client(&self) -> ClientName {
        ClientName::default()
    }

    fn certificate(&self, host: &HostId) -> Result<Option<Certificate>, RecordsError> {
        Ok((*host == self.0.host).then(|| self.0.certificate.clone()))
    }

    fn remember(&self, _: &HostId, _: &Certificate) -> Result<(), RecordsError> {
        Err(RecordsError::new("nothing is kept here"))
    }

    fn forget(&self, _: &HostId) -> Result<(), RecordsError> {
        Err(RecordsError::new("nothing is kept here"))
    }
}

/// The application over `data` that was paired with `host`. Its configuration is `config`.
fn composed(data: &TempDir, host: HostAddress, config: &str) -> Composed {
    let config_file = data.path().join("config.toml");
    fs::write(&config_file, config).unwrap();
    compose(Setup {
        config_file,
        data_dir: data.path().join("data"),
        process_env: ProcessEnv::ready(Vec::new()),
        exe: None,
        known: Arc::new(Paired(host)),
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

/// The configuration that names `host`.
fn naming(host: &HostAddress) -> String {
    let HostAddress { host, address, .. } = host;
    format!("[hosts.{host}]\naddress = \"{address}\"\n")
}

/// Hands the app what is heard of the host next, and returns the state of its one host then.
fn hear(composed: &mut Composed) -> HostState {
    let heard = next(&mut composed.host_events, "the host");
    composed.app.apply_host_event(heard);
    let mut hosts = composed.app.hosts();
    assert_eq!(hosts.len(), 1);
    hosts.remove(0).state
}

const CONNECTED: HostState = HostState::Connected { config_error: None };

/// Opens `root` as a project and waits until it is one.
fn open(composed: &mut Composed, root: &MachinePath) -> ProjectId {
    composed.app.open_project(root);
    loop {
        let event = next(&mut composed.files_events, "the folder");
        if let Some(project) = composed.app.apply_files_event(event).unwrap() {
            return project;
        }
    }
}

#[test]
fn a_paired_host_of_the_configuration_is_connected() {
    let home = Home::new();
    let mut serving = Serving::start(&home);
    let host = serving.host();
    let (data, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let root = at_host(HOST, partitur_process::canonical(folder.path()).unwrap());

    // Nothing is on it yet, so it is connected only when that is asked for.
    let mut composed = self::composed(&data, host.clone(), &naming(&host));
    let state = composed.app.hosts().remove(0).state;
    assert_eq!(state, HostState::NotConnected { reason: None });
    composed.app.connect_host(&host.host);
    assert_eq!(hear(&mut composed), CONNECTED);
    let project = open(&mut composed, &root);
    drop(composed);

    // With an open project it is connected at the start.
    let mut composed = self::composed(&data, host.clone(), &naming(&host));
    assert_eq!(hear(&mut composed), CONNECTED);
    let backends = composed.app.backends_of(&project);
    assert_eq!(backends.len(), 1);
    assert_eq!(backends[0].name, "scripted");

    serving.end("-TERM");

    let lost = hear(&mut composed);
    assert!(
        matches!(&lost, HostState::NotConnected { reason: Some(reason) } if !reason.is_empty()),
        "{lost:?}"
    );
    assert!(composed.app.backends_of(&project).is_empty());
}

#[test]
fn a_project_opens_through_the_host() {
    let home = Home::new();
    let serving = Serving::start(&home);
    let repository = repository();
    let root = at_host(
        HOST,
        partitur_process::canonical(repository.path()).unwrap(),
    );
    let data = tempfile::tempdir().unwrap();

    let host = serving.host();
    let mut composed = self::composed(&data, host.clone(), &naming(&host));
    composed.app.connect_host(&host.host);
    assert_eq!(hear(&mut composed), CONNECTED);
    let project = open(&mut composed, &root);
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

    // Without the host in the configuration the project is still there, on the host.
    let mut composed = self::composed(&data, host, "");
    assert_eq!(roots(&composed.app), [root]);
    let heard = composed.host_events.try_recv();
    assert!(matches!(heard, Err(TryRecvError::Empty)), "{heard:?}");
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
    let mut client = Client::connect(serving.host());
    client.open(home.path());

    let serves = home.serves();
    let own = [home.path().join("log"), home.pid_file()];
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
        let mut client = Client::connect(serving.host());
        client.open(home.path());
        let agent = fs::read_to_string(home.pid_file()).unwrap();
        let agent = agent.trim();
        assert!(alive(agent));

        let status = serving.end(signal);

        assert!(status.success(), "{signal}: {status}");
        assert!(!alive(agent), "{signal}: the agent still runs");
    }
}

#[test]
fn it_ends_although_an_agent_ignores_the_signal() {
    let home = Home::new();
    // What a shell ignores, the program it becomes ignores too.
    let deaf = format!("trap '' TERM INT HUP\n{AGENT}");
    fs::write(home.path().join("agent.sh"), deaf).unwrap();
    let mut command = home.serve("127.0.0.1:0");
    let said = File::create(home.path().join("said")).unwrap();
    command.stderr(File::create(home.path().join("log")).unwrap());
    let mut program = command.stdout(said).spawn().unwrap();
    let said = || fs::read_to_string(home.path().join("said")).unwrap();
    let serving = |program: Child| Serving {
        address: said()
            .trim()
            .strip_prefix("listening on ")
            .unwrap()
            .to_owned(),
        program,
        identity: home.serves().join("identity.json"),
        client: Arc::clone(&home.client),
    };
    until("the address", || {
        said().ends_with('\n') || program.try_wait().unwrap().is_some()
    });
    let mut serving = serving(program);
    let mut client = Client::connect(serving.host());
    client.open(home.path());
    let agent = fs::read_to_string(home.pid_file()).unwrap();
    let agent = agent.trim();
    assert!(alive(agent));

    let status = serving.end("-TERM");

    assert!(status.success(), "{status}");
    assert!(!alive(agent), "the agent still runs");
    assert!(said().ends_with("\nEnding the agents…\n"), "{}", said());
}

#[test]
fn it_ends_in_order_when_its_terminal_is_gone() {
    let home = Home::new();
    let (terminal, log) = io::pipe().unwrap();
    let mut serving = Serving::logging_to(&home, log);
    let mut client = Client::connect(serving.host());
    client.open(home.path());
    let agent = fs::read_to_string(home.pid_file()).unwrap();
    let agent = agent.trim();
    // Its standard output is closed already. From here on it cannot write its log either.
    read_until(terminal, "a client is connected");

    let status = serving.end("-HUP");

    assert!(status.success(), "{status}");
    assert!(!alive(agent), "the agent still runs");
}

/// Pairs the client of `home` with `code`, once `serving` has seen the offer. `not_yet` says what
/// the host answers until then.
fn pair_once_seen(
    home: &Home,
    serving: &Serving,
    code: &str,
    not_yet: fn(&PairError) -> bool,
) -> Certificate {
    let code: PairingCode = code.parse().unwrap();
    let address = serving.host().address;
    let name = "client".parse().unwrap();
    let mut paired = None;
    until("the offer", || {
        match partitur_remote::pair(&address, &home.client, &code, &name) {
            Err(error) if not_yet(&error) => false,
            done => {
                paired = Some(done.unwrap());
                true
            }
        }
    });
    paired.unwrap()
}

#[test]
fn a_printed_code_pairs() {
    let home = Home::without_a_client();
    let serving = Serving::start(&home);
    assert_eq!(home.says(&["paired"]), "No computer is paired.\n");

    let code = home.offered_code();

    // Grouped by five.
    let groups: Vec<_> = code.split('-').map(str::len).collect();
    assert_eq!(groups, [5, 5, 5, 5, 5, 1]);
    let certificate = pair_once_seen(&home, &serving, &code, |error| {
        matches!(error, PairError::NoCode)
    });
    assert!(certificate == serving.host().certificate);
    assert_eq!(home.says(&["paired"]), "client\n");
    Client::connect(serving.host()).open(home.path());
}

#[test]
fn the_paired_computers_are_listed_by_name() {
    let home = Home::new();
    // One more, under a name that comes before the first one's.
    let other = Identity::generate().unwrap();
    let certificate = other.certificate();
    let file = format!("{}.json", certificate.fingerprint());
    let content = serde_json::json!({
        "name": "a client",
        "certificate": BASE64.encode(certificate.as_der()),
    });
    replace(
        &home.client_file().with_file_name(file),
        &content.to_string(),
    );

    assert_eq!(home.says(&["paired"]), "a client\nclient\n");
}

#[test]
fn a_code_needs_a_running_serve() {
    let home = Home::without_a_client();
    let refused = || {
        let said = home.fails(&["pair"]);
        assert!(
            said.contains("partitur serve does not run here; start it first"),
            "{said}"
        );
        assert!(!home.serves().join("code.json").exists());
    };

    refused();
    // Nor does one that ran before count.
    drop(Serving::start(&home));
    refused();
}

#[test]
fn a_new_code_replaces_the_old_one() {
    let home = Home::without_a_client();
    let serving = Serving::start(&home);
    let first = home.offered_code();

    let second = home.offered_code();

    assert_ne!(first, second);
    // Until the program has read the second, it may still hold the first.
    pair_once_seen(&home, &serving, &second, |error| {
        matches!(error, PairError::NoCode | PairError::WrongCode)
    });
    let stranger = Identity::generate().unwrap();
    let name = "stranger".parse().unwrap();
    let address = serving.host().address;
    let old = partitur_remote::pair(&address, &stranger, &first.parse().unwrap(), &name);
    assert!(
        matches!(old, Err(PairError::NoCode | PairError::WrongCode)),
        "{:?}",
        old.err()
    );
}

#[test]
fn unpairing_ends_the_agents() {
    let home = Home::new();
    let serving = Serving::start(&home);
    let mut client = Client::connect(serving.host());
    client.open(home.path());
    let agent = fs::read_to_string(home.pid_file()).unwrap();
    let agent = agent.trim();
    assert!(alive(agent));

    let unknown = home.fails(&["unpair", "x"]);
    assert!(
        unknown.contains("no computer named \"x\" is paired"),
        "{unknown}"
    );
    let said = home.says(&["unpair", "client"]);

    assert_eq!(
        said,
        "client is not paired any more. If it was connected, its agents here are ending.\n"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(agent) {
        assert!(Instant::now() < deadline, "the agent still runs");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(home.says(&["paired"]), "No computer is paired.\n");
}

#[test]
fn a_computer_is_unpaired_while_no_serve_runs() {
    let home = Home::new();

    home.says(&["unpair", "client"]);

    assert!(!home.client_file().exists());
}

#[test]
fn a_damaged_file_is_named_and_stays() {
    let home = Home::new();
    let damaged = home.client_file().with_file_name("damaged.json");
    replace(&damaged, "{ \"secret");

    let reason = format!("{} is damaged", damaged.display());
    for args in [&["paired"][..], &["unpair", "unknown"]] {
        let said = home.fails(args);

        assert!(said.contains(&reason), "{said}");
        assert!(!said.contains("secret"), "{said}");
    }
    assert!(damaged.exists() && home.client_file().exists());

    let done = home.run(&["unpair", "client"]);

    assert_eq!(done.status.code(), Some(1));
    let said = String::from_utf8(done.stdout).unwrap();
    assert!(said.starts_with("client is not paired any more."), "{said}");
    let complaints = String::from_utf8(done.stderr).unwrap();
    assert!(complaints.contains(&reason), "{complaints}");
    assert!(damaged.exists() && !home.client_file().exists());
}

#[test]
fn the_code_is_in_no_log() {
    let home = Home::without_a_client();
    let mut command = home.serve("127.0.0.1:0");
    command
        .env("RUST_LOG", "trace")
        .stderr(File::create(home.path().join("log")).unwrap());
    let mut serving = Serving::run(&home, command);

    let code = home.offered_code();
    pair_once_seen(&home, &serving, &code, |error| {
        matches!(error, PairError::NoCode)
    });
    Client::connect(serving.host()).open(home.path());
    serving.end("-TERM");

    let log = home.log();
    assert!(log.contains("TRACE") && log.contains("a client was paired"));
    let identity = fs::read(home.serves().join("identity.json")).unwrap();
    let identity: serde_json::Value = serde_json::from_slice(&identity).unwrap();
    let secrets = [
        code.clone(),
        code.replace('-', ""),
        identity["key"].as_str().unwrap().to_owned(),
        BASE64.encode(home.client.key_der()),
    ];
    for secret in secrets {
        assert!(!log.contains(&secret), "{log}");
    }
}

/// A fake systemd-logind on a private `dbus-daemon`, for [`a_connected_client_keeps_the_host_awake`].
#[cfg(target_os = "linux")]
mod logind {
    use std::io::{BufRead, BufReader, PipeReader, Read};
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    use tempfile::TempDir;
    use zbus::connection::Builder;
    use zbus::{Connection, block_on};

    /// A bus that activates nothing and lets every client talk to every other.
    const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

    pub(super) type Inhibit = (String, String, String, String);

    struct Manager {
        calls: Arc<Mutex<Vec<Inhibit>>>,
        locks: Arc<Mutex<Vec<PipeReader>>>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Manager {
        fn inhibit(&self, what: String, who: String, why: String, mode: String) -> zbus::OwnedFd {
            self.calls.lock().unwrap().push((what, who, why, mode));
            let (reader, writer) = std::io::pipe().unwrap();
            self.locks.lock().unwrap().push(reader);
            std::os::fd::OwnedFd::from(writer).into()
        }
    }

    /// The bus with the fake on it. Dropping it kills the daemon.
    pub(super) struct Logind {
        pub(super) address: String,
        calls: Arc<Mutex<Vec<Inhibit>>>,
        locks: Arc<Mutex<Vec<PipeReader>>>,
        _service: Connection,
        daemon: Child,
        _folder: TempDir,
    }

    impl Logind {
        pub(super) fn start() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let config = folder.path().join("bus.conf");
            std::fs::write(&config, CONFIG).unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address=1"])
                .arg(format!("--address=unix:tmpdir={}", folder.path().display()))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let address = address.trim().to_owned();
            let (calls, locks) = (Arc::default(), Arc::default());
            let manager = Manager {
                calls: Arc::clone(&calls),
                locks: Arc::clone(&locks),
            };
            let service = block_on(
                Builder::address(address.as_str())
                    .name("org.freedesktop.login1")
                    .serve_at("/org/freedesktop/login1", manager)
                    .build(),
            )
            .unwrap();
            Self {
                address,
                calls,
                locks,
                _service: service,
                daemon,
                _folder: folder,
            }
        }

        pub(super) fn calls(&self) -> Vec<Inhibit> {
            self.calls.lock().unwrap().clone()
        }

        /// Whether the first lock handed out is let go within `within`.
        pub(super) fn let_go(&self, within: Duration) -> bool {
            let locks = self.locks.lock().unwrap();
            let mut reader = locks.first().unwrap().try_clone().unwrap();
            let (done, read) = mpsc::channel();
            thread::spawn(move || {
                let mut byte = [0; 1];
                let _ = done.send(reader.read(&mut byte).ok());
            });
            matches!(read.recv_timeout(within), Ok(Some(0)))
        }
    }

    impl Drop for Logind {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_connected_client_keeps_the_host_awake() {
    let home = Home::new();
    let logind = logind::Logind::start();
    let serving = Serving::with_system_bus(&home, &logind.address);
    assert_eq!(logind.calls(), []);

    let client = Client::connect(serving.host());

    let blocked: logind::Inhibit = (
        "sleep".into(),
        "Partitur".into(),
        "a paired computer is connected".into(),
        "block".into(),
    );
    until("the lock", || logind.calls() == [blocked.clone()]);
    assert!(!logind.let_go(Duration::from_millis(100)));

    drop(client);

    assert!(logind.let_go(LIMIT));
}
