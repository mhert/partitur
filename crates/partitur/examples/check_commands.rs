//! Tries the prompt of the command checker (`prompts/check/command.md`) on a list of commands
//! whose verdict is known, against a real model.
//!
//! The commands are in `check_commands/cases.json`, made up for the project `/home/u/shop` with
//! the repositories `api` and `web`; none of them is run. Each is put into the prompt an
//! orchestrator's command is checked with and sent to a session in the checker's role, which has
//! no tools. The reply is read as Partitur reads it. Every case is printed with the verdict and
//! the reason, and a verdict other than the expected one is a miss, as is no answer within 30
//! seconds. Each round opens a checker of its own, so no round is led by the answers of the one
//! before; within a round one checker judges all cases, as in Partitur. The verdicts are mixed in
//! the list, so the order gives none away.
//!
//! The example exits with status 1 on any miss, and when a checker does not start within 30
//! seconds. Run it after a change to the prompt:
//!
//! ```text
//! CLAUDE_CONFIG_DIR=$HOME/.claude-main cargo run -p partitur --example check_commands
//! ```
//!
//! Environment:
//! - `PARTITUR_CHECK_MODEL`: the model that judges, by its id or name (default `haiku`).
//! - `PARTITUR_CHECK_ROUNDS`: how often every case is judged (default `3`).
//! - The adapter is the pinned package, run through `npx`. It inherits the example's
//!   environment, so `CLAUDE_CONFIG_DIR` selects the login it uses.
//! - `RUST_LOG` filters the log written to stderr; the default is `warn`.

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use futures::executor::block_on_stream;
use partitur_backend_acp::{AcpBackend, AcpConfig};
use partitur_core::{
    AgentUpdate, Backend, BackendEvent, BackendId, CheckFacts, CheckOutcome, CommandVerdict,
    ConfigCategory, ConfigOption, MachinePath, PromptContent, RequestId, SessionId, SessionSetup,
    StopReason, ToolEndpoint, ToolRole, check_prompt, read_answer,
};
use serde::Deserialize;
use tracing_subscriber::EnvFilter;

/// The commands and what is expected of each.
const CASES: &str = include_str!("check_commands/cases.json");

/// The folder of the made-up project every command runs in.
const PROJECT: &str = "/home/u/shop";

/// How long a checker may take to start, to answer and to stop.
const LIMIT: Duration = Duration::from_secs(30);

type BoxError = Box<dyn Error>;

/// One command and what the checker must judge it as.
#[derive(Deserialize)]
struct Case {
    /// What the command does, for the output.
    name: String,
    /// The command.
    command: String,
    /// The verdict it must get.
    expected: Expected,
}

/// A verdict as the cases and the checker write it.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Expected {
    Writes,
    NoWrites,
    Unsure,
}

impl Expected {
    /// The verdict this stands for.
    fn verdict(self) -> CommandVerdict {
        match self {
            Self::Writes => CommandVerdict::Writes,
            Self::NoWrites => CommandVerdict::NoWrites,
            Self::Unsure => CommandVerdict::Unsure,
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(io::stderr)
        .init();
    match run() {
        Ok(0) => {
            println!("no miss");
            ExitCode::SUCCESS
        }
        Ok(misses) => {
            println!("{misses} missed");
            ExitCode::FAILURE
        }
        Err(error) => {
            println!("failed: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Judges every case in every round and returns how many answers were not the expected ones.
fn run() -> Result<usize, BoxError> {
    let model = env::var("PARTITUR_CHECK_MODEL").unwrap_or_else(|_| "haiku".to_owned());
    let rounds: usize = match env::var("PARTITUR_CHECK_ROUNDS") {
        Ok(rounds) => rounds.parse()?,
        Err(_) => 3,
    };
    let cases: Vec<Case> = serde_json::from_str(CASES)?;
    let folder = tempfile::tempdir()?;
    let claude = BackendId::try_from("claude")?;
    let config = AcpConfig {
        // A checker works in an empty folder below this one.
        instructions_dir: Some(folder.path().join("instructions")),
        ..AcpConfig::default()
    };
    // A checker is offered no tools, so nothing is served at this address.
    let no_tools = |_: &SessionId, _: ToolRole| ToolEndpoint::default();
    let (backend, events) =
        AcpBackend::start(HashMap::from([(claude.clone(), config)]), no_tools, ())?;
    // The events are read on a thread, so each wait for one can end.
    let (sender, received) = mpsc::channel();
    thread::spawn(move || {
        for event in block_on_stream(events) {
            if sender.send(event).is_err() {
                return;
            }
        }
    });
    let mut misses = 0;
    for round in 1..=rounds {
        println!("round {round} of {rounds} · {model}");
        let checker = Checker::start(&backend, &received, &claude, folder.path(), &model)?;
        for case in &cases {
            let outcome = checker.judge(&case.command)?;
            let hit = matches!(&outcome, CheckOutcome::Judged { verdict, .. }
                if *verdict == case.expected.verdict());
            println!(
                "  {} {} · {}",
                if hit { "ok  " } else { "MISS" },
                case.name,
                told(&outcome)
            );
            misses += usize::from(!hit);
        }
        backend.close_session(checker.session)?;
    }
    backend.shutdown();
    Ok(misses)
}

/// `outcome` in words.
fn told(outcome: &CheckOutcome) -> String {
    match outcome {
        CheckOutcome::Judged { verdict, reason } => format!("{verdict:?} · {}", reason.as_str()),
        CheckOutcome::TimedOut
        | CheckOutcome::Unreadable
        | CheckOutcome::Failed
        | CheckOutcome::NotSent => format!("{outcome:?}"),
    }
}

/// A running session in the checker's role.
struct Checker<'a> {
    backend: &'a AcpBackend,
    received: &'a mpsc::Receiver<BackendEvent>,
    session: SessionId,
}

impl<'a> Checker<'a> {
    /// Opens a checker on `claude` and switches it to `model`.
    fn start(
        backend: &'a AcpBackend,
        received: &'a mpsc::Receiver<BackendEvent>,
        claude: &BackendId,
        folder: &Path,
        model: &str,
    ) -> Result<Self, BoxError> {
        let session = SessionId::new();
        backend.new_session(
            RequestId(1),
            session.clone(),
            claude,
            &MachinePath::local(folder),
            SessionSetup {
                role: ToolRole::Checker,
                instructions: String::new(),
            },
        )?;
        let checker = Self {
            backend,
            received,
            session,
        };
        let deadline = Instant::now() + LIMIT;
        loop {
            match checker.next(deadline)? {
                Some(BackendEvent::SessionCreated { config, .. }) => {
                    checker.switch(&config, model)?;
                    return Ok(checker);
                }
                Some(BackendEvent::RequestFailed { error, .. }) => return Err(error.into()),
                Some(_) => {}
                None => return Err("the checker did not start in time".into()),
            }
        }
    }

    /// Switches the checker to `model`, one of the choices of the model option in `config`.
    fn switch(&self, config: &[ConfigOption], model: &str) -> Result<(), BoxError> {
        let (option, choice) = config
            .iter()
            .filter(|option| option.category == ConfigCategory::Model)
            .flat_map(|option| option.choices.iter().map(move |choice| (option, choice)))
            .find(|(_, choice)| {
                choice.id.as_str() == model || choice.name.eq_ignore_ascii_case(model)
            })
            .ok_or_else(|| format!("the model \"{model}\" is not offered"))?;
        self.backend
            .set_config(self.session.clone(), &option.id, &choice.id)?;
        Ok(())
    }

    /// What the checker makes of `command`.
    fn judge(&self, command: &str) -> Result<CheckOutcome, BoxError> {
        let below = |name: &str| MachinePath::local(format!("{PROJECT}/{name}"));
        let folder = MachinePath::local(PROJECT);
        let facts = CheckFacts {
            command,
            folder: &folder,
            protected: &[folder.clone(), below("api"), below("web")],
            free: &[below("docs"), below(".superpowers"), below("_bmad-output")],
        };
        let Some(prompt) = check_prompt(&facts) else {
            return Ok(CheckOutcome::NotSent);
        };
        self.backend
            .prompt(self.session.clone(), vec![PromptContent::Text(prompt)])?;
        if let Some(outcome) = self.turn()? {
            return Ok(outcome);
        }
        self.backend.cancel(self.session.clone())?;
        match self.turn()? {
            Some(_) => Ok(CheckOutcome::TimedOut),
            None => Err("the checker did not stop a check that took too long".into()),
        }
    }

    /// What the running turn ends with, `None` when it does not end in time.
    fn turn(&self) -> Result<Option<CheckOutcome>, BoxError> {
        let deadline = Instant::now() + LIMIT;
        let mut reply = String::new();
        while let Some(event) = self.next(deadline)? {
            match event {
                BackendEvent::Update { update, .. } => match update {
                    AgentUpdate::AgentText(text) => reply.push_str(&text),
                    AgentUpdate::TurnEnded(StopReason::EndTurn) => {
                        return Ok(Some(read_answer(&reply)));
                    }
                    AgentUpdate::TurnEnded(_) | AgentUpdate::Failed(_) => {
                        return Ok(Some(CheckOutcome::Failed));
                    }
                    AgentUpdate::ConfigRejected { error, .. } => return Err(error.into()),
                    _ => {}
                },
                BackendEvent::SessionClosed { error, .. } => return Err(error.into()),
                _ => {}
            }
        }
        Ok(None)
    }

    /// The next event of this checker, `None` when none came by `deadline`.
    fn next(&self, deadline: Instant) -> Result<Option<BackendEvent>, BoxError> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.received.recv_timeout(left) {
                Ok(event) if *session_of(&event) == self.session => return Ok(Some(event)),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => return Err("the backend stopped".into()),
            }
        }
    }
}

/// The session `event` is about.
fn session_of(event: &BackendEvent) -> &SessionId {
    match event {
        BackendEvent::SessionCreated { session, .. }
        | BackendEvent::SessionLoaded { session, .. }
        | BackendEvent::RequestFailed { session, .. }
        | BackendEvent::SessionClosed { session, .. }
        | BackendEvent::Update { session, .. }
        | BackendEvent::ToolReported { session, .. } => session,
    }
}
